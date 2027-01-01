use super::{fork::Resumed, instruction_state, key, projector::record_error};
use crate::exec::budgets::{AllocationLease, BudgetRegistry, CacheOwner};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Bound,
    sync::{Arc, Mutex},
};
use ycoding_schema::{
    DomainDecode, JsonObject, JsonPath, JsonValue, LosslessString, ObjectDecoder, ObjectEncoder,
    session, session_message, stringify_json,
};
use ycoding_store::{
    Client, Error, IndexOrder, IndexQuery, KeyPart, Snapshot, TableSpec, Write,
    analytics::operations::{self, Metric, Outcome},
    resources::{KvTable, first_kv, remove_kv, set_kv},
    session::{
        Event, MessageTable, Session, SessionTable, TranscriptBody, TranscriptBodyTable,
        TranscriptCheckpointTable, TranscriptEpoch, TranscriptEpochTable, TranscriptRebuildTable,
        TranscriptRetirement, TranscriptRetirementTable, TranscriptRow, TranscriptRowTable,
        transcript::{self as stored, CHECKPOINT, MESSAGE, NOTICE},
        transcript_row_key,
    },
    tuple_key,
};

const OWNER: CacheOwner = CacheOwner::HistoricalTranscriptWindows;
const CACHE_BYTES: usize = OWNER.budget().hard_bytes as usize;
const MAX_ENTRY_BYTES: usize = CACHE_BYTES / 4;
const CACHE_WINDOWS: usize = 128;
const WINDOW_BYTES: i64 = 8 * 1024 * 1024;
/// Memory the decoded messages of one page may take. The message a page is opened at always fits.
const DECODED_BYTES: usize = CACHE_BYTES;
/// Stored messages above this size are decoded one read at a time. A stored byte can take sixteen
/// decoded ones.
const LIGHT_BYTES: i64 = 256 * 1024;
const RESTORE_MESSAGES: usize = 32;
const RESTORE_BYTES: i64 = 2 * 1024 * 1024;
const NOTICES: &str = "transcript-notices:";
const RESTORING: &str = "transcript-restore:";
const RELEASED_TOGETHER: usize = 64;
const NOTICE_EVENTS: usize = 128;
const DAMAGED_NOTICES: usize = 1024;

#[derive(Default)]
pub(super) struct Cache {
    windows: Mutex<Windows>,
    sizes: Mutex<Sizes>,
    pub(super) evidence: super::history::Evidence,
}

/// Sessions whose history stays counted.
const COUNTED: usize = 16;
/// Sequences counted together. A change counts them again and nothing else.
const BLOCK: i64 = 1024;

/// How many messages a stretch of history holds and what they take in the store.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Size {
    pub(super) messages: u64,
    pub(super) bytes: u64,
}

/// The counted Sessions and the number of commits seen.
#[derive(Default)]
struct Sizes {
    sessions: Vec<Counted>,
    marks: u64,
}

impl Sizes {
    fn of(&self, owner: &[u8]) -> Option<usize> {
        self.sessions
            .iter()
            .position(|counted| counted.owner == owner)
    }
}

/// What a Session amounted to at the commit `at`, and the stretches changed at which commit.
struct Counted {
    owner: Vec<u8>,
    blocks: BTreeMap<i64, Size>,
    changed: BTreeMap<i64, u64>,
    at: u64,
    whole: bool,
}

/// One reader's count, taken from its own snapshot without holding the others up.
struct Counting {
    snapshot: Snapshot,
    owner: Vec<u8>,
    blocks: BTreeMap<i64, Size>,
    changed: Vec<i64>,
    at: u64,
    whole: bool,
}

impl Counting {
    /// Whether the history could be counted.
    fn count(&mut self, id: &session::Id) -> Result<bool, Error> {
        if self.snapshot.get::<TranscriptRebuildTable>(&[])?.is_some() {
            return Ok(false);
        }
        let history = History::read(&self.snapshot, id)?;
        if history.covered.is_some() {
            return Ok(false);
        }
        if !self.whole {
            self.blocks.clear();
            let all = (Bound::Unbounded, Bound::Unbounded);
            count(&self.snapshot, &history, &mut self.blocks, all)?;
            return Ok(true);
        }
        for block in &self.changed {
            self.blocks.remove(block);
            let start = block * BLOCK;
            let range = (Bound::Included(start), Bound::Excluded(start + BLOCK));
            count(&self.snapshot, &history, &mut self.blocks, range)?;
        }
        Ok(true)
    }

    fn total(&self) -> Size {
        self.blocks
            .values()
            .fold(Size::default(), |total, size| Size {
                messages: total.messages + size.messages,
                bytes: total.bytes.saturating_add(size.bytes),
            })
    }
}

/// Where compactions of any state stand among the messages from `first` to `last`.
fn compactions(
    snapshot: &Snapshot,
    owner: &LosslessString,
    first: i64,
    last: i64,
) -> Result<BTreeSet<i64>, Error> {
    let at = |seq| {
        tuple_key(&[
            KeyPart::String(owner),
            KeyPart::String(&"compaction".into()),
            KeyPart::I64(seq),
        ])
    };
    let (lower, upper) = (at(first), at(last));
    Ok(snapshot
        .index_cursors::<MessageTable>(
            "session_message_session_type_seq_idx",
            IndexQuery {
                lower: Bound::Included(&lower),
                upper: Bound::Included(&upper),
                prefix: None,
                order: IndexOrder::Ascending,
                after: None,
                limit: usize::MAX,
            },
        )?
        .iter()
        .filter_map(|cursor| sequence(&cursor.logical_key))
        .collect())
}

fn count(
    snapshot: &Snapshot,
    history: &History,
    blocks: &mut BTreeMap<i64, Size>,
    (mut lower, upper): (Bound<i64>, Bound<i64>),
) -> Result<(), Error> {
    const PAGE: usize = 512;
    loop {
        let rows = history.scan(snapshot, MESSAGE, lower, upper, IndexOrder::Ascending, PAGE)?;
        let (Some(first), Some(last)) = (rows.first(), rows.last()) else {
            return Ok(());
        };
        let compactions = compactions(snapshot, &history.owner, first.seq, last.seq)?;
        for row in rows.iter().filter(|row| !compactions.contains(&row.seq)) {
            let size = blocks.entry(row.seq.div_euclid(BLOCK)).or_default();
            size.messages += 1;
            size.bytes = size.bytes.saturating_add(row.bytes.max(0) as u64);
        }
        if rows.len() < PAGE {
            return Ok(());
        }
        lower = Bound::Excluded(last.seq);
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Place {
    Newest,
    Oldest,
    Before(i64),
    After(i64),
    Around(i64),
}

type WindowKey = (Vec<u8>, usize, Place);

#[derive(Default)]
struct Windows {
    entries: BTreeMap<WindowKey, CachedWindow>,
    clock: u64,
    bytes: usize,
    observed: u64,
}

struct CachedWindow {
    _lease: AllocationLease<'static>,
    page: Arc<Window>,
    stale: bool,
    used: u64,
    bytes: usize,
}

pub(super) struct WindowRead {
    pub(super) page: Arc<Window>,
    key: WindowKey,
    previous: Option<Arc<Window>>,
    fresh: bool,
}

/// A message and the memory it takes.
#[derive(Clone)]
struct Decoded {
    message: Arc<session_message::Info>,
    bytes: usize,
}

#[derive(Clone)]
pub(super) struct Window {
    pub(super) rows: Vec<TranscriptRow>,
    pub(super) has_older: bool,
    pub(super) has_newer: bool,
    pub(super) cursors: Vec<String>,
    pub(super) revisions: Vec<String>,
    messages: Option<Vec<Decoded>>,
    covered: Option<i64>,
}

impl Window {
    fn load(
        snapshot: &Snapshot,
        id: &session::Id,
        limit: usize,
        place: Place,
    ) -> Result<Self, Error> {
        let history = History::read(snapshot, id)?;
        let older = |upper, limit, bytes, least| {
            let (mut rows, more) = history.page(
                snapshot,
                Bound::Unbounded,
                upper,
                IndexOrder::Descending,
                Room {
                    rows: limit,
                    bytes,
                    least,
                },
            )?;
            rows.reverse();
            Ok::<_, Error>((rows, more))
        };
        let newer = |lower, limit, bytes, least| {
            history.page(
                snapshot,
                lower,
                Bound::Unbounded,
                IndexOrder::Ascending,
                Room {
                    rows: limit,
                    bytes,
                    least,
                },
            )
        };
        let (rows, has_older, has_newer) = match place {
            Place::Newest => {
                let (rows, more) = older(Bound::Unbounded, limit, WINDOW_BYTES, 1)?;
                (rows, more, false)
            }
            Place::Before(seq) => {
                let (rows, more) = older(Bound::Excluded(seq), limit, WINDOW_BYTES, 1)?;
                (rows, more, newer(Bound::Included(seq), 0, 0, 0)?.1)
            }
            Place::Oldest => {
                let (rows, more) = newer(Bound::Unbounded, limit, WINDOW_BYTES, 1)?;
                (rows, false, more)
            }
            Place::After(seq) => {
                let (rows, more) = newer(Bound::Excluded(seq), limit, WINDOW_BYTES, 1)?;
                (rows, older(Bound::Included(seq), 0, 0, 0)?.1, more)
            }
            Place::Around(seq) => {
                let (mut rows, has_older) =
                    older(Bound::Included(seq), limit / 2 + 1, WINDOW_BYTES / 2, 1)?;
                let used = rows.iter().map(|row| row.bytes).sum::<i64>();
                let (rest, has_newer) = newer(
                    Bound::Excluded(seq),
                    limit - rows.len(),
                    WINDOW_BYTES.saturating_sub(used),
                    0,
                )?;
                rows.extend(rest);
                (rows, has_older, has_newer)
            }
        };
        let owner = super::history::owner(id);
        let cursors = rows
            .iter()
            .map(|row| super::history::encode_owner_cursor(&owner, row.seq))
            .collect();
        let revisions = rows
            .iter()
            .map(|row| {
                row.revision
                    .as_str()
                    .map(str::to_owned)
                    .ok_or(Error::Incompatible("invalid prepared transcript revision"))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            rows,
            has_older,
            has_newer,
            cursors,
            revisions,
            messages: None,
            covered: history.covered,
        })
    }

    /// The row a page was opened at. A page that has to give up rows keeps the ones around it.
    pub(super) fn focus(&self, place: Place) -> usize {
        let last = self.rows.len().saturating_sub(1);
        match place {
            Place::Newest | Place::Before(_) => last,
            Place::Oldest | Place::After(_) => 0,
            Place::Around(seq) => self.rows.partition_point(|row| row.seq < seq).min(last),
        }
    }

    fn prepare(
        &mut self,
        snapshot: &Snapshot,
        previous: Option<&Self>,
        place: Place,
    ) -> Result<(), Error> {
        let _turn = decoding_turn(self.rows.iter().map(|row| row.bytes).sum());
        let focus = self.focus(place);
        let read = |row: &TranscriptRow| {
            if let Some(previous) = previous
                && let Some(messages) = &previous.messages
                && let Ok(index) = previous.rows.binary_search_by_key(&row.seq, |row| row.seq)
            {
                let old = &previous.rows[index];
                if (old.kind, &old.id, &old.revision) == (row.kind, &row.id, &row.revision) {
                    return Ok(messages[index].clone());
                }
            }
            decode(snapshot, row, self.covered)
        };
        let mut used = 0usize;
        let mut messages = std::collections::VecDeque::new();
        let (mut start, mut end) = (focus, focus);
        for index in (0..=focus).rev() {
            let Some(row) = self.rows.get(index) else {
                break;
            };
            let decoded = read(row)?;
            used = used.saturating_add(decoded.bytes);
            if used > DECODED_BYTES && !messages.is_empty() {
                break;
            }
            messages.push_front(decoded);
            start = index;
            end = focus + 1;
        }
        for row in &self.rows[end..] {
            if used > DECODED_BYTES {
                break;
            }
            let decoded = read(row)?;
            used = used.saturating_add(decoded.bytes);
            if used > DECODED_BYTES {
                break;
            }
            messages.push_back(decoded);
            end += 1;
        }
        self.has_newer |= end < self.rows.len();
        self.has_older |= start > 0;
        self.rows.truncate(end);
        self.rows.drain(..start);
        self.cursors.truncate(end);
        self.cursors.drain(..start);
        self.revisions.truncate(end);
        self.revisions.drain(..start);
        self.messages = Some(messages.into());
        Ok(())
    }

    pub(super) fn messages(&self) -> Vec<Arc<session_message::Info>> {
        self.messages
            .as_ref()
            .expect("prepared window")
            .iter()
            .map(|decoded| Arc::clone(&decoded.message))
            .collect()
    }

    fn bytes(&self) -> usize {
        512usize.saturating_add(
            self.rows
                .iter()
                .enumerate()
                .map(|(index, row)| {
                    let descriptor = 1024usize
                        .saturating_add(row.id.len().saturating_mul(4))
                        .saturating_add(row.measured.as_ref().map_or(0, |model| {
                            stringify_json(model.value()).len().saturating_mul(4)
                        }));
                    descriptor.saturating_add(
                        self.messages
                            .as_ref()
                            .map_or(0, |messages| messages[index].bytes),
                    )
                })
                .fold(0usize, usize::saturating_add),
        )
    }
}

impl Cache {
    /// The size of a Session's whole stored history and the snapshot it was counted in. Nothing
    /// while an upgrade still prepares that history.
    pub(super) fn size(
        &self,
        client: &Client,
        id: &session::Id,
    ) -> Result<(Snapshot, Option<Size>), Error> {
        let mut counting = self.start_counting(client, id)?;
        let counted = counting.count(id);
        let total = matches!(counted, Ok(true)).then(|| counting.total());
        self.publish(&mut counting, total.is_some());
        counted?;
        Ok((counting.snapshot, total))
    }

    fn start_counting(&self, client: &Client, id: &session::Id) -> Result<Counting, Error> {
        let owner = key(id.as_lossless());
        let mut sizes = self.sizes.lock().unwrap_or_else(|error| error.into_inner());
        // Taken under the lock, so every commit seen before is in it and a later one marks again.
        let snapshot = client.transcript_snapshot()?;
        let marks = sizes.marks;
        let counted = match sizes.of(&owner) {
            Some(at) => sizes.sessions.remove(at),
            None => Counted {
                owner: owner.clone(),
                blocks: BTreeMap::new(),
                changed: BTreeMap::new(),
                at: marks,
                whole: false,
            },
        };
        let counting = Counting {
            snapshot,
            owner,
            blocks: counted.blocks.clone(),
            changed: counted.changed.keys().copied().collect(),
            at: marks,
            whole: counted.whole,
        };
        if sizes.sessions.len() == COUNTED {
            sizes.sessions.remove(0);
        }
        sizes.sessions.push(counted);
        Ok(counting)
    }

    /// Keeps what was counted, unless a later count is already there. A change seen after the count
    /// began stays marked.
    fn publish(&self, counting: &mut Counting, complete: bool) {
        let mut sizes = self.sizes.lock().unwrap_or_else(|error| error.into_inner());
        let Some(at) = sizes.of(&counting.owner) else {
            return;
        };
        if !complete {
            sizes.sessions.remove(at);
            return;
        }
        let counted = &mut sizes.sessions[at];
        if counting.at < counted.at {
            return;
        }
        counted.blocks = std::mem::take(&mut counting.blocks);
        counted.changed.retain(|_, mark| *mark > counting.at);
        counted.at = counting.at;
        counted.whole = true;
    }

    fn recount(&self, tables: &[&str], keys: &[(&str, Vec<u8>)]) {
        let mut sizes = self.sizes.lock().unwrap_or_else(|error| error.into_inner());
        sizes.marks += 1;
        let marks = sizes.marks;
        if tables.contains(&TranscriptRebuildTable::NAME) {
            sizes.sessions.clear();
        }
        if sizes.sessions.is_empty() {
            return;
        }
        for (_, key) in keys
            .iter()
            .filter(|(table, _)| *table == TranscriptRowTable::NAME)
        {
            if let Some(seq) = sequence(key)
                && let Some(counted) = sizes
                    .sessions
                    .iter_mut()
                    .find(|counted| key.starts_with(&counted.owner))
            {
                counted.changed.insert(seq.div_euclid(BLOCK), marks);
            }
        }
    }

    pub(super) fn observe(
        &self,
        position: u64,
        tables: &[&str],
        keys: &[(&str, Vec<u8>)],
        events: &[Event],
    ) {
        self.recount(tables, keys);
        self.evidence.observe(position, tables, keys, events);
        let mut windows = self
            .windows
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        windows.observed = windows.observed.max(position);
        if windows.entries.is_empty() {
            return;
        }
        let before = windows.bytes;
        if tables.contains(&TranscriptRebuildTable::NAME) {
            windows.entries.clear();
            windows.bytes = 0;
        }
        for (table, key) in keys {
            let (owner, retire) = match *table {
                TranscriptRowTable::NAME => (
                    key.split_last_chunk::<{ 2 * (1 + size_of::<i64>()) }>()
                        .expect("transcript key includes kind and sequence")
                        .0,
                    false,
                ),
                TranscriptEpochTable::NAME => (key.as_slice(), true),
                _ => continue,
            };
            let lower = (owner.to_vec(), 0, Place::Newest);
            if retire {
                let obsolete = windows
                    .entries
                    .range(lower..)
                    .take_while(|((session, _, _), _)| session == owner)
                    .map(|(id, _)| id.clone())
                    .collect::<Vec<_>>();
                for id in obsolete {
                    let entry = windows.entries.remove(&id).expect("resident window");
                    windows.bytes -= entry.bytes;
                }
            } else {
                for (_, entry) in windows
                    .entries
                    .range_mut(lower..)
                    .take_while(|((session, _, _), _)| session == owner)
                {
                    entry.stale = true;
                }
            }
        }
        if before != windows.bytes {
            operations::record(
                Metric::TranscriptResidentBytes,
                windows.bytes as u64,
                Outcome::Ok,
            );
        }
    }

    pub(super) fn window(
        &self,
        snapshot: &Snapshot,
        id: &session::Id,
        limit: usize,
        place: Place,
    ) -> Result<WindowRead, Error> {
        let key = (key(id.as_lossless()), limit, place);
        let (previous, fresh) = {
            let mut windows = self
                .windows
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let observed = windows.observed;
            windows.clock += 1;
            let used = windows.clock;
            windows
                .entries
                .get_mut(&key)
                .map_or((None, false), |entry| {
                    entry.used = used;
                    (
                        Some(Arc::clone(&entry.page)),
                        // The durable snapshot sees an entire write batch before all its observers run.
                        !entry.stale && Some(observed) == snapshot.projection_position(),
                    )
                })
        };
        operations::record(Metric::TranscriptCacheHit, u64::from(fresh), Outcome::Ok);
        if fresh {
            return Ok(WindowRead {
                page: previous.expect("resident window"),
                key,
                previous: None,
                fresh,
            });
        }
        Ok(WindowRead {
            page: Arc::new(Window::load(snapshot, id, limit, place)?),
            key,
            previous,
            fresh,
        })
    }

    pub(super) fn finish(
        &self,
        snapshot: &Snapshot,
        read: WindowRead,
        bodies: bool,
    ) -> Result<Arc<Window>, Error> {
        let WindowRead {
            mut page,
            key,
            previous,
            fresh,
        } = read;
        if bodies && page.messages.is_none() {
            Arc::make_mut(&mut page).prepare(snapshot, previous.as_deref(), key.2)?;
        } else if fresh {
            return Ok(page);
        }
        let mut windows = self
            .windows
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if Some(windows.observed) != snapshot.projection_position()
            || windows.entries.get(&key).is_some_and(|entry| {
                !entry.stale && entry.page.messages.is_some() && page.messages.is_none()
            })
        {
            return Ok(page);
        }
        let bytes = page.bytes();
        if bytes > MAX_ENTRY_BYTES || bytes > CACHE_BYTES {
            return Ok(page);
        }
        if let Some(entry) = windows.entries.remove(&key) {
            windows.bytes -= entry.bytes;
        }
        while windows.bytes > CACHE_BYTES - bytes || windows.entries.len() == CACHE_WINDOWS {
            let id = windows
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.used)
                .expect("nonempty window cache")
                .0
                .clone();
            let entry = windows.entries.remove(&id).expect("resident window");
            windows.bytes -= entry.bytes;
        }
        let Ok(lease) =
            BudgetRegistry::global().try_reserve(OWNER, bytes as u64, bytes as u64, false)
        else {
            return Ok(page);
        };
        windows.clock += 1;
        let used = windows.clock;
        windows.bytes += bytes;
        windows.entries.insert(
            key,
            CachedWindow {
                _lease: lease,
                page: Arc::clone(&page),
                stale: false,
                used,
                bytes,
            },
        );
        operations::record(
            Metric::TranscriptResidentBytes,
            windows.bytes as u64,
            Outcome::Ok,
        );
        Ok(page)
    }

    pub(super) fn trim_to(&self, max_bytes: usize) -> usize {
        self.evidence.trim();
        let mut windows = self
            .windows
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let cap = max_bytes.min(CACHE_BYTES);
        let mut evicted = 0;
        while windows.bytes > cap && !windows.entries.is_empty() {
            let id = windows
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.used)
                .expect("nonempty window cache")
                .0
                .clone();
            let entry = windows.entries.remove(&id).expect("resident window");
            windows.bytes -= entry.bytes;
            evicted += 1;
        }
        operations::record(
            Metric::TranscriptResidentBytes,
            windows.bytes as u64,
            Outcome::Ok,
        );
        BudgetRegistry::global().record_eviction(OWNER, evicted as u64);
        evicted
    }
}

const SEARCH_PAGE: usize = 256;
const SEARCH_ROWS: usize = 2048;
const SEARCH_BYTES: i64 = 8 * 1024 * 1024;

pub(super) enum Search {
    Match(i64, Arc<session_message::Info>, (u64, u64)),
    Unfinished(i64),
    Exhausted,
}

/// Reads at most one bounded slice of history and says where to go on when it held no match.
pub(super) fn search(
    snapshot: &Snapshot,
    id: &session::Id,
    needle: &super::readable::Needle,
    place: Place,
) -> Result<Search, Error> {
    search_checked(snapshot, id, needle, place, || Ok(()))
}

pub(super) fn search_checked(
    snapshot: &Snapshot,
    id: &session::Id,
    needle: &super::readable::Needle,
    place: Place,
    check: impl Fn() -> Result<(), Error>,
) -> Result<Search, Error> {
    let history = History::read(snapshot, id)?;
    let (mut lower, mut upper, order) = match place {
        Place::Newest => (Bound::Unbounded, Bound::Unbounded, IndexOrder::Descending),
        Place::Before(seq) => (
            Bound::Unbounded,
            Bound::Excluded(seq),
            IndexOrder::Descending,
        ),
        Place::Around(seq) => (
            Bound::Unbounded,
            Bound::Included(seq),
            IndexOrder::Descending,
        ),
        Place::Oldest => (Bound::Unbounded, Bound::Unbounded, IndexOrder::Ascending),
        Place::After(seq) => (
            Bound::Excluded(seq),
            Bound::Unbounded,
            IndexOrder::Ascending,
        ),
    };
    let (mut read, mut bytes) = (0, 0);
    let mut last = None;
    loop {
        check()?;
        let (rows, more) = history.page(
            snapshot,
            lower,
            upper,
            order,
            Room {
                rows: SEARCH_PAGE.min(SEARCH_ROWS - read),
                bytes: SEARCH_BYTES - bytes,
                least: usize::from(read == 0),
            },
        )?;
        for row in &rows {
            check()?;
            if row.kind == MESSAGE {
                let message = read_one(snapshot, row, history.covered)?.message;
                if let Some(span) = needle.find(&message, 0) {
                    return Ok(Search::Match(row.seq, message, span));
                }
            }
            read += 1;
            bytes = bytes.saturating_add(row.bytes);
            last = Some(row.seq);
        }
        let Some(seq) = last.filter(|_| more) else {
            return Ok(Search::Exhausted);
        };
        if rows.is_empty() || read >= SEARCH_ROWS || bytes >= SEARCH_BYTES {
            return Ok(Search::Unfinished(seq));
        }
        match order {
            IndexOrder::Ascending => lower = Bound::Excluded(seq),
            IndexOrder::Descending => upper = Bound::Excluded(seq),
        }
    }
}

/// Changes whenever the message does.
pub(super) fn row_revision(
    snapshot: &Snapshot,
    owner: &LosslessString,
    message: &ycoding_store::session::Message,
) -> Result<String, Error> {
    let prepared = snapshot
        .get::<TranscriptRowTable>(&transcript_row_key(owner, MESSAGE, message.seq))?
        .filter(|row| row.id == message.id)
        .and_then(|row| row.revision.as_str().map(str::to_owned));
    Ok(prepared.unwrap_or_else(|| format!("{}.{}", message.seq, message.time_updated)))
}

/// Holds the only place for decoding large messages, so reads at the same time add up to one of them.
pub(super) fn decoding_turn(bytes: i64) -> Option<std::sync::MutexGuard<'static, ()>> {
    static TURN: Mutex<()> = Mutex::new(());
    (bytes > LIGHT_BYTES).then(|| TURN.lock().unwrap_or_else(|error| error.into_inner()))
}

fn read_one(
    snapshot: &Snapshot,
    row: &TranscriptRow,
    covered: Option<i64>,
) -> Result<Decoded, Error> {
    let _turn = decoding_turn(row.bytes);
    decode(snapshot, row, covered)
}

/// What the lists of a decoded message take beyond the stored value they were read from.
fn lists(message: &session_message::Info) -> usize {
    use session_message::{AssistantContent, Info, ToolState};
    use ycoding_schema::{llm::ToolContent, prompt};
    match message {
        Info::User(message) => {
            message
                .files
                .as_ref()
                .map_or(0, |files| files.len() * size_of::<prompt::FileAttachment>())
                + message.agents.as_ref().map_or(0, |agents| {
                    agents.len() * size_of::<prompt::AgentAttachment>()
                })
        }
        Info::Assistant(message) => {
            message.content.len() * size_of::<AssistantContent>()
                + message
                    .content
                    .iter()
                    .map(|part| match part {
                        AssistantContent::Tool(tool) => match &tool.state {
                            ToolState::Streaming(_) => 0,
                            ToolState::Running(state) => state.content.len(),
                            ToolState::Completed(state) => state.content.len(),
                            ToolState::Error(state) => state.content.len(),
                        },
                        _ => 0,
                    })
                    .sum::<usize>()
                    * size_of::<ToolContent>()
        }
        _ => 0,
    }
}

fn decode(
    snapshot: &Snapshot,
    row: &TranscriptRow,
    covered: Option<i64>,
) -> Result<Decoded, Error> {
    let result: Result<Decoded, Error> = (|| {
        const UNAVAILABLE: Error = Error::Incompatible("prepared transcript body unavailable");
        let (message, stored) =
            if row.kind == MESSAGE && covered.is_some_and(|covered| row.seq <= covered) {
                let row = snapshot
                    .get::<MessageTable>(&key(&row.id))?
                    .ok_or(UNAVAILABLE)?;
                let stored = row.data.heap_bytes();
                (row.into_info()?, stored)
            } else {
                let body = snapshot
                    .get::<TranscriptBodyTable>(&TranscriptRowTable::primary_key(row))?
                    .and_then(|row| row.data)
                    .ok_or(UNAVAILABLE)?;
                (
                    session_message::Info::decode(&body).map_err(record_error)?,
                    body.heap_bytes(),
                )
            };
        if message.id().as_lossless() != &row.id {
            return Err(Error::Incompatible(
                "prepared transcript body identity mismatch",
            ));
        }
        Ok(Decoded {
            bytes: size_of::<session_message::Info>() + stored + lists(&message),
            message: Arc::new(message),
        })
    })();
    operations::record(
        Metric::TranscriptRowsDecoded,
        1,
        if result.is_ok() {
            Outcome::Ok
        } else {
            Outcome::Failed
        },
    );
    match result {
        Err(error) if !error.stops_start() => {
            let item = format!(
                "{}/{}",
                crate::skip::item(&key(&row.session_id)),
                crate::skip::item(&key(&row.id))
            );
            crate::skip::report(STAGE, &item, crate::skip::UNREADABLE);
            placeholder(snapshot, &row.session_id, &row.id).map(|message| Decoded {
                bytes: size_of::<session_message::Info>() + row.id.len(),
                message: Arc::new(message),
            })
        }
        result => result,
    }
}

fn placeholder(
    snapshot: &Snapshot,
    session: &LosslessString,
    id: &LosslessString,
) -> Result<session_message::Info, Error> {
    let session = snapshot
        .get::<SessionTable>(&key(session))
        .or_else(|error| {
            if error.stops_start() {
                Err(error)
            } else {
                Ok(None)
            }
        })?;
    unreadable(session, id)
}

fn unreadable(
    session: Option<Session>,
    id: &LosslessString,
) -> Result<session_message::Info, Error> {
    let created = session.as_ref().map_or(0, |row| row.time_created) as f64;
    let name = String::from_utf16_lossy(&id.code_units().collect::<Vec<_>>());
    let unknown = || JsonValue::String("unknown".into());
    let model = session.and_then(|row| row.model).map_or_else(
        || {
            ObjectEncoder::new()
                .field("id", &LosslessString::from("unknown"))
                .field("providerID", &LosslessString::from("unknown"))
                .finish()
        },
        |model| model.value().clone(),
    );
    let time = ObjectEncoder::new()
        .field("created", &created)
        .field("completed", &created)
        .finish();
    let error = ObjectEncoder::new()
        .field("type", &LosslessString::from("unreadable"))
        .field(
            "message",
            &LosslessString::from(format!("Message {name} can't be read. It is still stored.")),
        )
        .finish();
    let mut message = JsonObject::new();
    message.insert("id".into(), JsonValue::String(id.clone()));
    message.insert("type".into(), JsonValue::String("assistant".into()));
    message.insert("agent".into(), unknown());
    message.insert("model".into(), model);
    message.insert("content".into(), JsonValue::Array(Vec::new()));
    message.insert("time".into(), time);
    message.insert("error".into(), error);
    session_message::Info::decode(&JsonValue::Object(message)).map_err(record_error)
}

/// What one read may take. The stored size is charged before a message is decoded.
#[derive(Clone, Copy)]
pub(super) struct Room {
    rows: usize,
    bytes: i64,
    least: usize,
}

pub(super) struct History {
    owner: LosslessString,
    covered: Option<i64>,
    epoch: Option<i64>,
}

impl History {
    pub(super) fn read(snapshot: &Snapshot, id: &session::Id) -> Result<Self, Error> {
        if snapshot.get::<TranscriptRebuildTable>(&[])?.is_some() {
            return Err(Error::Domain {
                kind: "transcript_preparing",
                message: "The active transcript is being prepared after a store upgrade",
            });
        }
        let owner = id.as_lossless();
        let primary = key(owner);
        Ok(Self {
            owner: owner.clone(),
            covered: match snapshot.get::<TranscriptCheckpointTable>(&primary)? {
                Some(row) => Some(row.seq),
                None => snapshot
                    .get::<KvTable>(&key(&waiting_key(RESTORING, owner)))?
                    .map(|row| Restoring::read(row.value.value()))
                    .transpose()?
                    .map(|restoring| restoring.seq),
            },
            epoch: snapshot
                .get::<TranscriptEpochTable>(&primary)?
                .map(|row| row.start),
        })
    }

    /// Reads the rows that fit `room` and whether more follow in this direction.
    fn page(
        &self,
        snapshot: &Snapshot,
        lower: Bound<i64>,
        upper: Bound<i64>,
        order: IndexOrder,
        room: Room,
    ) -> Result<(Vec<TranscriptRow>, bool), Error> {
        let mut rows = self.rows(snapshot, lower, upper, order, room.rows + 1, room.bytes)?;
        let mut bytes = 0i64;
        let fits = rows
            .iter()
            .take(room.rows)
            .enumerate()
            .take_while(|(index, row)| {
                bytes = bytes.saturating_add(row.bytes);
                *index < room.least || bytes <= room.bytes
            })
            .count();
        let more = rows.len() > fits;
        rows.truncate(fits);
        Ok((rows, more))
    }

    pub(super) fn rows(
        &self,
        snapshot: &Snapshot,
        lower: Bound<i64>,
        upper: Bound<i64>,
        order: IndexOrder,
        limit: usize,
        bytes: i64,
    ) -> Result<Vec<TranscriptRow>, Error> {
        let messages = self.messages(snapshot, lower, upper, order, limit, bytes)?;
        let notices = match self.epoch {
            Some(epoch) => self.scan(
                snapshot,
                NOTICE,
                max_lower(lower, Bound::Excluded(epoch)),
                upper,
                order,
                limit,
            )?,
            None => Vec::new(),
        };
        let mut rows = Vec::with_capacity(limit);
        let mut messages = messages.into_iter().peekable();
        let mut notices = notices.into_iter().peekable();
        while rows.len() < limit {
            let next = match (messages.peek(), notices.peek()) {
                (Some(message), Some(notice)) if message.seq == notice.seq => {
                    notices.next();
                    messages.next()
                }
                (Some(message), Some(notice))
                    if match order {
                        IndexOrder::Ascending => message.seq < notice.seq,
                        IndexOrder::Descending => message.seq > notice.seq,
                    } =>
                {
                    messages.next()
                }
                (_, Some(_)) => notices.next(),
                _ => messages.next(),
            };
            let Some(next) = next else {
                break;
            };
            rows.push(next);
        }
        Ok(rows)
    }

    fn messages(
        &self,
        snapshot: &Snapshot,
        lower: Bound<i64>,
        upper: Bound<i64>,
        order: IndexOrder,
        limit: usize,
        bytes: i64,
    ) -> Result<Vec<TranscriptRow>, Error> {
        let Some(covered) = self.covered else {
            return self.scan(snapshot, MESSAGE, lower, upper, order, limit);
        };
        let prepared = max_lower(lower, Bound::Excluded(covered));
        if order == IndexOrder::Ascending {
            let mut rows = self.originals(snapshot, lower, upper, covered, order, limit, bytes)?;
            let rest = limit - rows.len();
            if rest > 0 {
                rows.extend(self.scan(snapshot, MESSAGE, prepared, upper, order, rest)?);
            }
            return Ok(rows);
        }
        let mut rows = self.scan(snapshot, MESSAGE, prepared, upper, order, limit)?;
        let rest = limit - rows.len();
        if rest > 0 {
            let used = rows
                .iter()
                .fold(0i64, |sum, row| sum.saturating_add(row.bytes));
            rows.extend(self.originals(
                snapshot,
                lower,
                upper,
                covered,
                order,
                rest,
                bytes.saturating_sub(used),
            )?);
        }
        Ok(rows)
    }

    #[allow(clippy::too_many_arguments)]
    fn originals(
        &self,
        snapshot: &Snapshot,
        lower: Bound<i64>,
        upper: Bound<i64>,
        covered: i64,
        order: IndexOrder,
        limit: usize,
        bytes: i64,
    ) -> Result<Vec<TranscriptRow>, Error> {
        let Some((lower, upper)) = inclusive(lower, upper) else {
            return Ok(Vec::new());
        };
        let upper = upper.min(covered);
        if lower > upper {
            return Ok(Vec::new());
        }
        let bound = |seq| tuple_key(&[KeyPart::String(&self.owner), KeyPart::I64(seq)]);
        let (lower, upper) = (bound(lower), bound(upper));
        let mut rows = Vec::new();
        let mut after = None;
        let mut used = 0i64;
        while rows.len() < limit && (rows.len() < 2 || used <= bytes) {
            let Some((cursor, row)) = snapshot
                .index_range_each::<MessageTable>(
                    "session_message_session_seq_idx",
                    IndexQuery {
                        lower: Bound::Included(&lower),
                        upper: Bound::Included(&upper),
                        prefix: None,
                        order,
                        after: after.as_ref(),
                        limit: 1,
                    },
                )?
                .pop()
            else {
                break;
            };
            match row {
                Ok(row) => {
                    let row = stored::describe(&row)?;
                    used = used.saturating_add(row.bytes);
                    rows.push(row);
                }
                Err(_) => {
                    crate::skip::report(
                        STAGE,
                        &crate::skip::item(&cursor.primary_key),
                        crate::skip::UNREADABLE,
                    );
                    if let (Some(seq), Some(id)) = (
                        sequence(&cursor.logical_key),
                        super::index::decode_string_key(&cursor.primary_key),
                    ) {
                        rows.push(self.unreadable_row(seq, id));
                    }
                }
            }
            after = Some(cursor);
        }
        Ok(rows)
    }

    fn unreadable_row(&self, seq: i64, id: LosslessString) -> TranscriptRow {
        TranscriptRow {
            session_id: self.owner.clone(),
            kind: MESSAGE,
            seq,
            id,
            revision: "unreadable".into(),
            bytes: 0,
            legacy_floor: 0,
            completed: 1,
            measured: None,
        }
    }

    fn scan(
        &self,
        snapshot: &Snapshot,
        kind: i64,
        lower: Bound<i64>,
        upper: Bound<i64>,
        order: IndexOrder,
        limit: usize,
    ) -> Result<Vec<TranscriptRow>, Error> {
        let Some((lower, upper)) = inclusive(lower, upper) else {
            return Ok(Vec::new());
        };
        let lower = transcript_row_key(&self.owner, kind, lower);
        let upper = transcript_row_key(&self.owner, kind, upper);
        match snapshot.scan_ordered::<TranscriptRowTable>(
            Bound::Included(&lower),
            Bound::Included(&upper),
            order,
            limit,
        ) {
            Err(error) if !error.stops_start() => {
                self.scan_damaged(snapshot, kind, &lower, &upper, order, limit)
            }
            rows => rows,
        }
    }

    fn scan_damaged(
        &self,
        snapshot: &Snapshot,
        kind: i64,
        lower: &[u8],
        upper: &[u8],
        order: IndexOrder,
        limit: usize,
    ) -> Result<Vec<TranscriptRow>, Error> {
        let mut rows = Vec::new();
        let mut edge: Option<Vec<u8>> = None;
        let mut examined = 0;
        while rows.len() < limit && (kind == MESSAGE || examined < limit + DAMAGED_NOTICES) {
            let (lower, upper) = match (order, edge.as_deref()) {
                (_, None) => (Bound::Included(lower), Bound::Included(upper)),
                (IndexOrder::Ascending, Some(edge)) => {
                    (Bound::Excluded(edge), Bound::Included(upper))
                }
                (IndexOrder::Descending, Some(edge)) => {
                    (Bound::Included(lower), Bound::Excluded(edge))
                }
            };
            let page = snapshot.scan_each_ordered::<TranscriptRowTable>(
                lower,
                upper,
                order,
                limit - rows.len(),
            )?;
            let Some((last, _)) = page.last() else { break };
            edge = Some(last.clone());
            examined += page.len();
            for (key, row) in page {
                let row = match row {
                    Ok(row) => Some(row),
                    Err(_) => {
                        crate::skip::report(
                            STAGE,
                            &crate::skip::item(&key),
                            crate::skip::UNREADABLE,
                        );
                        self.stand_in(snapshot, kind, &key)?
                    }
                };
                rows.extend(row);
            }
        }
        Ok(rows)
    }

    fn stand_in(
        &self,
        snapshot: &Snapshot,
        kind: i64,
        row_key: &[u8],
    ) -> Result<Option<TranscriptRow>, Error> {
        let Some(seq) = sequence(row_key) else {
            return Ok(None);
        };
        if kind != MESSAGE {
            return Ok(None);
        }
        let exact = tuple_key(&[KeyPart::String(&self.owner), KeyPart::I64(seq)]);
        let cursor = snapshot
            .index_cursors::<MessageTable>(
                "session_message_session_seq_idx",
                IndexQuery {
                    lower: Bound::Included(&exact),
                    upper: Bound::Included(&exact),
                    prefix: None,
                    order: IndexOrder::Ascending,
                    after: None,
                    limit: 1,
                },
            )?
            .pop();
        Ok(cursor
            .and_then(|cursor| super::index::decode_string_key(&cursor.primary_key))
            .map(|id| self.unreadable_row(seq, id)))
    }
}

fn max_lower(left: Bound<i64>, right: Bound<i64>) -> Bound<i64> {
    let order = |bound| match bound {
        Bound::Unbounded => (i64::MIN, false),
        Bound::Included(seq) => (seq, false),
        Bound::Excluded(seq) => (seq, true),
    };
    if order(left) >= order(right) {
        left
    } else {
        right
    }
}

fn inclusive(lower: Bound<i64>, upper: Bound<i64>) -> Option<(i64, i64)> {
    let lower = match lower {
        Bound::Excluded(seq) => seq.checked_add(1)?,
        Bound::Included(seq) => seq,
        Bound::Unbounded => i64::MIN,
    };
    let upper = match upper {
        Bound::Excluded(seq) => seq.checked_sub(1)?,
        Bound::Included(seq) => seq,
        Bound::Unbounded => i64::MAX,
    };
    (lower <= upper).then_some((lower, upper))
}

pub(super) fn sequence(key: &[u8]) -> Option<i64> {
    key.last_chunk::<8>()
        .map(|bytes| i64::from_be_bytes(*bytes) ^ i64::MIN)
}

pub(super) fn visit(
    snapshot: &Snapshot,
    id: &session::Id,
    mut visit: impl FnMut(&session_message::Info) -> Result<(), Error>,
) -> Result<(), Error> {
    let history = History::read(snapshot, id)?;
    let mut lower = Bound::Unbounded;
    loop {
        let rows = history.rows(
            snapshot,
            lower,
            Bound::Unbounded,
            IndexOrder::Ascending,
            128,
            i64::MAX,
        )?;
        for row in &rows {
            visit(&read_one(snapshot, row, history.covered)?.message)?;
        }
        if rows.len() < 128 {
            return Ok(());
        }
        lower = Bound::Excluded(rows.last().expect("full page").seq);
    }
}

/// A history whose messages up to `seq` have no prepared rows yet. Version 0.4.6 shows only the
/// prepared rows, so its summary stays in front of them until all are there.
struct Restoring {
    session: LosslessString,
    seq: i64,
    summary: LosslessString,
}

impl Restoring {
    fn read(value: &JsonValue) -> Result<Self, Error> {
        let path = JsonPath::default();
        let marker = ObjectDecoder::new(value, &path).map_err(record_error)?;
        Ok(Self {
            session: marker.field("sessionID").map_err(record_error)?,
            seq: marker.field::<f64>("seq").map_err(record_error)? as i64,
            summary: marker.field("summary").map_err(record_error)?,
        })
    }

    fn save(&self, tx: &mut Write<'_>) -> Result<(), Error> {
        let value = ObjectEncoder::new()
            .field("sessionID", &self.session)
            .field("seq", &(self.seq as f64))
            .field("summary", &self.summary)
            .finish();
        set_kv(
            tx,
            &waiting_key(RESTORING, &self.session),
            &ycoding_store::session::Document::new(value)?,
            chrono::Utc::now().timestamp_millis(),
        )
    }

    fn take_summary(&self, tx: &mut Write<'_>) -> Result<Option<Display>, Error> {
        take_display(tx, &self.session, MESSAGE, self.seq, &self.summary)
    }

    fn show_summary(&self, tx: &mut Write<'_>, summary: Option<Display>) -> Result<(), Error> {
        let Some((mut row, mut body)) = summary else {
            return Ok(());
        };
        (row.kind, row.seq) = (MESSAGE, self.seq);
        (body.kind, body.seq) = (MESSAGE, self.seq);
        stored::put(tx, &row, &body)
    }
}

type Display = (TranscriptRow, TranscriptBody);

fn take_display(
    tx: &mut Write<'_>,
    owner: &LosslessString,
    kind: i64,
    seq: i64,
    id: &LosslessString,
) -> Result<Option<Display>, Error> {
    let place = transcript_row_key(owner, kind, seq);
    let row = tx
        .get_each::<TranscriptRowTable>(&place)?
        .and_then(Result::ok)
        .filter(|row| row.id == *id);
    let body = tx
        .get_each::<TranscriptBodyTable>(&place)?
        .and_then(Result::ok);
    if row.is_some() {
        stored::delete_display(tx, owner, kind, seq)?;
    }
    Ok(row.zip(body))
}

/// Version 0.4.6 refuses to open a history whose summary marker differs from the job and context it
/// names, and it makes a missing marker again and removes the originals while an ended job names the
/// summary. So the marker goes in the same step that changes those jobs.
fn release(tx: &mut Write<'_>, owner: &LosslessString, now: i64) -> Result<(), Error> {
    let primary = key(owner);
    let Some(marker) = tx.get::<TranscriptCheckpointTable>(&primary)? else {
        return Ok(());
    };
    super::compaction_job::protect_active(tx, owner, now)?;
    if let Some(earlier) = tx.get::<KvTable>(&key(&waiting_key(RESTORING, owner)))?
        && let Ok(earlier) = Restoring::read(earlier.value.value())
    {
        earlier.take_summary(tx)?;
    }
    if let Some(retirement) = tx.get::<TranscriptRetirementTable>(&primary)? {
        TranscriptRetirementTable::put(
            tx,
            &TranscriptRetirement {
                through: retirement.through.min(marker.seq - 1),
                ..retirement
            },
        )?;
    }
    let summary = take_display(tx, owner, CHECKPOINT, marker.seq, &marker.id)?;
    let restoring = Restoring {
        session: marker.session_id,
        seq: marker.seq,
        summary: marker.id,
    };
    restoring.show_summary(tx, summary)?;
    restoring.save(tx)?;
    tx.delete::<TranscriptCheckpointTable>(&primary).map(drop)
}

async fn release_together(
    client: &Client,
    owners: Vec<LosslessString>,
    now: i64,
) -> Result<(), Error> {
    if owners.is_empty() {
        return Ok(());
    }
    client
        .submit(move |tx| owners.iter().try_for_each(|owner| release(tx, owner, now)))?
        .await
}

/// Runs before anything else changes a history that version 0.4.6 compacted.
pub(super) async fn release_all(client: &Client, now: i64) -> Result<(), Error> {
    if !client
        .catalog()
        .tables()
        .iter()
        .any(|table| table.name == TranscriptCheckpointTable::NAME)
    {
        return Ok(());
    }
    let mut after: Option<Vec<u8>> = None;
    loop {
        let (reader, from) = (client.clone(), after.take());
        let page = crate::exec::spawn_blocking(move || {
            crate::skip::page::<TranscriptCheckpointTable>(
                &reader.snapshot()?,
                from.as_deref(),
                RELEASED_TOGETHER,
                STAGE,
            )
        })
        .await
        .map_err(|_| Error::Closed)??;
        let owners = page
            .records
            .into_iter()
            .map(|marker| marker.session_id)
            .collect::<Vec<_>>();
        match release_together(client, owners.clone(), now).await {
            Err(error) if error.stops_start() => return Err(error),
            Err(_) => {
                for owner in owners {
                    let name = owner.to_utf8().unwrap_or_default();
                    crate::skip::usable(
                        release_together(client, vec![owner], now).await,
                        STAGE,
                        &name,
                        crate::skip::UNSAVED,
                    )?;
                }
            }
            Ok(()) => {}
        }
        if page.next.is_none() {
            return Ok(());
        }
        after = page.next;
    }
}

fn restore(tx: &mut Write<'_>, mut restoring: Restoring) -> Result<(), Error> {
    let owner = restoring.session.clone();
    let primary = key(&owner);
    tx.delete::<TranscriptRetirementTable>(&primary)?;
    let summary = restoring.take_summary(tx)?;
    let upper = tuple_key(&[KeyPart::String(&owner), KeyPart::I64(restoring.seq)]);
    let mut after = None;
    let mut rows = 0;
    let mut bytes = 0;
    while rows < RESTORE_MESSAGES && bytes < RESTORE_BYTES {
        let Some((cursor, row)) = tx
            .index_range_each::<MessageTable>(
                "session_message_session_seq_idx",
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Included(&upper),
                    prefix: Some(&primary),
                    order: IndexOrder::Descending,
                    after: after.as_ref(),
                    limit: 1,
                },
            )?
            .pop()
        else {
            remove_kv(tx, &waiting_key(RESTORING, &owner))?;
            if tx.get_each::<SessionTable>(&primary)?.is_some() {
                let id = session::Id::new(owner).map_err(record_error)?;
                prepare_notices(tx, &id)?;
            }
            return Ok(());
        };
        let seq = sequence(&cursor.logical_key)
            .ok_or(Error::Incompatible("invalid message sequence index"))?;
        match row {
            Ok(row) => bytes += stored::prepare_existing_message(tx, &row)?,
            Err(_) => {
                crate::skip::report(
                    STAGE,
                    &crate::skip::item(&cursor.primary_key),
                    crate::skip::UNREADABLE,
                );
                if let Some(id) = super::index::decode_string_key(&cursor.primary_key) {
                    let session = tx.get_each::<SessionTable>(&primary)?.and_then(Result::ok);
                    stored::put_display(tx, &owner, MESSAGE, seq, &unreadable(session, &id)?)?;
                }
            }
        }
        rows += 1;
        restoring.seq = seq - 1;
        after = Some(cursor);
    }
    restoring.show_summary(tx, summary)?;
    restoring.save(tx)
}

pub(super) fn prepare_notices(tx: &mut Write<'_>, id: &session::Id) -> Result<bool, Error> {
    let Some(start) = instruction_state::first_displayed(tx, id)? else {
        return Ok(false);
    };
    epoch(tx, id.as_lossless(), start)?;
    put_notices(tx, id, start)?;
    Ok(true)
}

fn waiting_key(kind: &str, session: &LosslessString) -> LosslessString {
    LosslessString::from_utf16(kind.encode_utf16().chain(session.code_units()).collect())
}

fn put_notices(tx: &mut Write<'_>, id: &session::Id, after: i64) -> Result<(), Error> {
    let (events, next) = instruction_state::updates_after(tx, id, after, NOTICE_EVENTS)?;
    for event in events {
        match instruction_state::notice(&event) {
            Ok(Some(entry)) => {
                stored::put_display(tx, id.as_lossless(), NOTICE, entry.seq, &entry.message)?;
            }
            Ok(None) => {}
            Err(_) => crate::skip::report(
                STAGE,
                &event.id.to_utf8().unwrap_or_default(),
                crate::skip::UNREADABLE,
            ),
        }
    }
    match next {
        Some(seq) => later_notices(tx, id, seq),
        None => remove_kv(tx, &waiting_key(NOTICES, id.as_lossless())).map(drop),
    }
}

pub(super) fn later_notices(tx: &mut Write<'_>, id: &session::Id, after: i64) -> Result<(), Error> {
    let value = ObjectEncoder::new()
        .field("sessionID", id)
        .field("after", &(after as f64))
        .finish();
    set_kv(
        tx,
        &waiting_key(NOTICES, id.as_lossless()),
        &ycoding_store::session::Document::new(value)?,
        chrono::Utc::now().timestamp_millis(),
    )
}

pub(super) fn has_waiting_work(keys: &[(&str, Vec<u8>)]) -> bool {
    let waiting = [
        NOTICES,
        RESTORING,
        super::fork::MARKER,
        super::revert::FINISHING,
        ycoding_store::session::PURGE,
        ycoding_store::session::RELEASED,
        ycoding_store::resources::COVERED,
    ]
    .map(|name| {
        let mut prefix = tuple_key(&[KeyPart::String(&name.into())]);
        prefix.truncate(prefix.len() - 2);
        prefix
    });
    keys.iter().any(|(table, primary)| {
        *table == KvTable::NAME && waiting.iter().any(|prefix| primary.starts_with(prefix))
    })
}

fn resume_notices(tx: &mut Write<'_>) -> Result<bool, Error> {
    let Some(row) = first_kv(tx, &NOTICES.into())? else {
        return Ok(false);
    };
    let path = JsonPath::default();
    let marker = ObjectDecoder::new(row.value.value(), &path).map_err(record_error)?;
    let id: session::Id = marker.field("sessionID").map_err(record_error)?;
    let after = marker.field::<f64>("after").map_err(record_error)? as i64;
    let start = match tx.get::<SessionTable>(&key(id.as_lossless()))? {
        Some(_) => instruction_state::first_displayed(tx, &id)?,
        None => None,
    };
    match start {
        Some(start) => {
            epoch(tx, id.as_lossless(), start)?;
            put_notices(tx, &id, after.max(start))?;
        }
        None => drop(remove_kv(tx, &row.key)?),
    }
    Ok(true)
}

pub(super) fn notice(tx: &mut Write<'_>, event: &Event) -> Result<(), Error> {
    if let Some(entry) = instruction_state::notice(event)? {
        stored::put_display(tx, &event.aggregate_id, NOTICE, entry.seq, &entry.message)?;
    }
    Ok(())
}

pub(super) fn epoch(tx: &mut Write<'_>, session: &LosslessString, seq: i64) -> Result<(), Error> {
    TranscriptEpochTable::put(
        tx,
        &TranscriptEpoch {
            session_id: session.clone(),
            start: seq,
        },
    )
}

const STAGE: &str = "transcript";

async fn rebuild_around_damage(client: Client) -> Result<bool, Error> {
    let reader = client.clone();
    let damage = crate::exec::spawn_blocking(move || damage(&reader.snapshot()?))
        .await
        .map_err(|_| Error::Closed)??;
    if matches!(damage, Damage::None) {
        return Ok(false);
    }
    client
        .submit_background(move |tx| skip_damage(tx, damage))?
        .await?;
    Ok(true)
}

enum Damage {
    None,
    Messages {
        rows: Vec<(LosslessString, bool)>,
        done: bool,
    },
    Session {
        id: LosslessString,
        unreadable: Vec<(i64, session_message::Info)>,
        next: Option<i64>,
    },
}

const DAMAGE_AFTER: &str = "seq:";
const READING_PAST_DAMAGE: i64 = -1;
const READING: i64 = 0;
const READ: i64 = 1;
const READ_PAST_DAMAGE: i64 = 2;
const DAMAGED: Error = Error::Domain {
    kind: "transcript_damaged",
    message: "Unreadable messages are being placed in the transcript",
};

fn finish_reading(rebuild: &mut ycoding_store::session::TranscriptRebuild) {
    rebuild.messages_done = match rebuild.messages_done {
        READING_PAST_DAMAGE => READ_PAST_DAMAGE,
        _ => READ,
    };
    rebuild.message_after = None;
}

fn damage(snapshot: &Snapshot) -> Result<Damage, Error> {
    let Some(rebuild) = snapshot.get::<TranscriptRebuildTable>(&[])? else {
        return Ok(Damage::None);
    };
    if rebuild.messages_done <= READING {
        let mut after = rebuild.message_after.as_ref().map(key);
        let mut rows = Vec::new();
        while rows.len() < RESTORE_MESSAGES {
            let Some((primary, row)) = snapshot
                .scan_each::<MessageTable>(
                    after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                    Bound::Unbounded,
                    1,
                )?
                .pop()
            else {
                break;
            };
            if row.is_err() {
                crate::skip::report(STAGE, &crate::skip::item(&primary), crate::skip::UNREADABLE);
            }
            let Some(id) = super::index::decode_string_key(&primary) else {
                break;
            };
            rows.push((id, row.is_ok()));
            after = Some(primary);
        }
        if rows.is_empty() {
            return Ok(Damage::None);
        }
        let done = rows.len() < RESTORE_MESSAGES;
        return Ok(Damage::Messages { rows, done });
    }
    let examined = rebuild
        .message_after
        .as_ref()
        .and_then(LosslessString::as_str)
        .and_then(|value| value.strip_prefix(DAMAGE_AFTER))
        .and_then(|seq| seq.parse::<i64>().ok());
    let after = rebuild.session_after.as_ref().map(key);
    let Some((primary, _)) = snapshot
        .scan_each::<SessionTable>(
            after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
            Bound::Unbounded,
            1,
        )?
        .pop()
    else {
        return Ok(Damage::None);
    };
    let Some(id) = super::index::decode_string_key(&primary) else {
        return Ok(Damage::None);
    };
    let prefix = key(&id);
    let lower = examined.map(|seq| tuple_key(&[KeyPart::String(&id), KeyPart::I64(seq)]));
    let mut unreadable = Vec::new();
    let mut after = None;
    let mut next = None;
    for _ in 0..RESTORE_MESSAGES {
        let Some((cursor, row)) = snapshot
            .index_range_each::<MessageTable>(
                "session_message_session_seq_idx",
                IndexQuery {
                    lower: lower.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                    upper: Bound::Unbounded,
                    prefix: Some(&prefix),
                    order: IndexOrder::Ascending,
                    after: after.as_ref(),
                    limit: 1,
                },
            )?
            .pop()
        else {
            next = None;
            break;
        };
        next = sequence(&cursor.logical_key);
        if row.is_err()
            && let (Some(seq), Some(message)) =
                (next, super::index::decode_string_key(&cursor.primary_key))
        {
            unreadable.push((seq, placeholder(snapshot, &id, &message)?));
        }
        after = Some(cursor);
    }
    Ok(Damage::Session {
        id,
        unreadable,
        next,
    })
}

fn skip_damage(tx: &mut Write<'_>, damage: Damage) -> Result<(), Error> {
    let Some(mut rebuild) = tx.get::<TranscriptRebuildTable>(&[])? else {
        return Ok(());
    };
    match damage {
        Damage::None => return Ok(()),
        Damage::Messages { rows, done } => {
            let mut bytes = 0;
            let mut rows = rows.into_iter();
            while bytes < RESTORE_BYTES
                && let Some((id, readable)) = rows.next()
            {
                if !readable {
                    rebuild.messages_done = READING_PAST_DAMAGE;
                } else if let Some(row) = tx.get::<MessageTable>(&key(&id))? {
                    bytes += stored::prepare_existing_message(tx, &row)?;
                }
                rebuild.message_after = Some(id);
            }
            if done && rows.len() == 0 {
                finish_reading(&mut rebuild);
            }
        }
        Damage::Session {
            id,
            unreadable,
            next,
        } => {
            for (seq, message) in unreadable {
                stored::put_display(tx, &id, MESSAGE, seq, &message)?;
            }
            rebuild.message_after = next.map(|seq| format!("{DAMAGE_AFTER}{seq}").into());
            if next.is_none() {
                if let Some(Ok(_)) = tx.get_each::<SessionTable>(&key(&id))? {
                    let session = session::Id::new(id.clone()).map_err(record_error)?;
                    prepare_notices(tx, &session)?;
                }
                rebuild.session_after = Some(id);
            }
        }
    }
    TranscriptRebuildTable::put(tx, &rebuild)
}

pub(super) async fn maintain(client: Client) -> Result<bool, Error> {
    if !client
        .catalog()
        .tables()
        .iter()
        .any(|table| table.name == TranscriptRebuildTable::NAME)
    {
        return Ok(false);
    }
    let prepared = client
        .submit_background(|tx| {
            if tx.get::<TranscriptRebuildTable>(&[])?.is_some() {
                rebuild(tx)?;
                return Ok(Resumed::More);
            }
            if let Some(marker) = tx
                .scan::<TranscriptCheckpointTable>(Bound::Unbounded, Bound::Unbounded, 1)?
                .pop()
            {
                release(
                    tx,
                    &marker.session_id,
                    chrono::Utc::now().timestamp_millis(),
                )?;
                return Ok(Resumed::More);
            }
            if let Some(row) = first_kv(tx, &RESTORING.into())? {
                match Restoring::read(row.value.value()) {
                    Ok(restoring) => restore(tx, restoring)?,
                    Err(_) => {
                        let name = row.key.to_utf8().unwrap_or_default();
                        crate::skip::report(STAGE, &name, crate::skip::UNUSABLE);
                        remove_kv(tx, &row.key)?;
                    }
                }
                return Ok(Resumed::More);
            }
            if resume_notices(tx)? || super::revert::resume(tx)? {
                return Ok(Resumed::More);
            }
            match super::fork::resume(tx)? {
                Resumed::Idle if ycoding_store::session::reclaim_next(tx)? => Ok(Resumed::More),
                resumed => Ok(resumed),
            }
        })?
        .await;
    match prepared {
        Ok(Resumed::Idle) => Ok(false),
        Ok(Resumed::More) => Ok(true),
        Ok(Resumed::Settle(child)) => super::fork::settle(&client, &child).await.map(|()| true),
        Err(error) if !error.stops_start() => rebuild_around_damage(client).await,
        Err(error) => Err(error),
    }
}

fn rebuild(tx: &mut Write<'_>) -> Result<(), Error> {
    let Some(mut rebuild) = tx.get::<TranscriptRebuildTable>(&[])? else {
        return Ok(());
    };
    if rebuild.messages_done <= READING {
        let mut rows = 0;
        let mut bytes = 0;
        while rows < RESTORE_MESSAGES && bytes < RESTORE_BYTES {
            let after = rebuild.message_after.as_ref().map(key);
            let Some(row) = tx
                .scan::<MessageTable>(
                    after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                    Bound::Unbounded,
                    1,
                )?
                .pop()
            else {
                finish_reading(&mut rebuild);
                break;
            };
            bytes += stored::prepare_existing_message(tx, &row)?;
            rebuild.message_after = Some(row.id);
            rows += 1;
        }
    } else {
        let after = rebuild.session_after.as_ref().map(key);
        let mut rows = tx.scan::<SessionTable>(
            after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
            Bound::Unbounded,
            1,
        )?;
        let Some(row) = rows.pop() else {
            tx.delete::<TranscriptRebuildTable>(&[])?;
            return Ok(());
        };
        if rebuild.messages_done == READ_PAST_DAMAGE {
            return Err(DAMAGED);
        }
        let id = session::Id::new(row.id.clone()).map_err(record_error)?;
        prepare_notices(tx, &id)?;
        rebuild.message_after = None;
        rebuild.session_after = Some(row.id);
    }
    TranscriptRebuildTable::put(tx, &rebuild)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcript_cache_charges_the_global_owner_and_releases_on_trim() {
        use crate::exec::budgets::{BudgetRegistry, CacheOwner};
        use ycoding_store::{Metadata, Options, Store, native};
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([74; 16], 1),
        )
        .unwrap();
        let snapshot = store.client().transcript_snapshot().unwrap();
        let cache = Cache::default();
        cache.observe(snapshot.projection_position().unwrap(), &[], &[], &[]);
        let bytes = || {
            BudgetRegistry::global()
                .owner_usage(CacheOwner::HistoricalTranscriptWindows)
                .physical_bytes
        };
        let before = bytes();
        let window = Arc::new(Window {
            rows: vec![],
            has_older: false,
            has_newer: false,
            cursors: vec![],
            revisions: vec![],
            messages: None,
            covered: None,
        });
        let expected = window.bytes() as u64;
        cache
            .finish(
                &snapshot,
                WindowRead {
                    page: window,
                    key: (vec![1], 10, Place::Newest),
                    previous: None,
                    fresh: false,
                },
                false,
            )
            .unwrap();
        assert_eq!(bytes(), before + expected);
        assert_eq!(cache.trim_to(0), 1);
        assert_eq!(bytes(), before);
    }

    #[test]
    fn a_reader_that_was_overtaken_never_puts_its_older_count_back() {
        use ycoding_store::{Metadata, Options, Store, native};
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([75; 16], 1),
        )
        .unwrap();
        let id = session::Id::new("ses_one").unwrap();
        let cache = Cache::default();
        let append = |seq: i64| {
            let row = TranscriptRow {
                session_id: id.as_lossless().clone(),
                kind: MESSAGE,
                seq,
                id: format!("msg_{seq}").into(),
                revision: "r".into(),
                bytes: 10,
                legacy_floor: 0,
                completed: 0,
                measured: None,
            };
            let changed = [(
                TranscriptRowTable::NAME,
                TranscriptRowTable::primary_key(&row),
            )];
            store
                .submit(move |tx| TranscriptRowTable::put(tx, &row))
                .unwrap()
                .wait()
                .unwrap();
            cache.recount(&[TranscriptRowTable::NAME], &changed);
        };
        let start = || cache.start_counting(&store.client(), &id).unwrap();
        let finish = |mut counting: Counting| {
            assert!(counting.count(&id).unwrap());
            let messages = counting.total().messages;
            cache.publish(&mut counting, true);
            messages
        };
        let size = || {
            cache
                .size(&store.client(), &id)
                .unwrap()
                .1
                .unwrap()
                .messages
        };
        append(1);
        assert_eq!(size(), 1);

        append(2);
        let slow = start();
        assert_eq!(
            finish(start()),
            2,
            "a change taken by one reader is still a change"
        );
        append(3);
        assert_eq!(finish(start()), 3);
        assert_eq!(finish(slow), 2, "its own snapshot had two");
        assert_eq!(size(), 3);

        let slow = start();
        append(4);
        assert_eq!(finish(slow), 3);
        assert_eq!(size(), 4, "a change after the count began is counted next");

        let slow = start();
        cache.recount(&[TranscriptRebuildTable::NAME], &[]);
        append(5);
        assert_eq!(finish(start()), 5);
        assert_eq!(finish(slow), 4);
        assert_eq!(size(), 5);
    }

    #[test]
    fn transcript_cache_budget_stays_within_hard_32_mib_cap() {
        let cap = std::hint::black_box(CACHE_BYTES);
        assert!(
            cap <= 32 * 1024 * 1024,
            "historical transcript cache byte cap {} exceeds 32 MiB hard budget",
            CACHE_BYTES
        );
        assert!(MAX_ENTRY_BYTES <= cap / 4);
    }

    #[test]
    fn transcript_cache_trim_to_evicts_lru_windows_within_target() {
        let cache = Cache::default();
        let empty = Arc::new(Window {
            rows: Vec::new(),
            has_older: false,
            has_newer: false,
            cursors: Vec::new(),
            revisions: Vec::new(),
            messages: None,
            covered: None,
        });
        {
            let mut windows = cache.windows.lock().unwrap();
            for (idx, bytes) in [(1u64, 4096usize), (2, 4096), (3, 4096)] {
                windows.bytes += bytes;
                windows.entries.insert(
                    (vec![idx as u8], 10, Place::Newest),
                    CachedWindow {
                        _lease: BudgetRegistry::global()
                            .try_reserve(OWNER, bytes as u64, bytes as u64, false)
                            .unwrap(),
                        page: Arc::clone(&empty),
                        stale: false,
                        used: idx,
                        bytes,
                    },
                );
            }
        }
        assert_eq!(cache.trim_to(5000), 2);
        let windows = cache.windows.lock().unwrap();
        assert_eq!(windows.entries.len(), 1);
        assert_eq!(windows.bytes, 4096);
        assert!(
            windows
                .entries
                .contains_key(&(vec![3u8], 10, Place::Newest))
        );
    }
}
