use super::{
    compaction_job::{
        CompactionError, EndInput, FailInput, Fence, Lease, PROTECTED_STATE_CHANGED, Target,
    },
    context_manifest::Manifest,
    projector,
    runner::Clock,
    store::Service,
};
use futures_util::FutureExt;
use std::{future::Future, ops::Bound, pin::Pin};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, LosslessString, schema::NonNegativeInt, session,
    session_compaction,
};
use ycoding_store::{
    IndexOrder,
    analytics::operations::{Metric, Outcome as StoreOutcome, record},
    session::Job,
};

const LEASE_MILLISECONDS: i64 = 30_000;
const HEARTBEAT_MILLISECONDS: u64 = 10_000;
const FALLBACK_WAIT_MILLISECONDS: u64 = 1_000;
const ACTIVATION_ATTEMPTS: u32 = 8;
const HEARTBEAT_RETRY_MILLISECONDS: u64 = 1_000;
const HEARTBEAT_RETRIES: u32 = 20;
const FIRST_RETRY_MILLISECONDS: u64 = 100;
const LONGEST_RETRY_MILLISECONDS: u64 = 5_000;
const CONFIRM_MILLISECONDS: u64 = 5_000;
const RELEASE_MILLISECONDS: u64 = 60_000;

static LEASE_RELEASED: std::sync::OnceLock<maitake_sync::WaitQueue> = std::sync::OnceLock::new();

fn lease_released() -> &'static maitake_sync::WaitQueue {
    LEASE_RELEASED.get_or_init(maitake_sync::WaitQueue::new)
}

struct ReleaseNotify;

impl Drop for ReleaseNotify {
    fn drop(&mut self) {
        lease_released().wake_all();
    }
}

type Failure = session_compaction::FailureCode;
pub type ManifestFuture<'a> = Pin<Box<dyn Future<Output = Result<Manifest, Failure>> + Send + 'a>>;
pub type Builder<'a> = &'a (dyn Fn(Job) -> ManifestFuture<'a> + Sync);
#[derive(Clone)]
pub struct Publication {
    pub basis: LosslessString,
    pub fence: Fence,
}

pub type LatestPublication<'a> = &'a (dyn Fn() -> Option<Publication> + Sync);

enum Outcome {
    Ended,
    Failed(Failure),
    Store(CompactionError),
}

pub async fn run(
    store: &Service,
    clock: &dyn Clock,
    id: &session_compaction::Id,
    builder: Builder<'_>,
) -> Result<Job, CompactionError> {
    run_checked(store, clock, id, builder, &|| None).await
}

pub async fn run_checked(
    store: &Service,
    clock: &dyn Clock,
    id: &session_compaction::Id,
    builder: Builder<'_>,
    publication: LatestPublication<'_>,
) -> Result<Job, CompactionError> {
    let mut executed = false;
    loop {
        let Some(job) = store.compaction_job(id)? else {
            return Err(CompactionError::Conflict {
                id: Some(identity(id)),
                message: "Compaction job does not exist".into(),
            });
        };
        if matches!(job.status.as_str(), Some("ended" | "failed")) {
            return Ok(job);
        }
        let owner = format!(
            "compaction-{}",
            projector::random_event_id()?
                .as_lossless()
                .to_utf8()
                .unwrap_or_default()
                .trim_start_matches("evt_")
        );
        let now = clock.now();
        let claimed = {
            let mut released = std::pin::pin!(lease_released().wait());
            let _ = released.as_mut().subscribe();
            let claimed = store
                .compaction_claim(
                    Target::Job(id.clone()),
                    Lease {
                        owner: owner.clone(),
                        now,
                        expires_at: now + LEASE_MILLISECONDS,
                    },
                )
                .await;
            let claimed = match claimed {
                Err(CompactionError::Store(failure)) => {
                    Some(unanswered(store, clock, id, &owner, failure).await?)
                }
                claimed => claimed?,
            };
            if claimed.is_none() {
                let wait_ms = job
                    .lease_expires_at
                    .map(|expires| expires.saturating_sub(clock.now()).max(1) as u64)
                    .unwrap_or(FALLBACK_WAIT_MILLISECONDS)
                    .min(FALLBACK_WAIT_MILLISECONDS);
                let mut sleep = std::pin::pin!(clock.sleep(wait_ms).fuse());
                let mut released = released.fuse();
                futures_util::select! {
                    _ = released => {}
                    _ = sleep => {}
                }
            }
            claimed
        };
        match claimed {
            Some(_) if executed => {
                release(store, clock, id, &owner, Failure::Cancelled).await?;
            }
            Some(claimed) => {
                executed = true;
                execute(store, clock, claimed, &owner, builder, publication).await?;
            }
            None => {}
        }
    }
}

async fn execute(
    store: &Service,
    clock: &dyn Clock,
    claimed: Job,
    owner: &str,
    builder: Builder<'_>,
    publication: LatestPublication<'_>,
) -> Result<(), CompactionError> {
    let _notify = ReleaseNotify;
    let id = job_id(&claimed.id)?;
    let work = async {
        let mut remaining = ACTIVATION_ATTEMPTS;
        loop {
            remaining -= 1;
            let outcome = match builder(claimed.clone()).await {
                Ok(manifest) => {
                    activate(store, clock, &claimed, owner, manifest, publication()).await
                }
                Err(code) => Outcome::Failed(code),
            };
            match outcome {
                Outcome::Failed(Failure::ProtectedStateChanged) if remaining > 0 => {
                    record(Metric::CompactionActivationRetry, 1, StoreOutcome::Ok);
                }
                outcome => return outcome,
            }
        }
    };
    let heartbeat = async {
        let mut valid_until = claimed.lease_expires_at.unwrap_or(0);
        let mut failures = 0;
        loop {
            clock
                .sleep(match failures {
                    0 => HEARTBEAT_MILLISECONDS,
                    _ => HEARTBEAT_RETRY_MILLISECONDS,
                })
                .await;
            let expires = clock.now() + LEASE_MILLISECONDS;
            match store
                .compaction_heartbeat(id.clone(), owner.to_string(), expires)
                .await
            {
                Ok(_) => {
                    valid_until = expires;
                    failures = 0;
                }
                Err(CompactionError::Store(failure))
                    if failures < HEARTBEAT_RETRIES
                        && clock.now() + (HEARTBEAT_RETRY_MILLISECONDS as i64) < valid_until =>
                {
                    failures += 1;
                    tracing::warn!(%failure, "A compaction lease could not be renewed yet");
                }
                Err(error) => return error,
            }
        }
    };
    let outcome = futures_util::select! {
        outcome = work.fuse() => outcome,
        error = heartbeat.fuse() => Outcome::Store(error),
    };
    let code = match outcome {
        Outcome::Ended => return Ok(()),
        Outcome::Failed(code) => code,
        Outcome::Store(failure) => {
            tracing::warn!(%failure, "A compaction stopped before its result was stored");
            Failure::Cancelled
        }
    };
    release(store, clock, &id, owner, code).await
}

fn held(job: Option<&Job>, owner: &str) -> bool {
    job.is_some_and(|job| {
        job.status.as_str() == Some("running")
            && job.lease_owner.as_ref().and_then(|value| value.as_str()) == Some(owner)
    })
}

/// Settles a job as failed for the owner that still holds it. A job that ended, or that somebody
/// else holds, stays as it is.
async fn release(
    store: &Service,
    clock: &dyn Clock,
    id: &session_compaction::Id,
    owner: &str,
    code: Failure,
) -> Result<(), CompactionError> {
    let read = || stored(store, id);
    let failed = confirmed(clock, owner, RELEASE_MILLISECONDS, read, || {
        store.compaction_fail(FailInput {
            id: id.clone(),
            owner: Some(owner.to_string()),
            code,
            now: clock.now(),
        })
    })
    .await;
    match failed {
        Err(error) if read().await.is_ok_and(|job| !held(job.as_ref(), owner)) => {
            tracing::debug!(%error, "A compaction was settled by somebody else");
            Ok(())
        }
        settled => settled,
    }
}

async fn stored(
    store: &Service,
    id: &session_compaction::Id,
) -> Result<Option<Job>, ycoding_store::Error> {
    let (store, id) = (store.clone(), id.clone());
    crate::exec::spawn_blocking(move || store.compaction_job(&id))
        .await
        .map_err(|_| ycoding_store::Error::Closed)?
}

/// Growing waits that end together with one budget. Time spent reading and writing counts too.
struct Retry {
    started: std::time::Instant,
    budget: u64,
    slept: u64,
    wait: u64,
}

impl Retry {
    fn new(budget: u64) -> Self {
        Self {
            started: std::time::Instant::now(),
            budget,
            slept: 0,
            wait: FIRST_RETRY_MILLISECONDS,
        }
    }

    fn left(&self) -> u64 {
        let passed = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.budget.saturating_sub(passed.max(self.slept))
    }

    /// Runs `work` for what is left of the budget; nothing when it did not finish.
    async fn within<T>(&self, work: impl Future<Output = T>) -> Option<T> {
        crate::exec::timeout(std::time::Duration::from_millis(self.left()), work)
            .await
            .ok()
    }

    /// Waits before the next try. `false` when the budget is used up.
    async fn pause(&mut self, clock: &dyn Clock) -> bool {
        let wait = self.wait.min(self.left());
        if wait == 0 {
            return false;
        }
        clock.sleep(wait).await;
        self.slept += wait;
        self.wait = (self.wait * 2).min(LONGEST_RETRY_MILLISECONDS);
        true
    }
}

/// Repeats one write of a lease owner until its effect is known or `budget` is used up. After a
/// store error the stored job decides whether the write arrived.
async fn confirmed<F, R>(
    clock: &dyn Clock,
    owner: &str,
    budget: u64,
    read: impl Fn() -> R,
    mut write: impl FnMut() -> F,
) -> Result<(), CompactionError>
where
    F: Future<Output = Result<Job, CompactionError>>,
    R: Future<Output = Result<Option<Job>, ycoding_store::Error>>,
{
    let mut retry = Retry::new(budget);
    loop {
        let failure = match retry.within(write()).await {
            Some(Err(CompactionError::Store(failure))) => failure,
            Some(known) => return known.map(drop),
            None => {
                ycoding_store::Error::Rejected("the compaction write was not confirmed in time")
            }
        };
        if let Some(Ok(job)) = retry.within(read()).await
            && !held(job.as_ref(), owner)
        {
            return Ok(());
        }
        if !retry.pause(clock).await {
            return Err(failure.into());
        }
    }
}

/// The job of a claim whose answer was a store error, when the claim was stored. While that stays
/// unknown the lease is given back, so the job neither waits for a dead owner nor runs twice.
async fn unanswered(
    store: &Service,
    clock: &dyn Clock,
    id: &session_compaction::Id,
    owner: &str,
    failure: ycoding_store::Error,
) -> Result<Job, CompactionError> {
    match claimed_unseen(clock, owner, || stored(store, id)).await {
        Unseen::Held(job) => return Ok(*job),
        Unseen::Free => {}
        Unseen::Unknown => release(store, clock, id, owner, Failure::Cancelled).await?,
    }
    Err(failure.into())
}

/// What the store says about a claim whose answer was a store error.
enum Unseen {
    Held(Box<Job>),
    Free,
    /// The job could not be read in time, so the claim may be stored.
    Unknown,
}

async fn claimed_unseen<R: Future<Output = Result<Option<Job>, ycoding_store::Error>>>(
    clock: &dyn Clock,
    owner: &str,
    read: impl Fn() -> R,
) -> Unseen {
    let mut retry = Retry::new(CONFIRM_MILLISECONDS);
    loop {
        if let Some(Ok(job)) = retry.within(read()).await {
            return job
                .filter(|job| held(Some(job), owner))
                .map_or(Unseen::Free, |job| Unseen::Held(Box::new(job)));
        }
        if !retry.pause(clock).await {
            return Unseen::Unknown;
        }
    }
}

async fn activate(
    store: &Service,
    clock: &dyn Clock,
    job: &Job,
    owner: &str,
    manifest: Manifest,
    publication: Option<Publication>,
) -> Outcome {
    match settle(store, clock, job, owner, manifest, publication).await {
        Ok(()) => Outcome::Ended,
        Err(CompactionError::Conflict { message, .. }) if message.contains("revert is staged") => {
            Outcome::Failed(Failure::Superseded)
        }
        Err(CompactionError::Conflict { message, .. })
            if message == PROTECTED_STATE_CHANGED
                || message.contains("active context revision")
                || message.contains("canonical Session history") =>
        {
            Outcome::Failed(Failure::ProtectedStateChanged)
        }
        Err(CompactionError::Conflict { .. }) => Outcome::Failed(Failure::InvalidManifest),
        Err(error) => Outcome::Store(error),
    }
}

async fn settle(
    store: &Service,
    clock: &dyn Clock,
    job: &Job,
    owner: &str,
    manifest: Manifest,
    publication: Option<Publication>,
) -> Result<(), CompactionError> {
    let summary_messages = match &manifest.summary {
        Some(summary) => {
            let store = store.clone();
            let job_clone = job.clone();
            let seq = summary.covered_through.seq.get();
            crate::exec::spawn_blocking(move || covered_messages(&store, &job_clone, seq))
                .await
                .map_err(|_| CompactionError::Conflict {
                    id: Some(job.id.clone()),
                    message: "Compaction coverage scan failed".into(),
                })??
        }
        None => 0,
    };
    let counted = |kind: &str| {
        manifest
            .exclusions
            .iter()
            .filter(|exclusion| {
                exclusion.reason() != "provider_rebase" && exclusion.target_kind() == kind
            })
            .count() as i64
    };
    let (basis, fence) = publication
        .map(|publication| (publication.basis, publication.fence))
        .unzip();
    let now = clock.now();
    let number = |value: i64| {
        NonNegativeInt::new(value).map_err(|_| CompactionError::Conflict {
            id: Some(job.id.clone()),
            message: "Compaction settlement values are invalid".into(),
        })
    };
    let input = EndInput {
        id: job_id(&job.id)?,
        owner: owner.to_string(),
        revision: job.base_context_revision + 1,
        boundary: session_compaction::Boundary {
            message_id: manifest.covered_through.message_id.clone(),
            seq: manifest.covered_through.seq,
        },
        metrics: session_compaction::Metrics {
            excluded_messages: number(summary_messages + counted("message"))?,
            excluded_parts: number(counted("part"))?,
            input_tokens: number(manifest.input_tokens)?,
            retained_tokens: number(manifest.retained_tokens)?,
        },
        manifest,
        basis,
        fence,
        now,
    };
    let id = input.id.clone();
    confirmed(
        clock,
        owner,
        CONFIRM_MILLISECONDS,
        || stored(store, &id),
        || store.compaction_end(input.clone()),
    )
    .await
}

fn covered_messages(store: &Service, job: &Job, seq: i64) -> Result<i64, CompactionError> {
    let snapshot = store.client.snapshot()?;
    let id = session::Id::new(job.session_id.clone()).map_err(projector::record_error)?;
    let lower = match super::history_pruning::checkpoint(&snapshot, &id)? {
        Some(previous) if seq <= previous.through => return Ok(0),
        Some(previous) => Bound::Excluded(previous.through),
        None => Bound::Unbounded,
    };
    let mut count = 0;
    let mut after = None;
    loop {
        let page = ycoding_store::session::message_cursors(
            &snapshot,
            &job.session_id,
            lower,
            Bound::Included(seq),
            IndexOrder::Ascending,
            after.as_ref(),
            128,
        )?;
        count += page.len() as i64;
        after = page.last().cloned();
        if after.is_none() {
            return Ok(count);
        }
    }
}

pub fn job_id(id: &LosslessString) -> Result<session_compaction::Id, CompactionError> {
    session_compaction::Id::decode(&JsonValue::String(id.clone())).map_err(|_| {
        CompactionError::Conflict {
            id: Some(id.clone()),
            message: "Compaction job identity is invalid".into(),
        }
    })
}

fn identity(id: &session_compaction::Id) -> LosslessString {
    match id.encode() {
        JsonValue::String(text) => text,
        _ => LosslessString::from(""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support;
    use std::sync::Mutex;
    use ycoding_store::{
        Snapshot, Store,
        session::{JobTable, Revision, RevisionTable},
    };

    const JOB: &str = "cmp_claimed";

    fn id() -> session_compaction::Id {
        job_id(&JOB.into()).unwrap()
    }

    /// Lets no snapshot be read until `until` milliseconds were slept.
    struct Blocked {
        held: Mutex<Vec<Snapshot>>,
        slept: Mutex<Vec<u64>>,
        until: u64,
    }

    impl Blocked {
        fn new(store: &Store, until: u64) -> Self {
            let client = store.client();
            let mut held = Vec::new();
            for _ in 0..50 {
                held.extend(std::iter::from_fn(|| client.snapshot().ok()));
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            Self {
                held: Mutex::new(held),
                slept: Mutex::new(Vec::new()),
                until,
            }
        }

        fn total(&self) -> u64 {
            self.slept.lock().unwrap().iter().sum()
        }
    }

    impl Clock for Blocked {
        fn now(&self) -> i64 {
            10 + self.total() as i64
        }

        fn sleep(&self, milliseconds: u64) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            self.slept.lock().unwrap().push(milliseconds);
            if self.total() >= self.until {
                self.held.lock().unwrap().clear();
            }
            Box::pin(std::future::ready(()))
        }
    }

    async fn claimed(owner: &'static str) -> (Store, Service) {
        let store = test_support::store();
        store
            .submit(move |tx| {
                RevisionTable::insert(
                    tx,
                    &Revision {
                        session_id: "ses_one".into(),
                        revision: 0,
                        parent_revision: None,
                        manifest_digest: None,
                        covered_through_message_id: None,
                        covered_through_seq: None,
                        activation_event_id: None,
                        activation_sequence: None,
                        time_created: 0,
                    },
                )?;
                JobTable::insert(
                    tx,
                    &Job {
                        id: JOB.into(),
                        session_id: "ses_one".into(),
                        legacy_input_id: None,
                        trigger: "manual".into(),
                        requested_through_message_id: "msg_last".into(),
                        requested_through_seq: 1,
                        base_context_revision: 0,
                        target_max_input_tokens: Some(1_000),
                        config_digest: Some("a".repeat(64).into()),
                        status: "running".into(),
                        lease_owner: Some(owner.into()),
                        lease_expires_at: Some(30_010),
                        attempts: 1,
                        manifest_digest: None,
                        error_code: None,
                        error_message: None,
                        time_created: 1,
                        time_started: Some(10),
                        time_ended: None,
                        usage_anchor: None,
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();
        let service = Service::new(store.client());
        (store, service)
    }

    #[compio::test]
    async fn a_claim_without_an_answer_is_used_or_given_back_but_never_left_or_taken_from_others() {
        let answer = |owner, until| async move {
            let (store, service) = claimed(owner).await;
            let clock = Blocked::new(&store, until);
            assert!(service.compaction_job(&id()).is_err());
            let answer = unanswered(
                &service,
                &clock,
                &id(),
                "mine",
                ycoding_store::Error::QueueFull,
            )
            .await;
            clock.held.lock().unwrap().clear();
            let job = service.compaction_job(&id()).unwrap().unwrap();
            (answer.is_ok(), job, clock.total())
        };

        let (used, job, waited) = answer("mine", 1_000).await;
        assert!(used && held(Some(&job), "mine"));
        assert!(waited <= CONFIRM_MILLISECONDS);

        for until in [CONFIRM_MILLISECONDS + 1, u64::MAX] {
            let (used, job, waited) = answer("mine", until).await;
            assert!(!used);
            assert_eq!(job.status.as_str(), Some("failed"));
            assert_eq!(
                job.error_code.as_ref().and_then(|code| code.as_str()),
                Some("cancelled")
            );
            assert!(waited <= CONFIRM_MILLISECONDS + RELEASE_MILLISECONDS);
        }

        for until in [1_000, u64::MAX] {
            let (used, job, _) = answer("other", until).await;
            assert!(!used && held(Some(&job), "other"));
        }
    }

    #[compio::test]
    async fn retries_end_with_their_budget_however_the_time_was_spent() {
        struct Real;
        impl Clock for Real {
            fn now(&self) -> i64 {
                0
            }
            fn sleep(&self, milliseconds: u64) -> Pin<Box<dyn Future<Output = ()> + Send>> {
                Box::pin(crate::exec::sleep(std::time::Duration::from_millis(
                    milliseconds,
                )))
            }
        }
        let slow =
            |milliseconds| crate::exec::sleep(std::time::Duration::from_millis(milliseconds));
        for (write, read) in [(200, 0), (0, 200), (60_000, 0), (0, 60_000)] {
            let started = std::time::Instant::now();
            let ended = confirmed(
                &Real,
                "mine",
                500,
                || async move {
                    slow(read).await;
                    Err(ycoding_store::Error::SnapshotLimit)
                },
                || async move {
                    slow(write).await;
                    Err(ycoding_store::Error::QueueFull.into())
                },
            )
            .await;
            assert!(ended.is_err());
            let took = started.elapsed().as_millis();
            assert!((450..5_000).contains(&took), "{write} {read}: {took} ms");
        }
        let clock = Blocked {
            held: Mutex::default(),
            slept: Mutex::default(),
            until: u64::MAX,
        };
        let mut retry = Retry::new(CONFIRM_MILLISECONDS);
        while retry.pause(&clock).await {}
        assert!(clock.total() <= CONFIRM_MILLISECONDS);
        assert!(clock.total() > CONFIRM_MILLISECONDS - 1_000);
    }
}
