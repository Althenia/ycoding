use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use ycoding_core::{
    resources::{credential, model::quota},
    session::store,
    usage_view,
};
use ycoding_schema::{provider, schema::NonNegativeInt};

#[allow(dead_code)]
#[path = "quota_support/mod.rs"]
mod quota_support;

use quota_support::{Endpoint, account, location, settle};

const NOW: i64 = 1_800_000_000_000;
const WORK: &str = "tok-work";
const HOME: &str = "tok-home";
const ONE: &str = "/owner-one";
const TWO: &str = "/owner-two";

struct Worker {
    endpoint: Endpoint,
    credentials: credential::Service,
    service: quota::Service,
    views: usage_view::Service,
    base: Instant,
    offset: Arc<AtomicU64>,
    publications: usize,
    _store: ycoding_store::Store,
}

impl Worker {
    async fn new() -> Self {
        let store = quota_support::store(91);
        let credentials = credential::Service::new(store.client());
        account(&credentials, "cred_work", "Work", WORK).await;
        account(&credentials, "cred_home", "Home", HOME).await;
        let endpoint = Endpoint::start().await;
        let base = Instant::now();
        let offset = Arc::new(AtomicU64::new(0));
        let clock = offset.clone();
        let service = quota::Service::new(credentials.clone(), endpoint.endpoints())
            .unwrap()
            .with_clock(Arc::new(move || {
                base + Duration::from_secs(clock.load(Ordering::SeqCst))
            }));
        let views = usage_view::Service::new(store::Service::new(store.client()), None);
        Self {
            endpoint,
            credentials,
            service,
            views,
            base,
            offset,
            publications: 0,
            _store: store,
        }
    }

    async fn round(&mut self, seconds: u64, owners: &[(&str, u64, &[&str])]) {
        self.offset.store(seconds, Ordering::SeqCst);
        let now = NOW + seconds as i64 * 1_000;
        for (owner, generation, providers) in owners {
            if !self
                .service
                .needs_publish(&location(owner), *generation)
                .unwrap()
            {
                continue;
            }
            self.publications += 1;
            let providers = providers
                .iter()
                .map(|id| provider::Id((*id).into()))
                .collect::<Vec<_>>();
            let published = ycoding_core::exec::timeout(
                Duration::from_secs(5),
                self.service.publish(
                    &self.views,
                    &location(owner),
                    *generation,
                    &providers,
                    NonNegativeInt::new(now).unwrap(),
                ),
            )
            .await;
            assert!(published.is_err() || published.unwrap().is_ok());
        }
        settle().await;
    }

    fn assert_idle_wait_positive(&self, seconds: u64) {
        let now = self.base + Duration::from_secs(seconds);
        if let Some(deadline) = self.service.next_check() {
            assert!(
                deadline > now,
                "the worker must wait after the round at {seconds}s, but the next check is {:?} overdue",
                now.saturating_duration_since(deadline)
            );
        }
    }

    async fn idle_rounds(&mut self, seconds: u64, owners: &[(&str, u64, &[&str])]) {
        self.round(seconds, owners).await;
        self.assert_idle_wait_positive(seconds);
        let first = self.publications;
        self.round(seconds, owners).await;
        assert!(
            self.publications - first <= owners.len(),
            "a check result republishes each owner at most once at {seconds}s"
        );
        let settled = self.publications;
        for _ in 0..3 {
            self.round(seconds, owners).await;
        }
        assert_eq!(
            self.publications, settled,
            "repeated worker rounds at {seconds}s must not publish again"
        );
    }

    fn calls(&self) -> (usize, usize) {
        (self.endpoint.calls(WORK), self.endpoint.calls(HOME))
    }
}

#[compio::test]
async fn removing_profiles_and_providers_keeps_the_worker_idle_between_checks() {
    let mut worker = Worker::new().await;
    let both: &[&str] = &["openai"];
    let none: &[&str] = &[];

    worker
        .idle_rounds(0, &[(ONE, 1, both), (TWO, 1, both)])
        .await;
    assert_eq!(worker.calls(), (1, 1), "one check per saved profile");

    worker
        .credentials
        .remove("cred_home".into(), NOW + 100_000)
        .await
        .unwrap();
    worker
        .idle_rounds(100, &[(ONE, 1, both), (TWO, 1, both)])
        .await;
    let after_removal = worker.calls();
    assert_eq!(
        after_removal.1, 1,
        "the removed profile is never checked again"
    );

    for second in [300, 301, 399] {
        worker
            .idle_rounds(second, &[(ONE, 1, both), (TWO, 1, both)])
            .await;
        assert_eq!(
            worker.calls(),
            after_removal,
            "retired profile deadlines must not trigger checks at {second}s"
        );
    }

    worker
        .idle_rounds(400, &[(ONE, 1, both), (TWO, 1, both)])
        .await;
    assert_eq!(
        worker.calls(),
        (after_removal.0 + 1, 1),
        "one provider-wide check at 400s shared by both owners"
    );

    worker
        .idle_rounds(450, &[(ONE, 2, none), (TWO, 1, both)])
        .await;
    worker
        .idle_rounds(700, &[(ONE, 2, none), (TWO, 1, both)])
        .await;
    assert_eq!(
        worker.calls(),
        (after_removal.0 + 2, 1),
        "the second owner keeps its provider-wide schedule"
    );

    worker
        .idle_rounds(750, &[(ONE, 2, none), (TWO, 2, none)])
        .await;
    let quiet = worker.publications;
    for second in [1_000, 1_300, 1_600] {
        worker
            .idle_rounds(second, &[(ONE, 2, none), (TWO, 2, none)])
            .await;
    }
    assert_eq!(worker.service.next_check(), None);
    assert_eq!(
        worker.publications, quiet,
        "no provider means no publications"
    );
    assert_eq!(worker.calls(), (after_removal.0 + 2, 1));

    worker.service.shutdown().await.unwrap();
    worker.endpoint.close().await;
}
