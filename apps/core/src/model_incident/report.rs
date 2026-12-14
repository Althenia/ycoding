use crate::session::store::projection::{self, Projection};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BinaryHeap},
    ops::Bound,
    sync::Arc,
};
use ycoding_schema::LosslessString;
use ycoding_store::{
    Client, Error, KeyPart, Snapshot, TableSpec,
    model_incident::{
        BUCKET_MILLIS, BucketTable, IncidentTable, KIND_ESCALATED, KIND_FALLBACK, PointTable,
        Rollup, RollupTable,
    },
    tuple_key,
};

type Group = (LosslessString, LosslessString, Option<LosslessString>);
type Rank = (Reverse<i64>, Reverse<i64>);
type Page = (usize, Vec<(Group, Counts)>);

const PAGE_LIMIT: usize = 512;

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

    fn add_point(&mut self, kind: i64, time: i64) {
        match kind {
            KIND_FALLBACK => self.fallbacks += 1,
            KIND_ESCALATED => self.escalated += 1,
            _ => self.rejected += 1,
        }
        self.last = self.last.max(time);
    }

    fn add_bucket(&mut self, fallbacks: i64, escalated: i64, rejected: i64, last: i64) {
        self.fallbacks += fallbacks;
        self.escalated += escalated;
        self.rejected += rejected;
        self.last = self.last.max(last);
    }
}

#[derive(Clone, Default)]
struct Groups {
    counts: BTreeMap<Arc<Group>, Counts>,
    ranked: BTreeMap<(Rank, Arc<Group>), Counts>,
}

impl Groups {
    fn set(&mut self, group: Group, counts: Counts) -> Arc<Group> {
        let key = self
            .counts
            .get_key_value(&group)
            .map_or_else(|| Arc::new(group), |(key, _)| key.clone());
        if let Some(previous) = self.counts.insert(key.clone(), counts) {
            self.ranked.remove(&(previous.rank(), key.clone()));
        }
        self.ranked.insert((counts.rank(), key.clone()), counts);
        key
    }

    fn remove(&mut self, key: &Arc<Group>) {
        if let Some(previous) = self.counts.remove(key) {
            self.ranked.remove(&(previous.rank(), key.clone()));
        }
    }

    fn page(&self, offset: usize, limit: usize) -> Page {
        let rows = self
            .ranked
            .iter()
            .skip(offset)
            .take(limit)
            .map(|((_, key), counts)| (key.as_ref().clone(), *counts))
            .collect();
        (self.ranked.len(), rows)
    }
}

#[derive(Clone, Default)]
pub(super) struct Index {
    keys: BTreeMap<Vec<u8>, (bool, Arc<Group>)>,
    models: Groups,
    agents: Groups,
}

impl Index {
    pub(super) fn attach(client: &Client) -> Arc<Projection<Self>> {
        static INDEXES: projection::Registry<Index> = projection::Registry::new();
        INDEXES.attach(client)
    }

    pub(super) fn page(&self, by_agent: bool, offset: usize, limit: usize) -> Page {
        let groups = if by_agent { &self.agents } else { &self.models };
        groups.page(offset, limit)
    }

    fn upsert(&mut self, key: Vec<u8>, row: Rollup) {
        let by_agent = row.by_agent == 1;
        let group = (row.provider_id, row.model_id, by_agent.then_some(row.agent));
        let counts = Counts {
            fallbacks: row.fallbacks,
            escalated: row.escalated,
            rejected: row.rejected,
            last: row.last,
        };
        let groups = if by_agent {
            &mut self.agents
        } else {
            &mut self.models
        };
        let group = groups.set(group, counts);
        self.keys.insert(key, (by_agent, group));
    }
}

impl projection::Index for Index {
    const SOURCE: &'static str = RollupTable::NAME;
    const KEY: &'static str = RollupTable::NAME;

    fn observes(tables: &[&str]) -> bool {
        tables.contains(&RollupTable::NAME) || tables.contains(&IncidentTable::NAME)
    }

    fn reload_without_keys() -> bool {
        true
    }

    fn load(snapshot: &Snapshot) -> Result<Self, Error> {
        let mut index = Self::default();
        let mut after: Option<Vec<u8>> = None;
        loop {
            let page = match snapshot.scan::<RollupTable>(
                after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                Bound::Unbounded,
                PAGE_LIMIT,
            ) {
                Ok(page) => page,
                Err(Error::UnregisteredTable(_)) => return Ok(index),
                Err(error) => return Err(error),
            };
            let done = page.len() < PAGE_LIMIT;
            after = page.last().map(RollupTable::primary_key);
            for row in page {
                let key = RollupTable::primary_key(&row);
                index.upsert(key, row);
            }
            if done {
                return Ok(index);
            }
        }
    }

    fn update(&mut self, snapshot: &Snapshot, key: &[u8]) -> Result<(), Error> {
        if let Some((by_agent, group)) = self.keys.remove(key) {
            let groups = if by_agent {
                &mut self.agents
            } else {
                &mut self.models
            };
            groups.remove(&group);
        }
        match snapshot.get::<RollupTable>(key) {
            Ok(Some(row)) => self.upsert(key.to_vec(), row),
            Ok(None) | Err(Error::UnregisteredTable(_)) => {}
            Err(error) => return Err(error),
        }
        Ok(())
    }
}

pub(super) fn query_range(
    snapshot: &Snapshot,
    by_agent: bool,
    from: i64,
    to: Option<i64>,
    offset: usize,
    limit: usize,
) -> Result<Page, Error> {
    if to.is_some_and(|end| end <= from) {
        return Ok((0, Vec::new()));
    }
    let mut totals = BTreeMap::<Group, Counts>::new();
    let first_full_bucket = if from % BUCKET_MILLIS == 0 {
        from / BUCKET_MILLIS
    } else {
        from.div_euclid(BUCKET_MILLIS).saturating_add(1)
    };
    let first_full_ms = first_full_bucket.checked_mul(BUCKET_MILLIS);
    match (to, first_full_ms) {
        (Some(end), Some(full_ms)) if end <= full_ms => {
            scan_points(snapshot, from, Some(end), by_agent, &mut totals)?;
        }
        (Some(end), Some(full_ms)) => {
            let end_bucket = end.div_euclid(BUCKET_MILLIS);
            let end_bucket_ms = end_bucket.saturating_mul(BUCKET_MILLIS);
            if from < full_ms {
                scan_points(snapshot, from, Some(full_ms), by_agent, &mut totals)?;
            }
            if first_full_bucket < end_bucket {
                scan_buckets(
                    snapshot,
                    first_full_bucket,
                    Some(end_bucket),
                    by_agent,
                    &mut totals,
                )?;
            }
            if end_bucket_ms < end {
                scan_points(snapshot, end_bucket_ms, Some(end), by_agent, &mut totals)?;
            }
        }
        (Some(end), None) => {
            scan_points(snapshot, from, Some(end), by_agent, &mut totals)?;
        }
        (None, Some(full_ms)) => {
            if from < full_ms {
                scan_points(snapshot, from, Some(full_ms), by_agent, &mut totals)?;
            }
            scan_buckets(snapshot, first_full_bucket, None, by_agent, &mut totals)?;
        }
        (None, None) => {
            scan_points(snapshot, from, None, by_agent, &mut totals)?;
        }
    }
    Ok(paginate(totals, offset, limit))
}

fn scan_points(
    snapshot: &Snapshot,
    from: i64,
    to: Option<i64>,
    by_agent: bool,
    totals: &mut BTreeMap<Group, Counts>,
) -> Result<(), Error> {
    let lower_key = tuple_key(&[KeyPart::I64(from)]);
    let upper_key = to.map(|end| tuple_key(&[KeyPart::I64(end)]));
    let mut after: Option<Vec<u8>> = None;
    loop {
        let lower = match &after {
            Some(key) => Bound::Excluded(key.as_slice()),
            None => Bound::Included(lower_key.as_slice()),
        };
        let upper = upper_key
            .as_deref()
            .map_or(Bound::Unbounded, Bound::Excluded);
        let page = match snapshot.scan::<PointTable>(lower, upper, PAGE_LIMIT) {
            Ok(page) => page,
            Err(Error::UnregisteredTable(_)) => return Ok(()),
            Err(error) => return Err(error),
        };
        let done = page.len() < PAGE_LIMIT;
        after = page.last().map(PointTable::primary_key);
        for point in page {
            let group = (
                point.provider_id,
                point.model_id,
                by_agent.then_some(point.agent),
            );
            totals
                .entry(group)
                .or_default()
                .add_point(point.kind, point.time_created);
        }
        if done {
            return Ok(());
        }
    }
}

fn scan_buckets(
    snapshot: &Snapshot,
    from_bucket: i64,
    to_bucket: Option<i64>,
    by_agent: bool,
    totals: &mut BTreeMap<Group, Counts>,
) -> Result<(), Error> {
    let lower_key = tuple_key(&[KeyPart::I64(from_bucket)]);
    let upper_key = to_bucket.map(|end| tuple_key(&[KeyPart::I64(end)]));
    let mut after: Option<Vec<u8>> = None;
    loop {
        let lower = match &after {
            Some(key) => Bound::Excluded(key.as_slice()),
            None => Bound::Included(lower_key.as_slice()),
        };
        let upper = upper_key
            .as_deref()
            .map_or(Bound::Unbounded, Bound::Excluded);
        let page = match snapshot.scan::<BucketTable>(lower, upper, PAGE_LIMIT) {
            Ok(page) => page,
            Err(Error::UnregisteredTable(_)) => return Ok(()),
            Err(error) => return Err(error),
        };
        let done = page.len() < PAGE_LIMIT;
        after = page.last().map(BucketTable::primary_key);
        for bucket in page {
            let group = (
                bucket.provider_id,
                bucket.model_id,
                by_agent.then_some(bucket.agent),
            );
            totals.entry(group).or_default().add_bucket(
                bucket.fallbacks,
                bucket.escalated,
                bucket.rejected,
                bucket.last,
            );
        }
        if done {
            return Ok(());
        }
    }
}

fn paginate(totals: BTreeMap<Group, Counts>, offset: usize, limit: usize) -> Page {
    let total = totals.len();
    if offset >= total {
        return (total, Vec::new());
    }
    let end = offset.saturating_add(limit);
    let mut best = BinaryHeap::new();
    for (group, counts) in totals {
        let row = (counts.rank(), group, counts);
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
        rows.push((key, counts));
    }
    rows.reverse();
    (total, rows)
}
