use super::*;
use ycoding_store::model_incident::Bucket;

const DAY: i64 = 24 * BUCKET_MILLIS;
const MAX_BYTES: usize = 3 * 1024 * 1024;

#[derive(Clone, Default)]
struct Aggregate {
    counts: Counts,
    latest: CowBTreeMap<(i64, Arc<[u8]>), ()>,
}

#[derive(Clone, Default)]
struct Board {
    groups: Groups,
    totals: CowBTreeMap<Arc<Group>, Aggregate>,
}

impl Board {
    fn change(&mut self, key: Arc<[u8]>, group: Arc<Group>, row: &Bucket, sign: i64) {
        let mut total = self.totals.remove(&group).unwrap_or_default();
        let counts = &mut total.counts;
        if counts.total() != 0 {
            self.groups.ranked.remove(&(counts.rank(), group.clone()));
        }
        counts.fallbacks += sign * row.fallbacks;
        counts.escalated += sign * row.escalated;
        counts.rejected += sign * row.rejected;
        if sign == 1 {
            total.latest.insert((row.last, key), ());
        } else {
            total.latest.remove(&(row.last, key));
        }
        if let Some(((last, _), _)) = total.latest.last_key_value() {
            counts.last = *last;
            self.groups
                .ranked
                .insert((counts.rank(), group.clone()), *counts);
            self.totals.insert(group, total);
        }
    }
}

#[derive(Clone)]
struct Frame {
    first: i64,
    end: Option<i64>,
    models: Board,
    agents: Board,
}

#[derive(Clone, Default)]
pub(super) struct Common {
    frames: Vec<Frame>,
    rows: CowBTreeMap<Arc<[u8]>, Arc<Bucket>>,
    hours: CowBTreeMap<i64, usize>,
    pub(super) bytes: usize,
    hour: i64,
}

impl Common {
    fn hour() -> i64 {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        now.as_millis() as i64 / BUCKET_MILLIS
    }

    pub(super) fn load(snapshot: &Snapshot) -> Result<Self, Error> {
        let hour = Self::hour();
        let tomorrow = hour - hour % 24 + 24;
        let mut index = Self {
            hour,
            ..Self::default()
        };
        for days in [7, 30] {
            for end in [Some(tomorrow), None] {
                index.frames.push(Frame {
                    first: end.unwrap_or(hour) - days * (DAY / BUCKET_MILLIS),
                    end,
                    models: Board::default(),
                    agents: Board::default(),
                });
            }
        }
        let start = tuple_key(&[KeyPart::I64(hour - 30 * 24 - 1)]);
        let mut lower = Bound::Included(start);
        loop {
            let page = match snapshot.scan_each::<BucketTable>(
                lower.as_ref().map(Vec::as_slice),
                Bound::Unbounded,
                PAGE_LIMIT,
            ) {
                Err(Error::UnregisteredTable(_)) => return Ok(Self::default()),
                result => result?,
            };
            let done = page.len() < PAGE_LIMIT;
            for (key, row) in page {
                lower = Bound::Excluded(key.clone());
                let Ok(row) = row else {
                    crate::skip::report(
                        "model incidents",
                        &crate::skip::item(&key),
                        crate::skip::UNREADABLE,
                    );
                    continue;
                };
                index.change(Arc::from(key.as_slice()), Arc::new(row), 1);
                if index.frames.is_empty() {
                    return Ok(index);
                }
            }
            if done {
                return Ok(index);
            }
        }
    }

    fn change(&mut self, key: Arc<[u8]>, row: Arc<Bucket>, sign: i64) {
        let hour = row.bucket;
        let agent = Arc::new((
            row.provider_id.clone(),
            row.model_id.clone(),
            Some(row.agent.clone()),
        ));
        let model = Arc::new((row.provider_id.clone(), row.model_id.clone(), None));
        let weight = key.len()
            + size_of::<Bucket>()
            + group_bytes(&agent)
            + 256
            + self
                .frames
                .iter()
                .filter(|frame| hour >= frame.first && frame.end.is_none_or(|end| hour < end))
                .count()
                * (group_bytes(&agent)
                    + group_bytes(&model)
                    + 2 * (size_of::<Aggregate>() + size_of::<Counts>() + 192));
        if sign == 1 {
            if self.bytes + weight > MAX_BYTES {
                *self = Self {
                    hour: self.hour,
                    ..Self::default()
                };
                return;
            }
            self.bytes += weight;
            self.rows.insert(key.clone(), row.clone());
            let count = self.hours.get(&hour).copied().unwrap_or(0);
            self.hours.insert(hour, count + 1);
        } else {
            self.bytes -= weight;
            let count = self.hours.get_mut(&hour).expect("indexed incident hour");
            *count -= 1;
            if *count == 0 {
                self.hours.remove(&hour);
            }
        }
        for frame in &mut self.frames {
            if hour >= frame.first && frame.end.is_none_or(|end| hour < end) {
                frame.models.change(key.clone(), model.clone(), &row, sign);
                frame.agents.change(key.clone(), agent.clone(), &row, sign);
            }
        }
    }

    pub(super) fn update(&mut self, snapshot: &Snapshot, key: &[u8]) -> Result<(), Error> {
        if self.hour != Self::hour() {
            *self = Self::load(snapshot)?;
            return Ok(());
        }
        if self.frames.is_empty() {
            return Ok(());
        }
        if let Some(old) = self.rows.remove(key) {
            self.change(key.into(), old, -1);
        }
        if let Some(row) = crate::skip::get::<BucketTable>(snapshot, key, "model incidents")?
            && row.bucket >= self.hour - 30 * 24 - 1
        {
            self.change(key.into(), Arc::new(row), 1);
        }
        Ok(())
    }

    pub(super) fn page(&self, window: Window, offset: usize, limit: usize) -> Option<Page> {
        if window.from / BUCKET_MILLIS < self.hour - 30 * 24 - 1 {
            return None;
        }
        for frame in &self.frames {
            if window.to != frame.end.map(|hour| hour * BUCKET_MILLIS) {
                continue;
            }
            let actual = window.from / BUCKET_MILLIS;
            let lo = actual.min(frame.first);
            let hi = (actual + i64::from(window.from % BUCKET_MILLIS != 0)).max(frame.first);
            if self.hours.range(lo..hi).next().is_some() {
                continue;
            }
            let board = if window.by_agent {
                &frame.agents
            } else {
                &frame.models
            };
            return Some(board.groups.page(offset, limit));
        }
        None
    }
}
