use super::activity::Source;
use crate::exec::{CancellationToken, DispatchError, JoinSet, TaskHandle};
use futures_util::FutureExt;
use maitake_sync::WaitQueue;
use see::sync as watch;
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use ycoding_schema::{session, session_error, session_message};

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
    Overloaded,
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
            Self::Overloaded => formatter.write_str("Session execution is overloaded"),
            Self::AlreadyInstalled => formatter.write_str("Session execution is already installed"),
            Self::TurnConflict(message) => formatter.write_str(message),
        }
    }
}
impl std::error::Error for Error {}
pub const DISK_FULL: &str = "store.disk-full";
pub const FORK_COPYING: &str = "session.fork-copying";
const STOPPED_ON_DISK_FULL: &str =
    "Stopped: less than 256 MB free on this disk. Free some space, then send again.";

impl From<ycoding_store::Error> for Error {
    fn from(error: ycoding_store::Error) -> Self {
        match error {
            ycoding_store::Error::Domain {
                kind: "aggregate_deleted",
                ..
            } => Self::Interrupted(InterruptReason::User),
            ycoding_store::Error::DiskFull => Self::Runner(session_error::Error {
                r#type: DISK_FULL.into(),
                message: STOPPED_ON_DISK_FULL.into(),
            }),
            ycoding_store::Error::Domain {
                kind: "fork_copying",
                message,
            } => Self::Runner(session_error::Error {
                r#type: FORK_COPYING.into(),
                message: message.into(),
            }),
            error => Self::Store(Arc::new(error)),
        }
    }
}

pub type Outcome = Result<(), Error>;
pub type RunFuture = Pin<Box<dyn Future<Output = Outcome> + Send + 'static>>;

#[derive(Clone)]
pub struct Cancellation(watch::Receiver<Option<InterruptReason>>, Admission);

type Admission = Arc<maitake_sync::Mutex<Option<super::voice::Turn>>>;
pub(super) type AdmissionGuard =
    maitake_sync::OwnedMutexGuard<Option<super::voice::Turn>, maitake_sync::blocking::DefaultMutex>;
pub(super) struct VoiceAdmission {
    generation: u64,
    pub(super) turn: AdmissionGuard,
}

impl Cancellation {
    pub(super) async fn voice_turn(&self) -> AdmissionGuard {
        self.1.clone().lock_owned().await
    }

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
    waiters: Vec<watch::Sender<Option<Outcome>>>,
    cancel: watch::Sender<Option<InterruptReason>>,
    stopping: bool,
    settling: bool,
    parked: bool,
    pending_wake: bool,
    turn: Option<Turn>,
    admission: Admission,
}
struct Turn {
    id: session_message::Id,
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
    deferred_wakes: BTreeSet<session::Id>,
    deferred_force: BTreeSet<session::Id>,
    deferred_turns: BTreeMap<session::Id, session_message::Id>,
    deferred_waiters: BTreeMap<session::Id, Vec<watch::Sender<Option<Outcome>>>>,
    recovery_running: bool,
    panicked: bool,
}
struct Inner {
    state: Mutex<State>,
    tasks: Mutex<JoinSet<()>>,
    recovery_task: Mutex<Option<TaskHandle<()>>>,
    deferred_notify: Arc<WaitQueue>,
    shutdown_token: CancellationToken,
    drain: Arc<dyn Drain>,
    live: OnceLock<Source>,
    #[cfg(test)]
    pool: Option<Arc<crate::exec::CorePool>>,
}

impl Inner {
    fn publish_active(&self, state: &State) {
        if let Some(live) = self.live.get() {
            live.publish(
                state
                    .entries
                    .iter()
                    .filter(|(_, entry)| !entry.parked)
                    .map(|(id, _)| id.as_lossless().clone())
                    .collect(),
            );
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.shutdown_token.cancel();
        self.deferred_notify.close();
    }
}

#[derive(Clone)]
pub struct Coordinator(Arc<Inner>);

pub struct TransitionGuard {
    _lock: maitake_sync::OwnedMutexGuard<(), maitake_sync::blocking::DefaultMutex>,
    _reservation: Reservation,
}

impl Coordinator {
    pub(super) async fn park<T>(&self, id: &session::Id, wait: impl Future<Output = T>) -> T {
        let set_parked = |parked| {
            let mut state = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if let Some(entry) = state.entries.get_mut(id) {
                entry.parked = parked;
                self.0.publish_active(&state);
            }
        };
        set_parked(true);
        let result = wait.await;
        set_parked(false);
        result
    }

    pub(crate) fn app_turn(&self, id: &session::Id) -> Option<session_message::Id> {
        let state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state
            .entries
            .get(id)
            .and_then(|entry| entry.turn.as_ref().map(|turn| turn.id.clone()))
            .or_else(|| state.deferred_turns.get(id).cloned())
    }

    pub fn new(drain: Arc<dyn Drain>) -> Self {
        Self(Arc::new(Inner {
            state: Mutex::new(State::default()),
            tasks: Mutex::new(JoinSet::new()),
            recovery_task: Mutex::new(None),
            deferred_notify: Arc::new(WaitQueue::new()),
            shutdown_token: CancellationToken::new(),
            drain,
            live: OnceLock::new(),
            #[cfg(test)]
            pool: None,
        }))
    }

    #[cfg(test)]
    fn with_pool(drain: Arc<dyn Drain>, pool: Arc<crate::exec::CorePool>) -> Self {
        Self(Arc::new(Inner {
            state: Mutex::new(State::default()),
            tasks: Mutex::new(JoinSet::new()),
            recovery_task: Mutex::new(None),
            deferred_notify: Arc::new(WaitQueue::new()),
            shutdown_token: CancellationToken::new(),
            drain,
            live: OnceLock::new(),
            pool: Some(pool),
        }))
    }

    /// Publishes the Sessions with an active drain as running work.
    pub fn bind_live(&self, source: Source) {
        let state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if self.0.live.set(source).is_ok() {
            self.0.publish_active(&state);
        }
    }

    pub fn deferred_wake_count(&self) -> usize {
        self.0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .deferred_wakes
            .len()
    }

    pub fn is_active(&self, id: &session::Id) -> bool {
        self.0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .entries
            .contains_key(id)
    }

    pub fn interruptible_generation(&self, id: &session::Id) -> Option<u64> {
        self.0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .entries
            .get(id)
            .filter(|entry| !entry.stopping && !entry.settling)
            .map(|entry| entry.generation)
    }

    pub(super) fn idle_for_retirement(&self, id: &session::Id, reserved: bool) -> bool {
        self.0.state.try_lock().is_ok_and(|state| {
            !state.closed
                && !state.entries.contains_key(id)
                && !state.deferred_wakes.contains(id)
                && match state.transitions.get(id) {
                    None => !reserved,
                    Some(transition) => reserved && transition.users == 1 && !transition.doorbell,
                }
        })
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
        let mut wake_recovery = !state.deferred_wakes.is_empty() && !state.recovery_running;
        let task = if let Some(entry) = state.entries.get_mut(id) {
            entry.pending_wake = true;
            None
        } else if state.deferred_wakes.contains(id) {
            wake_recovery = true;
            None
        } else {
            Some(start(
                &self.0,
                &mut state,
                id.clone(),
                false,
                None,
                Vec::new(),
            ))
        };
        drop(state);
        if let Some(task) = task {
            return spawn_or_defer(&self.0, id, task);
        }
        if wake_recovery && !ensure_recovery_loop(&self.0) {
            return Err(Error::Overloaded);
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
            let (receiver, stopping, task, wake_recovery) = {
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
                if let Some(entry) = state.entries.get(id) {
                    (entry.done.subscribe(), entry.stopping, None, false)
                } else if state.deferred_wakes.contains(id) {
                    state.deferred_force.insert(id.clone());
                    let receiver = subscribe_deferred(&mut state, id);
                    (receiver, false, None, true)
                } else {
                    let task = start(&self.0, &mut state, id.clone(), true, None, Vec::new());
                    let entry = state.entries.get(id).expect("started execution exists");
                    (entry.done.subscribe(), entry.stopping, Some(task), false)
                }
            };
            if let Some(task) = task {
                spawn_or_defer(&self.0, id, task)?;
            } else if wake_recovery && !ensure_recovery_loop(&self.0) {
                return Err(Error::Overloaded);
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

    pub(super) fn revoke_removed(&self, id: &session::Id) {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        stop(&mut state, id, InterruptReason::User);
        if let Some(entry) = state.entries.get_mut(id) {
            entry.pending_wake = false;
        }
        if let Some(transition) = state.transitions.get_mut(id) {
            transition.doorbell = false;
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

    pub(super) fn signal_execution(
        &self,
        id: &session::Id,
        generation: u64,
        on_stop: impl FnOnce(),
    ) -> Outcome {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if state.closed
            || !state.entries.get(id).is_some_and(|entry| {
                entry.generation == generation && !entry.stopping && !entry.settling
            })
        {
            return Err(Error::TurnConflict("The selected execution has changed"));
        }
        on_stop();
        stop(&mut state, id, InterruptReason::User);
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
            if state.deferred_wakes.contains(id) {
                if state.deferred_turns.get(id) == Some(turn) {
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
            start(
                &self.0,
                &mut state,
                id.clone(),
                false,
                Some(turn.clone()),
                Vec::new(),
            )
        };
        let result = spawn_or_defer(&self.0, id, task);
        drop(transition);
        result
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
    ) -> Result<AdmissionGuard, Error> {
        let lock = {
            let state = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            exact_turn(&state, id, turn)
                .ok_or(stale_turn())?
                .admission
                .clone()
        };
        Ok(lock.lock_owned().await)
    }

    pub(super) fn voice_focus(&self, id: &session::Id) -> Option<super::voice::Focus> {
        let admission = {
            let state = self.0.state.try_lock().ok()?;
            let entry = state.entries.get(id)?;
            if state.closed || entry.turn.is_some() || entry.stopping || entry.settling {
                return None;
            }
            entry.admission.clone()
        };
        admission.lock_owned().now_or_never()?.as_ref()?.focus()
    }

    pub(super) async fn voice_admission(
        &self,
        id: &session::Id,
    ) -> Result<(TransitionGuard, Option<VoiceAdmission>), Error> {
        let transition = self.transition(id).await?;
        let (generation, admission) = {
            let state = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let Some(entry) = state.entries.get(id) else {
                return Ok((transition, None));
            };
            (entry.generation, entry.admission.clone())
        };
        let guard = admission.lock_owned().await;
        let state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if state.closed
            || !state.entries.get(id).is_some_and(|entry| {
                entry.generation == generation
                    && entry.turn.is_none()
                    && !entry.stopping
                    && !entry.settling
            })
        {
            return Err(stale_turn());
        }
        Ok((
            transition,
            Some(VoiceAdmission {
                generation,
                turn: guard,
            }),
        ))
    }

    pub(super) fn interrupt_voice_turn(
        &self,
        transition: &TransitionGuard,
        admission: &VoiceAdmission,
        target: &super::voice::Receipt,
        on_stop: impl FnOnce(&session::Id),
    ) -> Result<RunFuture, Error> {
        let id = &transition._reservation.id;
        let receiver = {
            let mut state = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if state.closed
                || !state.entries.get(id).is_some_and(|entry| {
                    entry.generation == admission.generation
                        && entry.turn.is_none()
                        && !entry.stopping
                        && !entry.settling
                })
                || !admission
                    .turn
                    .as_ref()
                    .is_some_and(|turn| turn.matches(target))
            {
                return Err(stale_turn());
            }
            on_stop(id);
            stop(&mut state, id, InterruptReason::Superseded)
                .ok_or(stale_turn())?
                .done
                .subscribe()
        };
        Ok(Box::pin(async move {
            match wait(receiver).await {
                Err(Error::Interrupted(InterruptReason::Superseded)) => Ok(()),
                Ok(()) => Err(stale_turn()),
                Err(error) => Err(error),
            }
        }))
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
            let receiver = {
                let mut state = self
                    .0
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if let Some(entry) = state.entries.get(id) {
                    Some(entry.done.subscribe())
                } else if state.deferred_wakes.contains(id) {
                    Some(subscribe_deferred(&mut state, id))
                } else {
                    None
                }
            };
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
            settle_all_deferred(&mut state, Err(Error::Closed));
            for entry in state.entries.values_mut() {
                entry.stopping = true;
                entry.pending_wake = false;
                let _ = entry.cancel.send_replace(Some(InterruptReason::Shutdown));
            }
        }
        self.0.shutdown_token.cancel();
        self.0.deferred_notify.close();
        let recovery = self
            .0
            .recovery_task
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        if let Some(recovery) = recovery {
            let _ = recovery.await;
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
        Ok(self.reserve_transition(id)?.await)
    }

    pub fn reserve_transition(
        &self,
        id: &session::Id,
    ) -> Result<impl Future<Output = TransitionGuard> + Send + use<>, Error> {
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
            retired: false,
        };
        Ok(async move {
            TransitionGuard {
                _lock: lock.lock_owned().await,
                _reservation: reservation,
            }
        })
    }
}

fn stop<'a>(state: &'a mut State, id: &session::Id, reason: InterruptReason) -> Option<&'a Entry> {
    if state.entries.contains_key(id) {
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
        return Some(entry);
    }
    if state.deferred_wakes.contains(id) {
        let deferred = take_deferred_for(state, id);
        for waiter in deferred.waiters {
            let _ = waiter.send_replace(Some(Err(Error::Interrupted(reason))));
        }
    }
    None
}

fn subscribe_deferred(state: &mut State, id: &session::Id) -> watch::Receiver<Option<Outcome>> {
    let waiters = state.deferred_waiters.entry(id.clone()).or_default();
    if let Some(existing) = waiters.first() {
        existing.subscribe()
    } else {
        let (sender, receiver) = watch::channel(None);
        waiters.push(sender);
        receiver
    }
}

struct DeferredItem {
    force: bool,
    turn: Option<session_message::Id>,
    waiters: Vec<watch::Sender<Option<Outcome>>>,
}

fn take_deferred_for(state: &mut State, id: &session::Id) -> DeferredItem {
    state.deferred_wakes.remove(id);
    DeferredItem {
        force: state.deferred_force.remove(id),
        turn: state.deferred_turns.remove(id),
        waiters: state.deferred_waiters.remove(id).unwrap_or_default(),
    }
}

fn settle_all_deferred(state: &mut State, outcome: Outcome) {
    state.deferred_wakes.clear();
    state.deferred_force.clear();
    state.deferred_turns.clear();
    for (_, waiters) in std::mem::take(&mut state.deferred_waiters) {
        for waiter in waiters {
            let _ = waiter.send_replace(Some(outcome.clone()));
        }
    }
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

struct PreparedTask<F> {
    generation: u64,
    force: bool,
    turn: Option<session_message::Id>,
    armed: Arc<AtomicBool>,
    cancel: watch::Receiver<Option<InterruptReason>>,
    future: F,
}

fn start(
    inner: &Arc<Inner>,
    state: &mut State,
    id: session::Id,
    force: bool,
    turn: Option<session_message::Id>,
    mut waiters: Vec<watch::Sender<Option<Outcome>>>,
) -> PreparedTask<impl Future<Output = ()> + Send + 'static> {
    state.generation += 1;
    let generation = state.generation;
    let done = waiters.pop().unwrap_or_else(|| watch::channel(None).0);
    let (cancel, cancellation) = watch::channel(None);
    let cancel_observer = cancel.subscribe();
    let admission: Admission = Arc::new(maitake_sync::Mutex::new(None));
    state.entries.insert(
        id.clone(),
        Entry {
            generation,
            done: done.clone(),
            waiters,
            cancel,
            stopping: false,
            settling: false,
            parked: false,
            pending_wake: false,
            turn: turn.clone().map(|id| Turn { id, wake: false }),
            admission: admission.clone(),
        },
    );
    inner.publish_active(state);
    let armed = Arc::new(AtomicBool::new(false));
    let owner = Owner {
        inner: Arc::downgrade(inner),
        id: id.clone(),
        generation,
        done,
        armed: armed.clone(),
        finished: false,
    };
    let drain = inner.drain.clone();
    let future = async move {
        let mut owner = owner;
        owner.armed.store(true, Ordering::Release);
        let mut cancellation = Cancellation(cancellation, admission.clone());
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
                    let mut guard = admission.lock().await;
                    *guard = None;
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
        let mut guard = admission.lock().await;
        *guard = None;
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
    };
    PreparedTask {
        generation,
        force,
        turn,
        armed,
        cancel: cancel_observer,
        future,
    }
}

pub(crate) fn session_key(id: &session::Id) -> std::borrow::Cow<'_, str> {
    id.as_lossless()
        .as_str()
        .map(std::borrow::Cow::Borrowed)
        .unwrap_or_else(|| {
            std::borrow::Cow::Owned(String::from_utf16_lossy(
                &id.as_lossless().code_units().collect::<Vec<_>>(),
            ))
        })
}

fn try_spawn_pinned_in(
    inner: &Inner,
    tasks: &mut JoinSet<()>,
    key: &str,
    task: impl Future<Output = ()> + Send + 'static,
) -> Result<(), DispatchError> {
    #[cfg(test)]
    if let Some(pool) = &inner.pool {
        tasks.push(pool.try_spawn_for_session(key, task)?);
        return Ok(());
    }
    #[cfg(not(test))]
    let _ = inner;
    tasks.try_spawn_pinned(key, task)
}

struct BoundedTarget {
    #[cfg(test)]
    pool: Option<Arc<crate::exec::CorePool>>,
}

impl BoundedTarget {
    fn from_inner(inner: &Inner) -> Self {
        #[cfg(not(test))]
        let _ = inner;
        Self {
            #[cfg(test)]
            pool: inner.pool.clone(),
        }
    }

    async fn spawn_pinned_bounded(
        self,
        key: &str,
        task: impl Future<Output = ()> + Send + 'static,
    ) -> Result<TaskHandle<()>, DispatchError> {
        #[cfg(test)]
        if let Some(pool) = self.pool {
            return pool.spawn_for_session_bounded(key, task).await;
        }
        crate::exec::spawn_pinned_bounded(key, task).await
    }
}

enum RollbackReason {
    Overloaded,
    Closed,
    Interrupted(InterruptReason),
}

fn rollback_entry(
    inner: &Arc<Inner>,
    id: &session::Id,
    generation: u64,
    force: bool,
    turn: Option<session_message::Id>,
    reason: RollbackReason,
) -> bool {
    let mut state = inner
        .state
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let Some(entry) = state
        .entries
        .get(id)
        .is_some_and(|entry| entry.generation == generation)
        .then(|| state.entries.remove(id).expect("unstarted entry exists"))
    else {
        return false;
    };
    inner.publish_active(&state);
    let mut all_waiters = entry.waiters;
    all_waiters.push(entry.done);
    let settle = match reason {
        RollbackReason::Closed => Some(Err(Error::Closed)),
        RollbackReason::Interrupted(interrupt) => Some(Err(Error::Interrupted(interrupt))),
        RollbackReason::Overloaded if state.closed => Some(Err(Error::Closed)),
        RollbackReason::Overloaded if entry.stopping => {
            let interrupt = (*entry.cancel.borrow()).unwrap_or(InterruptReason::Shutdown);
            Some(Err(Error::Interrupted(interrupt)))
        }
        RollbackReason::Overloaded => None,
    };
    if let Some(outcome) = settle {
        for waiter in all_waiters {
            let _ = waiter.send_replace(Some(outcome.clone()));
        }
        false
    } else {
        state.deferred_wakes.insert(id.clone());
        if force {
            state.deferred_force.insert(id.clone());
        }
        if let Some(turn) = turn {
            state.deferred_turns.entry(id.clone()).or_insert(turn);
        }
        state
            .deferred_waiters
            .entry(id.clone())
            .or_default()
            .extend(all_waiters);
        true
    }
}

fn spawn_or_defer<F>(inner: &Arc<Inner>, id: &session::Id, prepared: PreparedTask<F>) -> Outcome
where
    F: Future<Output = ()> + Send + 'static,
{
    let PreparedTask {
        generation,
        force,
        turn,
        armed,
        cancel: _,
        future,
    } = prepared;
    let dispatch = {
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
            drop(future);
            Err(DispatchError::Closed)
        } else {
            let key = session_key(id);
            let result = try_spawn_pinned_in(inner, &mut tasks, &key, future);
            if result.is_ok() {
                armed.store(true, Ordering::Release);
            }
            result
        }
    };
    match dispatch {
        Ok(()) => Ok(()),
        Err(DispatchError::Closed) => {
            rollback_entry(inner, id, generation, force, turn, RollbackReason::Closed);
            Err(Error::Closed)
        }
        Err(DispatchError::Full) => {
            let deferred = rollback_entry(
                inner,
                id,
                generation,
                force,
                turn,
                RollbackReason::Overloaded,
            );
            if deferred && !ensure_recovery_loop(inner) {
                return Err(Error::Overloaded);
            }
            Ok(())
        }
    }
}

fn ensure_recovery_loop(inner: &Arc<Inner>) -> bool {
    let should_spawn = {
        let mut state = inner
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if state.closed || state.deferred_wakes.is_empty() {
            return true;
        }
        if state.recovery_running {
            false
        } else {
            state.recovery_running = true;
            true
        }
    };
    if !should_spawn {
        inner.deferred_notify.wake_all();
        return true;
    }
    let weak = Arc::downgrade(inner);
    let notify = inner.deferred_notify.clone();
    match crate::exec::try_spawn(run_recovery_loop(weak, notify)) {
        Ok(handle) => {
            let mut slot = inner
                .recovery_task
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let closed = inner
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .closed;
            if closed {
                drop(slot);
                drop(handle);
                return true;
            }
            *slot = Some(handle);
            drop(slot);
            inner.deferred_notify.wake_all();
            true
        }
        Err(error) => {
            inner
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .recovery_running = false;
            tracing::warn!(
                error = %error,
                "failed to spawn session wake recovery loop; will retry on next activity"
            );
            false
        }
    }
}

async fn cancelled_reason(
    cancel: &mut watch::Receiver<Option<InterruptReason>>,
) -> InterruptReason {
    loop {
        if let Some(reason) = *cancel.borrow_and_update() {
            return reason;
        }
        if cancel.changed().await.is_err() {
            return (*cancel.borrow_and_update()).unwrap_or(InterruptReason::Shutdown);
        }
    }
}

async fn run_recovery_loop(weak: Weak<Inner>, notify: Arc<WaitQueue>) {
    const REPROBE_INTERVAL: Duration = Duration::from_millis(10);
    let mut cursor: Option<session::Id> = None;

    loop {
        let ready_ids = {
            let mut notification = std::pin::pin!(notify.wait());
            let _ = notification.as_mut().subscribe();

            let ready_ids = {
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                let mut state = inner
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if state.closed {
                    settle_all_deferred(&mut state, Err(Error::Closed));
                    state.recovery_running = false;
                    return;
                }
                state
                    .deferred_wakes
                    .iter()
                    .filter(|id| !state.transitions.contains_key(*id))
                    .cloned()
                    .collect::<Vec<_>>()
            };

            if ready_ids.is_empty() {
                if notification.await.is_err() {
                    return;
                }
                continue;
            }
            ready_ids
        };

        let mut dispatched_any = false;
        let mut still_full = Vec::new();
        let start_idx = cursor
            .as_ref()
            .and_then(|last| ready_ids.iter().position(|id| id > last))
            .unwrap_or(0);
        let ordered = ready_ids[start_idx..]
            .iter()
            .chain(ready_ids[..start_idx].iter());

        for id in ordered {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let prepared = {
                let mut state = inner
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if state.closed {
                    settle_all_deferred(&mut state, Err(Error::Closed));
                    state.recovery_running = false;
                    return;
                }
                if !state.deferred_wakes.contains(id) || state.transitions.contains_key(id) {
                    continue;
                }
                if state.entries.contains_key(id) {
                    let deferred = take_deferred_for(&mut state, id);
                    if let Some(entry) = state.entries.get_mut(id) {
                        entry.pending_wake = true;
                        entry.waiters.extend(deferred.waiters);
                    }
                    dispatched_any = true;
                    continue;
                }
                let deferred = take_deferred_for(&mut state, id);
                start(
                    &inner,
                    &mut state,
                    id.clone(),
                    deferred.force,
                    deferred.turn,
                    deferred.waiters,
                )
            };

            let PreparedTask {
                generation,
                force,
                turn,
                armed,
                cancel: _,
                future,
            } = prepared;
            let dispatch = {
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
                    drop(future);
                    Err(DispatchError::Closed)
                } else {
                    let key = session_key(id);
                    let result = try_spawn_pinned_in(&inner, &mut tasks, &key, future);
                    if result.is_ok() {
                        armed.store(true, Ordering::Release);
                    }
                    result
                }
            };
            match dispatch {
                Ok(()) => {
                    dispatched_any = true;
                    cursor = Some(id.clone());
                }
                Err(DispatchError::Closed) => {
                    rollback_entry(&inner, id, generation, force, turn, RollbackReason::Closed);
                    let mut state = inner
                        .state
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    if state.closed {
                        settle_all_deferred(&mut state, Err(Error::Closed));
                        state.recovery_running = false;
                        return;
                    }
                }
                Err(DispatchError::Full) => {
                    if rollback_entry(
                        &inner,
                        id,
                        generation,
                        force,
                        turn,
                        RollbackReason::Overloaded,
                    ) {
                        still_full.push(id.clone());
                    }
                }
            }
        }

        if dispatched_any || still_full.is_empty() {
            continue;
        }

        let target = still_full[0].clone();
        cursor = Some(target.clone());

        let mut new_deferred = std::pin::pin!(notify.wait());
        let _ = new_deferred.as_mut().subscribe();

        let (prepared, shutdown_token, has_others, bounded_target) = {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let mut state = inner
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if state.closed {
                settle_all_deferred(&mut state, Err(Error::Closed));
                state.recovery_running = false;
                return;
            }
            if !state.deferred_wakes.contains(&target) || state.transitions.contains_key(&target) {
                continue;
            }
            if state.entries.contains_key(&target) {
                let deferred = take_deferred_for(&mut state, &target);
                if let Some(entry) = state.entries.get_mut(&target) {
                    entry.pending_wake = true;
                    entry.waiters.extend(deferred.waiters);
                }
                continue;
            }
            let deferred = take_deferred_for(&mut state, &target);
            let has_others = !state.deferred_wakes.is_empty();
            let prepared = start(
                &inner,
                &mut state,
                target.clone(),
                deferred.force,
                deferred.turn,
                deferred.waiters,
            );
            let shutdown_token = inner.shutdown_token.clone();
            let bounded_target = BoundedTarget::from_inner(&inner);
            (prepared, shutdown_token, has_others, bounded_target)
        };

        let PreparedTask {
            generation,
            force,
            turn,
            armed,
            mut cancel,
            future,
        } = prepared;
        let key = session_key(&target).into_owned();

        enum WaitOutcome {
            Spawned(Result<TaskHandle<()>, DispatchError>),
            Shutdown,
            Interrupted(InterruptReason),
            Reprobe,
        }

        let wait_outcome = {
            let mut shutdown = std::pin::pin!(shutdown_token.cancelled().fuse());
            let mut interrupted = std::pin::pin!(cancelled_reason(&mut cancel).fuse());
            let mut bounded =
                std::pin::pin!(bounded_target.spawn_pinned_bounded(&key, future).fuse());
            let mut reprobe = std::pin::pin!(
                async move {
                    if has_others {
                        crate::exec::sleep(REPROBE_INTERVAL).await;
                    } else {
                        let _ = new_deferred.await;
                    }
                }
                .fuse()
            );
            futures_util::select_biased! {
                _ = shutdown => WaitOutcome::Shutdown,
                reason = interrupted => WaitOutcome::Interrupted(reason),
                result = bounded => WaitOutcome::Spawned(result),
                _ = reprobe => WaitOutcome::Reprobe,
            }
        };

        let Some(inner) = weak.upgrade() else {
            return;
        };

        match wait_outcome {
            WaitOutcome::Spawned(Ok(handle)) => {
                armed.store(true, Ordering::Release);
                inner
                    .tasks
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .push(handle);
                let mut state = inner
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if state.closed
                    && let Some(entry) = state.entries.get_mut(&target)
                    && entry.generation == generation
                {
                    entry.stopping = true;
                    entry.pending_wake = false;
                    let _ = entry.cancel.send_replace(Some(InterruptReason::Shutdown));
                }
            }
            WaitOutcome::Spawned(Err(DispatchError::Closed)) | WaitOutcome::Shutdown => {
                rollback_entry(
                    &inner,
                    &target,
                    generation,
                    force,
                    turn,
                    RollbackReason::Closed,
                );
            }
            WaitOutcome::Spawned(Err(DispatchError::Full)) | WaitOutcome::Reprobe => {
                let _ = rollback_entry(
                    &inner,
                    &target,
                    generation,
                    force,
                    turn,
                    RollbackReason::Overloaded,
                );
            }
            WaitOutcome::Interrupted(reason) => {
                rollback_entry(
                    &inner,
                    &target,
                    generation,
                    force,
                    turn,
                    RollbackReason::Interrupted(reason),
                );
            }
        }
    }
}

struct Owner {
    inner: Weak<Inner>,
    id: session::Id,
    generation: u64,
    done: watch::Sender<Option<Outcome>>,
    armed: Arc<AtomicBool>,
    finished: bool,
}
impl Owner {
    fn finish(&mut self, outcome: Outcome, followup: bool) {
        let mut waiters = Vec::new();
        if let Some(inner) = self.inner.upgrade() {
            let mut state = inner
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let mut wake_recovery = !state.deferred_wakes.is_empty() && !state.recovery_running;
            let task = if state
                .entries
                .get(&self.id)
                .is_some_and(|entry| entry.generation == self.generation)
            {
                let entry = state
                    .entries
                    .remove(&self.id)
                    .expect("owned execution exists");
                inner.publish_active(&state);
                waiters = entry.waiters;
                if followup && entry.pending_wake && !state.closed {
                    if let Some(transition) = state.transitions.get_mut(&self.id) {
                        transition.doorbell = true;
                        None
                    } else if state.deferred_wakes.contains(&self.id) {
                        wake_recovery = true;
                        None
                    } else {
                        Some(start(
                            &inner,
                            &mut state,
                            self.id.clone(),
                            false,
                            None,
                            Vec::new(),
                        ))
                    }
                } else {
                    None
                }
            } else {
                None
            };
            drop(state);
            if let Some(task) = task {
                let _ = spawn_or_defer(&inner, &self.id, task);
            } else if wake_recovery {
                let _ = ensure_recovery_loop(&inner);
            }
        }
        for waiter in waiters {
            let _ = waiter.send_replace(Some(outcome.clone()));
        }
        let _ = self.done.send_replace(Some(outcome));
        self.finished = true;
    }
}

struct Reservation {
    inner: Weak<Inner>,
    id: session::Id,
    retired: bool,
}

impl TransitionGuard {
    pub(super) fn retire(mut self) {
        self._reservation.retired = true;
    }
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
            if self.retired {
                transition.doorbell = false;
            }
            transition.users -= 1;
            if transition.users > 0 {
                return;
            }
            let transition = state
                .transitions
                .remove(&self.id)
                .expect("last transition exists");
            let _ = transition.done.send_replace(true);
            let mut wake_recovery = state.deferred_wakes.contains(&self.id)
                || (!state.deferred_wakes.is_empty() && !state.recovery_running);
            let task = if transition.doorbell && !state.closed {
                if let Some(entry) = state.entries.get_mut(&self.id) {
                    entry.pending_wake = true;
                    None
                } else if state.deferred_wakes.contains(&self.id) {
                    wake_recovery = true;
                    None
                } else {
                    Some(start(
                        &inner,
                        &mut state,
                        self.id.clone(),
                        false,
                        None,
                        Vec::new(),
                    ))
                }
            } else {
                None
            };
            drop(state);
            if let Some(task) = task {
                let _ = spawn_or_defer(&inner, &self.id, task);
            }
            if wake_recovery {
                let _ = ensure_recovery_loop(&inner);
            }
        }
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        if !self.finished && self.armed.load(Ordering::Acquire) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::CorePool;

    struct RecordingDrain {
        drained: Mutex<Vec<(session::Id, bool)>>,
        notify: Arc<WaitQueue>,
    }

    impl RecordingDrain {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                drained: Mutex::new(Vec::new()),
                notify: Arc::new(WaitQueue::new()),
            })
        }

        fn count(&self) -> usize {
            self.drained
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .len()
        }

        fn records(&self) -> Vec<(session::Id, bool)> {
            self.drained
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone()
        }
    }

    impl Drain for RecordingDrain {
        fn drain(&self, request: DrainRequest) -> RunFuture {
            let mut drained = self
                .drained
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            drained.push((request.session_id, request.force));
            drop(drained);
            self.notify.wake_all();
            Box::pin(async { Ok(()) })
        }
    }

    #[compio::test]
    async fn saturated_core_pool_defers_wakes_and_recovers_without_panic() {
        let pool = CorePool::new_with_capacity(1, 1).unwrap();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let blocker = pool.spawn_on_core(0, async move {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
        });
        started_rx.recv().unwrap();
        let filler = pool.try_spawn_on_core(0, async {}).unwrap();

        let drain = RecordingDrain::new();
        let coordinator = Coordinator::with_pool(drain.clone(), pool.clone());
        let wake_id = session::Id::new("ses_deferred_wake").unwrap();
        let run_id = session::Id::new("ses_deferred_run").unwrap();

        coordinator.wake(&wake_id).unwrap();
        let run_handle = crate::exec::spawn_local({
            let coordinator = coordinator.clone();
            let run_id = run_id.clone();
            async move { coordinator.run(&run_id).await }
        });
        crate::exec::yield_now().await;

        assert!(!coordinator.0.state.lock().unwrap().panicked);
        assert!(coordinator.deferred_wake_count() >= 1);

        release_tx.send(()).unwrap();
        blocker.await.unwrap();
        filler.await.unwrap();

        let run_outcome = run_handle.await.unwrap();
        assert!(
            run_outcome.is_ok(),
            "unexpected run outcome: {run_outcome:?}"
        );

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while drain.count() < 2 {
            assert!(
                std::time::Instant::now() < deadline,
                "deferred wakes did not drain: {:?}",
                drain.records()
            );
            let mut wait = std::pin::pin!(drain.notify.wait());
            let _ = wait.as_mut().subscribe();
            if drain.count() >= 2 {
                break;
            }
            let _ = crate::exec::timeout(Duration::from_millis(50), wait).await;
        }

        let records = drain.records();
        assert!(records.iter().any(|(id, force)| id == &wake_id && !*force));
        assert!(records.iter().any(|(id, force)| id == &run_id && *force));
        assert!(coordinator.shutdown().await.is_ok());
        pool.shutdown();
    }

    #[compio::test]
    async fn shutdown_settles_deferred_waiters_without_hanging() {
        let pool = CorePool::new_with_capacity(1, 1).unwrap();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let blocker = pool.spawn_on_core(0, async move {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
        });
        started_rx.recv().unwrap();
        let filler = pool.try_spawn_on_core(0, async {}).unwrap();

        let drain = RecordingDrain::new();
        let coordinator = Coordinator::with_pool(drain.clone(), pool.clone());
        let run_id = session::Id::new("ses_deferred_shutdown").unwrap();

        let run_handle = crate::exec::spawn_local({
            let coordinator = coordinator.clone();
            let run_id = run_id.clone();
            async move { coordinator.run(&run_id).await }
        });
        crate::exec::yield_now().await;

        let shutdown = crate::exec::timeout(Duration::from_secs(2), coordinator.shutdown())
            .await
            .expect("shutdown must not hang while core is saturated");
        assert!(shutdown.is_ok());

        let outcome = run_handle.await.unwrap();
        assert!(matches!(outcome, Err(Error::Closed)));
        assert_eq!(drain.count(), 0);

        release_tx.send(()).unwrap();
        blocker.await.unwrap();
        filler.await.unwrap();
        pool.shutdown();
    }
}
