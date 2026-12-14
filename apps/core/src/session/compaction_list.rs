use super::{
    key,
    projector::record_error,
    read_json::{field, number, text},
    read_pipeline::first_string,
    store::{
        Service,
        projection::{self, Projection},
    },
};
use std::{
    cmp::Reverse,
    collections::BTreeMap,
    ops::Bound,
    sync::{Arc, Mutex, PoisonError},
};
use ycoding_schema::{
    DomainDecode, JsonValue, LosslessString, ObjectEncoder, session, session_compaction,
};
use ycoding_store::{
    Client, Error, IndexOrder, IndexQuery, Snapshot, TableSpec,
    session::{DiagnosticMessage, DiagnosticMessageTable},
};

const WINDOW: usize = 100;
const PAGE: usize = 128;
const MAX_SESSIONS: usize = 256;

type Order = (Option<i64>, String, Reverse<i64>);

#[derive(Clone)]
struct Job {
    saved: Option<i64>,
    entry: Result<session_compaction::HistoryJob, ycoding_schema::DecodeError>,
}

#[derive(Clone, Default)]
struct Jobs {
    owners: BTreeMap<Vec<u8>, Order>,
    ordered: BTreeMap<Order, Job>,
    completed: i64,
    saved: i64,
}

impl Jobs {
    fn insert(&mut self, key: Vec<u8>, row: DiagnosticMessage) {
        let Some(data) = row.compaction else {
            return;
        };
        let Some(JsonValue::String(id)) = field(&data, &["jobID"]) else {
            return;
        };
        let order = (
            field(&data, &["time", "created"])
                .and_then(number)
                .map(|n| n as i64),
            id.to_utf8().unwrap_or_default(),
            Reverse(row.seq),
        );
        let saved = status_is(&data, "completed").then(|| {
            match (
                field(&data, &["metrics", "inputTokens"]).and_then(number),
                field(&data, &["metrics", "retainedTokens"]).and_then(number),
            ) {
                (Some(input), Some(retained)) => (input - retained) as i64,
                _ => 0,
            }
        });
        let entry = session_compaction::HistoryJob::decode(&entry(&data, id, saved.is_some()));
        if let Some(previous) = self.owners.insert(key, order.clone()) {
            self.remove_order(&previous);
        }
        if let Some(previous) = self.ordered.insert(order, Job { saved, entry }) {
            self.completed -= i64::from(previous.saved.is_some());
            self.saved -= previous.saved.unwrap_or_default();
        }
        self.completed += i64::from(saved.is_some());
        self.saved += saved.unwrap_or_default();
    }

    fn remove_key(&mut self, key: &[u8]) {
        if let Some(order) = self.owners.remove(key) {
            self.remove_order(&order);
        }
    }

    fn remove_order(&mut self, order: &Order) {
        if let Some(job) = self.ordered.remove(order) {
            self.completed -= i64::from(job.saved.is_some());
            self.saved -= job.saved.unwrap_or_default();
        }
    }

    fn load(snapshot: &Snapshot, owner: &LosslessString) -> Result<Self, Error> {
        let mut jobs = Self::default();
        let prefix = key(owner);
        let mut after = None;
        loop {
            let page = snapshot.index_range::<DiagnosticMessageTable>(
                <Index as projection::Index>::KEY,
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Unbounded,
                    prefix: Some(&prefix),
                    order: IndexOrder::Ascending,
                    after: after.as_ref(),
                    limit: PAGE,
                },
            )?;
            let done = page.len() < PAGE;
            after = page.last().map(|row| row.cursor.clone());
            for row in page {
                jobs.insert(row.cursor.logical_key, row.record);
            }
            if done {
                return Ok(jobs);
            }
        }
    }

    fn to_history(&self) -> Result<session_compaction::History, Error> {
        let mut completed_before = self.completed;
        let mut data = Vec::with_capacity(self.ordered.len().min(WINDOW));
        for job in self.ordered.values().rev().take(WINDOW) {
            completed_before -= i64::from(job.saved.is_some());
            data.push(job.entry.clone().map_err(record_error)?);
        }
        data.reverse();
        Ok(session_compaction::History {
            data,
            truncated: self.ordered.len() > WINDOW,
            completed_before: ycoding_schema::schema::NonNegativeInt::new(completed_before)
                .map_err(record_error)?,
            completed_count: ycoding_schema::schema::NonNegativeInt::new(self.completed)
                .map_err(record_error)?,
            total_saved_tokens: ycoding_schema::schema::Int::new(self.saved)
                .map_err(record_error)?,
        })
    }
}

#[derive(Clone, Default)]
struct Cache {
    epoch: u64,
    tick: u64,
    sessions: BTreeMap<LosslessString, (u64, Arc<Jobs>)>,
}

impl Cache {
    fn insert(&mut self, owner: LosslessString, jobs: Arc<Jobs>) {
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        self.sessions.insert(owner, (tick, jobs));
        if self.sessions.len() > MAX_SESSIONS
            && let Some(oldest) = self
                .sessions
                .iter()
                .min_by_key(|(_, (used, _))| *used)
                .map(|(owner, _)| owner.clone())
        {
            self.sessions.remove(&oldest);
        }
    }
}

#[derive(Default)]
pub(super) struct Index {
    cache: Mutex<Cache>,
}

impl Clone for Index {
    fn clone(&self) -> Self {
        let cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        Self {
            cache: Mutex::new(cache.clone()),
        }
    }
}

impl Index {
    pub(super) fn attach(client: &Client) -> Arc<Projection<Self>> {
        static INDEXES: projection::Registry<Index> = projection::Registry::new();
        INDEXES.attach(client)
    }

    fn history(
        &self,
        client: &Client,
        owner: &LosslessString,
    ) -> Result<session_compaction::History, Error> {
        let start_epoch = {
            let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            cache.tick = cache.tick.wrapping_add(1);
            let tick = cache.tick;
            if let Some((used, jobs)) = cache.sessions.get_mut(owner) {
                *used = tick;
                let jobs = Arc::clone(jobs);
                drop(cache);
                return jobs.to_history();
            }
            cache.epoch
        };
        let snapshot = client.snapshot()?;
        let jobs = Arc::new(Jobs::load(&snapshot, owner)?);
        let history = jobs.to_history()?;
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        if cache.epoch == start_epoch {
            cache.insert(owner.clone(), jobs);
        }
        Ok(history)
    }
}

impl projection::Index for Index {
    const PREPARE_DIAGNOSTICS: bool = true;
    const SOURCE: &'static str = DiagnosticMessageTable::NAME;
    const KEY: &'static str = "session_diagnostic_message_compaction_idx";

    fn load(snapshot: &Snapshot) -> Result<Self, Error> {
        let mut index = Self::default();
        let cache = index
            .cache
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        for owner in projection::diagnostic_owners(snapshot, Self::KEY)?
            .into_iter()
            .take(MAX_SESSIONS)
        {
            cache.insert(owner.clone(), Arc::new(Jobs::load(snapshot, &owner)?));
        }
        Ok(index)
    }

    fn update(&mut self, snapshot: &Snapshot, key: &[u8]) -> Result<(), Error> {
        let owner = first_string(key);
        let cached = {
            let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            cache.epoch = cache.epoch.wrapping_add(1);
            owner
                .as_ref()
                .and_then(|owner| cache.sessions.get(owner).map(|(_, jobs)| Arc::clone(jobs)))
        };
        let (Some(owner), Some(existing)) = (owner, cached) else {
            return Ok(());
        };
        let row = snapshot
            .index_range::<DiagnosticMessageTable>(
                Self::KEY,
                IndexQuery {
                    lower: Bound::Included(key),
                    upper: Bound::Included(key),
                    prefix: None,
                    order: IndexOrder::Ascending,
                    after: None,
                    limit: 1,
                },
            )?
            .pop();
        let mut next = (*existing).clone();
        next.remove_key(key);
        if let Some(row) = row {
            next.insert(row.cursor.logical_key, row.record);
        }
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, slot)) = cache.sessions.get_mut(&owner) {
            *slot = Arc::new(next);
        }
        Ok(())
    }
}

impl Service {
    pub fn compaction_history(
        &self,
        id: &session::Id,
    ) -> Result<session_compaction::History, Error> {
        if self.get_cached(id)?.is_none() {
            return Err(Error::Domain {
                kind: "not_found",
                message: "Session not found",
            });
        }
        match self
            .compactions
            .read(|index| index.history(&self.client, id.as_lossless()))
        {
            Err(error) if super::index::is_recovering(&error) => {
                Jobs::load(&self.client.snapshot()?, id.as_lossless())?.to_history()
            }
            result => result,
        }
    }
}

fn entry(data: &JsonValue, job_id: &LosslessString, completed: bool) -> JsonValue {
    let failed = status_is(data, "failed");
    let get = |path: &[&str]| field(data, path).cloned().unwrap_or(JsonValue::Null);
    ObjectEncoder::new()
        .field("jobID", job_id)
        .field("trigger", &get(&["trigger"]))
        .field("status", &get(&["status"]))
        .field("created", &get(&["time", "created"]))
        .optional(
            "metrics",
            &completed.then(|| {
                ObjectEncoder::new()
                    .field("excludedMessages", &get(&["metrics", "excludedMessages"]))
                    .field("excludedParts", &get(&["metrics", "excludedParts"]))
                    .field("inputTokens", &get(&["metrics", "inputTokens"]))
                    .field("retainedTokens", &get(&["metrics", "retainedTokens"]))
                    .finish()
            }),
        )
        .optional("code", &failed.then(|| get(&["code"])))
        .finish()
}

fn status_is(value: &JsonValue, status: &str) -> bool {
    field(value, &["status"])
        .and_then(text)
        .and_then(LosslessString::as_str)
        == Some(status)
}
