use super::{Draft, Kind, Ledger, Trigger, signal};
use crate::resources::recall::event::{
    self, Assignment, Delivery, Exclusion, Lesson, LessonFuture, LessonScope, Lessons, Transport,
};
use async_lock::{Semaphore, SemaphoreGuard, SemaphoreGuardArc};
use std::{future::Future, pin::Pin, sync::Arc, time::Duration};
use ycoding_schema::session;
use ycoding_store::analytics::operations::{self, Metric, Outcome};

const REFLECTION_LIMIT: Duration = Duration::from_secs(60);
const REQUEST_BYTES: usize = 16 * 1024;
static PROCESS_SLOTS: Semaphore = Semaphore::new(4);

#[derive(Clone)]
struct ReflectionSlots(Arc<Semaphore>);

impl Default for ReflectionSlots {
    fn default() -> Self {
        Self(Arc::new(Semaphore::new(1)))
    }
}

impl ReflectionSlots {
    fn reserve(&self) -> Option<(SemaphoreGuardArc, SemaphoreGuard<'static>)> {
        Some((self.0.try_acquire_arc()?, PROCESS_SLOTS.try_acquire()?))
    }
}

#[repr(u16)]
enum Evaluation {
    Reflection = 3,
    Capacity = 4,
    Scope = 5,
    Evidence = 6,
    Trial = 7,
    Abstained = 8,
    Limit = 9,
}

impl Evaluation {
    fn record(self, outcome: Outcome) {
        operations::record_workload(Metric::HarnessEvaluation, 1, outcome, self as u16, 0);
    }

    fn skipped(self) -> Option<String> {
        self.record(Outcome::Ok);
        None
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("outside the effective authorization: {0}")]
    Denied(String),
    #[error("invalid harness data: {0}")]
    Invalid(String),
    #[error("unavailable: {0}")]
    Unavailable(String),
    #[error("conflict: {0}")]
    Conflict(String),
}

pub type Pending<'a, T> = Pin<Box<dyn Future<Output = Result<T, Error>> + Send + 'a>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub session: session::Id,
    pub experiences: Vec<String>,
}

pub trait Events: Send + Sync {
    fn emit(&self, event: Event);
}

pub struct Reflection {
    pub cue: String,
    pub lesson: String,
}

pub trait Reflector: Send + Sync {
    fn current<'a>(
        &'a self,
        _: &'a session::Id,
        _: &'a session::Id,
        _: &'a str,
        _: &'a str,
    ) -> Pending<'a, bool> {
        Box::pin(std::future::ready(Ok(false)))
    }

    fn request(&self, agent: &str, trigger: &Trigger) -> String;
    fn reflect<'a>(
        &'a self,
        session: &'a session::Id,
        agent: &'a str,
        request: String,
    ) -> Pending<'a, Option<Reflection>>;
}

#[derive(Clone)]
pub struct Engine {
    ledger: Arc<Ledger>,
    reflector: Arc<dyn Reflector>,
    events: Arc<dyn Events>,
    limit: Duration,
    slots: ReflectionSlots,
}

impl Engine {
    pub fn new(
        ledger: Arc<Ledger>,
        reflector: Arc<dyn Reflector>,
        events: Arc<dyn Events>,
    ) -> Self {
        Self {
            ledger,
            reflector,
            events,
            limit: REFLECTION_LIMIT,
            slots: ReflectionSlots::default(),
        }
    }

    pub fn with_reflection_limit(mut self, limit: Duration) -> Self {
        self.limit = limit.min(REFLECTION_LIMIT);
        self
    }

    async fn on_ledger<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Ledger) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let ledger = self.ledger.clone();
        crate::exec::spawn_blocking(move || work(&ledger))
            .await
            .map_err(|error| Error::Unavailable(error.to_string()))?
    }

    pub async fn import(&self) -> Result<usize, Error> {
        self.on_ledger(Ledger::import).await
    }

    pub fn schedule(
        &self,
        session: session::Id,
        family: session::Id,
        agent: String,
        trigger: Trigger,
    ) {
        let Some(permits) = self.slots.reserve() else {
            Evaluation::Capacity.record(Outcome::Ok);
            return;
        };
        let engine = self.clone();
        match crate::exec::try_spawn_on_pool(async move {
            let _permits = permits;
            if engine
                .reflect_once(&session, &family, &agent, trigger)
                .await
                .is_err()
            {
                tracing::warn!("Harness reflection did not complete");
            }
        }) {
            Ok(handle) => handle.detach(),
            Err(_) => Evaluation::Capacity.record(Outcome::Busy),
        }
    }

    pub async fn learn(
        &self,
        session: &session::Id,
        agent: &str,
        trigger: Trigger,
    ) -> Result<Option<String>, Error> {
        self.learn_in(session, session, agent, trigger).await
    }

    pub async fn learn_in(
        &self,
        session: &session::Id,
        family: &session::Id,
        agent: &str,
        trigger: Trigger,
    ) -> Result<Option<String>, Error> {
        let Some(_permits) = self.slots.reserve() else {
            return Ok(Evaluation::Capacity.skipped());
        };
        self.reflect_once(session, family, agent, trigger).await
    }

    async fn reflect_once(
        &self,
        session: &session::Id,
        family: &session::Id,
        agent: &str,
        trigger: Trigger,
    ) -> Result<Option<String>, Error> {
        let Some(repository) = self.ledger.repository() else {
            return Ok(Evaluation::Scope.skipped());
        };
        let Some(owner) = family.as_lossless().as_str().map(str::to_owned) else {
            return Ok(Evaluation::Scope.skipped());
        };
        let keyed = trigger.kind == Kind::FixedFailure
            && trigger.tool.is_some()
            && trigger
                .error
                .as_ref()
                .is_some_and(|error| signal::secretless(error.as_str()));
        let path = trigger.path.as_deref().is_some_and(signal::usable_path);
        if !matches!(trigger.kind, Kind::FixedFailure | Kind::Rework) || !(keyed || path) {
            return Ok(Evaluation::Evidence.skipped());
        }
        if agent.is_empty()
            || !self
                .reflector
                .current(session, family, agent, repository)
                .await?
        {
            return Ok(Evaluation::Scope.skipped());
        }
        let check = owner.clone();
        if !self
            .on_ledger(move |ledger| ledger.can_learn(&check))
            .await?
        {
            return Ok(Evaluation::Trial.skipped());
        }
        let request = self.reflector.request(agent, &trigger);
        if self.limit.is_zero() || request.len() > REQUEST_BYTES {
            return Ok(Evaluation::Limit.skipped());
        }
        let chars = request.chars().count() as u64;
        self.on_ledger(move |ledger| ledger.requested(chars))
            .await?;
        let outcome =
            match crate::exec::timeout(self.limit, self.reflector.reflect(session, agent, request))
                .await
            {
                Ok(outcome) => {
                    Evaluation::Reflection.record(if outcome.is_ok() {
                        Outcome::Ok
                    } else {
                        Outcome::Failed
                    });
                    outcome
                }
                Err(_) => {
                    Evaluation::Reflection.record(Outcome::Timeout);
                    Err(Error::Unavailable(format!(
                        "reflection did not answer in {} seconds",
                        self.limit.as_secs()
                    )))
                }
            };
        if !self
            .reflector
            .current(session, family, agent, repository)
            .await?
        {
            return Ok(Evaluation::Scope.skipped());
        }
        let saved = match outcome {
            Ok(None) => return Ok(Evaluation::Abstained.skipped()),
            Ok(Some(reflection)) => {
                if !signal::secretless(&reflection.cue) || !signal::secretless(&reflection.lesson) {
                    return Ok(Evaluation::Evidence.skipped());
                }
                let draft = Draft {
                    cue: reflection.cue,
                    lesson: reflection.lesson,
                    tool: trigger.tool.filter(|_| keyed),
                    error: trigger.error.filter(|_| keyed),
                    path: trigger.path.filter(|_| path),
                };
                self.on_ledger(move |ledger| ledger.record(&owner, &draft))
                    .await
            }
            Err(error) => Err(error),
        };
        match saved {
            Ok(id) => {
                self.events.emit(Event {
                    session: session.clone(),
                    experiences: vec![id.clone()],
                });
                Ok(Some(id))
            }
            Err(error) => {
                self.on_ledger(|ledger| ledger.failed("reflection failed"))
                    .await?;
                Err(error)
            }
        }
    }
}

impl Ledger {
    fn scoped<'a, T: Default + Send + 'static>(
        &'a self,
        family: Option<String>,
        work: impl FnOnce(&Ledger, &str) -> Result<T, Error> + Send + 'static,
    ) -> LessonFuture<'a, T> {
        let Some(family) = family else {
            return Box::pin(std::future::ready(T::default()));
        };
        let ledger = self.clone();
        Box::pin(async move {
            match crate::exec::spawn_blocking(move || work(&ledger, &family)).await {
                Ok(Ok(value)) => value,
                _ => {
                    tracing::warn!("harness lesson operation unavailable");
                    T::default()
                }
            }
        })
    }
}

impl Lessons for Ledger {
    fn eligible<'a>(
        &'a self,
        scope: LessonScope<'a>,
        event: &'a event::Event,
    ) -> LessonFuture<'a, Vec<Lesson>> {
        let owner = self.family(scope, Some(event));
        let event = event.clone();
        self.scoped(owner, move |ledger, family| {
            ledger.candidates(family, &event)
        })
    }

    fn assign<'a>(
        &'a self,
        scope: LessonScope<'a>,
        event: &'a event::Event,
        fitting: &'a [Delivery],
    ) -> LessonFuture<'a, Vec<Assignment>> {
        let owner = self.family(scope, Some(event));
        let event = event.clone();
        let fitting = fitting.to_vec();
        self.scoped(owner, move |ledger, family| {
            ledger.select(family, &event, &fitting)
        })
    }

    fn restore<'a>(
        &'a self,
        scope: LessonScope<'a>,
        id: &'a str,
        revision: &'a str,
    ) -> LessonFuture<'a, Option<(Lesson, Assignment)>> {
        let id = id.to_owned();
        let revision = revision.to_owned();
        self.scoped(self.family(scope, None), move |ledger, family| {
            ledger.replay(family, &id, &revision)
        })
    }

    fn transition<'a>(
        &'a self,
        rows: &'a [Assignment],
        attempt: &'a str,
        stage: Transport,
    ) -> LessonFuture<'a, bool> {
        let rows = rows.to_vec();
        let attempt = attempt.to_owned();
        self.scoped(self.repository().map(str::to_owned), move |ledger, _| {
            ledger.transport(&rows, &attempt, stage)
        })
    }

    fn exclude<'a>(
        &'a self,
        scope: LessonScope<'a>,
        event: &'a event::Event,
        reason: Exclusion,
    ) -> LessonFuture<'a, ()> {
        let owner = self.family(scope, Some(event));
        let event = event.clone();
        self.scoped(owner, move |ledger, family| {
            ledger.excluded(family, &event, reason)
        })
    }
}

impl Lessons for Engine {
    fn eligible<'a>(
        &'a self,
        scope: LessonScope<'a>,
        event: &'a event::Event,
    ) -> LessonFuture<'a, Vec<Lesson>> {
        self.ledger.eligible(scope, event)
    }

    fn assign<'a>(
        &'a self,
        scope: LessonScope<'a>,
        event: &'a event::Event,
        fitting: &'a [Delivery],
    ) -> LessonFuture<'a, Vec<Assignment>> {
        self.ledger.assign(scope, event, fitting)
    }

    fn restore<'a>(
        &'a self,
        scope: LessonScope<'a>,
        id: &'a str,
        revision: &'a str,
    ) -> LessonFuture<'a, Option<(Lesson, Assignment)>> {
        Lessons::restore(self.ledger.as_ref(), scope, id, revision)
    }

    fn transition<'a>(
        &'a self,
        rows: &'a [Assignment],
        attempt: &'a str,
        stage: Transport,
    ) -> LessonFuture<'a, bool> {
        self.ledger.transition(rows, attempt, stage)
    }

    fn exclude<'a>(
        &'a self,
        scope: LessonScope<'a>,
        event: &'a event::Event,
        reason: Exclusion,
    ) -> LessonFuture<'a, ()> {
        self.ledger.exclude(scope, event, reason)
    }
}

#[cfg(test)]
mod tests {
    use super::ReflectionSlots;

    #[test]
    fn reflection_capacity_is_reserved_before_spawn_and_released_on_drop() {
        let locations: [ReflectionSlots; 5] = std::array::from_fn(|_| ReflectionSlots::default());
        let permit = locations[0].reserve().expect("first reflection");
        assert!(locations[0].clone().reserve().is_none());
        let other: Vec<_> = locations[1..4]
            .iter()
            .map(|slots| slots.reserve().unwrap())
            .collect();
        assert!(locations[4].reserve().is_none());
        drop(permit);
        let next = locations[4].reserve().expect("process capacity released");
        assert!(locations[0].reserve().is_none());
        drop(other);
        assert!(locations[0].reserve().is_some());
        drop(next);
        assert!(locations[4].reserve().is_some());
    }
}
