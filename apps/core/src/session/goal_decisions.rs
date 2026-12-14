mod candidate;
mod family;
mod pass;
mod receipt;
mod recovery;
mod restart;
mod resume;
mod trigger;

#[cfg(test)]
#[path = "goal_decisions_shutdown_tests.rs"]
mod shutdown_tests;

use crate::exec::{TaskError, TaskHandle};
use crate::{
    coordination::decisions::{Clock, Current, Settings},
    event_feed::{Feed, Payload, ResumeError},
    process::guardrails::Guardrails,
    session::{autonomy, orchestration, store},
    tools::policy::{forms::Forms, permissions::Permissions, questions::Questions},
};
use futures_util::{FutureExt, Stream, stream::FuturesUnordered};
use maitake_sync::{OwnedMutexGuard, WaitQueue, blocking::DefaultMutex};
use see::sync as watch;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    future::Future,
    ops::Bound,
    pin::Pin,
    sync::{
        Arc, Mutex, MutexGuard, Weak,
        atomic::{AtomicU64, Ordering},
    },
};
use ycoding_schema::{LosslessString, session};
use ycoding_store::{Client, TableSpec, analytics::facts, session::SessionTable};

pub const CONSUMER: &str = "goal_decisions";

pub const HANDLED_EVENTS: &[&str] = &[
    "permission.asked",
    "permission.replied",
    "permission.deferred",
    "guardrail.asked",
    "guardrail.replied",
    "guardrail.deferred",
    "session.guardrail.decided.1",
    "form.created",
    "form.replied",
    "form.cancelled",
    "form.timed_out",
    "form.deferred",
    crate::session::question_settlement::KIND,
    "question.asked",
    "question.replied",
    "question.rejected",
    "question.timed_out",
    "question.deferred",
    "session.review.deferred.1",
    "session.review.decided.1",
    "session.review.withdrawn.1",
    "session.task.updated.1",
    "session.context.observed.1",
];

const MAX_ROUNDS: usize = 2;
const FAMILY_LIMIT: usize = 512;
const REQUEST_LIMIT: usize = 64;
const SCAN_PAGES: usize = 64;
const PAGE: usize = 128;
const TEXT_LIMIT: usize = 1000;
const RECEIPT_PREFIX: &str = "msg_goaldec_";
const UNMATCHED_FACT_WAKE_THRESHOLD: u64 = 64;

pub(crate) type Fallible<T> = Result<T, ycoding_store::Error>;
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub type Locate = Arc<dyn Fn(session::Id) -> BoxFuture<'static, Option<Located>> + Send + Sync>;

pub trait Execution: Send + Sync + 'static {
    fn active(&self) -> Vec<session::Id>;
    fn wake(&self, id: &session::Id) -> Result<(), String>;
}

pub type ProofFuture<'a> =
    BoxFuture<'a, Result<String, crate::coordination::decision_context::Error>>;

pub trait AuthorityProof: Send + Sync + 'static {
    fn authority_digest(&self, session: &session::Id) -> ProofFuture<'_>;
}

pub trait Synthesize: Send + Sync + 'static {
    fn synthesize(
        &self,
        owner: &session::Id,
        prompt: String,
    ) -> BoxFuture<'_, Result<String, String>>;
}

#[derive(Clone)]
pub struct Located {
    pub permissions: Option<Permissions>,
    pub guardrails: Option<Guardrails>,
    pub forms: Option<Forms>,
    pub questions: Option<Questions>,
    pub shell_active: Option<ShellActive>,
    pub lease: Arc<dyn Send + Sync>,
    pub is_current: Current,
}

pub type ShellActive = Arc<dyn Fn(&session::Id) -> bool + Send + Sync>;

pub struct Options {
    pub client: Client,
    pub autonomy: autonomy::Service,
    pub execution: Arc<dyn Execution>,
    pub orchestration: orchestration::Service,
    pub settings: Settings,
    pub locate: Locate,
    pub proof: Arc<dyn AuthorityProof>,
    pub synthesize: Arc<dyn Synthesize>,
    pub now: Option<Clock>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Permission,
    Guardrail,
    Form,
    Question,
    ChildQuestion,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Permission => "permission",
            Self::Guardrail => "guardrail",
            Self::Form => "form",
            Self::Question => "question",
            Self::ChildQuestion => "child_question",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "permission" => Some(Self::Permission),
            "guardrail" => Some(Self::Guardrail),
            "form" => Some(Self::Form),
            "question" => Some(Self::Question),
            "child_question" => Some(Self::ChildQuestion),
            _ => None,
        }
    }

    pub(crate) fn answers_question(self) -> bool {
        matches!(self, Self::Form | Self::Question | Self::ChildQuestion)
    }

    fn category(self) -> &'static str {
        match self {
            Self::Permission => "permissions",
            Self::Guardrail => "guardrails",
            _ => "answers",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Settled,
    Waiting,
    Resumed,
}

impl Outcome {
    fn as_str(self) -> &'static str {
        match self {
            Self::Settled => "settled",
            Self::Waiting => "waiting",
            Self::Resumed => "resumed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Requirement {
    pub goal_digest: String,
    pub iteration: u64,
    pub revision: i64,
}

struct Inner {
    client: Client,
    sessions: store::Service,
    autonomy: autonomy::Service,
    execution: Arc<dyn Execution>,
    orchestration: orchestration::Service,
    settings: Settings,
    locate: Locate,
    proof: Arc<dyn AuthorityProof>,
    synthesize: Arc<dyn Synthesize>,
    now: Option<Clock>,
    locks: Mutex<BTreeMap<session::Id, Weak<maitake_sync::Mutex<()>>>>,
    queued: Mutex<BTreeMap<session::Id, watch::Receiver<bool>>>,
    attempts: Mutex<BTreeMap<session::Id, BTreeMap<String, BTreeSet<String>>>>,
}

#[derive(Clone)]
pub struct GoalDecisions(Arc<Inner>);

pub struct Started {
    stop: watch::Sender<bool>,
    work: [Arc<Mutex<Work>>; 2],
    drain: maitake_sync::Mutex<Shutdown>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Worker {
    Events,
    Reconciliation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JoinFailure {
    Panic,
    Cancelled,
}

impl JoinFailure {
    fn from_join(error: &TaskError) -> Self {
        if error.is_cancelled() {
            Self::Cancelled
        } else {
            Self::Panic
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShutdownFailure {
    pub worker: Worker,
    pub task: Option<u64>,
    pub kind: JoinFailure,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShutdownFailed {
    failures: Vec<ShutdownFailure>,
}

impl ShutdownFailed {
    pub fn failures(&self) -> &[ShutdownFailure] {
        &self.failures
    }
}

impl std::fmt::Display for ShutdownFailed {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "Goal decision shutdown failed for {} tasks",
            self.failures.len()
        )
    }
}

impl std::error::Error for ShutdownFailed {}

struct TrackedTask {
    id: u64,
    handle: TaskHandle<()>,
}

impl Future for TrackedTask {
    type Output = (u64, Result<(), TaskError>);

    fn poll(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        Pin::new(&mut self.handle)
            .poll(cx)
            .map(|result| (self.id, result))
    }
}

#[derive(Default)]
struct TaskSet {
    tasks: FuturesUnordered<TrackedTask>,
}

impl TaskSet {
    fn spawn(&mut self, id: u64, future: impl Future<Output = ()> + Send + 'static) {
        self.tasks.push(TrackedTask {
            id,
            handle: crate::exec::spawn(future),
        });
    }

    fn poll_join_next_with_id(
        &mut self,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<(u64, Result<(), TaskError>)>> {
        Pin::new(&mut self.tasks).poll_next(cx)
    }

    fn try_join_next_with_id(&mut self) -> Option<(u64, Result<(), TaskError>)> {
        let waker = futures_util::task::noop_waker();
        let mut cx = std::task::Context::from_waker(&waker);
        match self.poll_join_next_with_id(&mut cx) {
            std::task::Poll::Ready(item) => item,
            std::task::Poll::Pending => None,
        }
    }

    #[cfg(test)]
    fn poll_join_next(
        &mut self,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<(), TaskError>>> {
        self.poll_join_next_with_id(cx)
            .map(|item| item.map(|(_, result)| result))
    }

    fn abort_all(&mut self) {
        for task in self.tasks.iter_mut() {
            task.handle.abort();
        }
    }
}

#[derive(Default)]
struct Work {
    stopped: bool,
    tasks: TaskSet,
    next: u64,
    admitted: BTreeMap<u64, u64>,
    failures: BTreeMap<u64, JoinFailure>,
}

fn locked_work(work: &Mutex<Work>) -> MutexGuard<'_, Work> {
    work.lock().unwrap_or_else(|error| error.into_inner())
}

const MAX_ACTIVE_DECISIONS: usize = 32;

async fn admit_work(
    work: &Mutex<Work>,
    stopped: &mut watch::Receiver<bool>,
    future: impl Future<Output = ()> + Send + 'static,
) {
    let capacity = std::future::poll_fn(|cx| {
        let mut work = locked_work(work);
        while !work.stopped && work.admitted.len() >= MAX_ACTIVE_DECISIONS {
            match work.tasks.poll_join_next_with_id(cx) {
                std::task::Poll::Ready(Some(result)) => work.record(result),
                std::task::Poll::Ready(None) => break,
                std::task::Poll::Pending => return std::task::Poll::Pending,
            }
        }
        std::task::Poll::Ready(())
    });
    futures_util::select_biased! {
        _ = stopped.wait_for(|stopped| *stopped).fuse() => {},
        _ = capacity.fuse() => { locked_work(work).spawn(future); },
    }
}

impl Work {
    fn spawn(&mut self, future: impl Future<Output = ()> + Send + 'static) -> bool {
        if self.stopped || self.admitted.len() >= MAX_ACTIVE_DECISIONS {
            return false;
        }
        let id = self.next;
        self.tasks.spawn(id, future);
        self.admitted.insert(id, id);
        self.next += 1;
        true
    }

    fn record(&mut self, result: (u64, Result<(), TaskError>)) {
        match result {
            (id, Ok(())) => {
                self.admitted.remove(&id);
            }
            (id, Err(error)) => {
                let task = self
                    .admitted
                    .remove(&id)
                    .expect("Goal decision task is owned");
                self.failures.insert(task, JoinFailure::from_join(&error));
            }
        }
    }

    fn reap(&mut self) {
        while let Some(result) = self.tasks.try_join_next_with_id() {
            self.record(result);
        }
    }
}

struct Shutdown {
    tasks: VecDeque<(Worker, TaskHandle<()>)>,
    failures: Vec<ShutdownFailure>,
    result: Option<Result<(), ShutdownFailed>>,
}

impl Started {
    fn new(
        stop: watch::Sender<bool>,
        work: [Arc<Mutex<Work>>; 2],
        tasks: Vec<(Worker, TaskHandle<()>)>,
    ) -> Self {
        Self {
            stop,
            work,
            drain: maitake_sync::Mutex::new(Shutdown {
                tasks: tasks.into(),
                failures: Vec::new(),
                result: None,
            }),
        }
    }

    pub async fn shutdown(&self) -> Result<(), ShutdownFailed> {
        for work in &self.work {
            locked_work(work).stopped = true;
        }
        let _ = self.stop.send_replace(true);
        let mut drain = self.drain.lock().await;
        if let Some(result) = &drain.result {
            return result.clone();
        }
        while let Some((worker, task)) = drain.tasks.front_mut() {
            let worker = *worker;
            let result = task.await;
            drain.tasks.pop_front();
            if let Err(error) = result {
                drain.failures.push(ShutdownFailure {
                    worker,
                    task: None,
                    kind: JoinFailure::from_join(&error),
                });
            }
        }
        for work in &self.work {
            loop {
                let result =
                    std::future::poll_fn(|cx| locked_work(work).tasks.poll_join_next_with_id(cx))
                        .await;
                let Some(result) = result else { break };
                locked_work(work).record(result);
            }
        }
        let mut failures = drain.failures.clone();
        for (worker, work) in [Worker::Events, Worker::Reconciliation]
            .into_iter()
            .zip(&self.work)
        {
            failures.extend(locked_work(work).failures.iter().map(|(&task, &kind)| {
                ShutdownFailure {
                    worker,
                    task: Some(task),
                    kind,
                }
            }));
        }
        let result = if failures.is_empty() {
            Ok(())
        } else {
            Err(ShutdownFailed { failures })
        };
        drain.result = Some(result.clone());
        result
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        let _ = self.stop.send_replace(true);
        for work in &self.work {
            let mut work = locked_work(work);
            work.stopped = true;
            work.tasks.abort_all();
        }
        for (_, task) in &mut self.drain.get_mut().tasks {
            task.abort();
        }
    }
}

struct Unqueue<'a> {
    inner: &'a Inner,
    owner: &'a session::Id,
    armed: bool,
}

impl Unqueue<'_> {
    fn release(&mut self) {
        if std::mem::take(&mut self.armed) {
            self.inner
                .queued
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .remove(self.owner);
        }
    }
}

impl Drop for Unqueue<'_> {
    fn drop(&mut self) {
        self.release();
    }
}

impl GoalDecisions {
    pub fn new(options: Options) -> Self {
        Self(Arc::new(Inner {
            sessions: store::Service::new(options.client.clone()),
            client: options.client,
            autonomy: options.autonomy,
            execution: options.execution,
            orchestration: options.orchestration,
            settings: options.settings,
            locate: options.locate,
            proof: options.proof,
            synthesize: options.synthesize,
            now: options.now,
            locks: Mutex::default(),
            queued: Mutex::default(),
            attempts: Mutex::default(),
        }))
    }

    pub fn start(&self, feed: &Feed, autonomy: autonomy::Service) -> Result<Started, ResumeError> {
        let notify = Arc::new(WaitQueue::new());
        let wake = notify.clone();
        let mut subscriber = feed.subscribe_recovery(HANDLED_EVENTS, move || wake.wake())?;
        let feed = feed.clone();
        let mut changes = autonomy.changes();
        let work: [Arc<Mutex<Work>>; 2] =
            std::array::from_fn(|_| Arc::new(Mutex::new(Work::default())));
        let (stop, stopped) = watch::channel(false);
        let events = {
            let this = self.clone();
            let work = work[0].clone();
            let mut stopped = stopped.clone();
            crate::exec::spawn(async move {
                let durable = this.ensure_durable_consumer().await;
                let _commit_observation = if durable {
                    let unmatched_fact_commits = AtomicU64::new(0);
                    let weak_notify = Arc::downgrade(&notify);
                    let observer_stopped = stopped.clone();
                    let observation = this.0.client.observe_commits(move |tables| {
                        if *observer_stopped.borrow() {
                            return false;
                        }
                        let Some(notify) = weak_notify.upgrade() else {
                            return false;
                        };
                        if tables.contains(&facts::FactTable::NAME)
                            && (unmatched_fact_commits.fetch_add(1, Ordering::AcqRel) + 1)
                                .is_multiple_of(UNMATCHED_FACT_WAKE_THRESHOLD)
                        {
                            notify.wake();
                        }
                        true
                    });
                    this.drain_durable_facts(&stopped).await;
                    Some(observation)
                } else {
                    None
                };
                loop {
                    futures_util::select_biased! {
                        _ = stopped.wait_for(|stopped| *stopped).fuse() => return,
                        _ = notify.wait().fuse() => {},
                    }
                    let mut overflowed = false;
                    loop {
                        if *stopped.borrow() {
                            return;
                        }
                        match subscriber.next() {
                            Ok(Some(item)) => {
                                if durable && matches!(item.payload, Payload::Durable(_)) {
                                    continue;
                                }
                                let this = this.clone();
                                admit_work(&work, &mut stopped, async move {
                                    this.handle(&item.payload).await
                                })
                                .await;
                            }
                            Ok(None) => break,
                            Err(_) => {
                                tracing::warn!(
                                    "Goal decision feed overflowed; resubscribing and draining durable facts"
                                );
                                let wake = notify.clone();
                                match feed.subscribe_recovery(HANDLED_EVENTS, move || wake.wake()) {
                                    Ok(next) => subscriber = next,
                                    Err(_) => {
                                        tracing::error!("Goal decision subscription failed");
                                        return;
                                    }
                                }
                                overflowed = true;
                                break;
                            }
                        }
                    }
                    if durable && !*stopped.borrow() {
                        this.drain_durable_facts(&stopped).await;
                    }
                    if overflowed && !*stopped.borrow() {
                        let this = this.clone();
                        admit_work(
                            &work,
                            &mut stopped,
                            async move { this.recover_overflow().await },
                        )
                        .await;
                    }
                    locked_work(&work).reap();
                }
            })
        };
        let reconciliation = {
            let this = self.clone();
            let work = work[1].clone();
            let mut stopped = stopped;
            let recovery = self.clone();
            locked_work(&work).spawn(async move {
                if let Err(error) = recovery.recover_pending_question_settlements().await {
                    tracing::warn!(%error, "Goal question settlement recovery failed");
                }
            });
            crate::exec::spawn(async move {
                loop {
                    let id = futures_util::select_biased! {
                        _ = stopped.wait_for(|stopped| *stopped).fuse() => return,
                        id = changes.next().fuse() => id,
                    };
                    let Some(id) = id else { return };
                    let this = this.clone();
                    admit_work(
                        &work,
                        &mut stopped,
                        async move { this.reconcile(&id).await },
                    )
                    .await;
                    locked_work(&work).reap();
                }
            })
        };
        Ok(Started::new(
            stop,
            work,
            vec![
                (Worker::Events, events),
                (Worker::Reconciliation, reconciliation),
            ],
        ))
    }

    async fn ensure_durable_consumer(&self) -> bool {
        let client = self.0.client.clone();
        match crate::exec::spawn_blocking(move || facts::ensure_consumer(&client, CONSUMER)).await {
            Ok(Ok(_)) => true,
            Ok(Err(ycoding_store::Error::UnregisteredTable(_))) => false,
            Ok(Err(error)) => {
                tracing::warn!(%error, "Goal decision durable cursor unavailable");
                false
            }
            Err(_) => {
                tracing::warn!("Goal decision durable cursor setup failed");
                false
            }
        }
    }

    async fn drain_durable_facts(&self, stopped: &watch::Receiver<bool>) {
        loop {
            if *stopped.borrow() {
                return;
            }
            let client = self.0.client.clone();
            let read = crate::exec::spawn_blocking(move || {
                let snapshot = client.snapshot()?;
                let batch = facts::read_event_batch(&snapshot, CONSUMER, 64)?;
                let floor = if batch.behind_floor {
                    facts::retained_floor(&snapshot)?
                } else {
                    0
                };
                Ok::<_, ycoding_store::Error>((batch, floor))
            })
            .await;
            let (batch, floor) = match read {
                Ok(Ok(value)) => value,
                Ok(Err(ycoding_store::Error::UnregisteredTable(_))) => return,
                Ok(Err(error)) => {
                    tracing::warn!(%error, "Goal decision durable fact read failed");
                    return;
                }
                Err(_) => {
                    tracing::warn!("Goal decision durable fact read task failed");
                    return;
                }
            };
            if batch.behind_floor {
                tracing::warn!(
                    consumer = CONSUMER,
                    cursor = batch.position.cursor,
                    floor,
                    "Goal decision durable cursor fell behind retained fact floor"
                );
            }
            let target = if batch.behind_floor {
                batch.last_sequence.max(floor)
            } else {
                batch.last_sequence
            };
            if target <= batch.position.cursor {
                return;
            }
            for (_, event) in batch.events {
                if *stopped.borrow() {
                    return;
                }
                if event
                    .type_
                    .as_str()
                    .is_some_and(|kind| HANDLED_EVENTS.contains(&kind))
                {
                    self.handle(&Payload::Durable(event)).await;
                }
            }
            let client = self.0.client.clone();
            match crate::exec::spawn_blocking(move || {
                facts::advance_consumer(&client, CONSUMER, target)
            })
            .await
            {
                Ok(Ok(())) => {}
                Ok(Err(ycoding_store::Error::UnregisteredTable(_))) => return,
                Ok(Err(error)) => {
                    tracing::warn!(%error, "Goal decision durable cursor advance failed");
                    return;
                }
                Err(_) => {
                    tracing::warn!("Goal decision durable cursor advance task failed");
                    return;
                }
            }
            crate::exec::yield_now().await;
        }
    }

    async fn recover_overflow(&self) {
        if let Err(error) = self.recover_pending_question_settlements().await {
            tracing::warn!(%error, "Goal question settlement overflow recovery failed");
        }
        let owners = match self.active_goal_owners() {
            Ok(owners) => owners,
            Err(error) => {
                tracing::warn!(%error, "Goal overflow recovery could not list goal owners");
                return;
            }
        };
        for owner in owners {
            self.inspect(&owner).await;
        }
    }

    fn active_goal_owners(&self) -> Fallible<Vec<session::Id>> {
        let snapshot = self.0.client.snapshot()?;
        let mut owners = Vec::new();
        let mut after: Option<Vec<u8>> = None;
        loop {
            let rows = snapshot.scan::<SessionTable>(
                after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                Bound::Unbounded,
                PAGE,
            )?;
            let Some(last) = rows.last() else {
                return Ok(owners);
            };
            after = Some(crate::session::key(&last.id));
            owners.extend(rows.iter().filter_map(|record| {
                let row = family::to_row(record)?;
                family::eligible(&row).then_some(row.id)
            }));
            if rows.len() < PAGE {
                return Ok(owners);
            }
        }
    }

    pub async fn handle(&self, payload: &Payload) {
        let Some(trigger) = self.trigger(payload) else {
            return;
        };
        let question_settled = match payload {
            Payload::Durable(event) => {
                event.type_.as_str() == Some(crate::session::question_settlement::KIND)
            }
            Payload::Ephemeral(event) => {
                let request = match &event.data {
                    crate::event_feed::Data::QuestionReplied(reply) => Some(&reply.request_id),
                    crate::event_feed::Data::QuestionRejected(reply) => Some(&reply.request_id),
                    _ => None,
                };
                request.is_some_and(|id| {
                    self.0
                        .client
                        .snapshot()
                        .and_then(|snapshot| {
                            crate::session::question_settlement::lookup(
                                &snapshot,
                                &trigger.session,
                                id,
                            )
                        })
                        .is_ok_and(|event| event.is_some())
                })
            }
        };
        if question_settled
            && let Err(error) = self
                .recover_question_settlements(&trigger.session, None)
                .await
        {
            tracing::warn!(%error, "Goal question settlement replay failed");
            return;
        }
        let Some(owner) = self.owner_of(&trigger.session) else {
            return;
        };
        if (!question_settled || matches!(payload, Payload::Ephemeral(_)))
            && let Some(answered) = &trigger.answered
        {
            let _guard = self.lock(&owner).await;
            if let Err(error) = self.resume(&owner, answered).await {
                tracing::warn!(%error, "Goal decision resume failed");
            }
        }
        self.inspect(&owner).await;
    }

    pub async fn reconcile(&self, session: &session::Id) {
        let nearest = self.owner_of(session);
        let below = match self.subtree(session, false) {
            Ok(rows) => rows
                .into_iter()
                .filter(family::eligible)
                .map(|row| row.id)
                .collect::<Vec<_>>(),
            Err(error) => {
                tracing::warn!(error = %error, "Goal decision reconciliation failed");
                Vec::new()
            }
        };
        let owners = nearest.into_iter().chain(below).collect::<BTreeSet<_>>();
        for owner in owners {
            self.inspect(&owner).await;
        }
    }

    pub async fn inspect(&self, owner: &session::Id) {
        let joined = {
            let mut queued = self
                .0
                .queued
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            match queued.get(owner) {
                Some(done) => Err(done.clone()),
                None => {
                    let (sender, receiver) = watch::channel(false);
                    queued.insert(owner.clone(), receiver);
                    Ok(sender)
                }
            }
        };
        let done = match joined {
            Err(mut receiver) => {
                while !*receiver.borrow_and_update() {
                    if receiver.changed().await.is_err() {
                        return;
                    }
                }
                return;
            }
            Ok(done) => done,
        };
        let mut queued = Unqueue {
            inner: &self.0,
            owner,
            armed: true,
        };
        let guard = self.lock(owner).await;
        queued.release();
        for _ in 0..MAX_ROUNDS {
            if !self.pass(owner).await {
                break;
            }
        }
        drop(guard);
        let _ = done.send_replace(true);
    }

    async fn lock(&self, owner: &session::Id) -> OwnedMutexGuard<(), DefaultMutex> {
        let lock = {
            let mut locks = self
                .0
                .locks
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            locks.retain(|_, lock| lock.strong_count() > 0);
            match locks.get(owner).and_then(Weak::upgrade) {
                Some(lock) => lock,
                None => {
                    let lock = Arc::new(maitake_sync::Mutex::new(()));
                    locks.insert(owner.clone(), Arc::downgrade(&lock));
                    lock
                }
            }
        };
        lock.lock_owned().await
    }

    fn now(&self) -> i64 {
        self.0
            .now
            .as_ref()
            .map_or_else(|| chrono::Utc::now().timestamp_millis(), |clock| clock())
    }
}

pub(crate) fn readable(text: &LosslessString) -> String {
    String::from_utf16_lossy(&text.code_units().collect::<Vec<_>>())
}

pub use crate::resources::decision::workflows::{
    GoalAction, GoalActionInput, GoalActionOutcome, assess_goal_action,
};
