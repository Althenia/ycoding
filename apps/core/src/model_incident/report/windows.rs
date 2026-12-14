use super::*;
use crate::exec::TaskError;
use crate::model_incident::{Error as ReportError, REPORT_LIMIT};
use async_lock::Semaphore;
use futures_channel::oneshot;
use std::{
    collections::VecDeque,
    sync::{Mutex, PoisonError},
};

const WINDOW_LIMIT: usize = 32;
const WINDOW_BYTES: usize = 4 * 1024 * 1024;
const WAITERS: usize = 64;
static RESIDENT: Semaphore = Semaphore::new(2);
static ARCHIVE: Semaphore = Semaphore::new(1);

pub(super) type Ranked = Arc<[(Arc<Group>, Counts)]>;
type Reply = Result<Ranked, ReportError>;
type Waiter = oneshot::Sender<Reply>;

struct Entry {
    window: Window,
    rows: Ranked,
    bytes: usize,
}

impl Entry {
    fn new(window: Window, rows: Ranked) -> Self {
        let bytes = size_of::<Entry>()
            + size_of_val(rows.as_ref())
            + rows
                .iter()
                .map(|(group, _)| group_bytes(group))
                .sum::<usize>();
        Self {
            window,
            rows,
            bytes,
        }
    }
}

#[derive(Default)]
struct Cache {
    entries: VecDeque<Entry>,
    bytes: usize,
    pending: Vec<(Window, Vec<Waiter>)>,
}

impl Cache {
    fn publish(&mut self, entry: Entry) -> Vec<Entry> {
        let mut evicted = Vec::new();
        let bytes = entry.bytes;
        if bytes > WINDOW_BYTES {
            return vec![entry];
        }
        while self.entries.len() >= WINDOW_LIMIT || self.bytes + bytes > WINDOW_BYTES {
            let old = self.entries.pop_front().expect("nonempty incident cache");
            self.bytes -= old.bytes;
            evicted.push(old);
        }
        self.entries.push_back(entry);
        self.bytes += bytes;
        evicted
    }

    fn lookup(&mut self, window: Window) -> Option<Ranked> {
        let index = self
            .entries
            .iter()
            .position(|entry| entry.window == window)?;
        let entry = self.entries.remove(index)?;
        let rows = entry.rows.clone();
        self.entries.push_back(entry);
        Some(rows)
    }

    fn take(&mut self, window: Window) -> Vec<Waiter> {
        let index = self
            .pending
            .iter()
            .position(|(key, _)| *key == window)
            .expect("active incident ranking");
        self.pending.swap_remove(index).1
    }
}

#[derive(Default)]
pub(super) struct Windows(Mutex<Cache>);

impl Clone for Windows {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl Windows {
    fn lock(&self) -> std::sync::MutexGuard<'_, Cache> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn page(rows: &Ranked, offset: usize, limit: usize) -> Page {
    let slice = rows.get(offset..).unwrap_or_default();
    (
        rows.len(),
        slice
            .iter()
            .take(limit)
            .map(|(group, counts)| ((**group).clone(), *counts))
            .collect(),
    )
}

impl Index {
    pub(in crate::model_incident) async fn page(
        self: &Arc<Self>,
        client: &Client,
        window: Window,
        offset: usize,
        limit: usize,
    ) -> Result<Page, ReportError> {
        if window.to == Some(window.from) {
            return Ok((0, Vec::new()));
        }
        if window.from == 0 && window.to.is_none() {
            let groups = self.groups(window.by_agent);
            if offset >= groups.ranked.len() {
                return Ok((groups.ranked.len(), Vec::new()));
            }
            if offset <= REPORT_LIMIT as usize {
                return Ok(groups.page(offset, limit));
            }
        }
        let deadline = Instant::now() + RANK_TIMEOUT;
        let (permit, receive) = {
            let mut cache = self.cache.lock();
            if let Some(rows) = cache.lookup(window) {
                drop(cache);
                return Ok(page(&rows, offset, limit));
            }
            let (send, receive) = oneshot::channel();
            let permit = if let Some((_, waiters)) =
                cache.pending.iter_mut().find(|(key, _)| *key == window)
            {
                waiters.retain(|w| !w.is_canceled());
                if waiters.len() >= WAITERS {
                    return Err(Error::QueueFull.into());
                }
                waiters.push(send);
                None
            } else {
                let jobs = if self.history.covers(window.from)
                    || (window.from == 0 && window.to.is_none())
                {
                    &RESIDENT
                } else {
                    &ARCHIVE
                };
                let permit = jobs.try_acquire().ok_or(Error::QueueFull)?;
                cache.pending.push((window, vec![send]));
                Some(permit)
            };
            (permit, receive)
        };
        if let Some(permit) = permit {
            let index = self.clone();
            let client = client.downgrade();
            if crate::exec::submit_projection(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    index.rank(&client, window, deadline)
                }))
                .map(|outcome| outcome.map_err(Arc::new));
                let entry = match &result {
                    Ok(Ok(rows)) => Some(Entry::new(window, rows.clone())),
                    _ => None,
                };
                let (waiters, evicted) = {
                    let mut cache = index.cache.lock();
                    (cache.take(window), entry.map(|entry| cache.publish(entry)))
                };
                drop(evicted);
                drop(permit);
                for waiter in waiters {
                    let _ = waiter.send(match &result {
                        Ok(Ok(rows)) => Ok(rows.clone()),
                        Err(_) => Err(ReportError::Worker(TaskError::Panicked)),
                        Ok(Err(error)) => Err(Error::Record(Box::new(error.clone())).into()),
                    });
                }
            })
            .is_err()
            {
                let waiters = self.cache.lock().take(window);
                for waiter in waiters {
                    let _ = waiter.send(Err(ReportError::Worker(TaskError::Overloaded)));
                }
            }
        }
        let rows = crate::exec::timeout_at(deadline, receive)
            .await
            .map_err(|_| TIMEOUT)?
            .map_err(|_| Error::Closed)??;
        Ok(page(&rows, offset, limit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group() -> Arc<Group> {
        Arc::new(("provider".into(), "model".into(), Some("agent".into())))
    }

    #[test]
    fn a_late_fill_cannot_populate_the_next_generation_and_ranks_are_bounded() {
        let previous = Index::default();
        let next = previous.clone();
        let mut cache = previous.cache.lock();
        let rows: Ranked = Arc::from([(group(), Counts::default())]);
        for from in 1..=WINDOW_LIMIT as i64 + 1 {
            cache.publish(Entry::new(
                Window {
                    from,
                    to: None,
                    by_agent: true,
                },
                rows.clone(),
            ));
        }
        assert_eq!(cache.entries.len(), WINDOW_LIMIT);
        assert!(cache.entries.iter().all(|entry| entry.window.from != 1));
        let hit = Window {
            from: 2,
            to: None,
            by_agent: true,
        };
        assert!(Arc::ptr_eq(&cache.lookup(hit).unwrap(), &rows));
        cache.publish(Entry::new(Window { from: 50, ..hit }, rows.clone()));
        assert!(cache.lookup(Window { from: 3, ..hit }).is_none());
        assert!(cache.lookup(hit).is_some());
        let heavy = Arc::new(("provider".into(), "x".repeat(WINDOW_BYTES / 2).into(), None));
        for from in [51, 52] {
            cache.publish(Entry::new(
                Window { from, ..hit },
                Arc::from([(heavy.clone(), Counts::default())]),
            ));
        }
        assert_eq!(cache.entries.len(), 1);
        assert!(cache.lookup(Window { from: 52, ..hit }).is_some());
        let large = Arc::new(("provider".into(), "x".repeat(WINDOW_BYTES).into(), None));
        let window = Window {
            from: 1,
            to: None,
            by_agent: false,
        };
        cache.publish(Entry::new(window, Arc::from([(large, Counts::default())])));
        assert!(cache.bytes <= WINDOW_BYTES);
        assert!(cache.entries.iter().all(|entry| entry.window != window));
        assert!(next.cache.lock().entries.is_empty());
    }
}
