use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt,
    future::Future,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use crate::artifact::{
    ArtifactError, READ_CHUNK_BYTES, ReadRequest, ReadResult, ResolveRequest, ResolvedArtifact,
};

pub const MAX_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_TRIANGLES: usize = 200_000;
pub const SESSION_BUDGET: u64 = 32 * 1024 * 1024;
pub const PROCESS_BUDGET: u64 = 64 * 1024 * 1024;
pub const MAX_ACTIVE: usize = 2;
pub const MAX_QUEUED: usize = 32;
const DECODE_FACTOR: u64 = 5;
const RETAINED_PER_TRIANGLE: u64 = 3 * 12 + 3 * 12 + 12;
const POLL: Duration = Duration::from_millis(5);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Refusal {
    BadId,
    Cancelled,
    TooLarge(u64),
    TooManyTriangles,
    Unreadable,
    MemoryFull,
    Busy,
    RevisionChanged,
    Artifact(String),
}

impl fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadId => formatter.write_str("the mesh reference is not a valid artifact id"),
            Self::Cancelled => formatter.write_str("loading the mesh was cancelled"),
            Self::TooLarge(size) => write!(
                formatter,
                "it is {size} bytes and meshes are limited to {MAX_BYTES} bytes"
            ),
            Self::TooManyTriangles => {
                write!(formatter, "it has more than {MAX_TRIANGLES} triangles")
            }
            Self::Unreadable => formatter.write_str("it is not a readable STL mesh"),
            Self::MemoryFull => formatter
                .write_str("the decoded meshes of this session already fill the memory budget"),
            Self::Busy => formatter.write_str(
                "too many meshes are loading at once; close some views and reopen this one",
            ),
            Self::RevisionChanged => {
                formatter.write_str("the mesh changed while it was being read")
            }
            Self::Artifact(message) => formatter.write_str(message),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    fn check(&self) -> Result<(), Refusal> {
        if self.is_cancelled() {
            Err(Refusal::Cancelled)
        } else {
            Ok(())
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Peak {
    pub reserved: u64,
    pub held: u64,
    pub active: usize,
}

#[derive(Default)]
struct Ledger {
    reserved: Vec<(u64, String, u64)>,
    committed: HashMap<(u64, String, String), u64>,
    next: u64,
    active: usize,
    queued: usize,
    peak: Peak,
}

impl Ledger {
    fn reserved_total(&self) -> u64 {
        self.reserved.iter().map(|(_, _, bytes)| bytes).sum()
    }

    fn held_total(&self) -> u64 {
        self.reserved_total() + self.committed.values().sum::<u64>()
    }

    fn observe(&mut self) {
        self.peak.reserved = self.peak.reserved.max(self.reserved_total());
        self.peak.held = self.peak.held.max(self.held_total());
    }

    fn fits(&self, session: &str, bytes: u64) -> bool {
        let committed: u64 = self.committed.values().sum();
        let session_committed: u64 = self
            .committed
            .iter()
            .filter(|((_, owner, _), _)| owner == session)
            .map(|(_, bytes)| bytes)
            .sum();
        let session_reserved: u64 = self
            .reserved
            .iter()
            .filter(|(_, owner, _)| owner == session)
            .map(|(_, _, bytes)| bytes)
            .sum();
        session_committed + session_reserved + bytes <= SESSION_BUDGET
            && committed + self.reserved_total() + bytes <= PROCESS_BUDGET
    }
}

#[derive(Default)]
pub struct Budget {
    ledger: Mutex<Ledger>,
}

pub struct Slot(Arc<Budget>);

pub struct Reservation {
    budget: Arc<Budget>,
    id: u64,
}

struct Queued(Option<Arc<Budget>>);

impl Drop for Queued {
    fn drop(&mut self) {
        if let Some(budget) = self.0.take() {
            budget.ledger().queued -= 1;
        }
    }
}

impl Budget {
    pub fn new() -> Self {
        Self::default()
    }

    fn ledger(&self) -> MutexGuard<'_, Ledger> {
        self.ledger.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub async fn slot(self: &Arc<Self>, cancel: &Cancel) -> Result<Slot, Refusal> {
        let mut waiting = Queued(None);
        loop {
            {
                let mut ledger = self.ledger();
                cancel.check()?;
                if ledger.active < MAX_ACTIVE {
                    if waiting.0.take().is_some() {
                        ledger.queued -= 1;
                    }
                    ledger.active += 1;
                    ledger.peak.active = ledger.peak.active.max(ledger.active);
                    return Ok(Slot(self.clone()));
                }
                if waiting.0.is_none() {
                    if ledger.queued >= MAX_QUEUED {
                        return Err(Refusal::Busy);
                    }
                    ledger.queued += 1;
                    waiting.0 = Some(self.clone());
                }
            }
            crate::runtime::sleep(POLL).await;
        }
    }

    pub async fn reserve(
        self: &Arc<Self>,
        session: &str,
        bytes: u64,
        cancel: &Cancel,
    ) -> Result<Reservation, Refusal> {
        loop {
            {
                let mut ledger = self.ledger();
                cancel.check()?;
                if ledger.fits(session, bytes) {
                    let id = ledger.next;
                    ledger.next += 1;
                    ledger.reserved.push((id, session.to_owned(), bytes));
                    ledger.observe();
                    return Ok(Reservation {
                        budget: self.clone(),
                        id,
                    });
                }
                if ledger.reserved.is_empty() {
                    return Err(Refusal::MemoryFull);
                }
            }
            crate::runtime::sleep(POLL).await;
        }
    }

    fn settle(
        &self,
        store: u64,
        reservation: &Reservation,
        session: &str,
        artifact: &str,
        bytes: u64,
    ) {
        let mut ledger = self.ledger();
        ledger.reserved.retain(|(id, _, _)| *id != reservation.id);
        ledger
            .committed
            .insert((store, session.to_owned(), artifact.to_owned()), bytes);
        ledger.observe();
    }

    fn release(&self, store: u64, session: &str, artifact: &str) {
        self.ledger()
            .committed
            .remove(&(store, session.to_owned(), artifact.to_owned()));
    }

    pub fn peak(&self) -> Peak {
        self.ledger().peak
    }

    pub fn reserved_bytes(&self) -> u64 {
        self.ledger().reserved_total()
    }

    pub fn committed_bytes(&self, session: Option<&str>) -> u64 {
        self.ledger()
            .committed
            .iter()
            .filter(|((_, owner, _), _)| session.is_none_or(|session| owner == session))
            .map(|(_, bytes)| bytes)
            .sum()
    }

    pub fn active(&self) -> usize {
        self.ledger().active
    }

    pub fn queued(&self) -> usize {
        self.ledger().queued
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.ledger().active -= 1;
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.budget
            .ledger()
            .reserved
            .retain(|(id, _, _)| *id != self.id);
    }
}

pub fn process_budget() -> Arc<Budget> {
    static PROCESS: OnceLock<Arc<Budget>> = OnceLock::new();
    PROCESS.get_or_init(Arc::default).clone()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Parsed {
    pub positions: Vec<[f32; 3]>,
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub revision: String,
}

impl Parsed {
    pub fn triangles(&self) -> usize {
        self.positions.len() / 3
    }

    pub fn retained_bytes(&self) -> u64 {
        self.triangles() as u64 * RETAINED_PER_TRIANGLE
    }
}

pub fn parse_stl(bytes: &[u8]) -> Result<Parsed, Refusal> {
    let positions = binary_positions(bytes)?.map_or_else(|| ascii_positions(bytes), Ok)?;
    if positions.is_empty()
        || positions.len() % 3 != 0
        || !positions.iter().flatten().all(|value| value.is_finite())
    {
        return Err(Refusal::Unreadable);
    }
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for point in &positions {
        for axis in 0..3 {
            min[axis] = min[axis].min(point[axis]);
            max[axis] = max[axis].max(point[axis]);
        }
    }
    Ok(Parsed {
        positions,
        min,
        max,
        revision: String::new(),
    })
}

fn binary_positions(bytes: &[u8]) -> Result<Option<Vec<[f32; 3]>>, Refusal> {
    let Some(count) = bytes
        .get(80..84)
        .map(|raw| u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize)
    else {
        return Ok(None);
    };
    if bytes.len() as u64 != 84 + count as u64 * 50 {
        return Ok(None);
    }
    if count > MAX_TRIANGLES {
        return Err(Refusal::TooManyTriangles);
    }
    let float =
        |at: usize| f32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    Ok(Some(
        (0..count * 3)
            .map(|vertex| {
                let at = 84 + vertex / 3 * 50 + 12 + vertex % 3 * 12;
                [float(at), float(at + 4), float(at + 8)]
            })
            .collect(),
    ))
}

fn ascii_positions(bytes: &[u8]) -> Result<Vec<[f32; 3]>, Refusal> {
    let text = std::str::from_utf8(bytes).map_err(|_| Refusal::Unreadable)?;
    if !text.trim_start().starts_with("solid") {
        return Err(Refusal::Unreadable);
    }
    let mut words = text.split_whitespace();
    let mut positions = Vec::new();
    while let Some(word) = words.next() {
        if word != "vertex" {
            continue;
        }
        let mut coordinate = || {
            words
                .next()
                .and_then(|value| value.parse::<f32>().ok())
                .ok_or(Refusal::Unreadable)
        };
        positions.push([coordinate()?, coordinate()?, coordinate()?]);
        if positions.len() > MAX_TRIANGLES * 3 {
            return Err(Refusal::TooManyTriangles);
        }
    }
    Ok(positions)
}

pub trait Source {
    fn resolve(
        &self,
        request: &ResolveRequest,
    ) -> impl Future<Output = Result<ResolvedArtifact, ArtifactError>>;
    fn read(
        &self,
        request: &ReadRequest,
    ) -> impl Future<Output = Result<ReadResult, ArtifactError>>;
}

fn scoped_id(artifact: &str) -> Result<String, Refusal> {
    let valid = !artifact.is_empty()
        && artifact.len() <= 128
        && artifact
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
    if valid {
        Ok(format!("mesh:{artifact}"))
    } else {
        Err(Refusal::BadId)
    }
}

fn refused(error: ArtifactError) -> Refusal {
    Refusal::Artifact(error.message)
}

pub struct Loaded {
    pub parsed: Parsed,
    reservation: Reservation,
}

pub async fn load<S: Source>(
    budget: &Arc<Budget>,
    source: &S,
    session: &str,
    artifact: &str,
    cancel: &Cancel,
) -> Result<Loaded, Refusal> {
    let artifact_id = scoped_id(artifact)?;
    let _slot = budget.slot(cancel).await?;
    let resolved = source
        .resolve(&ResolveRequest {
            session_id: session.to_owned(),
            path: None,
            artifact_id: Some(artifact_id.clone()),
            subpath: None,
        })
        .await
        .map_err(refused)?;
    cancel.check()?;
    if let Some(error) = resolved.status_error() {
        return Err(refused(error));
    }
    if resolved.size > MAX_BYTES {
        return Err(Refusal::TooLarge(resolved.size));
    }
    let reservation = budget
        .reserve(session, resolved.size * DECODE_FACTOR, cancel)
        .await?;
    let mut bytes = Vec::with_capacity(resolved.size as usize);
    while (bytes.len() as u64) < resolved.size {
        cancel.check()?;
        let offset = bytes.len() as u64;
        let length = (resolved.size - offset).min(u64::from(READ_CHUNK_BYTES)) as u32;
        let read = source
            .read(&ReadRequest {
                session_id: session.to_owned(),
                path: artifact.to_owned(),
                resource: None,
                offset,
                length,
                artifact_id: Some(artifact_id.clone()),
                expected_revision: Some(resolved.revision.clone()),
            })
            .await
            .map_err(refused)?;
        if read
            .revision
            .as_ref()
            .is_some_and(|revision| *revision != resolved.revision)
        {
            return Err(Refusal::RevisionChanged);
        }
        if read.data.is_empty() || read.data.len() > length as usize {
            return Err(Refusal::Unreadable);
        }
        bytes.extend_from_slice(&read.data);
    }
    cancel.check()?;
    let mut parsed = parse_stl(&bytes)?;
    parsed.revision = resolved.revision;
    Ok(Loaded {
        parsed,
        reservation,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Loading,
    Ready(Arc<Parsed>),
    Failed(String),
}

pub struct Ticket {
    connection: u64,
    session: String,
    artifact: String,
    generation: u64,
    pub cancel: Cancel,
}

struct Entry {
    generation: u64,
    cancel: Cancel,
    state: State,
}

#[derive(Default)]
struct Held {
    connection: u64,
    generation: u64,
    entries: HashMap<(String, String), Entry>,
}

pub struct Store {
    id: u64,
    held: Mutex<Held>,
}

impl Default for Store {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            held: Mutex::default(),
        }
    }
}

impl Store {
    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn begin(&self, connection: u64, session: &str, artifact: &str) -> Option<Ticket> {
        let mut held = self.held();
        if held.connection != connection {
            return None;
        }
        let key = (session.to_owned(), artifact.to_owned());
        if held.entries.contains_key(&key) {
            return None;
        }
        held.generation += 1;
        let generation = held.generation;
        let cancel = Cancel::default();
        held.entries.insert(
            key,
            Entry {
                generation,
                cancel: cancel.clone(),
                state: State::Loading,
            },
        );
        Some(Ticket {
            connection,
            session: session.to_owned(),
            artifact: artifact.to_owned(),
            generation,
            cancel,
        })
    }

    pub fn state(&self, connection: u64, session: &str, artifact: &str) -> Option<State> {
        let held = self.held();
        if held.connection != connection {
            return None;
        }
        held.entries
            .get(&(session.to_owned(), artifact.to_owned()))
            .map(|entry| entry.state.clone())
    }

    pub fn snapshot(&self, connection: u64, session: &str) -> BTreeMap<String, State> {
        let held = self.held();
        if held.connection != connection {
            return BTreeMap::new();
        }
        held.entries
            .iter()
            .filter(|((owner, _), _)| owner == session)
            .map(|((_, artifact), entry)| (artifact.clone(), entry.state.clone()))
            .collect()
    }

    pub fn finish(
        &self,
        budget: &Budget,
        ticket: &Ticket,
        result: Result<Loaded, Refusal>,
    ) -> bool {
        let mut held = self.held();
        let key = (ticket.session.clone(), ticket.artifact.clone());
        let connection = held.connection;
        let Some(entry) = held
            .entries
            .get_mut(&key)
            .filter(|entry| entry.generation == ticket.generation && !entry.cancel.is_cancelled())
            .filter(|_| ticket.connection == connection)
        else {
            return false;
        };
        entry.state = match result {
            Ok(loaded) => {
                budget.settle(
                    self.id,
                    &loaded.reservation,
                    &ticket.session,
                    &ticket.artifact,
                    loaded.parsed.retained_bytes(),
                );
                State::Ready(Arc::new(loaded.parsed))
            }
            Err(refusal) => State::Failed(refusal.to_string()),
        };
        true
    }

    pub fn retain(
        &self,
        budget: &Budget,
        connection: u64,
        session: &str,
        wanted: &BTreeSet<String>,
    ) {
        let mut held = self.held();
        if held.connection != connection {
            held.connection = connection;
            Self::drop_where(self.id, &mut held, budget, |_| true);
        }
        Self::drop_where(self.id, &mut held, budget, |(owner, artifact)| {
            owner != session || !wanted.contains(artifact)
        });
    }

    pub fn clear(&self, budget: &Budget) {
        let mut held = self.held();
        held.connection = 0;
        Self::drop_where(self.id, &mut held, budget, |_| true);
    }

    fn drop_where(
        store: u64,
        held: &mut Held,
        budget: &Budget,
        mut dropped: impl FnMut(&(String, String)) -> bool,
    ) {
        let keys: Vec<_> = held
            .entries
            .keys()
            .filter(|key| dropped(key))
            .cloned()
            .collect();
        for key in keys {
            if let Some(entry) = held.entries.remove(&key) {
                entry.cancel.cancel();
            }
            budget.release(store, &key.0, &key.1);
        }
    }
}

pub struct Hub {
    pub store: Store,
    pub budget: Arc<Budget>,
}

impl Default for Hub {
    fn default() -> Self {
        Self::new(process_budget())
    }
}

impl Hub {
    pub fn new(budget: Arc<Budget>) -> Self {
        Self {
            store: Store::default(),
            budget,
        }
    }

    pub fn wanted(
        &self,
        connection: u64,
        session: &str,
        artifacts: &BTreeSet<String>,
    ) -> Vec<Ticket> {
        self.store
            .retain(&self.budget, connection, session, artifacts);
        artifacts
            .iter()
            .filter_map(|artifact| self.store.begin(connection, session, artifact))
            .collect()
    }

    pub async fn complete<S: Source>(&self, source: &S, ticket: &Ticket) -> bool {
        let result = load(
            &self.budget,
            source,
            &ticket.session,
            &ticket.artifact,
            &ticket.cancel,
        )
        .await;
        self.store.finish(&self.budget, ticket, result)
    }

    pub fn snapshot(&self, connection: u64, session: &str) -> BTreeMap<String, State> {
        self.store.snapshot(connection, session)
    }

    pub fn reset(&self) {
        self.store.clear(&self.budget);
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        self.reset();
    }
}
