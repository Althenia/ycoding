use super::{Clock, Error, error};
use crate::{
    event_feed::{self, Payload},
    session::autonomy::{FailureCause, Service},
    tools::code_mode::Cancellation,
};
use std::{
    collections::BTreeSet,
    future::Future,
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, Ordering},
    },
};
use tokio::sync::Notify;
use ycoding_schema::{DomainEncode, JsonValue, LosslessString, session};
use ycoding_store::{Client, session::TaskTable};

#[derive(Clone)]
pub(super) struct Stall {
    pub seconds: u64,
    owner: session::Id,
    session: session::Id,
    autonomy: Service,
}

impl Stall {
    pub fn new(
        client: &Client,
        session: &session::Id,
        seconds: u64,
    ) -> Result<Option<Self>, Error> {
        if client
            .snapshot()
            .and_then(|snapshot| {
                snapshot.get::<ycoding_store::session::SessionTable>(&crate::session::key(
                    session.as_lossless(),
                ))
            })
            .map_err(|cause| error("goal.state", &cause.to_string()))?
            .is_some_and(|session| session.scope.as_str() == Some("standalone"))
        {
            return Ok(None);
        }
        let autonomy = Service::new(client.clone());
        Ok(autonomy
            .goal_owner(session)
            .map_err(|cause| error("goal.state", &cause.to_string()))?
            .map(|owner| Self {
                seconds,
                owner,
                session: session.clone(),
                autonomy,
            }))
    }

    pub async fn record(&self, class: &str, unit: &str) -> Result<(), Error> {
        let cause = (self.owner == self.session).then(|| FailureCause {
            fingerprint: format!("{class}:{unit}").into(),
            class: class.into(),
            unit: unit.into(),
        });
        self.autonomy
            .record_stall(&self.owner, cause)
            .await
            .map_err(|cause| error("goal.state", &cause.to_string()))?;
        Ok(())
    }

    pub async fn resolve(&self, tool: Option<&str>) -> Result<(), Error> {
        if self.owner == self.session {
            self.autonomy
                .resolve_failure(&self.owner, tool)
                .await
                .map_err(|cause| error("goal.state", &cause.to_string()))?;
        }
        Ok(())
    }
}

pub(super) struct Activity {
    clock: Arc<dyn Clock>,
    last: AtomicI64,
    progress: Notify,
}
impl Activity {
    pub fn new(clock: Arc<dyn Clock>) -> Arc<Self> {
        Arc::new(Self {
            last: AtomicI64::new(clock.now()),
            clock,
            progress: Notify::new(),
        })
    }
    pub fn touch(&self) {
        self.last.store(self.clock.now(), Ordering::Release);
        self.progress.notify_waiters();
    }
    pub async fn watch<T>(
        &self,
        future: impl Future<Output = T>,
        millis: u64,
        mut waiting: impl FnMut() -> Result<bool, Error>,
        wake: Option<&Notify>,
    ) -> Result<Option<T>, Error> {
        tokio::pin!(future);
        loop {
            let elapsed = self
                .clock
                .now()
                .saturating_sub(self.last.load(Ordering::Acquire))
                .max(0) as u64;
            if elapsed >= millis {
                if let Some(wake) = wake {
                    let mut suspended = false;
                    loop {
                        let notified = wake.notified();
                        tokio::pin!(notified);
                        notified.as_mut().enable();
                        let progressed = self.progress.notified();
                        tokio::pin!(progressed);
                        progressed.as_mut().enable();
                        if !waiting()? {
                            if !suspended {
                                return Ok(None);
                            }
                            let now = self.clock.now();
                            let mut last = self.last.load(Ordering::Acquire);
                            loop {
                                let elapsed = now.saturating_sub(last).max(0) as u64;
                                let next =
                                    last.saturating_add((elapsed / millis.max(1) * millis) as i64);
                                match self.last.compare_exchange_weak(
                                    last,
                                    next,
                                    Ordering::AcqRel,
                                    Ordering::Acquire,
                                ) {
                                    Ok(_) => break,
                                    Err(current) => last = current,
                                }
                            }
                            break;
                        }
                        if !suspended {
                            self.last.store(self.clock.now(), Ordering::Release);
                            suspended = true;
                        }
                        tokio::select! {
                            biased;
                            result = &mut future => return Ok(Some(result)),
                            () = &mut notified => {},
                            () = &mut progressed => {},
                        }
                    }
                } else {
                    if !waiting()? {
                        return Ok(None);
                    }
                    self.last.store(self.clock.now(), Ordering::Release);
                }
                continue;
            }
            tokio::select! {
                biased;
                result = &mut future => return Ok(Some(result)),
                () = self.clock.sleep(millis - elapsed) => {},
            }
        }
    }
}

pub(super) struct Requests {
    subscriber: event_feed::Subscriber,
    pub wake: Arc<Notify>,
    open: BTreeSet<LosslessString>,
    client: Client,
    session: session::Id,
}

impl Requests {
    pub fn new(
        events: &event_feed::Feed,
        client: Client,
        session: session::Id,
    ) -> Result<Arc<Mutex<Self>>, Error> {
        let wake = Arc::new(Notify::new());
        let notify = wake.clone();
        let subscriber = events
            .subscribe_types(
                event_feed::Scope::Session(session.clone()),
                &[
                    "permission.asked",
                    "permission.replied",
                    "permission.deferred",
                    "permission.cancelled",
                    "question.asked",
                    "question.replied",
                    "question.rejected",
                    "question.timed_out",
                    "question.deferred",
                    "guardrail.asked",
                    "guardrail.replied",
                    "guardrail.deferred",
                    "guardrail.cancelled",
                    "form.created",
                    "form.replied",
                    "form.cancelled",
                    "form.timed_out",
                    "form.deferred",
                    "session.task.updated.1",
                    "session.deleted.2",
                ],
                move || notify.notify_waiters(),
            )
            .map_err(|_| error("goal.state", "Unable to observe goal waits"))?;
        Ok(Arc::new(Mutex::new(Self {
            subscriber,
            wake,
            open: BTreeSet::new(),
            client,
            session,
        })))
    }
    pub fn waiting(&mut self) -> Result<bool, Error> {
        while let Some(item) = self
            .subscriber
            .next()
            .map_err(|_| error("goal.state", "Goal wait event buffer overflowed"))?
        {
            let (name, data) = match &item.payload {
                Payload::Ephemeral(event) => (event.data.name(), event.data.encode()),
                Payload::Durable(event) => (
                    event
                        .type_
                        .as_str()
                        .unwrap_or_default()
                        .trim_end_matches(".1"),
                    event.data.clone(),
                ),
            };
            self.observe(name, &data);
        }
        Ok(!self.open.is_empty()
            || self
                .client
                .snapshot()?
                .get::<TaskTable>(&crate::session::key(self.session.as_lossless()))?
                .is_some_and(|task| task.state.as_str() == Some("waiting")))
    }
    fn observe(&mut self, name: &str, data: &JsonValue) {
        let field = crate::session::autonomy::verification::field;
        let id = |value: &JsonValue, key: &str| match field(value, key) {
            Some(JsonValue::String(id)) => Some(id.clone()),
            _ => None,
        };
        if name == "form.created" {
            if let Some(form) = field(data, "form")
                && let Some(id) = id(form, "id")
            {
                self.open.insert(id);
            }
            return;
        }
        if matches!(
            name,
            "permission.asked" | "question.asked" | "guardrail.asked"
        ) {
            if let Some(id) = id(data, "id") {
                self.open.insert(id);
            }
        } else if matches!(
            name,
            "permission.replied"
                | "permission.deferred"
                | "permission.cancelled"
                | "question.replied"
                | "question.rejected"
                | "question.timed_out"
                | "question.deferred"
                | "guardrail.replied"
                | "guardrail.deferred"
                | "guardrail.cancelled"
                | "form.replied"
                | "form.cancelled"
                | "form.timed_out"
                | "form.deferred"
        ) && let Some(id) = id(data, "requestID").or_else(|| id(data, "id"))
        {
            self.open.remove(&id);
        }
    }
}

pub(super) struct CancelOnDrop(pub Cancellation);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::atomic::AtomicUsize, time::Duration};
    use ycoding_schema::parse_json;

    struct TestClock {
        time: tokio::sync::watch::Sender<i64>,
        sleeps: tokio::sync::mpsc::UnboundedSender<i64>,
    }

    impl Clock for TestClock {
        fn now(&self) -> i64 {
            *self.time.borrow()
        }

        fn sleep(&self, millis: u64) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> {
            let deadline = self.now() + millis as i64;
            self.sleeps.send(deadline).unwrap();
            let mut time = self.time.subscribe();
            Box::pin(async move {
                time.wait_for(|now| *now >= deadline).await.unwrap();
            })
        }
    }

    #[tokio::test]
    async fn decision_settlement_preserves_timeout_phase_and_progress() {
        for (settled, progress, expected) in
            [(299, None, 300), (301, None, 400), (301, Some(250), 350)]
        {
            let store = ycoding_store::Store::disposable(
                ycoding_store::Options::core(),
                ycoding_store::native::catalog(ycoding_store::native::DatabaseKind::Core),
                ycoding_store::Metadata::new([9; 16], 1),
            )
            .unwrap();
            let feed = event_feed::Feed::attach(&store.client());
            let requests =
                Requests::new(&feed, store.client(), session::Id::new("ses_one").unwrap()).unwrap();
            feed.emit(
                event_feed::Data::decode(
                    "permission.asked",
                    &parse_json(
                        r#"{"id":"per_wait","sessionID":"ses_one","action":"edit","resources":[]}"#,
                    )
                    .unwrap(),
                )
                .unwrap(),
                None,
            )
            .unwrap();
            let (time, _) = tokio::sync::watch::channel(0);
            let (sleeps, mut scheduled) = tokio::sync::mpsc::unbounded_channel();
            let clock = Arc::new(TestClock { time, sleeps });
            let activity = Activity::new(clock.clone());
            let wake = requests.lock().unwrap().wake.clone();
            let (entered, mut entries) = tokio::sync::mpsc::unbounded_channel();
            let run = {
                let activity = activity.clone();
                tokio::spawn(async move {
                    activity
                        .watch(
                            std::future::pending::<()>(),
                            100,
                            || {
                                let waiting = requests.lock().unwrap().waiting()?;
                                if waiting {
                                    let _ = entered.send(());
                                }
                                Ok(waiting)
                            },
                            Some(&wake),
                        )
                        .await
                })
            };
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(5), scheduled.recv())
                    .await
                    .unwrap(),
                Some(100)
            );
            clock.time.send_replace(100);
            tokio::time::timeout(Duration::from_secs(5), entries.recv())
                .await
                .unwrap()
                .unwrap();
            if let Some(progress) = progress {
                clock.time.send_replace(progress);
                activity.touch();
                tokio::time::timeout(Duration::from_secs(5), entries.recv())
                    .await
                    .unwrap()
                    .unwrap();
                assert!(scheduled.try_recv().is_err());
            }
            clock.time.send_replace(settled);
            feed.emit(
                event_feed::Data::decode(
                    "permission.replied",
                    &parse_json(r#"{"sessionID":"ses_one","requestID":"per_wait","reply":"once"}"#)
                        .unwrap(),
                )
                .unwrap(),
                None,
            )
            .unwrap();
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(5), scheduled.recv())
                    .await
                    .unwrap(),
                Some(expected)
            );
            clock.time.send_replace(expected);
            assert!(
                tokio::time::timeout(Duration::from_secs(5), run)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[tokio::test]
    async fn decision_wait_does_not_block_the_watched_future() {
        let store = ycoding_store::Store::disposable(
            ycoding_store::Options::core(),
            ycoding_store::native::catalog(ycoding_store::native::DatabaseKind::Core),
            ycoding_store::Metadata::new([11; 16], 1),
        )
        .unwrap();
        let feed = event_feed::Feed::attach(&store.client());
        let requests =
            Requests::new(&feed, store.client(), session::Id::new("ses_one").unwrap()).unwrap();
        feed.emit(
            event_feed::Data::decode(
                "permission.asked",
                &parse_json(
                    r#"{"id":"per_wait","sessionID":"ses_one","action":"edit","resources":[]}"#,
                )
                .unwrap(),
            )
            .unwrap(),
            None,
        )
        .unwrap();
        let (time, _) = tokio::sync::watch::channel(0);
        let (sleeps, mut scheduled) = tokio::sync::mpsc::unbounded_channel();
        let clock = Arc::new(TestClock { time, sleeps });
        let activity = Activity::new(clock.clone());
        let wake = requests.lock().unwrap().wake.clone();
        let (entered, mut entries) = tokio::sync::mpsc::unbounded_channel();
        let (complete, future) = tokio::sync::oneshot::channel();
        let run = tokio::spawn(async move {
            activity
                .watch(
                    future,
                    100,
                    || {
                        let waiting = requests.lock().unwrap().waiting()?;
                        if waiting {
                            let _ = entered.send(());
                        }
                        Ok(waiting)
                    },
                    Some(&wake),
                )
                .await
        });
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), scheduled.recv())
                .await
                .unwrap(),
            Some(100)
        );
        clock.time.send_replace(100);
        tokio::time::timeout(Duration::from_secs(5), entries.recv())
            .await
            .unwrap()
            .unwrap();
        complete.send(42).unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), run)
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .unwrap()
                .unwrap(),
            42
        );
    }

    #[tokio::test]
    async fn progress_rechecks_a_changed_wait_state() {
        let (time, _) = tokio::sync::watch::channel(0);
        let (sleeps, mut scheduled) = tokio::sync::mpsc::unbounded_channel();
        let clock = Arc::new(TestClock { time, sleeps });
        let activity = Activity::new(clock.clone());
        let waiting = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let (entered, mut entries) = tokio::sync::mpsc::unbounded_channel();
        let run = {
            let activity = activity.clone();
            let waiting = waiting.clone();
            tokio::spawn(async move {
                let wake = Notify::new();
                activity
                    .watch(
                        std::future::pending::<()>(),
                        100,
                        || {
                            let open = waiting.load(Ordering::Acquire);
                            if open {
                                let _ = entered.send(());
                            }
                            Ok(open)
                        },
                        Some(&wake),
                    )
                    .await
            })
        };
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), scheduled.recv())
                .await
                .unwrap(),
            Some(100)
        );
        clock.time.send_replace(100);
        tokio::time::timeout(Duration::from_secs(5), entries.recv())
            .await
            .unwrap()
            .unwrap();
        waiting.store(false, Ordering::Release);
        clock.time.send_replace(250);
        activity.touch();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), scheduled.recv())
                .await
                .unwrap(),
            Some(350)
        );
        clock.time.send_replace(350);
        assert!(
            tokio::time::timeout(Duration::from_secs(5), run)
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn parallel_watchers_resume_only_after_all_decisions_settle() {
        let store = ycoding_store::Store::disposable(
            ycoding_store::Options::core(),
            ycoding_store::native::catalog(ycoding_store::native::DatabaseKind::Core),
            ycoding_store::Metadata::new([10; 16], 1),
        )
        .unwrap();
        let feed = event_feed::Feed::attach(&store.client());
        let requests =
            Requests::new(&feed, store.client(), session::Id::new("ses_one").unwrap()).unwrap();
        for id in ["per_one", "per_two"] {
            feed.emit(
                event_feed::Data::decode(
                    "permission.asked",
                    &parse_json(&format!(
                        r#"{{"id":"{id}","sessionID":"ses_one","action":"edit","resources":[]}}"#
                    ))
                    .unwrap(),
                )
                .unwrap(),
                None,
            )
            .unwrap();
        }
        let (time, _) = tokio::sync::watch::channel(0);
        let (sleeps, mut scheduled) = tokio::sync::mpsc::unbounded_channel();
        let clock = Arc::new(TestClock { time, sleeps });
        let (entered, mut entries) = tokio::sync::mpsc::unbounded_channel();
        let mut runs = Vec::new();
        for _ in 0..2 {
            let requests = requests.clone();
            let wake = requests.lock().unwrap().wake.clone();
            let activity = Activity::new(clock.clone());
            let entered = entered.clone();
            runs.push(tokio::spawn(async move {
                activity
                    .watch(
                        std::future::pending::<()>(),
                        100,
                        || {
                            let waiting = requests.lock().unwrap().waiting()?;
                            if waiting {
                                let _ = entered.send(());
                            }
                            Ok(waiting)
                        },
                        Some(&wake),
                    )
                    .await
            }));
        }
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), scheduled.recv())
                .await
                .unwrap(),
            Some(100)
        );
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), scheduled.recv())
                .await
                .unwrap(),
            Some(100)
        );
        clock.time.send_replace(100);
        tokio::time::timeout(Duration::from_secs(5), entries.recv())
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), entries.recv())
            .await
            .unwrap()
            .unwrap();
        feed.emit(
            event_feed::Data::decode(
                "permission.replied",
                &parse_json(r#"{"sessionID":"ses_one","requestID":"per_one","reply":"once"}"#)
                    .unwrap(),
            )
            .unwrap(),
            None,
        )
        .unwrap();
        tokio::time::timeout(Duration::from_secs(5), entries.recv())
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), entries.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(scheduled.try_recv().is_err());
        feed.emit(
            event_feed::Data::decode(
                "permission.replied",
                &parse_json(r#"{"sessionID":"ses_one","requestID":"per_two","reply":"once"}"#)
                    .unwrap(),
            )
            .unwrap(),
            None,
        )
        .unwrap();
        for _ in 0..2 {
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(5), scheduled.recv())
                    .await
                    .unwrap(),
                Some(200)
            );
        }
        clock.time.send_replace(200);
        for run in runs {
            assert!(
                tokio::time::timeout(Duration::from_secs(5), run)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[tokio::test]
    async fn decision_wait_stays_idle_and_observes_settlement() {
        let store = ycoding_store::Store::disposable(
            ycoding_store::Options::core(),
            ycoding_store::native::catalog(ycoding_store::native::DatabaseKind::Core),
            ycoding_store::Metadata::new([8; 16], 1),
        )
        .unwrap();
        let feed = event_feed::Feed::attach(&store.client());
        let requests =
            Requests::new(&feed, store.client(), session::Id::new("ses_one").unwrap()).unwrap();
        feed.emit(
            event_feed::Data::decode(
                "permission.asked",
                &parse_json(
                    r#"{"id":"per_wait","sessionID":"ses_one","action":"edit","resources":[]}"#,
                )
                .unwrap(),
            )
            .unwrap(),
            None,
        )
        .unwrap();
        let checks = Arc::new(AtomicUsize::new(0));
        let (closed, mut observed) = tokio::sync::mpsc::unbounded_channel();
        let activity = Activity::new(Arc::new(super::super::WallClock));
        let run = {
            let checks = checks.clone();
            let wake = requests.lock().unwrap().wake.clone();
            tokio::spawn(async move {
                activity
                    .watch(
                        std::future::pending::<()>(),
                        50,
                        || {
                            checks.fetch_add(1, Ordering::Relaxed);
                            let waiting = requests.lock().unwrap().waiting()?;
                            if !waiting {
                                let _ = closed.send(());
                            }
                            Ok(waiting)
                        },
                        Some(&wake),
                    )
                    .await
            })
        };
        tokio::time::sleep(Duration::from_millis(500)).await;
        let idle_checks = checks.load(Ordering::Relaxed);
        let started = std::time::Instant::now();
        feed.emit(
            event_feed::Data::decode(
                "permission.replied",
                &parse_json(r#"{"sessionID":"ses_one","requestID":"per_wait","reply":"once"}"#)
                    .unwrap(),
            )
            .unwrap(),
            None,
        )
        .unwrap();
        tokio::time::timeout(Duration::from_secs(1), observed.recv())
            .await
            .unwrap()
            .unwrap();
        eprintln!(
            "idle_checks={idle_checks} settlement_observation_us={}",
            started.elapsed().as_micros()
        );
        assert!(idle_checks <= 1, "decision wait polled {idle_checks} times");
        assert!(run.await.unwrap().unwrap().is_none());
    }

    #[test]
    fn native_wait_events_hold_the_clock_until_the_request_settles() {
        let store = ycoding_store::Store::disposable(
            ycoding_store::Options::core(),
            ycoding_store::native::catalog(ycoding_store::native::DatabaseKind::Core),
            ycoding_store::Metadata::new([7; 16], 1),
        )
        .unwrap();
        let feed = event_feed::Feed::attach(&store.client());
        let requests =
            Requests::new(&feed, store.client(), session::Id::new("ses_one").unwrap()).unwrap();
        for (opened, opening, closed, closing) in [
            (
                "permission.asked",
                r#"{"id":"per_wait","sessionID":"ses_one","action":"edit","resources":["parser.rs"]}"#,
                "permission.replied",
                r#"{"sessionID":"ses_one","requestID":"per_wait","reply":"once"}"#,
            ),
            (
                "question.asked",
                r#"{"id":"que_wait","sessionID":"ses_one","questions":[]}"#,
                "question.rejected",
                r#"{"sessionID":"ses_one","requestID":"que_wait"}"#,
            ),
            (
                "guardrail.asked",
                r#"{"id":"grq_wait","sessionID":"ses_one","rootSessionID":"ses_one","action":"edit","resources":[],"ruleIDs":[],"reason":"review","standard":true}"#,
                "guardrail.replied",
                r#"{"rootSessionID":"ses_one","sessionID":"ses_one","requestID":"grq_wait","reply":"once"}"#,
            ),
            (
                "form.created",
                r#"{"form":{"id":"frm_wait","sessionID":"ses_one","title":"Plan","fields":[{"key":"plan","type":"string","required":true}]}}"#,
                "form.cancelled",
                r#"{"sessionID":"ses_one","id":"frm_wait"}"#,
            ),
        ] {
            feed.emit(
                event_feed::Data::decode(opened, &parse_json(opening).unwrap()).unwrap(),
                None,
            )
            .unwrap();
            assert!(requests.lock().unwrap().waiting().unwrap(), "{opened}");
            feed.emit(
                event_feed::Data::decode(closed, &parse_json(closing).unwrap()).unwrap(),
                None,
            )
            .unwrap();
            assert!(!requests.lock().unwrap().waiting().unwrap(), "{closed}");
        }
    }
}
