use crate::session::store::projection::{self, Projection};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BinaryHeap, VecDeque},
    ops::Bound,
    sync::Arc,
};
use ycoding_schema::LosslessString;
use ycoding_store::{
    Client, Error, IndexOrder, IndexQuery, Snapshot, TableSpec,
    model_incident::{Incident, IncidentTable, TIME_INDEX},
};

type Group = (LosslessString, LosslessString, Option<LosslessString>);
type Rank = (Reverse<i64>, Reverse<i64>);
type Page = (usize, Vec<(Group, Counts)>);

#[derive(Clone, Copy, Default, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Counts {
    pub fallbacks: i64,
    pub escalated: i64,
    pub rejected: i64,
    pub last: i64,
}

impl Counts {
    fn total(self) -> i64 {
        self.fallbacks + self.escalated + self.rejected
    }

    fn rank(self) -> Rank {
        (Reverse(self.total()), Reverse(self.last))
    }
}

#[derive(Default)]
struct Times([VecDeque<i64>; 3]);

impl Times {
    fn counts(&self, from: i64, to: Option<i64>) -> Counts {
        let mut last = 0;
        let [fallbacks, escalated, rejected] = self.0.each_ref().map(|times| {
            let start = if from == 0 {
                0
            } else {
                times.partition_point(|t| *t < from)
            };
            let end = to.map_or(times.len(), |to| times.partition_point(|t| *t < to));
            if end > start {
                last = last.max(times[end - 1]);
            }
            (end - start) as i64
        });
        Counts {
            fallbacks,
            escalated,
            rejected,
            last,
        }
    }
}

#[derive(Default)]
struct Groups {
    times: BTreeMap<Arc<Group>, Times>,
    ranked: BTreeMap<(Rank, Arc<Group>), Counts>,
}

impl Groups {
    fn change(&mut self, key: Group, kind: usize, time: i64, add: bool) -> Arc<Group> {
        let key = self
            .times
            .get_key_value(&key)
            .map_or_else(|| Arc::new(key), |(key, _)| key.clone());
        let times = self.times.entry(key.clone()).or_default();
        self.ranked
            .remove(&(times.counts(0, None).rank(), key.clone()));
        let series = &mut times.0[kind];
        let position = series.partition_point(|t| *t < time);
        if add {
            series.insert(position, time);
        } else {
            series.remove(position);
            if series.capacity() > 64 && series.len() < series.capacity() / 4 {
                series.shrink_to_fit();
            }
        }
        let counts = times.counts(0, None);
        if counts.total() == 0 {
            self.times.remove(&key);
        } else {
            self.ranked.insert((counts.rank(), key.clone()), counts);
        }
        key
    }

    fn page(&self, from: i64, to: Option<i64>, offset: usize, limit: usize) -> Page {
        if from == 0 && to.is_none() {
            let rows = self
                .ranked
                .iter()
                .skip(offset)
                .take(limit)
                .map(|((_, key), counts)| (key.as_ref().clone(), *counts))
                .collect();
            return (self.ranked.len(), rows);
        }
        let mut total = 0;
        let mut best = BinaryHeap::new();
        let end = offset.saturating_add(limit);
        for (group, times) in &self.times {
            let counts = times.counts(from, to);
            let rank = counts.rank();
            if counts.total() == 0 {
                continue;
            }
            total += 1;
            if offset >= self.times.len() {
                continue;
            }
            let row = (rank, group.as_ref(), counts);
            if best.len() < end {
                best.push(row);
            } else if let Some(mut worst) = best.peek_mut()
                && row < *worst
            {
                *worst = row;
            }
        }
        let mut rows = Vec::with_capacity(best.len().saturating_sub(offset));
        while best.len() > offset {
            let (_, key, counts) = best.pop().expect("nonempty page");
            rows.push((key.clone(), counts));
        }
        rows.reverse();
        (total, rows)
    }
}

#[derive(Default)]
pub(super) struct Index {
    records: BTreeMap<Vec<u8>, (Arc<Group>, usize, i64)>,
    models: Groups,
    agents: Groups,
}

impl Index {
    pub(super) fn attach(client: &Client) -> Arc<Projection<Self>> {
        static INDEXES: projection::Registry<Index> = projection::Registry::new();
        INDEXES.attach(client)
    }

    pub(super) fn page(
        &self,
        by_agent: bool,
        from: i64,
        to: Option<i64>,
        offset: usize,
        limit: usize,
    ) -> Page {
        let groups = if by_agent { &self.agents } else { &self.models };
        groups.page(from, to, offset, limit)
    }

    fn insert(&mut self, key: Vec<u8>, row: Incident) {
        let kind = match row.kind.as_str() {
            Some("fallback") => 0,
            Some("guardrail-escalated") => 1,
            _ => 2,
        };
        let time = row.time_created;
        let agent = self.agents.change(
            (row.provider_id, row.model_id, Some(row.agent)),
            kind,
            time,
            true,
        );
        self.models
            .change((agent.0.clone(), agent.1.clone(), None), kind, time, true);
        self.records.insert(key, (agent, kind, time));
    }
}

impl projection::Index for Index {
    const SOURCE: &'static str = IncidentTable::NAME;
    const KEY: &'static str = IncidentTable::NAME;

    fn load(snapshot: &Snapshot) -> Result<Self, Error> {
        let mut index = Self::default();
        let mut after = None;
        loop {
            let page = snapshot.index_range::<IncidentTable>(
                TIME_INDEX,
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Unbounded,
                    prefix: None,
                    order: IndexOrder::Ascending,
                    after: after.as_ref(),
                    limit: 256,
                },
            )?;
            let done = page.len() < 256;
            after = page.last().map(|row| row.cursor.clone());
            for row in page {
                index.insert(row.cursor.primary_key, row.record);
            }
            if done {
                return Ok(index);
            }
        }
    }

    fn update(&mut self, snapshot: &Snapshot, key: &[u8]) -> Result<(), Error> {
        if let Some((agent, kind, time)) = self.records.remove(key) {
            self.agents
                .change(agent.as_ref().clone(), kind, time, false);
            self.models
                .change((agent.0.clone(), agent.1.clone(), None), kind, time, false);
        }
        if let Some(row) = snapshot.get::<IncidentTable>(key)? {
            self.insert(key.to_vec(), row);
        }
        Ok(())
    }
}
