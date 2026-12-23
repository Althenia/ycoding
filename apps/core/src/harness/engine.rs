use super::{Draft, Kind, Ledger, Trigger, signal};
use crate::resources::recall::event::{self, Delivery, Lesson, LessonFuture, Lessons};
use std::{future::Future, pin::Pin, sync::Arc, time::Duration};
use ycoding_schema::session;

const REFLECTION_LIMIT: Duration = Duration::from_secs(60);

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
        }
    }

    pub fn with_reflection_limit(mut self, limit: Duration) -> Self {
        self.limit = limit;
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

    pub async fn learn(
        &self,
        session: &session::Id,
        agent: &str,
        trigger: Trigger,
    ) -> Result<Option<String>, Error> {
        let request = self.reflector.request(agent, &trigger);
        let chars = request.chars().count() as u64;
        self.on_ledger(move |ledger| ledger.requested(chars))
            .await?;
        let outcome =
            match crate::exec::timeout(self.limit, self.reflector.reflect(session, agent, request))
                .await
            {
                Ok(outcome) => outcome,
                Err(_) => Err(Error::Unavailable(format!(
                    "reflection did not answer in {} seconds",
                    self.limit.as_secs()
                ))),
            };
        let owner = session
            .as_lossless()
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let saved = match outcome {
            Ok(None) => return Ok(None),
            Ok(Some(reflection)) => {
                let keyed = matches!(
                    trigger.kind,
                    Kind::FixedFailure | Kind::Denial | Kind::FixedStep
                );
                let draft = Draft {
                    cue: reflection.cue,
                    lesson: reflection.lesson,
                    tool: trigger.tool.filter(|_| keyed),
                    error: trigger
                        .error
                        .filter(|error| keyed && signal::secretless(error.as_str())),
                    path: trigger.path,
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
                let text = error.to_string();
                self.on_ledger(move |ledger| ledger.failed(&text)).await?;
                Err(error)
            }
        }
    }
}

impl Lessons for Engine {
    fn candidates<'a>(&'a self, event: &'a event::Event) -> LessonFuture<'a, Vec<Lesson>> {
        let event = event.clone();
        Box::pin(async move {
            self.on_ledger(move |ledger| ledger.offer(&event))
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(%error, "harness lessons could not be read");
                    Vec::new()
                })
        })
    }

    fn delivered<'a>(
        &'a self,
        event: &'a event::Event,
        deliveries: &'a [Delivery],
    ) -> LessonFuture<'a, ()> {
        let event = event.clone();
        let deliveries = deliveries.to_vec();
        Box::pin(async move {
            if let Err(error) = self
                .on_ledger(move |ledger| ledger.delivered(&event, &deliveries))
                .await
            {
                tracing::warn!(%error, "harness delivery could not be recorded");
            }
        })
    }
}
