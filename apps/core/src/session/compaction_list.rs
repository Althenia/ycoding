use super::{
    projector::record_error,
    read_json::{field, number, text},
    store::{
        Service,
        projection::{self, Projection},
    },
};
use std::{cmp::Reverse, collections::BTreeMap, ops::Bound, sync::Arc};
use ycoding_schema::{
    DomainDecode, JsonValue, LosslessString, ObjectEncoder, session, session_compaction,
};
use ycoding_store::{
    Client, Error, IndexOrder, IndexQuery, Snapshot, TableSpec,
    session::{DiagnosticMessage, DiagnosticMessageTable},
};

const WINDOW: usize = 100;
const PAGE: usize = 128;

type Order = (Option<i64>, String, Reverse<i64>);

struct Job {
    saved: Option<i64>,
    entry: Result<session_compaction::HistoryJob, ycoding_schema::DecodeError>,
}

#[derive(Default)]
struct Jobs {
    ordered: BTreeMap<Order, Job>,
    completed: i64,
    saved: i64,
}

#[derive(Default)]
pub(super) struct Index {
    owners: BTreeMap<Vec<u8>, (LosslessString, Order)>,
    sessions: BTreeMap<LosslessString, Jobs>,
}

impl Index {
    pub(super) fn attach(client: &Client) -> Arc<Projection<Self>> {
        static INDEXES: projection::Registry<Index> = projection::Registry::new();
        INDEXES.attach(client)
    }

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
        self.owners
            .insert(key, (row.session_id.clone(), order.clone()));
        let jobs = self.sessions.entry(row.session_id).or_default();
        jobs.completed += i64::from(saved.is_some());
        jobs.saved += saved.unwrap_or_default();
        jobs.ordered.insert(order, Job { saved, entry });
    }
}

impl projection::Index for Index {
    const SOURCE: &'static str = DiagnosticMessageTable::NAME;
    const KEY: &'static str = "session_diagnostic_message_compaction_idx";

    fn load(snapshot: &Snapshot) -> Result<Self, Error> {
        let mut index = Self::default();
        let mut after = None;
        loop {
            let page = snapshot.index_range::<DiagnosticMessageTable>(
                Self::KEY,
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Unbounded,
                    prefix: None,
                    order: IndexOrder::Ascending,
                    after: after.as_ref(),
                    limit: PAGE,
                },
            )?;
            let done = page.len() < PAGE;
            after = page.last().map(|row| row.cursor.clone());
            for row in page {
                index.insert(row.cursor.logical_key, row.record);
            }
            if done {
                return Ok(index);
            }
        }
    }

    fn update(&mut self, snapshot: &Snapshot, key: &[u8]) -> Result<(), Error> {
        if let Some((owner, order)) = self.owners.remove(key) {
            let jobs = self
                .sessions
                .get_mut(&owner)
                .expect("indexed compaction owner");
            let job = jobs.ordered.remove(&order).expect("indexed compaction");
            jobs.completed -= i64::from(job.saved.is_some());
            jobs.saved -= job.saved.unwrap_or_default();
            if jobs.ordered.is_empty() {
                self.sessions.remove(&owner);
            }
        }
        if let Some(row) = snapshot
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
            .pop()
        {
            self.insert(row.cursor.logical_key, row.record);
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
        self.compactions.read(|index| {
            let empty = Jobs::default();
            let jobs = index.sessions.get(id.as_lossless()).unwrap_or(&empty);
            let mut completed_before = jobs.completed;
            let mut data = Vec::with_capacity(jobs.ordered.len().min(WINDOW));
            for job in jobs.ordered.values().rev().take(WINDOW) {
                completed_before -= i64::from(job.saved.is_some());
                data.push(job.entry.clone().map_err(record_error)?);
            }
            data.reverse();
            Ok(session_compaction::History {
                data,
                truncated: jobs.ordered.len() > WINDOW,
                completed_before: ycoding_schema::schema::NonNegativeInt::new(completed_before)
                    .map_err(record_error)?,
                completed_count: ycoding_schema::schema::NonNegativeInt::new(jobs.completed)
                    .map_err(record_error)?,
                total_saved_tokens: ycoding_schema::schema::Int::new(jobs.saved)
                    .map_err(record_error)?,
            })
        })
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
