use crate::exec::JoinSet;
use futures_util::FutureExt;
use see::sync as watch;
use std::{
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, Weak},
};
use ycoding_schema::{session, session_error, session_message};

pub use crate::resources::decision::workflows::{
    EventAction, EventTriageInput, EventTriageOutcome, triage_event,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InterruptReason {
    User,
    Shutdown,
    Superseded,
}

#[derive(Clone, Debug)]
pub enum Error {
    Store(Arc<ycoding_store::Error>),
    Runner(session_error::Error),
    Interrupted(InterruptReason),
    Panicked,
    Closed,
    AlreadyInstalled,
    TurnConflict(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Store(error) => write!(formatter, "Session execution storage failed: {error}"),
            Self::Runner(error) => write!(
                formatter,
                "Session execution failed: {}",
                String::from_utf16_lossy(&error.message.code_units().collect::<Vec<_>>())
            ),
            Self::Interrupted(reason) => write!(
                formatter,
                "Session execution interrupted: {}",
                match reason {
                    InterruptReason::User => "user",
                    InterruptReason::Shutdown => "shutdown",
                    InterruptReason::Superseded => "superseded",
                }
            ),
            Self::Panicked => formatter.write_str("Session execution panicked"),
            Self::Closed => formatter.write_str("Session execution is closed"),
            Self::AlreadyInstalled => formatter.write_str("Session execution is already installed"),
            Self::TurnConflict(message) => formatter.write_str(message),
        }
    }
}
impl std::error::Error for Error {}
impl From<ycoding_store::Error> for Error {
    fn from(error: ycoding_store::Error) -> Self {
        Self::Store(Arc::new(error))
    }
}

pub type Outcome = Result<(), Error>;
pub type RunFuture = Pin<Box<dyn Future<Output = Outcome> + Send + 'static>>;

#[derive(Clone)]
pub struct Cancellation(watch::Receiver<Option<InterruptReason>>);
impl Cancellation {
    pub async fn cancelled(&mut self) -> InterruptReason {
        loop {
            if let Some(reason) = *self.0.borrow_and_update() {
                return reason;
            }
            if self.0.changed().await.is_err() {
                return (*self.0.borrow_and_update()).unwrap_or(InterruptReason::Shutdown);
            }
        }
    }
    pub fn reason(&self) -> Option<InterruptReason> {
        *self.0.borrow()
    }
}

#[derive(Clone)]
pub struct DrainRequest {
    pub session_id: session::Id,
    pub force: bool,
    pub cancellation: Cancellation,
}

pub trait Drain: Send + Sync + 'static {
    fn drain(&self, request: DrainRequest) -> RunFuture;
    fn started(&self, _id: session::Id) -> RunFuture {
        Box::pin(async { Ok(()) })
    }
    fn settled(&self, _id: session::Id, _outcome: Outcome) -> RunFuture {
        Box::pin(async { Ok(()) })
    }
    fn after_settled(&self, _id: session::Id) -> RunFuture {
        Box::pin(async { Ok(()) })
    }
}

struct Entry {
    generation: u64,
    done: watch::Sender<Option<Outcome>>,
    cancel: watch::Sender<Option<InterruptReason>>,
    stopping: bool,
    settling: bool,
    pending_wake: bool,
    turn: Option<Turn>,
}
struct Turn {
    id: session_message::Id,
    admission: Arc<maitake_sync::Mutex<()>>,
    wake: bool,
}
struct Transition {
    users: usize,
    doorbell: bool,
    done: watch::Sender<bool>,
    lock: Arc<maitake_sync::Mutex<()>>,
}
#[derive(Default)]
struct State {
    entries: BTreeMap<session::Id, Entry>,
    generation: u64,
    closed: bool,
    transitions: BTreeMap<session::Id, Transition>,
    panicked: bool,
}
struct Inner {
    state: Mutex<State>,
    tasks: Mutex<JoinSet<()>>,
    drain: Arc<dyn Drain>,
}

#[derive(Clone)]
pub struct Coordinator(Arc<Inner>);

pub struct TransitionGuard {
    _lock: maitake_sync::OwnedMutexGuard<(), maitake_sync::blocking::DefaultMutex>,
    _reservation: Reservation,
}

impl Coordinator {
    pub(crate) fn app_turn(&self, id: &session::Id) -> Option<session_message::Id> {
        self.0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .entries
            .get(id)?
            .turn
            .as_ref()
            .map(|turn| turn.id.clone())
    }

    pub fn new(drain: Arc<dyn Drain>) -> Self {
        Self(Arc::new(Inner {
            state: Mutex::new(State::default()),
            tasks: Mutex::new(JoinSet::new()),
            drain,
        }))
    }

    pub fn is_active(&self, id: &session::Id) -> bool {
        self.0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .entries
            .contains_key(id)
    }

    pub fn triage_event(
        &self,
        id: &session::Id,
        mut input: EventTriageInput,
    ) -> EventTriageOutcome {
        input.active_drain = input.active_drain || self.is_active(id);
        triage_event(&input)
    }

    pub fn active(&self) -> Vec<session::Id> {
        self.0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .entries
            .keys()
            .cloned()
            .collect()
    }

    pub fn wake(&self, id: &session::Id) -> Outcome {
        self.reap();
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if state.closed {
            return Err(Error::Closed);
        }
        if let Some(transition) = state.transitions.get_mut(id) {
            transition.doorbell = true;
            return Ok(());
        }
        let task = if let Some(entry) = state.entries.get_mut(id) {
            entry.pending_wake = true;
            None
        } else {
            Some(start(&self.0, &mut state, id.clone(), false, None))
        };
        drop(state);
        if let Some(task) = task {
            spawn(&self.0, id, task);
        }
        Ok(())
    }

    pub async fn run(&self, id: &session::Id) -> Outcome {
        wait(self.admit_resume(id).await?).await
    }

    pub async fn request_resume(&self, id: &session::Id) -> Outcome {
        self.admit_resume(id).await.map(|_| ())
    }

    async fn admit_resume(
        &self,
        id: &session::Id,
    ) -> Result<watch::Receiver<Option<Outcome>>, Error> {
        loop {
            self.reap();
            let transition = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .transitions
                .get(id)
                .map(|transition| transition.done.subscribe());
            if let Some(mut transition) = transition {
                while !*transition.borrow_and_update() {
                    if transition.changed().await.is_err() {
                        if *transition.borrow_and_update() {
                            break;
                        }
                        return Err(Error::Closed);
                    }
                }
                continue;
            }
            let (receiver, stopping, task) = {
                let mut state = self
                    .0
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if state.closed {
                    return Err(Error::Closed);
                }
                if state.transitions.contains_key(id) {
                    continue;
                }
                let task = (!state.entries.contains_key(id))
                    .then(|| start(&self.0, &mut state, id.clone(), true, None));
                let entry = state.entries.get(id).expect("started execution exists");
                (entry.done.subscribe(), entry.stopping, task)
            };
            if let Some(task) = task {
                spawn(&self.0, id, task);
            }
            if !stopping {
                return Ok(receiver);
            }
            let outcome = wait(receiver).await;
            if !matches!(outcome, Ok(()) | Err(Error::Interrupted(_))) {
                outcome?;
            }
        }
    }

    pub fn request_interrupt(&self, id: &session::Id, reason: InterruptReason) -> Outcome {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        stop(&mut state, id, reason);
        Ok(())
    }

    pub(crate) async fn start_turn(
        &self,
        id: &session::Id,
        turn: &session_message::Id,
        verify: impl FnOnce() -> Outcome,
        admit: impl Future<Output = Outcome>,
    ) -> Outcome {
        let transition = self.transition(id).await?;
        verify()?;
        {
            let state = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if let Some(entry) = state.entries.get(id) {
                if !entry.stopping
                    && !entry.settling
                    && entry.turn.as_ref().is_some_and(|active| active.id == *turn)
                {
                    return Ok(());
                }
                return Err(Error::TurnConflict(
                    "Another execution already owns this Session",
                ));
            }
        }
        admit.await?;
        let task = {
            let mut state = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if state.closed {
                return Err(Error::Closed);
            }
            start(&self.0, &mut state, id.clone(), false, Some(turn.clone()))
        };
        spawn(&self.0, id, task);
        drop(transition);
        Ok(())
    }

    pub(crate) async fn steer_turn(
        &self,
        id: &session::Id,
        turn: &session_message::Id,
        admit: impl Future<Output = Outcome>,
    ) -> Outcome {
        let _transition = self.transition(id).await?;
        let _admission = self.turn_admission(id, turn).await?;
        {
            let state = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            exact_turn(&state, id, turn)
                .filter(|entry| !entry.stopping)
                .ok_or(stale_turn())?;
        }
        admit.await?;
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(turn) = state
            .entries
            .get_mut(id)
            .filter(|entry| !entry.stopping)
            .and_then(|entry| entry.turn.as_mut())
        {
            turn.wake = true;
        }
        Ok(())
    }

    pub(crate) async fn interrupt_turn(
        &self,
        id: &session::Id,
        turn: &session_message::Id,
        verify: impl FnOnce() -> Outcome,
        on_stop: impl FnOnce(),
    ) -> Outcome {
        let transition = self.transition(id).await?;
        let admission = self.turn_admission(id, turn).await?;
        verify()?;
        let receiver = {
            let mut state = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            exact_turn(&state, id, turn).ok_or(stale_turn())?;
            on_stop();
            stop(&mut state, id, InterruptReason::User)
                .ok_or(stale_turn())?
                .done
                .subscribe()
        };
        drop(admission);
        drop(transition);
        match wait(receiver).await {
            Err(Error::Interrupted(_)) => Ok(()),
            outcome => outcome,
        }
    }

    async fn turn_admission(
        &self,
        id: &session::Id,
        turn: &session_message::Id,
    ) -> Result<maitake_sync::OwnedMutexGuard<(), maitake_sync::blocking::DefaultMutex>, Error>
    {
        let lock = {
            let state = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            exact_turn(&state, id, turn)
                .and_then(|entry| entry.turn.as_ref())
                .ok_or(stale_turn())?
                .admission
                .clone()
        };
        Ok(lock.lock_owned().await)
    }

    pub async fn interrupt(&self, id: &session::Id, reason: InterruptReason) -> Outcome {
        let receiver = {
            let mut state = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            stop(&mut state, id, reason).map(|entry| entry.done.subscribe())
        };
        let Some(receiver) = receiver else {
            return Ok(());
        };
        match wait(receiver).await {
            Err(Error::Interrupted(_)) => Ok(()),
            outcome => outcome,
        }
    }

    pub async fn await_idle(&self, id: &session::Id) {
        loop {
            let receiver = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .entries
                .get(id)
                .map(|entry| entry.done.subscribe());
            let Some(receiver) = receiver else { return };
            let _outcome = wait(receiver).await;
        }
    }

    pub async fn shutdown(&self) -> Outcome {
        {
            let mut state = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            state.closed = true;
            for entry in state.entries.values_mut() {
                entry.stopping = true;
                entry.pending_wake = false;
                let _ = entry.cancel.send_replace(Some(InterruptReason::Shutdown));
            }
        }
        let mut tasks = std::mem::take(
            &mut *self
                .0
                .tasks
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
        );
        let mut outcome = if self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .panicked
        {
            Err(Error::Panicked)
        } else {
            Ok(())
        };
        while let Some(result) = tasks.join_next().await {
            if result.is_err() {
                outcome = Err(Error::Panicked);
            }
        }
        outcome
    }

    fn reap(&self) {
        let mut panicked = false;
        {
            let mut tasks = self
                .0
                .tasks
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            while let Some(result) = tasks.try_join_next() {
                panicked |= result.is_err();
            }
        }
        if panicked {
            self.0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .panicked = true;
        }
    }

    pub async fn with_transition<T>(
        &self,
        id: &session::Id,
        effect: impl Future<Output = T>,
    ) -> Result<T, Error> {
        let guard = self.transition(id).await?;
        let output = effect.await;
        drop(guard);
        Ok(output)
    }

    pub async fn transition(&self, id: &session::Id) -> Result<TransitionGuard, Error> {
        let lock = {
            let mut state = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if state.closed {
                return Err(Error::Closed);
            }
            let transition = state
                .transitions
                .entry(id.clone())
                .or_insert_with(|| Transition {
                    users: 0,
                    doorbell: false,
                    done: watch::channel(false).0,
                    lock: Arc::new(maitake_sync::Mutex::new(())),
                });
            transition.users += 1;
            transition.lock.clone()
        };
        let reservation = Reservation {
            inner: Arc::downgrade(&self.0),
            id: id.clone(),
        };
        let guard = lock.lock_owned().await;
        Ok(TransitionGuard {
            _lock: guard,
            _reservation: reservation,
        })
    }
}

fn stop<'a>(state: &'a mut State, id: &session::Id, reason: InterruptReason) -> Option<&'a Entry> {
    let entry = state.entries.get_mut(id)?;
    if entry.stopping {
        return Some(entry);
    }
    if entry.settling {
        return None;
    }
    entry.stopping = true;
    if entry.pending_wake
        && let Some(transition) = state.transitions.get_mut(id)
    {
        transition.doorbell = true;
    }
    entry.pending_wake = false;
    let _ = entry.cancel.send_replace(Some(reason));
    Some(entry)
}

fn stale_turn() -> Error {
    Error::TurnConflict("The requested turn is not active")
}

fn exact_turn<'a>(
    state: &'a State,
    id: &session::Id,
    turn: &session_message::Id,
) -> Option<&'a Entry> {
    state.entries.get(id).filter(|entry| {
        !entry.settling && entry.turn.as_ref().is_some_and(|active| active.id == *turn)
    })
}

fn start(
    inner: &Arc<Inner>,
    state: &mut State,
    id: session::Id,
    force: bool,
    turn: Option<session_message::Id>,
) -> impl Future<Output = ()> + Send + 'static {
    state.generation += 1;
    let generation = state.generation;
    let (done, _) = watch::channel(None);
    let (cancel, cancellation) = watch::channel(None);
    let admission = turn
        .as_ref()
        .map(|_| Arc::new(maitake_sync::Mutex::new(())));
    state.entries.insert(
        id.clone(),
        Entry {
            generation,
            done: done.clone(),
            cancel,
            stopping: false,
            settling: false,
            pending_wake: false,
            turn: turn.zip(admission.clone()).map(|(id, admission)| Turn {
                id,
                admission,
                wake: false,
            }),
        },
    );
    let owner = Owner {
        inner: Arc::downgrade(inner),
        id: id.clone(),
        generation,
        done,
        finished: false,
    };
    let drain = inner.drain.clone();
    async move {
        let mut owner = owner;
        let mut cancellation = Cancellation(cancellation);
        let started = protect(async { drain.started(id.clone()).await }).await;
        let outcome = match started {
            Err(error) => Err(error),
            Ok(()) => {
                let mut force = force;
                loop {
                    let request = DrainRequest {
                        session_id: id.clone(),
                        force,
                        cancellation: cancellation.clone(),
                    };
                    let outcome = futures_util::select_biased! {
                        reason = cancellation.cancelled().fuse() => Err(Error::Interrupted(reason)),
                        outcome = protect(async { drain.drain(request).await }).fuse() => outcome,
                    };
                    let guard = match &admission {
                        Some(admission) => Some(admission.lock().await),
                        None => None,
                    };
                    let again = owner.inner.upgrade().is_some_and(|inner| {
                        let mut state = inner
                            .state
                            .lock()
                            .unwrap_or_else(|error| error.into_inner());
                        state.entries.get_mut(&id).is_some_and(|entry| {
                            let turn_wake = entry
                                .turn
                                .as_mut()
                                .is_some_and(|turn| std::mem::take(&mut turn.wake));
                            if outcome.is_err()
                                || entry.stopping
                                || (!entry.pending_wake && !turn_wake)
                            {
                                entry.settling = true;
                                return false;
                            }
                            entry.pending_wake = false;
                            true
                        })
                    });
                    drop(guard);
                    if !again {
                        break outcome;
                    }
                    force = false;
                    crate::exec::yield_now().await;
                }
            }
        };
        let guard = match &admission {
            Some(admission) => Some(admission.lock().await),
            None => None,
        };
        if let Some(inner) = owner.inner.upgrade()
            && let Some(entry) = inner
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .entries
                .get_mut(&id)
        {
            entry.settling = true;
        }
        drop(guard);
        let settled = id.clone();
        let outcome = match protect(async { drain.settled(settled, outcome.clone()).await }).await {
            Ok(()) => outcome,
            Err(error) => Err(error),
        };
        owner.finish(outcome, true);
        if let Err(error) = protect(async { drain.after_settled(id).await }).await {
            tracing::error!(error = %error, "Post-settlement observation failed");
        }
    }
}

fn spawn(inner: &Arc<Inner>, id: &session::Id, task: impl Future<Output = ()> + Send + 'static) {
    let mut tasks = inner
        .tasks
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let closed = inner
        .state
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .closed;
    if closed {
        drop(tasks);
        drop(task);
        return;
    }
    let key = id
        .as_lossless()
        .as_str()
        .map(std::borrow::Cow::Borrowed)
        .unwrap_or_else(|| {
            std::borrow::Cow::Owned(String::from_utf16_lossy(
                &id.as_lossless().code_units().collect::<Vec<_>>(),
            ))
        });
    tasks.spawn_pinned(&key, task);
}

struct Owner {
    inner: Weak<Inner>,
    id: session::Id,
    generation: u64,
    done: watch::Sender<Option<Outcome>>,
    finished: bool,
}
impl Owner {
    fn finish(&mut self, outcome: Outcome, followup: bool) {
        if let Some(inner) = self.inner.upgrade() {
            let mut state = inner
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let task = if state
                .entries
                .get(&self.id)
                .is_some_and(|entry| entry.generation == self.generation)
            {
                let entry = state
                    .entries
                    .remove(&self.id)
                    .expect("owned execution exists");
                if followup && entry.pending_wake && !state.closed {
                    if let Some(transition) = state.transitions.get_mut(&self.id) {
                        transition.doorbell = true;
                        None
                    } else {
                        Some(start(&inner, &mut state, self.id.clone(), false, None))
                    }
                } else {
                    None
                }
            } else {
                None
            };
            drop(state);
            if let Some(task) = task {
                spawn(&inner, &self.id, task);
            }
        }
        let _ = self.done.send_replace(Some(outcome));
        self.finished = true;
    }
}

struct Reservation {
    inner: Weak<Inner>,
    id: session::Id,
}
impl Drop for Reservation {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.upgrade() {
            let mut state = inner
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let Some(transition) = state.transitions.get_mut(&self.id) else {
                return;
            };
            transition.users -= 1;
            if transition.users > 0 {
                return;
            }
            let transition = state
                .transitions
                .remove(&self.id)
                .expect("last transition exists");
            let _ = transition.done.send_replace(true);
            let task = if transition.doorbell && !state.closed {
                if let Some(entry) = state.entries.get_mut(&self.id) {
                    entry.pending_wake = true;
                    None
                } else {
                    Some(start(&inner, &mut state, self.id.clone(), false, None))
                }
            } else {
                None
            };
            drop(state);
            if let Some(task) = task {
                spawn(&inner, &self.id, task);
            }
        }
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        if !self.finished {
            self.finish(Err(Error::Panicked), false);
        }
    }
}

async fn wait(mut receiver: watch::Receiver<Option<Outcome>>) -> Outcome {
    loop {
        if let Some(outcome) = receiver.borrow_and_update().clone() {
            return outcome;
        }
        if receiver.changed().await.is_err() {
            return receiver
                .borrow_and_update()
                .clone()
                .unwrap_or(Err(Error::Closed));
        }
    }
}

async fn protect(future: impl Future<Output = Outcome>) -> Outcome {
    let mut future = std::pin::pin!(future);
    std::future::poll_fn(|context| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            future.as_mut().poll(context)
        }))
        .unwrap_or(std::task::Poll::Ready(Err(Error::Panicked)))
    })
    .await
}
