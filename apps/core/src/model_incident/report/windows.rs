use super::*;
use crate::exec::TaskError;
use crate::model_incident::Error as ReportError;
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

/// The places above belong to the whole process, so tests that rank take turns.
#[cfg(test)]
pub(super) async fn alone() -> async_lock::MutexGuard<'static, ()> {
    static TURN: async_lock::Mutex<()> = async_lock::Mutex::new(());
    TURN.lock().await
}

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
    reserved: usize,
    pending: Vec<(Window, Vec<Waiter>)>,
}

impl Cache {
    fn publish(&mut self, entry: Entry) -> Vec<Entry> {
        let mut evicted = Vec::new();
        let bytes = entry.bytes;
        if bytes + self.reserved > WINDOW_BYTES {
            return vec![entry];
        }
        while self.entries.len() >= WINDOW_LIMIT
            || self.bytes + bytes + self.reserved > WINDOW_BYTES
        {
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
    #[cfg(test)]
    pub(in crate::model_incident) async fn page(
        self: &Arc<Self>,
        client: &Client,
        window: Window,
        offset: usize,
        limit: usize,
    ) -> Result<Page, ReportError> {
        self.page_until(client, window, offset, limit, Instant::now() + RANK_TIMEOUT)
            .await
    }

    pub(in crate::model_incident) async fn page_until(
        self: &Arc<Self>,
        client: &Client,
        window: Window,
        offset: usize,
        limit: usize,
        deadline: Instant,
    ) -> Result<Page, ReportError> {
        if Instant::now() >= deadline {
            return Err(TIMEOUT.into());
        }
        if window.to == Some(window.from) {
            return Ok((0, Vec::new()));
        }
        if window.from == 0 && window.to.is_none() {
            return Ok(self.groups(window.by_agent).page(offset, limit));
        }
        if let Some(page) = self.common.page(window, offset, limit) {
            return Ok(page);
        }
        let (permit, receive) = {
            let mut cache = self.cache.lock();
            cache.reserved = self.common.bytes;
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
                        Ok(Err(error)) if crate::session::index::is_recovering(error) => {
                            Err(TIMEOUT.into())
                        }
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
        if Instant::now() >= deadline {
            return Err(TIMEOUT.into());
        }
        Ok(page(&rows, offset, limit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_incident::{ReportInput, Service};
    use ycoding_store::{Metadata, Options, Store, model_incident::Point, native};

    fn group() -> Arc<Group> {
        Arc::new(("provider".into(), "model".into(), Some("agent".into())))
    }

    #[compio::test]
    async fn isolation_incident_one_deadline_includes_projection_and_ranking() {
        let _alone = super::alone().await;
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([62; 16], 1),
        )
        .unwrap();
        let service = Service::new(store.client());
        let prior = service.reports.ready().await.unwrap();
        let input = ReportInput {
            group: ycoding_schema::model_incident::Group("agent".into()),
            from: Some(1),
            to: Some(4),
            offset: None,
            limit: None,
        };
        let mut report = std::pin::pin!(service.report(input.clone()));
        service.reports.with_updates_held(|| {
            store
                .submit(|tx| {
                    PointTable::put(
                        tx,
                        &Point {
                            time_created: 2,
                            id: "inc_deadline".into(),
                            kind: KIND_FALLBACK,
                            provider_id: "provider".into(),
                            model_id: "model".into(),
                            agent: "agent".into(),
                        },
                    )
                })
                .unwrap()
                .wait()
                .unwrap();
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(report.as_mut().poll(&mut cx).is_pending());
        });
        let resume = Instant::now() + Duration::from_secs(2);
        let next = service.reports.ready().await.unwrap();
        assert!(!Arc::ptr_eq(&prior, &next));
        crate::exec::sleep_until(resume).await;
        let expired = report.await;
        let current = service.report(input).await.unwrap();
        assert_eq!(current.groups.get(), 1);
        assert_eq!(current.rows[0].fallbacks.get(), 1);
        assert!(
            matches!(expired, Err(ReportError::Store(ref error)) if crate::session::index::is_recovering(error)),
            "an overdue projection waiter received a new ranking budget: {expired:?}"
        );
    }

    #[compio::test]
    async fn isolation_incident_ready_index_still_answers_after_a_later_save() {
        let _alone = super::alone().await;
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([68; 16], 1),
        )
        .unwrap();
        let write = |id: &'static str, model: &'static str| {
            store
                .submit(move |tx| {
                    PointTable::put(
                        tx,
                        &Point {
                            time_created: 2,
                            id: id.into(),
                            kind: KIND_FALLBACK,
                            provider_id: "provider".into(),
                            model_id: model.into(),
                            agent: "agent".into(),
                        },
                    )
                })
                .unwrap()
        };
        write("inc_saved", "model").await.unwrap();
        let service = Service::new(store.client());
        let ready = service.reports.ready().await.unwrap();
        write("inc_later", "later").await.unwrap();
        let window = Window {
            from: 1,
            to: Some(4),
            by_agent: true,
        };

        let (total, _) = ready
            .page(&store.client(), window, 0, 10)
            .await
            .expect("a later save does not take the list away");

        assert_eq!(total, 1);
    }

    #[compio::test]
    async fn isolation_incident_report_answers_from_the_ready_list_and_the_next_one_has_the_save() {
        let _alone = super::alone().await;
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([66; 16], 1),
        )
        .unwrap();
        store
            .submit(|tx| {
                PointTable::put(
                    tx,
                    &Point {
                        time_created: 2,
                        id: "inc_initial".into(),
                        kind: KIND_FALLBACK,
                        provider_id: "provider".into(),
                        model_id: "model".into(),
                        agent: "agent".into(),
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();
        let service = Service::new(store.client());
        let prior = service.reports.ready().await.unwrap();
        let input = ReportInput {
            group: ycoding_schema::model_incident::Group("agent".into()),
            from: Some(1),
            to: Some(4),
            offset: None,
            limit: None,
        };
        let mut report = std::pin::pin!(service.report(input.clone()));
        let mut answered = std::task::Poll::Pending;
        service.reports.with_updates_held(|| {
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            answered = report.as_mut().poll(&mut cx);
            store
                .submit(|tx| {
                    PointTable::put(
                        tx,
                        &Point {
                            time_created: 3,
                            id: "inc_concurrent".into(),
                            kind: KIND_FALLBACK,
                            provider_id: "provider".into(),
                            model_id: "model".into(),
                            agent: "agent".into(),
                        },
                    )
                })
                .unwrap()
                .wait()
                .unwrap();
        });
        let next = service.reports.ready().await.unwrap();
        assert!(!Arc::ptr_eq(&prior, &next));
        let result = match answered {
            std::task::Poll::Ready(result) => result,
            std::task::Poll::Pending => report.await,
        }
        .expect("a report answers from the list that was ready when it was asked");
        assert_eq!(result.groups.get(), 1);
        assert_eq!(result.rows[0].fallbacks.get(), 1);
        let next = service.report(input).await.unwrap();
        assert_eq!(next.rows[0].fallbacks.get(), 2);
    }

    #[compio::test]
    async fn isolation_incident_report_answers_while_a_commit_is_still_running() {
        let _alone = super::alone().await;
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([67; 16], 1),
        )
        .unwrap();
        let service = Service::new(store.client());
        service.reports.ready().await.unwrap();
        let hold = || {
            let (entered, started) = std::sync::mpsc::channel();
            let (release, held) = std::sync::mpsc::channel::<()>();
            let receipt = store
                .submit(move |_| {
                    let _ = entered.send(());
                    let _ = held.recv_timeout(Duration::from_secs(10));
                    Ok(())
                })
                .unwrap();
            (started, release, receipt)
        };
        let (idle, resume, first) = hold();
        idle.recv().unwrap();
        let written = store
            .submit(|tx| {
                tx.put::<ycoding_store::resources::ShellTable>(&ycoding_store::resources::Shell {
                    id: "shl_held".into(),
                    session_id: None,
                    pid: 1,
                    process_started: None,
                    owner_pid: 1,
                    owner_started: "now".into(),
                    notice_pending: 0,
                    time_created: 1,
                    time_lost: None,
                    start_seq: -1,
                })
            })
            .unwrap();
        let (committing, release, last) = hold();
        resume.send(()).unwrap();
        committing.recv().unwrap();
        let early = crate::exec::timeout_at(
            Instant::now() + Duration::from_millis(300),
            service.report(ReportInput {
                group: ycoding_schema::model_incident::Group("agent".into()),
                from: Some(1),
                to: Some(4),
                offset: None,
                limit: None,
            }),
        )
        .await;
        release.send(()).unwrap();
        first.await.unwrap();
        written.await.unwrap();
        last.await.unwrap();
        assert_eq!(early.unwrap().unwrap().groups.get(), 0);
    }

    #[compio::test]
    async fn isolation_incident_deep_all_time_page_does_not_copy_the_ranking() {
        let _alone = super::alone().await;
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([65; 16], 1),
        )
        .unwrap();
        store
            .submit(|tx| {
                for id in (0..521).rev() {
                    RollupTable::insert(
                        tx,
                        &Rollup {
                            by_agent: 0,
                            provider_id: "provider".into(),
                            model_id: format!("model-{id:03}").into(),
                            agent: "".into(),
                            fallbacks: 1,
                            escalated: 0,
                            rejected: 0,
                            last: 5,
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        let service = Service::new(store.client());
        let ready = service.reports.ready().await.unwrap();
        let before = ready.cache.lock().bytes;
        let result = service
            .report(ReportInput {
                group: ycoding_schema::model_incident::Group("model".into()),
                from: None,
                to: None,
                offset: Some(519),
                limit: Some(3),
            })
            .await
            .unwrap();
        assert_eq!(result.groups.get(), 521);
        assert_eq!(result.rows.len(), 2);
        assert_eq!(result.rows[0].model_id.as_str(), Some("model-519"));
        assert_eq!(result.rows[1].model_id.as_str(), Some("model-520"));
        assert_eq!(
            ready.cache.lock().bytes,
            before,
            "deep all-time page retained a duplicate ranking"
        );
    }

    #[compio::test]
    async fn isolation_incident_overloaded_window_releases_cancelled_waiters_and_keeps_siblings_readable()
     {
        let _alone = super::alone().await;
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([63; 16], 1),
        )
        .unwrap();
        let mut index = Index::default();
        let rollup = Rollup {
            by_agent: 0,
            provider_id: "provider".into(),
            model_id: "model".into(),
            agent: "".into(),
            fallbacks: 1,
            escalated: 0,
            rejected: 0,
            last: 5,
        };
        index.upsert(RollupTable::primary_key(&rollup), rollup);
        let index = Arc::new(index);
        let busy = Window {
            from: 11,
            to: Some(29),
            by_agent: false,
        };
        index.cache.lock().pending.push((busy, Vec::new()));
        let client = store.client();
        let mut waiting = Vec::new();
        for offset in 0..WAITERS {
            let mut page = Box::pin(index.page(&client, busy, offset, 1));
            assert!(futures_util::poll!(&mut page).is_pending());
            waiting.push(page);
        }
        assert!(matches!(
            index.page(&client, busy, 0, 1).await,
            Err(ReportError::Store(Error::QueueFull))
        ));
        let all = Window {
            from: 0,
            to: None,
            by_agent: false,
        };
        let (total, rows) = index.page(&client, all, 0, 1).await.unwrap();
        assert_eq!((total, rows[0].1.last), (1, 5));
        drop(waiting.pop());
        let mut replacement = std::pin::pin!(index.page(&client, busy, 0, 1));
        assert!(futures_util::poll!(replacement.as_mut()).is_pending());
        let deliveries = index.cache.lock().take(busy);
        assert_eq!(deliveries.len(), WAITERS);
        for delivery in deliveries {
            assert!(delivery.send(Ok(Arc::from([]))).is_ok());
        }
        for page in waiting {
            let (total, rows) = page.await.unwrap();
            assert_eq!((total, rows.len()), (0, 0));
        }
        let (total, rows) = replacement.await.unwrap();
        assert_eq!((total, rows.len()), (0, 0));
        assert!(index.cache.lock().pending.is_empty());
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
