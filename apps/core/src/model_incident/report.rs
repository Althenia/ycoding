mod common;
mod history;
mod windows;

use crate::session::cow_btree::CowBTreeMap;
use crate::session::store::projection::{self, Projection};
use history::History;
use std::{
    borrow::Cow,
    cmp::Reverse,
    collections::BTreeMap,
    ops::Bound,
    sync::Arc,
    time::{Duration, Instant},
};
use windows::{Ranked, Windows};
use ycoding_schema::LosslessString;
use ycoding_store::{
    Client, Error, KeyPart, Snapshot, TableSpec,
    model_incident::{
        BUCKET_MILLIS, BucketTable, KIND_ESCALATED, KIND_FALLBACK, PointTable, Rollup, RollupTable,
    },
    tuple_key,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Window {
    pub(super) from: i64,
    pub(super) to: Option<i64>,
    pub(super) by_agent: bool,
}

type Group = (LosslessString, LosslessString, Option<LosslessString>);
type Rank = (Reverse<i64>, Reverse<i64>);
type Page = (usize, Vec<(Group, Counts)>);

const PAGE_LIMIT: usize = 512;
pub(super) const RANK_TIMEOUT: Duration = Duration::from_secs(2);
const TIMEOUT: Error = Error::Domain {
    kind: "projection_recovering",
    message: "Incident report preparation timed out",
};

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

    fn merge(&mut self, other: Counts) {
        self.fallbacks += other.fallbacks;
        self.escalated += other.escalated;
        self.rejected += other.rejected;
        self.last = self.last.max(other.last);
    }
}

fn group_bytes(group: &Group) -> usize {
    size_of::<Group>()
        + 2 * size_of::<usize>()
        + group.0.heap_bytes()
        + group.1.heap_bytes()
        + group.2.as_ref().map_or(0, LosslessString::heap_bytes)
}

#[derive(Clone, Default)]
struct Groups {
    ranked: CowBTreeMap<(Rank, Arc<Group>), Counts>,
}

impl Groups {
    fn page(&self, offset: usize, limit: usize) -> Page {
        let rows = self
            .ranked
            .iter_from_offset(offset)
            .take(limit)
            .map(|((_, key), counts)| (key.as_ref().clone(), *counts))
            .collect();
        (self.ranked.len(), rows)
    }
}

#[derive(Clone, Default)]
pub(super) struct Index {
    keys: CowBTreeMap<Arc<[u8]>, (Rank, Arc<Group>)>,
    history: History,
    common: common::Common,
    versions: Option<ycoding_store::Versions>,
    cache: Windows,
    models: Groups,
    agents: Groups,
}

static INDEXES: projection::Registry<Index> = projection::Registry::new();

impl Index {
    pub(super) fn attach(client: &Client) -> Arc<Projection<Self>> {
        INDEXES.attach(client)
    }

    pub(super) fn recover_durable_if_needed(
        client: &Client,
    ) -> Result<crate::session::index::Recovery, Error> {
        let Some(projection) = INDEXES.attached(client) else {
            return Ok(crate::session::index::Recovery::default());
        };
        projection.recover_durable_if_needed()
    }

    fn groups(&self, by_agent: bool) -> &Groups {
        if by_agent { &self.agents } else { &self.models }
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
        let rank = (counts.rank(), Arc::new(group));
        groups.ranked.insert(rank.clone(), counts);
        self.keys.insert(key.into(), rank);
    }
}

impl projection::Index for Index {
    const SOURCE: &'static str = RollupTable::NAME;
    const KEY: &'static str = RollupTable::NAME;

    fn observes(tables: &[&str]) -> bool {
        tables.contains(&Self::SOURCE)
            || tables.contains(&PointTable::NAME)
            || tables.contains(&BucketTable::NAME)
    }

    fn change_key<'a>(name: &str, key: &'a [u8]) -> Option<Cow<'a, [u8]>> {
        let tag = match name {
            Self::KEY => 0,
            PointTable::NAME => 1,
            BucketTable::NAME => 2,
            _ => return None,
        };
        Some(Cow::Owned([&[tag][..], key].concat()))
    }

    fn reload_without_keys() -> bool {
        true
    }

    fn load(snapshot: &Snapshot) -> Result<Self, Error> {
        let mut index = Self {
            versions: Some(source_versions(snapshot)?),
            common: common::Common::load(snapshot)?,
            ..Self::default()
        };
        index.history.load(snapshot)?;
        let mut after: Option<Vec<u8>> = None;
        loop {
            let page = match crate::skip::page::<RollupTable>(
                snapshot,
                after.as_deref(),
                PAGE_LIMIT,
                "model incidents",
            ) {
                Ok(page) => page,
                Err(Error::UnregisteredTable(_)) => return Ok(index),
                Err(error) => return Err(error),
            };
            after = page.next;
            for row in page.records {
                let key = RollupTable::primary_key(&row);
                index.upsert(key, row);
            }
            if after.is_none() {
                return Ok(index);
            }
        }
    }

    fn update(&mut self, snapshot: &Snapshot, key: &[u8]) -> Result<(), Error> {
        let Some((&tag, key)) = key.split_first() else {
            return Err(Error::Incompatible("empty incident projection key"));
        };
        self.versions = Some(source_versions(snapshot)?);
        if tag == 2 {
            return self.common.update(snapshot, key);
        }
        if tag == 1 {
            return self.history.update(snapshot, key);
        }
        if let Some(rank) = self.keys.remove(key) {
            let (_, group) = &rank;
            let groups = if group.2.is_some() {
                &mut self.agents
            } else {
                &mut self.models
            };
            groups.ranked.remove(&rank);
        }
        match crate::skip::get::<RollupTable>(snapshot, key, "model incidents") {
            Ok(Some(row)) => self.upsert(key.to_vec(), row),
            Ok(None) | Err(Error::UnregisteredTable(_)) => {}
            Err(error) => return Err(error),
        }
        Ok(())
    }
}

fn source_versions(snapshot: &Snapshot) -> Result<ycoding_store::Versions, Error> {
    snapshot
        .versions(&[RollupTable::NAME, PointTable::NAME, BucketTable::NAME])
        .ok_or_else(crate::session::index::recovering)
}

impl Index {
    pub(super) fn current(&self, client: &Client) -> bool {
        self.versions
            .as_ref()
            .is_none_or(|versions| client.versions_current(versions))
    }
    fn rank(
        &self,
        client: &ycoding_store::WeakClient,
        window: Window,
        deadline: Instant,
    ) -> Result<Ranked, Error> {
        if Instant::now() >= deadline {
            return Err(TIMEOUT);
        }
        client.ensure_open()?;
        let Window { from, to, by_agent } = window;
        let mut rows: Vec<_> = if self.history.covers(from) {
            let mut rows: Vec<(Arc<Group>, Counts)> = Vec::new();
            for (group, timeline) in &self.history.groups {
                let counts = timeline.range(from, to);
                if counts.total() == 0 {
                    continue;
                }
                if by_agent {
                    rows.push((group.clone(), counts));
                    continue;
                }
                if let Some((model, previous)) = rows.last_mut()
                    && model.0 == group.0
                    && model.1 == group.1
                {
                    previous.merge(counts);
                    continue;
                }
                rows.push((Arc::new((group.0.clone(), group.1.clone(), None)), counts));
            }
            rows
        } else {
            let client = client.upgrade().ok_or(Error::Closed)?;
            let snapshot = client.background_projection_snapshot()?;
            if self
                .versions
                .as_ref()
                .is_some_and(|v| !v.current(&snapshot))
            {
                return Err(crate::session::index::recovering());
            }
            let totals = Archive {
                snapshot,
                deadline,
                by_agent,
                totals: BTreeMap::new(),
                bytes: 0,
            }
            .range(from, to)?;
            totals
                .into_iter()
                .map(|(group, counts)| (Arc::new(group), counts))
                .collect()
        };
        if Instant::now() >= deadline {
            return Err(TIMEOUT);
        }
        rows.sort_unstable_by(|(a, ac), (b, bc)| ac.rank().cmp(&bc.rank()).then_with(|| a.cmp(b)));
        if Instant::now() >= deadline {
            return Err(TIMEOUT);
        }
        Ok(rows.into())
    }
}

struct Archive {
    snapshot: Snapshot,
    deadline: Instant,
    by_agent: bool,
    totals: BTreeMap<Group, Counts>,
    bytes: usize,
}

impl Archive {
    fn range(mut self, from: i64, to: Option<i64>) -> Result<BTreeMap<Group, Counts>, Error> {
        let first = from.div_euclid(BUCKET_MILLIS) + i64::from(from % BUCKET_MILLIS != 0);
        let last = to.map(|end| end / BUCKET_MILLIS);
        if let Some(start) = first.checked_mul(BUCKET_MILLIS)
            && last.is_none_or(|end| first < end)
        {
            if from < start {
                self.points(from, Some(start))?;
            }
            self.scan::<BucketTable>(first, last, |bucket, by_agent| {
                let key = (
                    bucket.provider_id,
                    bucket.model_id,
                    by_agent.then_some(bucket.agent),
                );
                let counts = Counts {
                    fallbacks: bucket.fallbacks,
                    escalated: bucket.escalated,
                    rejected: bucket.rejected,
                    last: bucket.last,
                };
                (key, counts)
            })?;
            if let Some(end) = to
                && end % BUCKET_MILLIS != 0
            {
                self.points(end - end % BUCKET_MILLIS, Some(end))?;
            }
        } else {
            self.points(from, to)?;
        }
        Ok(self.totals)
    }

    fn points(&mut self, from: i64, to: Option<i64>) -> Result<(), Error> {
        self.scan::<PointTable>(from, to, |point, by_agent| {
            let key = (
                point.provider_id,
                point.model_id,
                by_agent.then_some(point.agent),
            );
            let mut counts = Counts::default();
            counts.add_point(point.kind, point.time_created);
            (key, counts)
        })
    }

    fn scan<T: TableSpec>(
        &mut self,
        from: i64,
        to: Option<i64>,
        row: impl Fn(T::Record, bool) -> (Group, Counts),
    ) -> Result<(), Error> {
        let lower_key = tuple_key(&[KeyPart::I64(from)]);
        let upper_key = to.map(|end| tuple_key(&[KeyPart::I64(end)]));
        let mut after: Option<Vec<u8>> = None;
        loop {
            if Instant::now() >= self.deadline {
                return Err(TIMEOUT);
            }
            let lower = after
                .as_deref()
                .map_or(Bound::Included(lower_key.as_slice()), Bound::Excluded);
            let upper = upper_key
                .as_deref()
                .map_or(Bound::Unbounded, Bound::Excluded);
            let page = self.snapshot.scan_each::<T>(lower, upper, PAGE_LIMIT)?;
            let done = page.len() < PAGE_LIMIT;
            after = page.last().map(|(key, _)| key.clone());
            for (stored, record) in page {
                let Ok(record) = record else {
                    crate::skip::report(
                        "model incidents",
                        &crate::skip::item(&stored),
                        crate::skip::UNREADABLE,
                    );
                    continue;
                };
                let (key, counts) = row(record, self.by_agent);
                if !self.totals.contains_key(&key) {
                    self.bytes += group_bytes(&key) + size_of::<Counts>() + 64;
                    if self.bytes > 16 * 1024 * 1024 {
                        return Err(crate::session::index::recovering());
                    }
                }
                self.totals.entry(key).or_default().merge(counts);
            }
            if done {
                return Ok(());
            }
        }
    }
}
