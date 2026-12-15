use std::collections::VecDeque;
use std::collections::hash_map::RandomState;
use std::future::{Future, pending};
use std::hash::{BuildHasher as _, Hasher as _};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_channel::oneshot;
use futures_util::FutureExt as _;
use maitake_sync::{Semaphore, semaphore::OwnedPermit};

use crate::backend::{Backend, BackendError, OwnedProcess};
use crate::client::{
    Acquisition, Cancellation, Client, ClientError, ClientEvent, ClientFactory, Endpoint, Health,
};
use crate::preferences::Mode;
use crate::runtime::{self, TaskHandle};

pub use crate::preferences::{Selection, SharedOrigin};

const STARTUP: Duration = Duration::from_secs(300);
const HEALTH: Duration = Duration::from_secs(5);
const FIRST_EVENT: Duration = Duration::from_secs(2);
const NATIVE_RETIREMENT: Duration = Duration::from_secs(10);
const RECONNECT_DELAYS_MS: [u64; 3] = [100, 550, 600];
// A connection that drops sooner than this after Ready keeps the reconnect backoff
// growing instead of restarting it, so a runtime that accepts and drops cannot
// drive a reconnect storm.
const STABLE_CONNECTION: Duration = Duration::from_secs(30);
const RENDER_EVENT_BYTES: usize = 16_384;
const RENDER_EVENT_SLOTS: usize = 64;

fn reconnect_delay_with(step: usize, entropy: u64) -> Duration {
    let base = Duration::from_millis(RECONNECT_DELAYS_MS[step.min(RECONNECT_DELAYS_MS.len() - 1)]);
    let quarter = base.as_nanos() / 4;
    let extra = (quarter.saturating_mul((entropy % 10_001) as u128)) / 10_000;
    base.saturating_add(Duration::from_nanos(
        u64::try_from(extra).unwrap_or(u64::MAX),
    ))
}

fn reconnect_delay(step: usize) -> Duration {
    let entropy = RandomState::new().build_hasher().finish();
    reconnect_delay_with(step, entropy)
}

pub type Revision = u64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ready {
    pub revision: Revision,
    pub mode: Mode,
    pub version: String,
    pub pid: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    Connecting {
        mode: Mode,
    },
    /// `cause` is the latest observed failure: the stream end that started the
    /// reconnect, then the failure of each automatic retry.
    Reconnecting {
        mode: Mode,
        cause: LifecycleError,
    },
    Disconnecting {
        mode: Mode,
    },
    Failed {
        mode: Mode,
        error: LifecycleError,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Native(String),
    Resync,
    IndexResync,
    SessionResync(String),
    SessionEnded(String),
}

#[derive(Clone)]
pub enum Notice {
    State(State),
    Ready {
        ready: Ready,
        client: Arc<dyn Client>,
    },
    Event {
        revision: Revision,
        event: Event,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LifecycleError {
    #[error(transparent)]
    Backend(#[from] BackendError),
    #[error(transparent)]
    Client(#[from] ClientError),
    #[error("The backend connection was cancelled.")]
    Cancelled,
    #[error("Timed out connecting to the backend. Check the backend and retry.")]
    Timeout,
    #[error("The backend did not return valid native health information.")]
    Health,
    #[error("The private backend health PID does not match the process Desktop started.")]
    Ownership,
    #[error(
        "The bundled runtime's reported version does not match this Desktop release. Reinstall Desktop."
    )]
    Version,
    #[error("The native event subscription did not confirm the backend from the health check.")]
    FirstEvent,
    #[error("The native event stream disconnected. Check the backend and try again.")]
    Stream,
    #[error(
        "Could not confirm that the previous backend connection closed. Close Desktop before connecting again."
    )]
    NativeRetirement,
    #[error("The Desktop connection owner is unavailable.")]
    Worker,
}

type Reply = oneshot::Sender<Result<(), LifecycleError>>;

enum Command {
    Connect(Selection, Reply),
    Disconnect(Reply),
}

impl Command {
    fn reject(self, error: LifecycleError) {
        let (Self::Connect(_, reply) | Self::Disconnect(reply)) = self;
        let _ = reply.send(Err(error));
    }
}

pub struct Lifecycle {
    commands: async_channel::Sender<Command>,
    worker: TaskHandle<Result<(), LifecycleError>>,
}

impl Lifecycle {
    pub fn new(
        backend: Arc<dyn Backend>,
        factory: Arc<dyn ClientFactory>,
        publish: impl Fn(Notice) + Send + 'static,
    ) -> Self {
        Self::buffered(backend, factory, move |notice, _permit| publish(notice))
    }

    pub(crate) fn buffered(
        backend: Arc<dyn Backend>,
        factory: Arc<dyn ClientFactory>,
        publish: impl Fn(Notice, Option<OwnedPermit>) + Send + 'static,
    ) -> Self {
        Self::start(backend, factory, environment_password, publish)
    }

    fn start(
        backend: Arc<dyn Backend>,
        factory: Arc<dyn ClientFactory>,
        password: impl Fn() -> Option<String> + Send + 'static,
        publish: impl Fn(Notice, Option<OwnedPermit>) + Send + 'static,
    ) -> Self {
        let (commands, receiver) = async_channel::bounded(16);
        let worker = runtime::spawn(async move {
            Owner {
                backend,
                factory,
                password,
                publish,
                event_slots: Arc::new(Semaphore::new(RENDER_EVENT_SLOTS)),
                commands: receiver,
                revision: 0,
            }
            .run()
            .await
        });
        Self { commands, worker }
    }

    pub async fn connect(&self, selection: Selection) -> Result<(), LifecycleError> {
        self.command(|reply| Command::Connect(selection, reply))
            .await
    }

    pub async fn disconnect(&self) -> Result<(), LifecycleError> {
        self.command(Command::Disconnect).await
    }

    pub async fn shutdown(self) -> Result<(), LifecycleError> {
        drop(self.commands);
        self.worker.await.map_err(|_| LifecycleError::Worker)?
    }

    async fn command(&self, make: impl FnOnce(Reply) -> Command) -> Result<(), LifecycleError> {
        let (reply, receive) = oneshot::channel();
        self.commands
            .send(make(reply))
            .await
            .map_err(|_| LifecycleError::Worker)?;
        receive.await.map_err(|_| LifecycleError::Worker)?
    }
}

fn environment_password() -> Option<String> {
    shared_password(|name| std::env::var(name).ok())
}

pub(crate) fn recover_saved_local(selection: &Selection, error: LifecycleError) -> bool {
    let Selection::Shared(Some(origin)) = selection else {
        return false;
    };
    origin.url().scheme() == "http"
        && match origin.url().host() {
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            Some(url::Host::Domain("localhost")) => true,
            _ => false,
        }
        && matches!(
            error,
            LifecycleError::Client(
                ClientError::Authentication | ClientError::Refused(_) | ClientError::Unavailable
            )
        )
        && environment_password().is_none()
}

fn shared_password(mut get: impl FnMut(&str) -> Option<String>) -> Option<String> {
    ["YCODING_PASSWORD", "YCODING_SERVER_PASSWORD"]
        .into_iter()
        .find_map(|key| get(key).filter(|secret| !secret.is_empty()))
}

struct Owner<A, P> {
    backend: Arc<dyn Backend>,
    factory: Arc<dyn ClientFactory>,
    password: A,
    publish: P,
    event_slots: Arc<Semaphore>,
    commands: async_channel::Receiver<Command>,
    revision: Revision,
}

#[derive(Default)]
struct Attempt {
    process: Option<Box<dyn OwnedProcess>>,
    private: Option<Arc<Endpoint>>,
    lifetime: Cancellation,
    acquiring: Option<TaskHandle<Result<Acquisition, ClientError>>>,
    client: Option<Arc<dyn Client>>,
    closing: Option<TaskHandle<Result<(), LifecycleError>>>,
    native_uncertain: bool,
    ready_at: Option<Instant>,
}

impl Attempt {
    fn is_lost(&mut self) -> bool {
        self.process
            .as_mut()
            .is_some_and(|process| process.is_lost())
    }

    async fn close_native(&mut self) -> Result<(), LifecycleError> {
        if self.native_uncertain {
            return Err(LifecycleError::NativeRetirement);
        }
        let (acquiring, client) = (self.acquiring.take(), self.client.take());
        if acquiring.is_none() && client.is_none() {
            return Ok(());
        }
        let mut closing = runtime::spawn(async move {
            let client = if let Some(acquiring) = acquiring {
                match acquiring.await {
                    Ok(Ok(acquired)) => Some(acquired.client),
                    Ok(Err(ClientError::Close)) | Err(_) => {
                        return Err(LifecycleError::NativeRetirement);
                    }
                    Ok(Err(_)) => None,
                }
            } else {
                client
            };
            if let Some(client) = client {
                client
                    .close()
                    .await
                    .map_err(|_| LifecycleError::NativeRetirement)?;
            }
            Ok(())
        });
        match runtime::timeout(NATIVE_RETIREMENT, &mut closing).await {
            Ok(result) => result.map_err(|_| LifecycleError::NativeRetirement)?,
            Err(_) => {
                self.closing = Some(closing);
                Err(LifecycleError::NativeRetirement)
            }
        }
    }

    async fn retire(
        &mut self,
        reconnect: bool,
    ) -> (Result<(), LifecycleError>, Result<(), BackendError>) {
        async fn stop_child(
            process: &mut Option<Box<dyn OwnedProcess>>,
        ) -> Result<(), BackendError> {
            match process.as_mut() {
                Some(process) => process.retire().await,
                None => Ok(()),
            }
        }
        let mut process = self.process.take();
        let (native, child) = if reconnect {
            let native = self.close_native().await;
            if native.is_ok() {
                self.lifetime = Cancellation::default();
                self.process = process;
                return (Ok(()), Ok(()));
            }
            (native, stop_child(&mut process).await)
        } else {
            futures_util::join!(self.close_native(), stop_child(&mut process))
        };
        self.private = None;
        if child == Err(BackendError::Unconfirmed) {
            self.process = process;
        }
        (native, child)
    }
}

enum End {
    Command(Option<Command>),
    Failure(LifecycleError),
    Interrupted(LifecycleError),
}

impl<E> From<E> for End
where
    LifecycleError: From<E>,
{
    fn from(error: E) -> Self {
        Self::Failure(error.into())
    }
}

impl<A, P> Owner<A, P>
where
    A: Fn() -> Option<String>,
    P: Fn(Notice, Option<OwnedPermit>),
{
    async fn run(mut self) -> Result<(), LifecycleError> {
        self.state(State::Idle);
        let mut confirmed_failure = None;
        let mut next = self.commands.recv().await.ok();
        while let Some(command) = next {
            if self.commands.is_closed() {
                break;
            }
            match command {
                Command::Disconnect(reply) => {
                    if confirmed_failure.is_none() {
                        self.state(State::Idle);
                    }
                    let _ = reply.send(confirmed_failure.map_or(Ok(()), Err));
                    next = self.commands.recv().await.ok();
                }
                Command::Connect(selection, reply) => {
                    let mode = selection.mode();
                    let mut reply = Some(reply);
                    let mut attempt = Attempt::default();
                    confirmed_failure = None;
                    self.state(State::Connecting { mode });
                    let mut reconnecting = None;
                    loop {
                        let end = self
                            .drive(&selection, &mut attempt, &mut reply, reconnecting)
                            .await;
                        attempt.lifetime.cancel();
                        let replacement_mode = match &end {
                            End::Command(Some(Command::Connect(selection, _))) => {
                                Some(selection.mode())
                            }
                            _ => None,
                        };
                        let escalate = |step: usize| (step + 1).min(RECONNECT_DELAYS_MS.len() - 1);
                        let reconnect = match &end {
                            End::Interrupted(_) => Some(match (reconnecting, attempt.ready_at) {
                                (Some(step), Some(ready))
                                    if ready.elapsed() < STABLE_CONNECTION =>
                                {
                                    escalate(step)
                                }
                                _ => 0,
                            }),
                            End::Failure(error) if transient(error) => reconnecting.map(escalate),
                            _ => None,
                        };
                        let error = match &end {
                            End::Interrupted(cause) => {
                                self.state(State::Reconnecting {
                                    mode,
                                    cause: *cause,
                                });
                                LifecycleError::Stream
                            }
                            End::Failure(error) => {
                                self.state(if reconnect.is_some() {
                                    State::Reconnecting {
                                        mode,
                                        cause: *error,
                                    }
                                } else {
                                    State::Failed {
                                        mode,
                                        error: *error,
                                    }
                                });
                                *error
                            }
                            End::Command(_) => {
                                self.state(State::Disconnecting { mode });
                                LifecycleError::Cancelled
                            }
                        };
                        let (native, child) = attempt.retire(reconnect.is_some()).await;
                        let stopped = BackendError::Stopped.into();
                        if error == stopped || child == Err(BackendError::Stopped) {
                            confirmed_failure = Some(stopped);
                            if native.is_ok() && error != stopped && replacement_mode.is_none() {
                                self.state(State::Failed {
                                    mode,
                                    error: stopped,
                                });
                            }
                        }
                        let retirement = match child {
                            Ok(()) | Err(BackendError::Stopped) => native,
                            Err(error) => Err(error.into()),
                        };
                        if let Err(retirement) = retirement {
                            self.state(State::Failed {
                                mode: replacement_mode.unwrap_or(mode),
                                error: retirement,
                            });
                            if let Some(reply) = reply.take() {
                                let _ = reply.send(Err(retirement));
                            }
                            if let End::Command(Some(command)) = end {
                                command.reject(retirement);
                            }
                            self.wait_for_retirement(&mut attempt, retirement).await?;
                            self.state(match confirmed_failure {
                                Some(error) => State::Failed { mode, error },
                                None => State::Idle,
                            });
                            next = self.commands.recv().await.ok();
                            break;
                        } else if reconnect.is_some() {
                            reconnecting = reconnect;
                            continue;
                        } else if let Some(reply) = reply.take() {
                            let _ = reply.send(Err(error));
                        }
                        next = match end {
                            End::Command(command) => command,
                            _ => self.commands.recv().await.ok(),
                        };
                        break;
                    }
                }
            }
        }
        if let Some(error) = confirmed_failure {
            Err(error)
        } else {
            self.state(State::Idle);
            Ok(())
        }
    }

    async fn wait_for_retirement(
        &self,
        attempt: &mut Attempt,
        error: LifecycleError,
    ) -> Result<(), LifecycleError> {
        if let Some(mut closing) = attempt.closing.take() {
            loop {
                futures_util::select_biased! {
                    result = (&mut closing).fuse() => {
                        if error == LifecycleError::NativeRetirement && matches!(result, Ok(Ok(()))) {
                            return Ok(());
                        }
                        break;
                    }
                    command = self.commands.recv().fuse() => match command {
                        Ok(command) => command.reject(error),
                        Err(_) => {
                            closing.abort();
                            let _ = closing.await;
                            return Err(error);
                        }
                    },
                }
            }
        }
        while let Ok(command) = self.commands.recv().await {
            command.reject(error);
        }
        Err(error)
    }

    async fn drive(
        &mut self,
        selection: &Selection,
        attempt: &mut Attempt,
        reply: &mut Option<Reply>,
        reconnecting: Option<usize>,
    ) -> End {
        if let Some(step) = reconnecting {
            let delay = reconnect_delay(step);
            if let Err(end) =
                during(&self.commands, &mut attempt.process, runtime::sleep(delay)).await
            {
                return end;
            }
        }
        let health = match self.open(selection, attempt).await {
            Ok(health) => health,
            Err(End::Failure(error)) => {
                let end = current(&self.commands, attempt)
                    .err()
                    .unwrap_or(End::Failure(error));
                return match end {
                    End::Failure(LifecycleError::Backend(BackendError::Stopped))
                        if attempt.process.is_some() && attempt.private.is_none() =>
                    {
                        BackendError::Startup.into()
                    }
                    other => other,
                };
            }
            Err(end) => return end,
        };
        if let Err(end) = current(&self.commands, attempt) {
            return end;
        }
        let Some(revision) = self.revision.checked_add(1) else {
            return LifecycleError::Worker.into();
        };
        self.revision = revision;
        let Some(client) = attempt.client.as_ref().cloned() else {
            return LifecycleError::Worker.into();
        };
        (self.publish)(
            Notice::Ready {
                ready: Ready {
                    revision,
                    mode: selection.mode(),
                    version: health.version,
                    pid: health.pid,
                },
                client: client.clone(),
            },
            None,
        );
        attempt.ready_at = Some(Instant::now());
        if let Some(reply) = reply.take() {
            let _ = reply.send(Ok(()));
        }
        let mut staged = VecDeque::with_capacity(RENDER_EVENT_SLOTS);
        loop {
            enum Step {
                Permit(OwnedPermit),
                Client(Result<Option<ClientEvent>, ClientError>),
            }
            let step = match during(&self.commands, &mut attempt.process, async {
                let mut next = std::pin::pin!(
                    async {
                        if staged.len() == RENDER_EVENT_SLOTS
                            && staged
                                .iter()
                                .filter(|event| matches!(event, Event::Native(_)))
                                .take(2)
                                .count()
                                < 2
                        {
                            return pending().await;
                        }
                        client.next_event(attempt.lifetime.clone()).await
                    }
                    .fuse()
                );
                let mut slot = std::pin::pin!(
                    async {
                        if staged.is_empty() {
                            pending::<OwnedPermit>().await
                        } else {
                            self.event_slots
                                .acquire_owned(1)
                                .await
                                .expect("event slots stay open")
                        }
                    }
                    .fuse()
                );
                futures_util::select_biased! {
                    permit = slot => Step::Permit(permit),
                    event = next => Step::Client(event),
                }
            })
            .await
            {
                Ok(step) => step,
                Err(end) => return end,
            };
            if let Err(end) = current(&self.commands, attempt) {
                return end;
            }
            let event = match step {
                Step::Permit(permit) => {
                    if let Some(event) = staged.pop_front() {
                        (self.publish)(Notice::Event { revision, event }, Some(permit));
                    }
                    continue;
                }
                Step::Client(event) => event,
            };
            let event = match event {
                Ok(Some(ClientEvent::Event(event))) if event.len() <= RENDER_EVENT_BYTES => {
                    Event::Native(event)
                }
                Ok(Some(ClientEvent::Resync | ClientEvent::Event(_))) => Event::Resync,
                Ok(Some(ClientEvent::IndexResync)) => Event::IndexResync,
                Ok(Some(ClientEvent::SessionResync(session_id))) => {
                    Event::SessionResync(session_id)
                }
                Ok(Some(ClientEvent::SessionEnded(session_id))) => Event::SessionEnded(session_id),
                Err(error @ ClientError::IndexRefused) => return End::Failure(error.into()),
                Err(error) if error != ClientError::Cancelled => {
                    return End::Interrupted(error.into());
                }
                _ => return End::Interrupted(LifecycleError::Stream),
            };
            if staged.is_empty()
                && let Ok(permit) = self.event_slots.clone().try_acquire_owned(1)
            {
                (self.publish)(Notice::Event { revision, event }, Some(permit));
            } else {
                stage_overflow_event(&mut staged, event);
            }
        }
    }

    async fn open(&mut self, selection: &Selection, attempt: &mut Attempt) -> Result<Health, End> {
        current(&self.commands, attempt)?;
        let lifetime = attempt.lifetime.clone();
        let mut starting_managed = false;
        let mut recovery = None;
        let endpoint = match selection {
            Selection::Own => {
                if let Some(endpoint) = &attempt.private {
                    endpoint.clone()
                } else {
                    let runtime =
                        during(&self.commands, &mut attempt.process, self.backend.prepare())
                            .await??;
                    current(&self.commands, attempt)?;
                    let spawned = self.backend.spawn(&runtime)?;
                    attempt.process = Some(spawned.process);
                    let endpoint = during(
                        &self.commands,
                        &mut attempt.process,
                        runtime::timeout(STARTUP, spawned.readiness),
                    )
                    .await?
                    .map_err(|_| LifecycleError::Timeout)??;
                    if !matches!(endpoint, Endpoint::Private { .. }) {
                        return Err(BackendError::Readiness.into());
                    }
                    let endpoint = Arc::new(endpoint);
                    attempt.private = Some(endpoint.clone());
                    endpoint
                }
            }
            Selection::Shared(Some(origin)) => Arc::new(Endpoint::Explicit {
                origin: origin.url().clone(),
                password: (self.password)(),
            }),
            Selection::Shared(None) => {
                let runtime =
                    during(&self.commands, &mut attempt.process, self.backend.prepare()).await??;
                current(&self.commands, attempt)?;
                let discovered = during(
                    &self.commands,
                    &mut attempt.process,
                    runtime::timeout(
                        HEALTH,
                        self.factory.discover_managed(&runtime, lifetime.clone()),
                    ),
                )
                .await?
                .map_err(|_| LifecycleError::Timeout)??;
                if discovered.present {
                    recovery = Some(runtime);
                } else {
                    current(&self.commands, attempt)?;
                    during(
                        &self.commands,
                        &mut attempt.process,
                        runtime::timeout(
                            STARTUP,
                            self.factory.ensure_managed(
                                &runtime,
                                &discovered.path,
                                lifetime.clone(),
                            ),
                        ),
                    )
                    .await?
                    .map_err(|_| ClientError::ManagedStartup)??;
                    starting_managed = true;
                }
                Arc::new(Endpoint::Managed {
                    registration: discovered.path,
                })
            }
        };
        let Acquisition { health, client } = loop {
            let acquire_timeout =
                if starting_managed || matches!(endpoint.as_ref(), Endpoint::Managed { .. }) {
                    STARTUP
                } else {
                    HEALTH
                };
            current(&self.commands, attempt)?;
            let factory = self.factory.clone();
            let acquire_lifetime = lifetime.clone();
            let target = endpoint.clone();
            let acquisition = attempt.acquiring.insert(runtime::spawn(async move {
                match factory.acquire(&target, acquire_lifetime).await {
                    Err(ClientError::Transport(ycoding_client::UNCONFIRMED_RETIREMENT)) => {
                        Err(ClientError::Close)
                    }
                    result => result,
                }
            }));
            let acquired = during(
                &self.commands,
                &mut attempt.process,
                runtime::timeout(acquire_timeout, acquisition),
            )
            .await?
            .map_err(|_| {
                if starting_managed {
                    LifecycleError::Client(ClientError::ManagedStartup)
                } else {
                    LifecycleError::Timeout
                }
            })?;
            attempt.acquiring = None;
            match acquired {
                Ok(Ok(acquired)) => break acquired,
                Ok(Err(ClientError::Close)) | Err(_) => {
                    attempt.native_uncertain = true;
                    return Err(LifecycleError::NativeRetirement.into());
                }
                Ok(Err(ClientError::Unavailable | ClientError::Refused(_))) if starting_managed => {
                    return Err(ClientError::ManagedStartup.into());
                }
                Ok(Err(error)) => {
                    let (
                        ClientError::Unavailable
                        | ClientError::Refused(_)
                        | ClientError::Incompatible,
                        Some(runtime),
                        Endpoint::Managed { registration, .. },
                    ) = (error, recovery.take(), endpoint.as_ref())
                    else {
                        return Err(error.into());
                    };
                    current(&self.commands, attempt)?;
                    during(
                        &self.commands,
                        &mut attempt.process,
                        runtime::timeout(
                            STARTUP,
                            self.factory
                                .ensure_managed(&runtime, registration, lifetime.clone()),
                        ),
                    )
                    .await?
                    .map_err(|_| ClientError::ManagedStartup)??;
                    starting_managed = true;
                }
            }
        };
        attempt.client = Some(client.clone());
        current(&self.commands, attempt)?;
        if health.pid == 0 || !valid_epoch(&health.version) || !valid_epoch(&health.source_epoch) {
            return Err(LifecycleError::Health.into());
        }
        if let Some(process) = &attempt.process {
            if health.pid != process.id() {
                return Err(LifecycleError::Ownership.into());
            }
            if health.version != self.backend.version() {
                return Err(LifecycleError::Version.into());
            }
        }
        let first = during(
            &self.commands,
            &mut attempt.process,
            runtime::timeout(FIRST_EVENT, client.next_event(lifetime)),
        )
        .await?
        .map_err(|_| LifecycleError::FirstEvent)??;
        match first {
            Some(ClientEvent::Connected {
                source_epoch,
                connection_epoch,
            }) if source_epoch == health.source_epoch && valid_epoch(&connection_epoch) => {
                Ok(health)
            }
            _ => Err(LifecycleError::FirstEvent.into()),
        }
    }

    fn state(&self, state: State) {
        (self.publish)(Notice::State(state), None);
    }
}

#[cfg(test)]
#[path = "../tests/lifecycle_support/mod.rs"]
mod tests;

fn stage_overflow_event(staged: &mut VecDeque<Event>, event: Event) {
    if staged.len() < RENDER_EVENT_SLOTS {
        staged.push_back(event);
        return;
    }
    let native = matches!(event, Event::Native(_));
    if !native && staged.back() == Some(&event) {
        return;
    }
    if !matches!(staged.back(), Some(Event::Resync)) || !native {
        let slots = if native || event == Event::Resync {
            1
        } else {
            2
        };
        for _ in 0..slots {
            let pos = staged
                .iter()
                .rposition(|entry| matches!(entry, Event::Native(_)))
                .expect("intake reserves room for resync");
            staged.remove(pos);
        }
        staged.push_back(Event::Resync);
        if slots == 2 {
            staged.push_back(event);
        }
    }
}

/// Failures an automatic reconnect retries with backoff. Authentication, identity,
/// version, protocol and ownership failures cannot heal by retrying, so they end
/// the reconnect with their own cause.
fn transient(error: &LifecycleError) -> bool {
    match error {
        LifecycleError::Timeout | LifecycleError::FirstEvent | LifecycleError::Stream => true,
        LifecycleError::Client(error) => match error {
            ClientError::Unavailable
            | ClientError::Refused(_)
            | ClientError::StreamInterrupted
            | ClientError::EndpointStatus(502..=504) => true,
            ClientError::Transport(reason) => !matches!(
                *reason,
                "MoQ handshake subprotocol mismatch"
                    | "MoQ handshake TLS failure"
                    | "MoQ handshake protocol violation"
            ),
            _ => false,
        },
        _ => false,
    }
}

fn valid_epoch(value: &str) -> bool {
    !value.is_empty() && value.len() <= 128 && value.bytes().all(|byte| byte.is_ascii_graphic())
}

fn current(commands: &async_channel::Receiver<Command>, attempt: &mut Attempt) -> Result<(), End> {
    if commands.is_closed() {
        return Err(End::Command(None));
    }
    if let Ok(command) = commands.try_recv() {
        return Err(End::Command(Some(command)));
    }
    if attempt.is_lost() {
        return Err(BackendError::Stopped.into());
    }
    Ok(())
}

async fn during<T>(
    commands: &async_channel::Receiver<Command>,
    process: &mut Option<Box<dyn OwnedProcess>>,
    operation: impl Future<Output = T>,
) -> Result<T, End> {
    let mut command = std::pin::pin!(commands.recv().fuse());
    let mut lost = std::pin::pin!(
        async {
            if let Some(process) = process {
                process.lost().await
            } else {
                pending().await
            }
        }
        .fuse()
    );
    let mut operation = std::pin::pin!(operation.fuse());
    futures_util::select_biased! {
        command = command => Err(End::Command(command.ok())),
        _ = lost => Err(BackendError::Stopped.into()),
        result = operation => Ok(result),
    }
}

#[cfg(test)]
mod startup_tests {
    use super::*;
    use crate::backend::Spawned;
    use crate::client::{AttachmentAsset, ClientFuture, ManagedRegistration};
    use crate::resources::VerifiedRuntime;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use ycoding_protocol::v5;

    const VERSION: &str = "0.14.0";

    struct StubBackend;

    impl Backend for StubBackend {
        fn version(&self) -> &str {
            VERSION
        }

        fn prepare(&self) -> ClientFuture<'_, Result<VerifiedRuntime, BackendError>> {
            Box::pin(async { Ok(VerifiedRuntime::fixture(VERSION, "desktop-tests")) })
        }

        fn spawn(&self, _runtime: &VerifiedRuntime) -> Result<Spawned, BackendError> {
            panic!("shared startup test must not spawn private runtime")
        }
    }

    struct StubClient {
        delivered: AtomicUsize,
    }

    impl Client for StubClient {
        fn read_attachment<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
            _: Cancellation,
        ) -> ClientFuture<'a, Result<AttachmentAsset, ClientError>> {
            panic!("unused")
        }

        fn request(
            &self,
            _: v5::Request,
            _: Cancellation,
        ) -> ClientFuture<'_, Result<v5::Result, ClientError>> {
            panic!("unused")
        }

        fn next_event(
            &self,
            cancellation: Cancellation,
        ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>> {
            Box::pin(async move {
                if self.delivered.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Ok(Some(ClientEvent::Connected {
                        connection_epoch: "conn-1".into(),
                        source_epoch: "booting-managed".into(),
                    }));
                }
                cancellation.cancelled().await;
                Err(ClientError::Cancelled)
            })
        }

        fn close(&self) -> ClientFuture<'_, Result<(), ClientError>> {
            Box::pin(async { Ok(()) })
        }
    }

    struct DelayedAcquireFactory {
        delay: Duration,
        ensured: AtomicUsize,
    }

    impl ClientFactory for DelayedAcquireFactory {
        fn acquire<'a>(
            &'a self,
            _endpoint: &'a Endpoint,
            cancellation: Cancellation,
        ) -> ClientFuture<'a, Result<Acquisition, ClientError>> {
            let delay = self.delay;
            Box::pin(async move {
                let mut cancelled = std::pin::pin!(cancellation.cancelled().fuse());
                let mut timer = std::pin::pin!(runtime::sleep(delay).fuse());
                futures_util::select_biased! {
                    _ = cancelled => Err(ClientError::Cancelled),
                    _ = timer => Ok(Acquisition {
                        health: Health {
                            version: VERSION.into(),
                            pid: 77,
                            source_epoch: "booting-managed".into(),
                        },
                        client: Arc::new(StubClient {
                            delivered: AtomicUsize::new(0),
                        }),
                    }),
                }
            })
        }

        fn discover_managed<'a>(
            &'a self,
            _runtime: &'a VerifiedRuntime,
            _cancellation: Cancellation,
        ) -> ClientFuture<'a, Result<ManagedRegistration, ClientError>> {
            Box::pin(async {
                Ok(ManagedRegistration {
                    path: PathBuf::from("/synthetic/service.json"),
                    present: true,
                })
            })
        }

        fn ensure_managed<'a>(
            &'a self,
            _runtime: &'a VerifiedRuntime,
            _registration: &'a Path,
            _cancellation: Cancellation,
        ) -> ClientFuture<'a, Result<(), ClientError>> {
            Box::pin(async {
                self.ensured.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
        }
    }

    #[compio::test]
    async fn present_managed_registration_uses_startup_timeout_while_booting() {
        let factory = Arc::new(DelayedAcquireFactory {
            delay: HEALTH + Duration::from_millis(400),
            ensured: AtomicUsize::new(0),
        });
        let (publish, observe) = async_channel::unbounded();
        let lifecycle = Lifecycle::start(
            Arc::new(StubBackend),
            factory.clone(),
            || None,
            move |notice, _| {
                let _ = publish.try_send(notice);
            },
        );
        assert_eq!(lifecycle.connect(Selection::default()).await, Ok(()));
        let ready = loop {
            match runtime::timeout(Duration::from_secs(2), observe.recv())
                .await
                .unwrap()
                .unwrap()
            {
                Notice::Ready { ready, .. } => break ready,
                Notice::State(_) => {}
                Notice::Event { .. } => panic!("unexpected event before Ready"),
            }
        };
        assert_eq!(ready.pid, 77);
        assert_eq!(factory.ensured.load(Ordering::SeqCst), 0);
        assert_eq!(lifecycle.shutdown().await, Ok(()));
    }

    #[test]
    fn scoped_signal_on_full_queue_resyncs_dropped_native_events() {
        let mut staged = VecDeque::from(vec![Event::Native("event".into()); RENDER_EVENT_SLOTS]);
        let ended = Event::SessionEnded("ses_other".into());
        stage_overflow_event(&mut staged, ended.clone());
        assert!(staged.contains(&Event::Resync));
        assert!(staged.contains(&ended));
        assert!(staged.len() <= RENDER_EVENT_SLOTS);
    }

    #[test]
    fn recovery_local_retry_leaves_time_for_rediscovery_and_handshake() {
        for step in [0, 1, 4, usize::MAX] {
            let delay = reconnect_delay_with(step, 10_000);
            assert!(
                delay < Duration::from_secs(1),
                "local retry {step} consumes the entire recovery budget: {delay:?}"
            );
        }
    }

    #[test]
    fn reconnect_delay_adds_bounded_jitter() {
        for (step, base_ms) in RECONNECT_DELAYS_MS.iter().enumerate() {
            let base = Duration::from_millis(*base_ms);
            assert_eq!(reconnect_delay_with(step, 0), base);
            assert_eq!(reconnect_delay_with(step, 10_000), base + base / 4);
        }
    }

    #[compio::test]
    async fn stalled_renderer_keeps_draining_client_events_when_slots_are_held() {
        struct BurstClient {
            events: async_channel::Receiver<ClientEvent>,
        }

        impl Client for BurstClient {
            fn read_attachment<'a>(
                &'a self,
                _: &'a str,
                _: &'a str,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<AttachmentAsset, ClientError>> {
                panic!("unused")
            }

            fn request(
                &self,
                _: v5::Request,
                _: Cancellation,
            ) -> ClientFuture<'_, Result<v5::Result, ClientError>> {
                panic!("unused")
            }

            fn next_event(
                &self,
                cancellation: Cancellation,
            ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>> {
                Box::pin(async move {
                    let mut cancelled = std::pin::pin!(cancellation.cancelled().fuse());
                    let mut next = std::pin::pin!(self.events.recv().fuse());
                    futures_util::select_biased! {
                        _ = cancelled => Err(ClientError::Cancelled),
                        item = next => Ok(item.ok()),
                    }
                })
            }

            fn close(&self) -> ClientFuture<'_, Result<(), ClientError>> {
                Box::pin(async { Ok(()) })
            }
        }

        struct BurstFactory {
            events: async_channel::Receiver<ClientEvent>,
        }

        impl ClientFactory for BurstFactory {
            fn acquire<'a>(
                &'a self,
                _endpoint: &'a Endpoint,
                _cancellation: Cancellation,
            ) -> ClientFuture<'a, Result<Acquisition, ClientError>> {
                let events = self.events.clone();
                Box::pin(async move {
                    Ok(Acquisition {
                        health: Health {
                            version: VERSION.into(),
                            pid: 88,
                            source_epoch: "burst".into(),
                        },
                        client: Arc::new(BurstClient { events }),
                    })
                })
            }

            fn discover_managed<'a>(
                &'a self,
                _runtime: &'a VerifiedRuntime,
                _cancellation: Cancellation,
            ) -> ClientFuture<'a, Result<ManagedRegistration, ClientError>> {
                Box::pin(async {
                    Ok(ManagedRegistration {
                        path: PathBuf::from("/synthetic/service.json"),
                        present: true,
                    })
                })
            }

            fn ensure_managed<'a>(
                &'a self,
                _runtime: &'a VerifiedRuntime,
                _registration: &'a Path,
                _cancellation: Cancellation,
            ) -> ClientFuture<'a, Result<(), ClientError>> {
                Box::pin(async { Ok(()) })
            }
        }

        let (tx, rx) = async_channel::bounded(1);
        tx.send(ClientEvent::Connected {
            connection_epoch: "conn-1".into(),
            source_epoch: "burst".into(),
        })
        .await
        .unwrap();
        let (notice_tx, notice_rx) = async_channel::unbounded();
        let lifecycle = Lifecycle::start(
            Arc::new(StubBackend),
            Arc::new(BurstFactory { events: rx }),
            || None,
            move |notice, permit| {
                let _ = notice_tx.try_send((notice, permit));
            },
        );
        lifecycle.connect(Selection::default()).await.unwrap();

        let mut held = Vec::new();
        for i in 0..RENDER_EVENT_SLOTS {
            tx.send(ClientEvent::Event(format!("init-{i}")))
                .await
                .unwrap();
            loop {
                let (notice, permit) = runtime::timeout(Duration::from_secs(2), notice_rx.recv())
                    .await
                    .unwrap()
                    .unwrap();
                if matches!(notice, Notice::Event { .. }) {
                    held.push(permit.unwrap());
                    break;
                }
            }
        }

        // Send more than RENDER_EVENT_SLOTS additional events through a 1-slot channel:
        // this succeeds only if Owner keeps draining client.next_event() while all 64 slots are held.
        for i in 0..(RENDER_EVENT_SLOTS * 2) {
            runtime::timeout(
                Duration::from_secs(2),
                tx.send(ClientEvent::Event(format!("burst-{i}"))),
            )
            .await
            .expect("client.next_event must keep draining even while renderer slots are full")
            .unwrap();
        }
        assert!(notice_rx.try_recv().is_err());

        held.clear();
        let mut saw_resync = false;
        for _ in 0..RENDER_EVENT_SLOTS {
            let (notice, permit) = runtime::timeout(Duration::from_secs(2), notice_rx.recv())
                .await
                .unwrap()
                .unwrap();
            if matches!(
                notice,
                Notice::Event {
                    event: Event::Resync,
                    ..
                }
            ) {
                saw_resync = true;
            }
            drop(permit);
        }
        assert!(saw_resync);
        lifecycle.disconnect().await.unwrap();
        lifecycle.shutdown().await.unwrap();
    }
}
