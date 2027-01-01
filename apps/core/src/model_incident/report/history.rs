use super::*;
use ycoding_store::IndexOrder;

const HISTORY_LIMIT: usize = 32_768;
const HISTORY_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone)]
pub(super) struct Timeline {
    first: i64,
    counts: Counts,
    children: Option<[Arc<Self>; 2]>,
}

impl Timeline {
    fn point(time: i64, kind: i64) -> Self {
        let mut counts = Counts::default();
        counts.add_point(kind, time);
        Self {
            first: time,
            counts,
            children: None,
        }
    }

    fn split(&self) -> u32 {
        (self.first ^ self.counts.last).leading_zeros()
    }

    fn insert(&mut self, time: i64, kind: i64) {
        let split = self.split();
        if (time ^ self.first).leading_zeros() < split {
            let old = Arc::new(self.clone());
            let point = Arc::new(Self::point(time, kind));
            self.children = Some(if time < self.first {
                [point, old]
            } else {
                [old, point]
            });
        } else if let Some(children) = &mut self.children {
            let side = ((time >> (63 - split)) & 1) as usize;
            Arc::make_mut(&mut children[side]).insert(time, kind);
        }
        self.first = self.first.min(time);
        self.counts.add_point(kind, time);
    }

    fn remove(&mut self, time: i64, kind: i64) {
        let split = self.split();
        if let Some(children) = &mut self.children {
            let side = ((time >> (63 - split)) & 1) as usize;
            let child = Arc::make_mut(&mut children[side]);
            child.remove(time, kind);
            if child.counts.total() == 0 {
                *self = (*children[1 - side]).clone();
                return;
            }
            self.first = children[0].first;
            self.counts.last = children[1].counts.last;
        }
        match kind {
            KIND_FALLBACK => self.counts.fallbacks -= 1,
            KIND_ESCALATED => self.counts.escalated -= 1,
            _ => self.counts.rejected -= 1,
        }
    }

    pub(super) fn range(&self, from: i64, to: Option<i64>) -> Counts {
        if self.counts.last < from || to.is_some_and(|end| self.first >= end) {
            return Counts::default();
        }
        if self.first >= from && to.is_none_or(|end| self.counts.last < end) {
            return self.counts;
        }
        let children = self
            .children
            .as_ref()
            .expect("partially covered time interval");
        let mut result = children[0].range(from, to);
        result.merge(children[1].range(from, to));
        result
    }
}

#[derive(Clone)]
struct Sample {
    time: i64,
    kind: i64,
    group: Arc<Group>,
}

impl Sample {
    fn weight(&self, key: &[u8]) -> usize {
        let nodes = 2 * (size_of::<Timeline>() + 2 * size_of::<usize>());
        let entries =
            2 * (size_of::<(Arc<[u8]>, Sample)>() + size_of::<(Arc<Group>, Arc<Timeline>)>());
        nodes + entries + 2 * size_of::<usize>() + key.len() + group_bytes(&self.group)
    }
}

#[derive(Clone, Default)]
pub(super) struct History {
    pub(super) groups: CowBTreeMap<Arc<Group>, Arc<Timeline>>,
    samples: CowBTreeMap<Arc<[u8]>, Sample>,
    bytes: usize,
    omitted_through: Option<i64>,
}

impl History {
    pub(super) fn covers(&self, from: i64) -> bool {
        self.omitted_through.is_none_or(|cutoff| from > cutoff)
    }

    pub(super) fn insert(&mut self, key: Arc<[u8]>, group: Arc<Group>, time: i64, kind: i64) {
        if !self.covers(time) {
            return;
        }
        let sample = Sample {
            time,
            kind,
            group: group.clone(),
        };
        let weight = sample.weight(&key);
        if weight > HISTORY_BYTES {
            self.omitted_through = Some(time);
            return;
        }
        self.bytes += weight;

        self.samples.insert(key, sample);
        match self.groups.get_mut(&group) {
            Some(timeline) => Arc::make_mut(timeline).insert(time, kind),
            None => {
                self.groups
                    .insert(group, Arc::new(Timeline::point(time, kind)));
            }
        }
        while self.samples.len() > HISTORY_LIMIT || self.bytes > HISTORY_BYTES {
            let (key, oldest) = self.samples.first_key_value().expect("retained incident");
            let key = key.clone();
            self.omitted_through = self.omitted_through.max(Some(oldest.time));
            self.remove(&key);
        }
    }

    pub(super) fn remove(&mut self, key: &[u8]) {
        let Some(sample) = self.samples.remove(key) else {
            return;
        };
        self.bytes -= sample.weight(key);

        let timeline = self.groups.get_mut(&sample.group).expect("retained group");
        if timeline.counts.total() == 1 {
            self.groups.remove(&sample.group);
            return;
        }
        Arc::make_mut(timeline).remove(sample.time, sample.kind);
    }

    pub(super) fn update(&mut self, snapshot: &Snapshot, key: &[u8]) -> Result<(), Error> {
        self.remove(key);
        if let Some(row) = crate::skip::get::<PointTable>(snapshot, key, "model incidents")? {
            self.insert(
                Arc::from(key),
                Arc::new((row.provider_id, row.model_id, Some(row.agent))),
                row.time_created,
                row.kind,
            );
        }
        Ok(())
    }

    fn load_readable(&mut self, snapshot: &Snapshot) -> Result<(), Error> {
        let rows = crate::skip::all::<PointTable>(snapshot, "model incidents")?;
        *self = Self::default();
        for row in rows.into_iter().rev() {
            let key = PointTable::primary_key(&row);
            self.insert(
                key.into(),
                Arc::new((row.provider_id, row.model_id, Some(row.agent))),
                row.time_created,
                row.kind,
            );
            if self.omitted_through.is_some() {
                break;
            }
        }
        Ok(())
    }

    pub(super) fn load(&mut self, snapshot: &Snapshot) -> Result<(), Error> {
        let mut before: Option<Vec<u8>> = None;
        loop {
            let upper = before.as_deref().map_or(Bound::Unbounded, Bound::Excluded);
            let rows = match snapshot.scan_ordered::<PointTable>(
                Bound::Unbounded,
                upper,
                IndexOrder::Descending,
                PAGE_LIMIT,
            ) {
                Ok(rows) => rows,
                Err(Error::UnregisteredTable(_)) => return Ok(()),
                Err(error) if error.stops_start() => return Err(error),
                Err(_) => return self.load_readable(snapshot),
            };
            let done = rows.len() < PAGE_LIMIT;
            before = rows.last().map(PointTable::primary_key);
            for row in rows {
                let key = PointTable::primary_key(&row);
                self.insert(
                    key.into(),
                    Arc::new((row.provider_id, row.model_id, Some(row.agent))),
                    row.time_created,
                    row.kind,
                );
                if self.omitted_through.is_some() {
                    return Ok(());
                }
            }
            if done {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group() -> Arc<Group> {
        Arc::new(("provider".into(), "model".into(), Some("agent".into())))
    }

    #[test]
    fn time_counters_survive_out_of_order_updates_and_retain_the_previous_generation() {
        let mut history = History::default();
        let group = group();
        for (id, time) in [10, 0, i64::MAX, 10, 99, 2, 3].into_iter().enumerate() {
            history.insert(Arc::from([id as u8]), group.clone(), time, KIND_FALLBACK);
        }
        let previous = history.clone();
        for id in [2, 3, 5] {
            history.remove(&[id]);
        }
        let original = previous.groups.get(&group).unwrap();
        let current = history.groups.get(&group).unwrap();
        assert_eq!(original.range(0, None).fallbacks, 7);
        assert_eq!(original.range(0, None).last, i64::MAX);
        assert_eq!(original.range(10, Some(11)).fallbacks, 2);
        assert_eq!(current.range(10, Some(11)).fallbacks, 1);
        assert_eq!(current.range(0, None).last, 99);
        assert_eq!(current.range(0, Some(10)).last, 3);
        assert_eq!(current.range(1, Some(3)).total(), 0);
        for id in [0, 1, 4, 6] {
            history.remove(&[id]);
        }
        assert!(history.groups.is_empty());
        assert_eq!(history.bytes, 0);
    }

    #[test]
    fn recent_history_respects_both_caps_and_marks_split_timestamps_incomplete() {
        let mut history = History::default();
        let group = group();
        for i in 0..=HISTORY_LIMIT {
            history.insert(
                Arc::from(i.to_be_bytes()),
                group.clone(),
                10,
                KIND_ESCALATED,
            );
        }
        assert!(history.bytes <= HISTORY_BYTES);
        assert!(history.samples.len() <= HISTORY_LIMIT);
        assert!(!history.covers(10));
        history.insert(Arc::from([255]), group, 11, KIND_ESCALATED);
        assert!(history.covers(11));
        assert_eq!(
            history
                .groups
                .values()
                .next()
                .unwrap()
                .range(11, None)
                .escalated,
            1
        );
        let oversized = Arc::new((
            "provider".into(),
            "m".repeat(HISTORY_BYTES).into(),
            Some("agent".into()),
        ));
        let retained = history.bytes;
        history.insert(Arc::from([255, 1]), oversized, 12, KIND_ESCALATED);
        assert_eq!(history.bytes, retained);
        assert!(!history.covers(12));
    }

    #[compio::test]
    async fn isolation_incident_late_archive_fill_cannot_mix_source_generations() {
        let _alone = super::super::windows::alone().await;
        use ycoding_store::{Metadata, Options, Store, model_incident::Point, native};
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([64; 16], 1),
        )
        .unwrap();
        let point = Point {
            time_created: 13,
            id: "inc_late".into(),
            kind: KIND_FALLBACK,
            provider_id: "provider".into(),
            model_id: "model".into(),
            agent: "agent".into(),
        };
        let key = PointTable::primary_key(&point);
        store
            .submit(move |tx| PointTable::put(tx, &point))
            .unwrap()
            .await
            .unwrap();
        let load =
            || <Index as projection::Index>::load(&store.projection_snapshot().unwrap()).unwrap();
        let mut captured = load();
        captured.history.remove(&key);
        captured.history.omitted_through = Some(13);
        let captured = Arc::new(captured);
        let window = Window {
            from: 12,
            to: Some(14),
            by_agent: true,
        };
        store
            .submit(move |tx| tx.delete::<PointTable>(&key))
            .unwrap()
            .await
            .unwrap();
        let current = Arc::new(load());
        let late = captured.page(&store.client(), window, 0, 1).await;
        let (total, rows) = current.page(&store.client(), window, 0, 1).await.unwrap();
        assert_eq!((total, rows.len()), (0, 0));
        assert_eq!(store.active_snapshots(), 0);
        assert!(
            matches!(late, Err(crate::model_incident::Error::Store(ref error)) if crate::session::index::is_recovering(error)),
            "an obsolete generation ranked a different archive version: {:?}",
            late.map(|(total, _)| total)
        );
    }

    #[compio::test]
    async fn archived_windows_coalesce_pages_and_release_the_snapshot() {
        let _alone = super::super::windows::alone().await;
        use ycoding_store::{
            Metadata, Options, Store,
            model_incident::{Bucket, Point},
            native::{self, DatabaseKind},
        };
        let store = Store::disposable(
            Options::core(),
            native::catalog(DatabaseKind::Core),
            Metadata::new([7; 16], 1),
        )
        .unwrap();
        store
            .submit(|tx| {
                for time in [1, 2, 2 * BUCKET_MILLIS, 2 * BUCKET_MILLIS + 1] {
                    PointTable::put(
                        tx,
                        &Point {
                            time_created: time,
                            id: format!("inc_{time}").into(),
                            kind: KIND_FALLBACK,
                            provider_id: "provider".into(),
                            model_id: "model".into(),
                            agent: "agent".into(),
                        },
                    )?;
                }
                BucketTable::put(
                    tx,
                    &Bucket {
                        bucket: 1,
                        provider_id: "provider".into(),
                        model_id: "model".into(),
                        agent: "agent".into(),
                        fallbacks: 0,
                        escalated: 3,
                        rejected: 0,
                        last: BUCKET_MILLIS + 20,
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();
        let reads = store.read_statement(usize::MAX);
        let index = Arc::new(Index {
            history: History {
                omitted_through: Some(2),
                ..History::default()
            },
            ..Index::default()
        });
        let window = Window {
            from: 2,
            to: Some(2 * BUCKET_MILLIS + 1),
            by_agent: true,
        };
        let limited = store.read_statement(1);
        assert!(index.page(limited.client(), window, 0, 1).await.is_err());
        assert_eq!(limited.usage().rows, 1);
        assert_eq!(store.active_snapshots(), 0);
        let pages = futures_util::future::join_all(
            (0..12).map(|offset| index.page(reads.client(), window, offset, 1)),
        )
        .await;
        for (offset, page) in pages.into_iter().enumerate() {
            let (total, rows) = page.unwrap();
            assert_eq!(total, 1);
            if offset == 0 {
                let counts = rows[0].1;
                assert_eq!(
                    (counts.fallbacks, counts.escalated, counts.last),
                    (2, 3, 2 * BUCKET_MILLIS)
                );
            } else {
                assert!(rows.is_empty());
            }
        }
        assert_eq!(reads.usage().rows, 3);
        assert_eq!(store.active_snapshots(), 0);
    }
}
