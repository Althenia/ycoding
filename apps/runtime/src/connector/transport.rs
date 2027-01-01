use super::{
    ConnectionFailure, Control, Credentials, Error, Intent, Peer, State,
    feeds::{Local, local_fault},
    lock, quota,
};
use crate::dispatch::{
    ReadFailure, SlotPermit, WriteSlots, availability_read_deadline, completion_channels,
    normal_response_headroom, operation_priority, run_mutation, run_read, spawn_read_stream,
};
use crate::{Bulk, Dispatcher, Environment, Settled, ids, wire_trace::Trace};
use axum::http::header::AUTHORIZATION;
use futures_util::FutureExt as _;
use maitake_sync::{Mutex, Semaphore, WaitQueue};
use prost::{Message, Name};
use see::sync as watch;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::PathBuf,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};
use ycoding_core::exec::{CancellationToken, TaskError, TaskHandle};
use ycoding_core::ycoding_store::analytics::operations::{self, Metric, Outcome};
use ycoding_core::{event_feed::Payload, ycoding_schema::session};
use ycoding_moq::tungstenite::client::IntoClientRequest;
use ycoding_moq::{
    Incoming, Mapping, PublishDoneCode, REQUEST_ERROR_DOES_NOT_EXIST, REQUEST_ERROR_INTERNAL_ERROR,
    REQUEST_ERROR_UNAUTHORIZED, TrackPublisher, TrackRequest,
};
use ycoding_protocol::{
    CONTRACT_DIGEST,
    connection::{Config, Connection, Decision, ProtocolError},
    decode_compatible, limits, v5,
};

#[path = "events.rs"]
mod events;
#[path = "notifications.rs"]
mod notifications;

pub struct Settings {
    pub credentials: Arc<dyn Credentials>,
    pub reconnect_initial: Duration,
    pub reconnect_max: Duration,
    pub reconnect_reset_after: Duration,
    pub conflict_delay: Duration,
    pub link_silence: Duration,
    pub read_bound: Duration,
    renewal_backoff_initial: Duration,
    renewal_backoff_max: Duration,
    lock: Option<PathBuf>,
}

impl Settings {
    pub fn new(credentials: Arc<dyn Credentials>) -> Self {
        Self {
            credentials,
            reconnect_initial: Duration::from_millis(250),
            reconnect_max: Duration::from_secs(2),
            reconnect_reset_after: Duration::from_secs(60),
            conflict_delay: Duration::from_secs(60),
            link_silence: Duration::from_millis(
                ycoding_protocol::connection::RELAY_PONG_TIMEOUT_MS,
            ),
            read_bound: crate::liveness::STALL_BOUND,
            renewal_backoff_initial: Duration::from_secs(2),
            renewal_backoff_max: Duration::from_secs(30),
            lock: None,
        }
    }

    fn reconnect_base(&self, attempt: u32, established: bool) -> Duration {
        let exponent = if established { attempt.min(1) } else { attempt };
        let jitter_room = self.reconnect_max / 5;
        self.reconnect_initial
            .saturating_mul(2u32.saturating_pow(exponent))
            .min((self.reconnect_max - jitter_room).max(self.reconnect_initial))
    }

    fn renewal_backoff(&self, failure_count: u32) -> Duration {
        let exponent = failure_count.saturating_sub(1).min(5);
        let base = self
            .renewal_backoff_initial
            .saturating_mul(2u32.saturating_pow(exponent))
            .min(self.renewal_backoff_max);
        super::wake::jittered_delay(base).min(self.renewal_backoff_max)
    }

    pub fn with_renewal_backoff(mut self, initial: Duration, max: Duration) -> Self {
        self.renewal_backoff_initial = initial.max(Duration::from_millis(1));
        self.renewal_backoff_max = max.max(self.renewal_backoff_initial);
        self
    }

    pub fn with_lock(mut self, path: PathBuf) -> Self {
        self.lock = Some(path);
        self
    }
}

pub struct Connector {
    control: Control,
    stop: watch::Sender<bool>,
    task: std::thread::JoinHandle<Result<(), Error>>,
}

impl Connector {
    pub fn start(
        control: Control,
        settings: Settings,
        environment: Arc<Environment>,
        dispatcher: Arc<Dispatcher>,
    ) -> Result<Self, Error> {
        if settings.reconnect_initial.is_zero()
            || settings.reconnect_max < settings.reconnect_initial
            || settings.reconnect_reset_after.is_zero()
            || settings.read_bound.is_zero()
        {
            return Err(Error::Setup);
        }
        let (stop, stopped) = watch::channel(false);
        let state = control.clone();
        let task = std::thread::Builder::new()
            .name("ycoding-v5-connector".into())
            .spawn(move || {
                let runtime = ycoding_core::exec::build_runtime().map_err(|_| Error::Setup)?;
                runtime.block_on(supervise(
                    control,
                    settings,
                    environment,
                    dispatcher,
                    stopped,
                ))
            })
            .map_err(|_| Error::Setup)?;
        Ok(Self {
            control: state,
            stop,
            task,
        })
    }

    pub async fn shutdown(self) -> Result<(), Error> {
        self.control.stop();
        let _ = self.stop.send_replace(true);
        ycoding_core::exec::spawn_blocking(move || self.task.join().map_err(|_| Error::Shutdown)?)
            .await
            .map_err(|_| Error::Shutdown)?
    }
}

async fn supervise(
    control: Control,
    settings: Settings,
    environment: Arc<Environment>,
    dispatcher: Arc<Dispatcher>,
    mut stopped: watch::Receiver<bool>,
) -> Result<(), Error> {
    let mut intent = control.subscribe();
    let mut attempt = 0u32;
    let mut starts = 0u64;
    let mut lost = None;
    let mut own_leg_ended: Option<Instant> = None;
    let mut lease = None;
    let mut monitor = None;
    let mut tasks = DispatchTasks {
        jobs: Vec::new(),
        read_slots: Arc::new(Semaphore::new(limits::PENDING_REQUESTS as usize)),
        write_slots: WriteSlots::new(),
        lanes: BTreeMap::new(),
        pacing: Pacing {
            quota: quota::Quota::default(),
            feed: None,
            serial: 0,
            wake: Arc::new(WaitQueue::new()),
        },
    };
    tasks.pacing.drain(&environment);
    loop {
        let current = *intent.borrow_and_update();
        if *stopped.borrow() {
            break;
        }
        if !current.enabled {
            settings.credentials.invalidate();
            monitor = None;
            lease = None;
            lost = None;
            match futures_util::future::select(
                std::pin::pin!(intent.changed()),
                std::pin::pin!(stopped.changed()),
            )
            .await
            {
                futures_util::future::Either::Left(_) => attempt = 0,
                futures_util::future::Either::Right(_) => break,
            }
            continue;
        }
        if lease.is_none()
            && let Some(path) = &settings.lock
        {
            match lock::acquire(path) {
                Ok(lock::Acquisition::Owned(owner)) => lease = Some(owner),
                Ok(lock::Acquisition::Contended) => {
                    tracing::info!(
                        operation = "remote_connector_lock_contended",
                        "another local server owns the remote connector lock"
                    );
                    control.publish(
                        current.generation,
                        State::Connecting,
                        Some("Another local server owns the Remote connection; retrying."),
                    );
                    let delay = super::wake::jittered_delay(settings.conflict_delay);
                    let mut sleep = std::pin::pin!(ycoding_core::exec::sleep(delay).fuse());
                    let mut changed = std::pin::pin!(intent.changed().fuse());
                    let mut stop = std::pin::pin!(stopped.changed().fuse());
                    futures_util::select! {
                        _ = sleep => {}
                        _ = changed => { attempt = 0; }
                        _ = stop => break,
                    }
                    continue;
                }
                Err(()) => {
                    control.publish(
                        current.generation,
                        State::Error,
                        Some("Could not access remote-connector.lock. Check that the data directory is private and writable."),
                    );
                    match futures_util::future::select(
                        std::pin::pin!(intent.changed()),
                        std::pin::pin!(stopped.changed()),
                    )
                    .await
                    {
                        futures_util::future::Either::Left(_) => attempt = 0,
                        futures_util::future::Either::Right(_) => break,
                    }
                    continue;
                }
            }
        }
        starts = starts.saturating_add(1);
        tracing::info!(
            operation = "remote_connector_start",
            starts,
            attempt,
            "starting remote connection attempt"
        );
        control.publish(current.generation, State::Connecting, None);
        let wake_monitor = monitor.get_or_insert_with(super::wake::WakeMonitor::new);
        wake_monitor.drain_pending();
        wake_monitor.reset_clock();
        let lifetime = ConnectionLifetime::new(attempt, lost);
        let result = {
            let mut connecting = std::pin::pin!(
                connect(
                    &settings,
                    &control,
                    current,
                    environment.clone(),
                    dispatcher.clone(),
                    &mut tasks,
                    &lifetime,
                    wake_monitor,
                )
                .fuse()
            );
            let mut changed = std::pin::pin!(intent.changed().fuse());
            let mut stop = std::pin::pin!(stopped.changed().fuse());
            futures_util::select! {
                result = connecting => result,
                _ = changed => {
                    attempt = 0;
                    continue;
                }
                _ = stop => break,
            }
        };
        if lifetime
            .established_for()
            .is_some_and(|duration| duration >= settings.reconnect_reset_after)
        {
            attempt = 0;
        }
        let established_ms = lifetime
            .established_for()
            .map(|duration| duration.as_millis() as u64);
        if established_ms.is_some() {
            lost = Some(Instant::now());
        }
        if !matches!(result, Err(Error::Shutdown)) {
            let outcome = match &result {
                Ok(()) => Outcome::Ok,
                Err(Error::Connection(
                    ConnectionFailure::UpgradeTimedOut | ConnectionFailure::HandshakeTimedOut,
                )) => Outcome::Timeout,
                Err(Error::Conflict) => Outcome::Busy,
                Err(_) => Outcome::Failed,
            };
            if let Some(connection) = lifetime.connection() {
                operations::record_keyed(
                    Metric::RemoteConnection,
                    1,
                    outcome,
                    crate::wire_trace::connection_key(&connection),
                );
            } else {
                operations::record(Metric::RemoteConnection, 1, outcome);
            }
        }
        let (side, close_code, reason) = lifetime
            .end()
            .unwrap_or_else(|| ("runtime", None, cause(&result).to_owned()));
        tracing::info!(
            attempt,
            connection = lifetime.connection(),
            cause = cause(&result),
            side,
            close_code,
            reason,
            established_ms,
            "remote connection attempt ended"
        );
        reap(&mut tasks.jobs).await?;
        let terminal = match result {
            Err(Error::Unauthorized | Error::Forbidden) => Some(
                "The relay rejected this device. Enroll it again, then turn Remote connection on.",
            ),
            Err(Error::NotEnrolled) => {
                Some("Enroll this device first: ycoding remote enroll <enrollmentID>.")
            }
            Err(Error::EnrollmentStore) => Some(
                "Could not access remote-device.json. Check that the file is valid and private.",
            ),
            Err(Error::Incompatible) => Some(
                "The relay protocol is incompatible. Check that YCoding and the relay are up to date.",
            ),
            Err(Error::Setup) => Some(
                "Could not initialize the remote connector. Check the runtime log, then restart YCoding.",
            ),
            _ => None,
        };
        if let Some(message) = terminal {
            if matches!(
                result,
                Err(Error::Unauthorized
                    | Error::Forbidden
                    | Error::NotEnrolled
                    | Error::EnrollmentStore)
            ) {
                settings.credentials.invalidate();
            }
            tracing::info!(
                operation = "remote_reconnect_suppressed",
                cause = cause(&result),
                "remote reconnect suppressed until the connection setting changes"
            );
            lost = None;
            monitor = None;
            control.publish(current.generation, State::Error, Some(message));
            match futures_util::future::select(
                std::pin::pin!(intent.changed()),
                std::pin::pin!(stopped.changed()),
            )
            .await
            {
                futures_util::future::Either::Left(_) => attempt = 0,
                futures_util::future::Either::Right(_) => break,
            }
            continue;
        }
        let is_conflict = result == Err(Error::Conflict);
        if established_ms.is_some() && !is_conflict {
            own_leg_ended = Some(Instant::now());
        }
        let held_by_own_leg =
            is_conflict && own_leg_ended.is_some_and(|ended| ended.elapsed() < OWN_LEG_HELD);
        let cooldown = settings.credentials.cooldown();
        let is_rate_limited = cooldown.is_some_and(|c| c.rate_limited)
            || matches!(
                result,
                Err(Error::Connection(ConnectionFailure::UpgradeRefused(429)))
            );
        let is_credential_error = matches!(
            result,
            Err(Error::Connection(
                ConnectionFailure::Credentials | ConnectionFailure::CredentialRenewal
            ))
        );
        let is_handshake_failure = matches!(
            result,
            Err(Error::Connection(
                ConnectionFailure::UpgradeTimedOut
                    | ConnectionFailure::HandshakeTimedOut
                    | ConnectionFailure::UpgradeRefused(_)
                    | ConnectionFailure::Tls
                    | ConnectionFailure::Open
                    | ConnectionFailure::Closed {
                        established: false,
                        ..
                    }
                    | ConnectionFailure::EndedWithoutClose { established: false }
            ))
        );
        let allow_zero_delay_wake = !is_conflict
            && !is_rate_limited
            && cooldown.is_none()
            && !is_credential_error
            && !is_handshake_failure;
        let allow_network_wake =
            !is_conflict && !is_rate_limited && cooldown.is_none() && !is_credential_error;
        let sleep_jumped = allow_zero_delay_wake && wake_monitor.check_sleep_jump().is_some();
        if sleep_jumped {
            attempt = 0;
        }
        let (base_delay, message) = if held_by_own_leg {
            (
                OWN_LEG_RETRY.min(settings.conflict_delay),
                "Waiting for the relay to release the previous connection; retrying.",
            )
        } else if is_conflict {
            (
                settings.conflict_delay,
                "Another connector is online for this device. Close that connection or wait for it to expire; retrying.",
            )
        } else if is_rate_limited {
            (
                settings.reconnect_base(attempt, false),
                "Remote relay rate limited this device; waiting before retrying.",
            )
        } else {
            (
                settings.reconnect_base(attempt, established_ms.is_some()),
                match result {
                    Err(Error::Connection(failure)) => failure.retry_message(),
                    _ => {
                        "Remote connection interrupted. Check the network and relay availability; retrying."
                    }
                },
            )
        };
        let mut delay = if sleep_jumped {
            Duration::ZERO
        } else if is_conflict {
            super::wake::jittered_delay(base_delay)
        } else {
            super::wake::jittered_delay(base_delay).min(settings.reconnect_max)
        };
        if let Some(cooldown) = cooldown {
            delay = delay.max(cooldown.remaining);
        }
        tracing::info!(
            operation = "remote_reconnect_schedule",
            attempt,
            cause = cause(&result),
            delay_ms = delay.as_millis() as u64,
            sleep_jumped,
            rate_limited = is_rate_limited,
            cooldown_ms = cooldown.map(|c| c.remaining.as_millis() as u64),
            "remote reconnect scheduled"
        );
        if !sleep_jumped {
            attempt = attempt.saturating_add(1).min(30);
        }
        control.publish(current.generation, State::Connecting, Some(message));
        if !delay.is_zero() {
            match wait_reconnect_backoff(
                delay,
                allow_network_wake,
                wake_monitor,
                &mut intent,
                &mut stopped,
            )
            .await
            {
                BackoffOutcome::Retry => {}
                BackoffOutcome::ResetAndRetry => attempt = 0,
                BackoffOutcome::Stop => break,
            }
        }
    }
    let mut joined = 0;
    let drain = async {
        while joined < tasks.jobs.len() {
            let result = (&mut tasks.jobs[joined]).await;
            joined += 1;
            if let Err(error) = result
                && !error.is_cancelled()
            {
                return Err(Error::Shutdown);
            }
        }
        Ok(())
    };
    control.publish(intent.borrow().generation, State::Off, None);
    let result = ycoding_core::exec::timeout(Duration::from_secs(10), drain).await;
    if !matches!(result, Ok(Ok(()))) {
        for job in tasks.jobs.iter_mut().skip(joined) {
            job.abort();
        }
        for job in tasks.jobs.drain(joined..) {
            let _ = job.await;
        }
    }
    result.map_err(|_| Error::Shutdown)?
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackoffOutcome {
    Retry,
    ResetAndRetry,
    Stop,
}

async fn wait_reconnect_backoff(
    delay: Duration,
    allow_network_wake: bool,
    wake_monitor: &mut super::wake::WakeMonitor,
    intent: &mut watch::Receiver<Intent>,
    stopped: &mut watch::Receiver<bool>,
) -> BackoffOutcome {
    const SLEEP_CHECK_STEP: Duration = Duration::from_secs(5);
    let deadline = Instant::now() + delay;
    loop {
        if allow_network_wake && wake_monitor.check_sleep_jump().is_some() {
            return BackoffOutcome::ResetAndRetry;
        }
        let now = Instant::now();
        if now >= deadline {
            return BackoffOutcome::Retry;
        }
        let step = if allow_network_wake {
            (deadline - now).min(SLEEP_CHECK_STEP)
        } else {
            deadline - now
        };
        let woke = {
            let mut sleep = std::pin::pin!(ycoding_core::exec::sleep(step).fuse());
            let mut wake = std::pin::pin!(
                async {
                    if allow_network_wake {
                        wake_monitor.wait().await
                    } else {
                        std::future::pending().await
                    }
                }
                .fuse()
            );
            let mut changed = std::pin::pin!(intent.changed().fuse());
            let mut stop = std::pin::pin!(stopped.changed().fuse());
            futures_util::select! {
                _ = sleep => false,
                _ = wake => true,
                _ = changed => return BackoffOutcome::ResetAndRetry,
                _ = stop => return BackoffOutcome::Stop,
            }
        };
        if woke {
            wake_monitor.drain_pending();
            return if wake_monitor.check_sleep_jump().is_some() {
                BackoffOutcome::ResetAndRetry
            } else {
                BackoffOutcome::Retry
            };
        }
    }
}

async fn reap(jobs: &mut Vec<TaskHandle<()>>) -> Result<(), Error> {
    let mut index = 0;
    while index < jobs.len() {
        if !jobs[index].is_finished() {
            index += 1;
            continue;
        }
        let job = jobs.swap_remove(index);
        if let Err(error) = job.await
            && !error.is_cancelled()
        {
            return Err(Error::Shutdown);
        }
    }
    Ok(())
}

const INVALIDATION_WINDOW: Duration = Duration::from_secs(1);
const UNOBSERVED_INVALIDATION_WINDOW: Duration = Duration::from_secs(30);
const APP_PING_INTERVAL_MS: u64 = 10_000;
const LINK_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(1);
const OWN_LEG_HELD: Duration = Duration::from_secs(45);
const OWN_LEG_RETRY: Duration = Duration::from_secs(3);
const RELAY_COALESCE_MS: u64 = 100;

const QUOTA_REFRESH: Duration = Duration::from_secs(60);

struct Pacing {
    quota: quota::Quota,
    feed: Option<Local>,
    serial: u64,
    wake: Arc<WaitQueue>,
}

impl Pacing {
    fn drain(&mut self, environment: &Environment) {
        let Some(core) = environment.services.core.as_ref() else {
            return;
        };
        let now = Instant::now();
        let feed = self.feed.get_or_insert_with(|| {
            Local::new(
                "quota_feed_overflow",
                &core.events,
                quota::TYPES,
                self.wake.clone(),
            )
        });
        let millis = ids::now_millis().max(0) as u64;
        if feed.drain(&core.events, now, |item| {
            self.quota.offer_item(item, millis);
        }) {
            self.quota.refresh();
        }
    }

    fn deadline(&self) -> Option<Instant> {
        self.feed.as_ref().and_then(Local::deadline)
    }
}

struct DispatchTasks {
    jobs: Vec<TaskHandle<()>>,
    read_slots: Arc<Semaphore>,
    write_slots: WriteSlots,
    lanes: BTreeMap<String, Weak<Mutex<()>>>,
    pacing: Pacing,
}

/// Identifies work that settles on the connector thread: a relay request or a Session interest started from a
/// subscription snapshot.
enum Done {
    Request(String),
    Interest { session: String, token: u64 },
}

struct Work {
    cancel: CancellationToken,
    scope: v5::Scope,
    trace: Option<Trace>,
}

struct Response {
    result: v5::Result,
    bulk: Option<Bulk>,
}

struct Transfer {
    bulk: Bulk,
    id: String,
    started: bool,
    offset: usize,
    index: u32,
}

struct Driver {
    machine: Connection,
    peer: Peer,
    epoch: String,
    started: Instant,
    work: BTreeMap<String, Work>,
    responses: VecDeque<Response>,
    response_turns: ycoding_protocol::connection::RequestTurns,
    transfers: VecDeque<Transfer>,
    active_transfers: BTreeMap<String, (String, usize)>,
    next_transfer: u64,
    established: bool,
    events: events::Interests,
    notifications: notifications::Notifications,
    track_stop: watch::Sender<bool>,
    dynamic_tracks: crate::tracks::DynamicTracks,
    bound_tracks: BTreeMap<String, TrackPublisher>,
    presence_reported: bool,
    hidden: bool,
    index_watchers: std::sync::Arc<()>,
    watched_budgets: ycoding_protocol::connection::Budgets,
}

type ConnectionEnd = (&'static str, Option<u16>, String);

struct ConnectionLifetime {
    opened: std::sync::Mutex<Option<(Instant, String)>>,
    ended: std::sync::Mutex<Option<ConnectionEnd>>,
    attempt: u32,
    lost: Option<Instant>,
}

impl ConnectionLifetime {
    fn new(attempt: u32, lost: Option<Instant>) -> Self {
        Self {
            opened: std::sync::Mutex::new(None),
            ended: std::sync::Mutex::new(None),
            attempt,
            lost,
        }
    }

    /// Records the relay-assigned connection epoch, which the relay logs for this leg and joins to browser legs.
    fn established(&self, connection: &str, version: &str, peer_contract: Option<&str>) {
        let Ok(mut opened) = self.opened.lock() else {
            return;
        };
        if opened.is_some() {
            return;
        }
        *opened = Some((Instant::now(), connection.to_owned()));
        if let Some(lost) = self.lost {
            operations::record_keyed(
                Metric::RemoteReconnectDurationMicros,
                lost.elapsed().as_micros() as u64,
                Outcome::Ok,
                crate::wire_trace::connection_key(connection),
            );
        }
        tracing::info!(
            attempt = self.attempt,
            %connection,
            version,
            revision = limits::REVISION,
            local_contract = crate::wire_trace::local_contract(),
            peer_contract,
            recovered_after_ms = self.lost.map(|lost| lost.elapsed().as_millis() as u64),
            "remote connection established"
        );
    }

    fn established_for(&self) -> Option<Duration> {
        self.opened
            .lock()
            .ok()
            .and_then(|opened| opened.as_ref().map(|(opened, _)| opened.elapsed()))
    }

    fn ended_by(&self, side: &'static str, code: Option<u16>, reason: &str) {
        if let Ok(mut ended) = self.ended.lock() {
            ended.get_or_insert_with(|| (side, code, reason.chars().take(64).collect()));
        }
    }

    fn end(&self) -> Option<ConnectionEnd> {
        self.ended.lock().ok().and_then(|ended| ended.clone())
    }

    fn connection(&self) -> Option<String> {
        self.opened
            .lock()
            .ok()
            .and_then(|opened| opened.as_ref().map(|(_, connection)| connection.clone()))
    }
}

fn cause(result: &Result<(), Error>) -> &'static str {
    match result {
        Ok(()) => "ended",
        Err(Error::Setup) => "setup",
        Err(Error::NotEnrolled) => "not_enrolled",
        Err(Error::EnrollmentStore) => "enrollment_store",
        Err(Error::Unauthorized) => "unauthorized",
        Err(Error::Forbidden) => "forbidden",
        Err(Error::Preference) => "preference",
        Err(Error::Transport) => "transport",
        Err(Error::Incompatible) => "incompatible",
        Err(Error::Conflict) => "conflict",
        Err(Error::Shutdown) => "shutdown",
        Err(Error::Connection(failure)) => match failure {
            ConnectionFailure::Credentials => "credentials",
            ConnectionFailure::CredentialRenewal => "credential_renewal",
            ConnectionFailure::UpgradeTimedOut => "upgrade_timeout",
            ConnectionFailure::HandshakeTimedOut => "handshake_timeout",
            ConnectionFailure::UpgradeRefused(_) => "upgrade_refused",
            ConnectionFailure::Tls => "tls",
            ConnectionFailure::Open => "open",
            ConnectionFailure::Read(_) => "read",
            ConnectionFailure::Write => "write",
            ConnectionFailure::Closed { .. } => "closed_by_relay",
            ConnectionFailure::EndedWithoutClose { .. } => "ended_without_close",
        },
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        let _ = self.track_stop.send_replace(true);
        for (_, publisher) in std::mem::take(&mut self.bound_tracks) {
            publisher.end(PublishDoneCode::GoingAway, "connection closing");
        }
        self.events.environment.subscriptions.release(&self.epoch);
        self.peer.revoke();
        for (id, work) in std::mem::take(&mut self.work) {
            if let Some(trace) = work.trace {
                trace.abandoned("remote", &self.epoch, &id, "connection_closed");
            }
            work.cancel.cancel();
        }
    }
}

impl ConnectionFailure {
    fn retry_message(self) -> &'static str {
        match self {
            Self::Credentials => "Could not refresh the Remote device credential; retrying.",
            Self::CredentialRenewal => "Refreshing the Remote device credential and reconnecting.",
            Self::UpgradeTimedOut => "Timed out opening the Remote WebSocket; retrying.",
            Self::HandshakeTimedOut => {
                "The relay did not complete the Remote handshake in time; retrying."
            }
            Self::UpgradeRefused(_) => "The relay declined the WebSocket upgrade; retrying.",
            Self::Tls => "Could not establish TLS with the Remote relay; retrying.",
            Self::Open => "Could not open the Remote socket to the relay; retrying.",
            Self::Read(_) => "Could not read from the Remote socket; retrying.",
            Self::Write => "Could not send data on the Remote socket; retrying.",
            Self::Closed {
                established: false, ..
            } => "The relay closed the connection before Remote became ready; retrying.",
            Self::Closed {
                established: true, ..
            } => "The relay closed the established Remote connection; retrying.",
            Self::EndedWithoutClose { established: false } => {
                "The Remote socket ended without a close frame before becoming ready; retrying."
            }
            Self::EndedWithoutClose { established: true } => {
                "The established Remote socket ended without a close frame; retrying."
            }
        }
    }
}

enum StartupStage {
    Inventory,
    Credentials,
    Socket,
}

fn startup_failure(error: Error, stage: StartupStage) {
    let cause = match error {
        Error::Unauthorized | Error::Forbidden => "authorization_rejected",
        Error::Setup | Error::Incompatible | Error::NotEnrolled | Error::EnrollmentStore => {
            "setup_failed"
        }
        _ => "startup_failed",
    };
    let (stage, kind) = match (stage, error) {
        (StartupStage::Inventory, _) => ("inventory", Some("server")),
        (StartupStage::Credentials, Error::Transport | Error::Connection(_)) => {
            ("credentials", Some("transport"))
        }
        (StartupStage::Credentials, _) => ("credentials", None),
        (StartupStage::Socket, Error::Transport | Error::Connection(_)) => {
            ("socket", Some("transport"))
        }
        (StartupStage::Socket, _) => ("socket", None),
    };
    if let Some(kind) = kind {
        tracing::warn!(cause, stage, kind, "remote connector failed");
    } else {
        tracing::warn!(cause, stage, "remote connector failed");
    }
}

#[allow(clippy::too_many_arguments)]
async fn connect(
    settings: &Settings,
    control: &Control,
    intent: Intent,
    environment: Arc<Environment>,
    dispatcher: Arc<Dispatcher>,
    tasks: &mut DispatchTasks,
    lifetime: &ConnectionLifetime,
    wake_monitor: &mut super::wake::WakeMonitor,
) -> Result<(), Error> {
    tasks.pacing.serial = tasks.pacing.serial.wrapping_add(1);
    tasks.pacing.quota.begin();
    let serial = tasks.pacing.serial;
    let environment = Arc::new(Environment {
        services: environment.services.clone(),
        urls: environment.urls.clone(),
        subscriptions: crate::Subscriptions::default(),
        uploads: Default::default(),
    });
    let _staged = crate::session_attachment_upload::Release(environment.clone());
    let core = environment
        .services
        .core
        .as_ref()
        .ok_or(Error::Setup)
        .inspect_err(|error| startup_failure(*error, StartupStage::Inventory))?;
    core.sessions
        .list(&ycoding_core::session::list::Query::default())
        .map_err(|_| Error::Transport)
        .inspect_err(|error| startup_failure(*error, StartupStage::Inventory))?;
    if !control.current(intent.generation) {
        return Err(Error::Transport);
    }
    let (enrolled, credential) = ycoding_core::exec::timeout(Duration::from_secs(30), async {
        Ok::<_, Error>((
            settings.credentials.enrolled().await?,
            settings.credentials.access().await?,
        ))
    })
    .await
    .map_err(|_| Error::Transport)
    .and_then(|result| result)
    .map_err(|error| match error {
        Error::Transport => ConnectionFailure::Credentials.into(),
        error => error,
    })
    .inspect_err(|error| startup_failure(*error, StartupStage::Credentials))?;
    if !control.current(intent.generation) {
        return Err(Error::Transport);
    }
    let mut credential_reused = credential.is_reused();
    let peer = credential
        .authenticate(&enrolled, ids::now_millis())
        .inspect_err(|error| startup_failure(*error, StartupStage::Credentials))?;
    let mut request = enrolled
        .url()
        .into_client_request()
        .map_err(|_| Error::Setup)?;
    let mut authorization = format!("Bearer {}", credential.token)
        .parse()
        .map_err(|_| Error::Unauthorized)?;
    axum::http::HeaderValue::set_sensitive(&mut authorization, true);
    request.headers_mut().insert(AUTHORIZATION, authorization);
    let ready_by = Instant::now() + Duration::from_secs(3);
    let upgrade = ycoding_core::exec::timeout_at(
        ready_by,
        ycoding_moq::dial_websocket(request, limits::CLIENT_FRAME_BYTES),
    )
    .await
    .map_err(|_| Error::from(ConnectionFailure::UpgradeTimedOut))
    .inspect_err(|error| startup_failure(*error, StartupStage::Socket))?;
    let mut carrier = upgrade
        .map_err(|error| match error {
            ycoding_moq::Error::Status(status) => {
                tracing::debug!(
                    status,
                    reused = credential_reused,
                    "remote relay declined websocket upgrade"
                );
                match status {
                    401 if credential_reused => {
                        settings.credentials.invalidate();
                        ConnectionFailure::CredentialRenewal.into()
                    }
                    401 | 410 => {
                        settings.credentials.invalidate();
                        Error::Unauthorized
                    }
                    403 => {
                        settings.credentials.invalidate();
                        Error::Forbidden
                    }
                    status => ConnectionFailure::UpgradeRefused(status).into(),
                }
            }
            ycoding_moq::Error::Tls => ConnectionFailure::Tls.into(),
            ycoding_moq::Error::Timeout => ConnectionFailure::UpgradeTimedOut.into(),
            ycoding_moq::Error::Closed(code) => closed(
                code,
                false,
                credential_reused,
                settings.credentials.as_ref(),
            ),
            ycoding_moq::Error::Subprotocol | ycoding_moq::Error::Protocol => Error::Incompatible,
            ycoding_moq::Error::Io(_) | ycoding_moq::Error::Transport(_) => {
                ConnectionFailure::Open.into()
            }
        })
        .inspect_err(|error| startup_failure(*error, StartupStage::Socket))?;
    carrier.set_keepalive(LINK_KEEPALIVE_INTERVAL, settings.link_silence);
    if !control.current(intent.generation) {
        return Err(local_fault("intent_changed"));
    }
    let tracks = carrier.mapping() == Mapping::Tracks;
    let mut track_requests = if tracks {
        carrier.take_track_requests()
    } else {
        None
    };
    let watched_budgets = ycoding_protocol::connection::Budgets {
        ping_interval_ms: environment
            .services
            .budgets
            .ping_interval_ms
            .min(APP_PING_INTERVAL_MS),
        interactive_coalesce_ms: environment
            .services
            .budgets
            .interactive_coalesce_ms
            .max(RELAY_COALESCE_MS),
        ..environment.services.budgets.clone()
    };
    let mut machine = Connection::new(
        Config {
            local_role: v5::PeerRole::Agent,
            peer_role: v5::PeerRole::Relay,
            source_epoch: environment.services.identity.source_epoch.clone(),
            connection_epoch: String::new(),
            budgets: watched_budgets.clone(),
            authorized_sessions: BTreeSet::new(),
            authorized_workspaces: BTreeSet::new(),
            reservation: None,
            event_types: BTreeSet::from([
                "ycoding.v5.SessionLogItem".into(),
                "ycoding.v5.PublicEvent".into(),
                v5::IndexNotice::full_name(),
            ]),
            tracks,
        },
        dispatcher.descriptors(),
        0,
    )
    .map_err(|_| Error::Setup)?;
    machine.set_pong_timeout_ms(settings.link_silence.as_millis() as u64);
    let (track_stop, _) = watch::channel(false);
    let dynamic_tracks = crate::tracks::DynamicTracks::new(tasks.pacing.wake.clone());
    dynamic_tracks.bind(&mut machine);
    let mut driver = Driver {
        machine,
        peer,
        epoch: String::new(),
        started: Instant::now(),
        work: BTreeMap::new(),
        responses: VecDeque::new(),
        response_turns: ycoding_protocol::connection::RequestTurns::default(),
        transfers: VecDeque::new(),
        active_transfers: BTreeMap::new(),
        next_transfer: 1,
        established: false,
        events: events::Interests::new(environment.clone(), tasks.pacing.wake.clone()),
        notifications: notifications::Notifications::new(),
        track_stop,
        dynamic_tracks,
        presence_reported: tracks,
        hidden: false,
        index_watchers: Default::default(),
        watched_budgets,
        bound_tracks: BTreeMap::new(),
    };
    let wake = tasks.pacing.wake.clone();
    let mut subscriber = Local::new(
        "notification_feed_overflow",
        &core.events,
        notifications::TYPES,
        wake.clone(),
    );
    let mut coordination = Local::new(
        "coordination_feed_overflow",
        &core.events,
        notifications::COORDINATION_TYPES,
        wake.clone(),
    );
    let _view_progress = core
        .sessions
        .wake_on_view_progress(Arc::downgrade(&wake))
        .map_err(|_| local_fault("view_progress"))?;
    let mut quota_published: Option<watch::Receiver<()>> = None;
    driver.machine.start(0).map_err(|_| Error::Incompatible)?;
    let (completions, mut results) =
        completion_channels::<(Done, Option<Settled>)>(limits::PENDING_REQUESTS as usize);
    let mut next_quota_refresh: Option<Instant> = None;
    let mut invalidation_pending = false;
    let mut due_invalidation = None;
    let mut invalidated_at = None::<Instant>;
    let mut woken = false;
    let mut credential_expires_at = credential.expires_at;
    let mut expiry_at = Instant::now()
        + Duration::from_millis(
            credential_expires_at
                .saturating_sub(ids::now_millis())
                .max(0) as u64,
        );
    let mut renew_due = Instant::now() + renewal_delay(credential_expires_at, ids::now_millis());
    let mut renewal_failures = 0u32;
    let mut renewal: Option<crate::dispatch::Boxed<Result<super::Credential, Error>>> = None;
    enum Event {
        Expired,
        StartRenew,
        Renewed(Result<super::Credential, Error>),
        SystemWake,
        Woken,
        Track(Result<TrackRequest, async_channel::RecvError>),
        UsageChanged(bool),
        Timer,
        Notification(notifications::Finished),
        LegacyRead,
        Completed(Result<(Done, Option<Settled>), async_channel::RecvError>),
        Incoming(Incoming),
    }
    'drive: loop {
        if !control.current(intent.generation) {
            return Err(local_fault("intent_changed"));
        }
        if !driver.established && Instant::now() >= ready_by {
            return Err(ConnectionFailure::HandshakeTimedOut.into());
        }
        let queued = driver
            .machine
            .pong_overdue(driver.now())
            .then(|| carrier.try_recv())
            .flatten();
        let spacing = driver.pace();
        carrier.set_record_interval(if driver.established && !core.voice_media.active() {
            spacing
        } else {
            Duration::ZERO
        });
        let event = 'event: {
            if let Some(incoming) = queued {
                break 'event Event::Incoming(incoming);
            }
            let now = driver.now();
            for decision in driver.machine.advance(now) {
                match decision {
                    Decision::Closed(close) => {
                        driver.log_ping_timeout(&mut carrier);
                        lifetime.ended_by(
                            "runtime",
                            Some(1011),
                            driver.machine.close_cause().unwrap_or("protocol_limit"),
                        );
                        return Err(driver.timer_close(close.category));
                    }
                    Decision::TrackStalled { track_id } => driver.stall_track(&track_id)?,
                    _ => {}
                }
            }
            reap(&mut tasks.jobs).await?;
            if driver.established {
                let quota_changed = quota_published.as_mut().is_some_and(|publication| {
                    if publication.has_changed().unwrap_or(false) {
                        let _ = publication.borrow_and_update();
                        true
                    } else {
                        false
                    }
                });
                let woke = std::mem::take(&mut woken) || quota_changed;
                let mut raised = false;
                let now = Instant::now();
                let missed = subscriber.drain(&core.events, now, |item| {
                driver.notification_event(item);
                if matches!(&item.payload, Payload::Ephemeral(event) if matches!(event.data.name(), "shell.created" | "shell.exited" | "shell.deleted"))
                {
                    due_invalidation
                        .get_or_insert_with(|| Instant::now() + INVALIDATION_WINDOW);
                }
                raised |= matches!(&item.payload, Payload::Durable(event) if matches!(
                    event.type_.as_str(),
                    Some("session.created.2" | "session.deleted.2" | "session.updated.1" | "session.archived.2" | "session.unarchived.2")
                ));
            });
                if missed {
                    driver.notification_gap();
                    raised = true;
                    due_invalidation.get_or_insert_with(Instant::now);
                }
                if coordination.drain(&core.events, now, |_| raised = true) {
                    raised = true;
                }
                invalidation_pending |= raised || quota_changed;
                let inventory_ready = invalidation_pending
                    && (raised || woke)
                    && core.sessions.views_current().unwrap_or(false);
                if inventory_ready {
                    invalidation_pending = false;
                    due_invalidation.get_or_insert_with(Instant::now);
                }
                let spaced = invalidated_at.map(|at| at + driver.invalidation_window());
                if due_invalidation
                    .is_some_and(|due| spaced.map_or(due, |next| due.max(next)) <= Instant::now())
                {
                    due_invalidation = None;
                    invalidated_at = Some(Instant::now());
                    let body = v5::frame::Body::Control(v5::Control {
                        kind: Some(v5::control::Kind::InventoryInvalidated(
                            v5::InventoryInvalidated {},
                        )),
                    });
                    driver
                        .machine
                        .enqueue(
                            body.clone(),
                            driver.reserve(v5::LedgerClass::Normal, body),
                            driver.now(),
                        )
                        .map_err(protocol_error)?;
                }
            }
            if driver.established {
                driver.notifications.start_reads(core);
            }
            tasks.pacing.drain(&environment);
            if tasks.pacing.quota.is_empty() {
                next_quota_refresh = None;
            } else if next_quota_refresh.is_none() {
                next_quota_refresh = Some(Instant::now() + QUOTA_REFRESH);
            }
            if driver.established {
                if next_quota_refresh.is_some_and(|due| Instant::now() >= due) {
                    tasks.pacing.quota.refresh();
                    next_quota_refresh =
                        (!tasks.pacing.quota.is_empty()).then(|| Instant::now() + QUOTA_REFRESH);
                }
                let now = ids::now_millis().max(0) as u64;
                while let Some(quota) = tasks.pacing.quota.next(serial, now) {
                    let body = v5::frame::Body::Control(v5::Control {
                        kind: Some(v5::control::Kind::QuotaPace(quota.clone())),
                    });
                    match driver.machine.enqueue(
                        body.clone(),
                        driver.reserve(v5::LedgerClass::Normal, body),
                        driver.now(),
                    ) {
                        Ok(()) => tasks.pacing.quota.sent(&quota, serial),
                        Err(ProtocolError::Limit) => break,
                        Err(error) => return Err(protocol_error(error)),
                    }
                }
                if tasks.pacing.quota.is_empty() {
                    next_quota_refresh = None;
                }
            }
            if !control.current(intent.generation) {
                return Err(local_fault("intent_changed"));
            }
            driver.feed_events()?;
            driver.feed_responses(&dispatcher)?;
            driver.feed_transfers()?;
            let has_more = pump_outgoing(&mut driver, &mut carrier, control, intent.generation)?;
            for decision in driver.machine.take_decisions() {
                match decision {
                    Decision::TrackStalled { track_id } => driver.stall_track(&track_id)?,
                    Decision::Closed(close) => {
                        tracing::info!(connection = %driver.epoch, initiator = "local", category = ?close.category, code = close.code, "remote connection closed while scheduling");
                        return Err(driver.protocol_close(close.category));
                    }
                    _ => {}
                }
            }
            let mut deadline = if driver.established {
                match (driver.notifications.next_deadline(), next_quota_refresh) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (Some(a), None) | (None, Some(a)) => Some(a),
                    (None, None) => None,
                }
            } else {
                Some(ready_by)
            };
            if let Some(due) = due_invalidation {
                let due =
                    invalidated_at.map_or(due, |at| due.max(at + driver.invalidation_window()));
                deadline = Some(deadline.map_or(due, |value| value.min(due)));
            }
            for due in [
                subscriber.deadline(),
                coordination.deadline(),
                tasks.pacing.deadline(),
                driver.events.lag_deadline(),
            ]
            .into_iter()
            .flatten()
            {
                deadline = Some(deadline.map_or(due, |value| value.min(due)));
            }
            if let Some(due) = driver.machine.next_deadline() {
                let due = driver.started + Duration::from_millis(due);
                deadline = Some(deadline.map_or(due, |value| value.min(due)));
            }
            let wait_event = async {
                let mut expiry = std::pin::pin!(ycoding_core::exec::sleep_until(expiry_at).fuse());
                let mut renew_at = std::pin::pin!(if driver.established && renewal.is_none() {
                    ycoding_core::exec::sleep_until(renew_due).fuse()
                } else {
                    futures_util::future::Fuse::terminated()
                });
                let mut renewed = std::pin::pin!(
                    async {
                        match renewal.as_mut() {
                            Some(fut) => fut.await,
                            None => std::future::pending().await,
                        }
                    }
                    .fuse()
                );
                let mut sys_wake = std::pin::pin!(wake_monitor.wait().fuse());
                let mut wake_wait = std::pin::pin!(wake.wait().fuse());
                let mut track_wait = std::pin::pin!(
                    async {
                        match &track_requests {
                            Some(receiver) => receiver.recv().await,
                            None => std::future::pending().await,
                        }
                    }
                    .fuse()
                );
                let established = driver.established;
                let mut quota_wait = std::pin::pin!(
                    async {
                        if established && let Some(publication) = &mut quota_published {
                            if publication.changed().await.is_ok() {
                                let _ = publication.borrow_and_update();
                                true
                            } else {
                                false
                            }
                        } else {
                            std::future::pending().await
                        }
                    }
                    .fuse()
                );
                let mut timer = std::pin::pin!(
                    async {
                        match deadline {
                            Some(due) => ycoding_core::exec::sleep_until(due).await,
                            None => std::future::pending().await,
                        }
                    }
                    .fuse()
                );
                let mut completed_wait = std::pin::pin!(results.recv().fuse());
                let mut resumed = std::pin::pin!(carrier.send_resumed().fuse());
                let mut incoming_wait = std::pin::pin!(carrier.recv().fuse());
                let mut notification = std::pin::pin!(driver.notifications.finished().fuse());
                let mut legacy_read = std::pin::pin!(driver.events.read_ready().fuse());
                futures_util::select! {
                    _ = expiry => Event::Expired,
                    _ = renew_at => Event::StartRenew,
                    renewed = renewed => Event::Renewed(renewed),
                    _ = sys_wake => Event::SystemWake,
                    _ = wake_wait => Event::Woken,
                    _ = resumed => Event::Woken,
                    request = track_wait => Event::Track(request),
                    changed = quota_wait => Event::UsageChanged(changed),
                    _ = timer => Event::Timer,
                    result = completed_wait => Event::Completed(result),
                    result = notification => Event::Notification(result),
                    _ = legacy_read => Event::LegacyRead,
                    incoming = incoming_wait => Event::Incoming(incoming),
                }
            };
            if has_more {
                match futures_util::future::select(
                    std::pin::pin!(wait_event),
                    std::pin::pin!(ycoding_core::exec::yield_now()),
                )
                .await
                {
                    futures_util::future::Either::Left((event, _)) => event,
                    futures_util::future::Either::Right(_) => continue 'drive,
                }
            } else {
                wait_event.await
            }
        };
        let jumped = wake_monitor.check_sleep_jump().is_some();
        if jumped || matches!(event, Event::SystemWake) {
            driver.machine.probe().map_err(protocol_error)?;
            let now_ms = ids::now_millis();
            if now_ms >= credential_expires_at {
                settings.credentials.invalidate();
                return Err(ConnectionFailure::CredentialRenewal.into());
            }
            let remaining = Duration::from_millis((credential_expires_at - now_ms) as u64);
            expiry_at = Instant::now() + remaining;
            if renewal_failures == 0 && settings.credentials.cooldown().is_none() {
                renew_due =
                    renew_due.min(Instant::now() + renewal_delay(credential_expires_at, now_ms));
            }
        }
        match event {
            Event::Expired => {
                let now_ms = ids::now_millis();
                if now_ms < credential_expires_at {
                    let remaining = Duration::from_millis((credential_expires_at - now_ms) as u64);
                    expiry_at = Instant::now() + remaining;
                    continue;
                }
                settings.credentials.invalidate();
                return Err(ConnectionFailure::CredentialRenewal.into());
            }
            Event::SystemWake => wake_monitor.drain_pending(),
            Event::StartRenew => {
                let credentials = settings.credentials.clone();
                let current_expires_at = credential_expires_at;
                renewal = Some(Box::pin(async move {
                    ycoding_core::exec::timeout(
                        Duration::from_secs(30),
                        credentials.renew_after(current_expires_at),
                    )
                    .await
                    .map_err(|_| local_fault("credential_renewal_timeout"))
                    .and_then(|result| result)
                }));
            }
            Event::Renewed(renewed) => {
                renewal = None;
                match renewed {
                    Ok(next) => {
                        let now = ids::now_millis();
                        driver.peer.renew(&enrolled, &next, now)?;
                        if next.expires_at > credential_expires_at {
                            renewal_failures = 0;
                            credential_reused = next.is_reused();
                            credential_expires_at = next.expires_at;
                            let remaining = Duration::from_millis(
                                credential_expires_at.saturating_sub(now).max(0) as u64,
                            );
                            expiry_at = Instant::now() + remaining;
                            renew_due = Instant::now() + renewal_delay(credential_expires_at, now);
                            tracing::debug!(
                                operation = "remote_in_place_renewal",
                                "renewed remote device credential in place"
                            );
                        } else {
                            renewal_failures = renewal_failures.saturating_add(1).min(10);
                            let delay = settings.renewal_backoff(renewal_failures);
                            renew_due = Instant::now() + delay;
                            tracing::warn!(
                                operation = "remote_in_place_renewal_unchanged",
                                failures = renewal_failures,
                                delay_ms = delay.as_millis() as u64,
                                "remote device credential renewal did not advance expiry; backing off"
                            );
                        }
                    }
                    Err(
                        error @ (Error::Unauthorized
                        | Error::Forbidden
                        | Error::NotEnrolled
                        | Error::EnrollmentStore),
                    ) => {
                        settings.credentials.invalidate();
                        return Err(error);
                    }
                    Err(_) => {
                        renewal_failures = renewal_failures.saturating_add(1).min(10);
                        let cooldown = settings.credentials.cooldown();
                        let mut delay = settings.renewal_backoff(renewal_failures);
                        if let Some(cooldown) = cooldown {
                            delay = delay.max(cooldown.remaining);
                        }
                        renew_due = Instant::now() + delay;
                        tracing::warn!(
                            operation = "remote_in_place_renewal_retry",
                            failures = renewal_failures,
                            delay_ms = delay.as_millis() as u64,
                            rate_limited = cooldown.is_some_and(|c| c.rate_limited),
                            "remote device credential renewal failed; backing off before expiry"
                        );
                    }
                }
            }
            Event::Woken => {
                woken = true;
            }
            Event::Track(request) => match request {
                Ok(request) if driver.established && request.track().starts_with("voice/") => {
                    crate::voice_media::dispatch(
                        &carrier,
                        request,
                        Some(core),
                        Some(driver.peer.clone()),
                        driver.track_stop.subscribe(),
                    );
                }
                Ok(request) => driver.handle_track_request(request, core),
                Err(_) => track_requests = None,
            },
            Event::UsageChanged(changed) => {
                if changed {
                    invalidation_pending = true;
                    woken = true;
                } else {
                    quota_published = None;
                }
            }
            Event::Timer | Event::LegacyRead => {}
            Event::Notification(finished) => driver.notification_finished(finished),
            Event::Completed(result) => {
                let Ok((done, settled)) = result else {
                    return Err(local_fault("completion_channel_closed"));
                };
                let id = match done {
                    Done::Request(id) => id,
                    Done::Interest { session, token } => {
                        driver.interest_settled(session, token, settled)?;
                        continue;
                    }
                };
                if let Some(work) = driver.work.remove(&id) {
                    if work.cancel.is_cancelled() {
                        continue;
                    }
                    if let Some(trace) = work.trace {
                        trace.settled("remote", &driver.epoch, &id, settled.as_ref());
                    }
                    driver.complete(
                        settled.ok_or(Error::Incompatible)?,
                        work.scope,
                        &dispatcher,
                    )?;
                }
            }
            Event::Incoming(incoming) => {
                let mut next = Some(incoming);
                let mut processed = 0usize;
                while let Some(incoming) = next {
                    let bytes = match incoming {
                        Incoming::Frame(bytes) => bytes,
                        Incoming::Closed { code: None, .. } => {
                            lifetime.ended_by("relay", None, "closed_without_code");
                            tracing::warn!(
                                cause = "relay_closed_without_code",
                                established = driver.established,
                                "remote session ended without a close code"
                            );
                            return Err(ConnectionFailure::EndedWithoutClose {
                                established: driver.established,
                            }
                            .into());
                        }
                        Incoming::Closed { code, ref reason } => {
                            lifetime.ended_by("relay", code, reason);
                            tracing::debug!(
                                ?code,
                                established = driver.established,
                                reused = credential_reused,
                                "remote session closed by peer"
                            );
                            return Err(closed(
                                code,
                                driver.established,
                                credential_reused,
                                settings.credentials.as_ref(),
                            ));
                        }
                        Incoming::Oversized(length) => {
                            operations::record_keyed(
                                Metric::MoqTransport,
                                1,
                                Outcome::Busy,
                                crate::wire_trace::connection_key(&driver.epoch),
                            );
                            tracing::warn!(
                                cause = "frame_over_cap",
                                length,
                                "remote frame exceeds the frame cap"
                            );
                            return Err(Error::Incompatible);
                        }
                        Incoming::Failed => {
                            lifetime.ended_by("transport", None, "carrier_failed");
                            tracing::warn!(
                                cause = "carrier_failed",
                                established = driver.established,
                                "remote MoQ carrier failed without a close"
                            );
                            return Err(ConnectionFailure::EndedWithoutClose {
                                established: driver.established,
                            }
                            .into());
                        }
                    };
                    let token = driver
                        .machine
                        .admit_incoming(bytes.len() as u64)
                        .ok_or_else(|| {
                            tracing::debug!("remote frame admission failed");
                            Error::Incompatible
                        })?;
                    let frame = decode_compatible::<v5::Frame>(&bytes).map_err(|_| {
                        tracing::debug!("remote frame failed decoding");
                        Error::Incompatible
                    })?;
                    let peer_digest = if let Some(v5::frame::Body::Ready(ready)) = &frame.body {
                        driver.epoch = ready.connection_epoch.clone();
                        Some(
                            ready
                                .contract_digest
                                .iter()
                                .map(|byte| format!("{byte:02x}"))
                                .collect::<String>(),
                        )
                    } else {
                        None
                    };
                    let peer_contract = peer_digest
                        .as_deref()
                        .map(|digest| &digest[..digest.len().min(12)]);
                    let ordinal = frame.delivery_ordinal;
                    let credit = crate::tracks::dynamic_credit(&frame);
                    let decisions = driver
                        .machine
                        .accept_incoming(&token, frame, driver.now())
                        .map_err(protocol_error)?;
                    if !driver.machine.is_closed()
                        && let Some(credit) = credit
                        && !driver
                            .machine
                            .has_event_sender(credit.track_id.as_deref().unwrap_or_default())
                    {
                        driver.dynamic_tracks.credit(&credit);
                    }
                    for decision in decisions {
                        match decision {
                            Decision::Established => {
                                if let Some(peer_digest) = peer_digest
                                    .as_deref()
                                    .filter(|digest| *digest != CONTRACT_DIGEST)
                                {
                                    tracing::warn!(
                                        local_digest = CONTRACT_DIGEST,
                                        peer_digest,
                                        "Contract digest differs; values an older relay cannot read are withheld"
                                    );
                                    driver.events.older_peer = true;
                                    driver.dynamic_tracks.older_peer = true;
                                    driver.notifications.older_peer = true;
                                }
                                lifetime.established(
                                    &driver.epoch,
                                    &environment.services.identity.version,
                                    peer_contract,
                                );
                                driver.established = true;
                                control.publish(intent.generation, State::On, None);
                                let body = v5::frame::Body::Control(v5::Control {
                                    kind: Some(v5::control::Kind::InventoryInvalidated(
                                        v5::InventoryInvalidated {},
                                    )),
                                });
                                driver
                                    .machine
                                    .enqueue(
                                        body.clone(),
                                        driver.reserve(v5::LedgerClass::Normal, body),
                                        driver.now(),
                                    )
                                    .map_err(protocol_error)?;
                                invalidation_pending =
                                    !core.sessions.views_current().unwrap_or(false);
                            }
                            Decision::Request(request) => {
                                driver.consume(ordinal)?;
                                let descriptor = dispatcher
                                    .descriptor(request.operation_id)
                                    .ok_or(Error::Incompatible)?;
                                // The relay frees a request slot as soon as it cancels, while a cancelled
                                // mutation may still be running here, so capacity can run out without any
                                // peer fault. Refuse only this request; it never started.
                                let mutation =
                                    descriptor.mutation == v5::MutationClass::Mutation as i32;
                                let (permit, completed) = if mutation {
                                    (
                                        tasks
                                            .write_slots
                                            .acquire(&descriptor.diagnostic_name)
                                            .map(SlotPermit::Write),
                                        completions
                                            .for_operation(true, &descriptor.diagnostic_name),
                                    )
                                } else {
                                    (
                                        tasks
                                            .read_slots
                                            .try_acquire_owned(1)
                                            .ok()
                                            .map(SlotPermit::Read),
                                        completions.read(),
                                    )
                                };
                                let Some(permit) = permit else {
                                    tracing::warn!(
                                        operation = %descriptor.diagnostic_name,
                                        "remote request refused because handler capacity is full"
                                    );
                                    driver.queue_result(v5::Result {
                                        request_id: request.request_id,
                                        operation_id: request.operation_id,
                                        settlement: descriptor.settlement,
                                        outcome: Some(v5::result::Outcome::Error(
                                            crate::Failure::Unavailable(
                                                "remote request capacity is full".into(),
                                            )
                                            .payload(descriptor),
                                        )),
                                    });
                                    continue;
                                };
                                if quota_published.is_none()
                                    && (descriptor.diagnostic_name == "usage.dashboard"
                                        || descriptor.diagnostic_name.starts_with("providerUsage."))
                                {
                                    quota_published =
                                        core.quota_published.as_ref().map(watch::Sender::subscribe);
                                }
                                let trace = Trace::start(descriptor);
                                driver.stash_log(&request, &descriptor.diagnostic_name)?;
                                let cancel = CancellationToken::new();
                                let cancellation = cancel.clone();
                                let id = request.request_id.clone();
                                let request_id = id.clone();
                                let scope = request.scope.clone();
                                let peer = driver.peer.clone();
                                let connection_id = driver.epoch.clone();
                                let environment = environment.clone();
                                let dispatcher = dispatcher.clone();
                                let completed = completed.clone();
                                let refusals = completed.clone();
                                let control = control.clone();
                                let lane = if mutation
                                    && descriptor.diagnostic_name != "native.mcp.call"
                                    && let Some(key) =
                                        mutation_lane_key(&request.scope, request.operation_id)
                                {
                                    let key = if crate::dispatch::session_decision(
                                        &descriptor.diagnostic_name,
                                    ) {
                                        format!("decision:{key}")
                                    } else {
                                        key
                                    };
                                    tasks.lanes.retain(|_, lane| lane.strong_count() > 0);
                                    let lock = tasks
                                        .lanes
                                        .get(&key)
                                        .and_then(Weak::upgrade)
                                        .unwrap_or_else(|| Arc::new(Mutex::new(())));
                                    tasks.lanes.insert(key, Arc::downgrade(&lock));
                                    Some(reserve_lane(lock.lock_owned()))
                                } else {
                                    None
                                };
                                let job = async move {
                                    if cancellation.is_cancelled()
                                        || !control.current(intent.generation)
                                    {
                                        drop(permit);
                                        return;
                                    }
                                    let invoke = dispatcher.invoke_remote(
                                        environment,
                                        connection_id,
                                        &peer,
                                        request,
                                    );
                                    let settled = if mutation {
                                        invoke.await
                                    } else {
                                        let cancelled = std::pin::pin!(cancellation.cancelled());
                                        let invoke = std::pin::pin!(invoke);
                                        match futures_util::future::select(cancelled, invoke).await
                                        {
                                            futures_util::future::Either::Left(_) => {
                                                drop(permit);
                                                return;
                                            }
                                            futures_util::future::Either::Right((settled, _)) => {
                                                settled
                                            }
                                        }
                                    };
                                    drop(permit);
                                    let _ = completed.send((Done::Request(id), settled)).await;
                                };
                                let id_for_failure = request_id.clone();
                                let queued = cancel.clone();
                                let descriptor = descriptor.clone();
                                let bound = settings.read_bound;
                                let deadline =
                                    availability_read_deadline(&descriptor.diagnostic_name);
                                let session_key =
                                    ycoding_protocol::connection::mutation_lane(&scope)
                                        .map(str::to_owned);
                                let job = ycoding_core::exec::spawn_local(async move {
                                    let _lane = if let Some(lane) = lane {
                                        let cancelled = std::pin::pin!(queued.cancelled());
                                        let locked = std::pin::pin!(lane);
                                        match futures_util::future::select(cancelled, locked).await
                                        {
                                            futures_util::future::Either::Left(_) => return,
                                            futures_util::future::Either::Right((guard, _)) => {
                                                Some(guard)
                                            }
                                        }
                                    } else {
                                        None
                                    };
                                    if !queued.is_cancelled() {
                                        run_request(
                                            session_key.as_deref(),
                                            job,
                                            bound,
                                            deadline,
                                            descriptor,
                                            id_for_failure,
                                            refusals,
                                        )
                                        .await;
                                    }
                                });
                                driver.work.insert(
                                    request_id,
                                    Work {
                                        cancel,
                                        scope,
                                        trace,
                                    },
                                );
                                tasks.jobs.push(job);
                            }
                            Decision::Control(received) => {
                                match received.kind {
                                    Some(v5::control::Kind::Priority(priority)) => {
                                        driver.relay_priority(priority.mode)
                                    }
                                    Some(v5::control::Kind::SubscriptionSnapshot(snapshot)) => {
                                        let operation_id = dispatcher
                                            .operation_id("event.subscribe")
                                            .ok_or(Error::Setup)?;
                                        for start in driver.snapshot(snapshot, operation_id)? {
                                            let Ok(permit) = tasks.read_slots.try_acquire_owned(1)
                                            else {
                                                driver.interest_settled(
                                                    start.session,
                                                    start.token,
                                                    None,
                                                )?;
                                                continue;
                                            };
                                            let peer = driver.peer.clone();
                                            let connection_id = driver.epoch.clone();
                                            let environment = environment.clone();
                                            let dispatcher = dispatcher.clone();
                                            let completed = completions.read().clone();
                                            let control = control.clone();
                                            let bound = settings.read_bound;
                                            tasks.jobs.push(ycoding_core::exec::spawn_local(
                                                async move {
                                                    let _permit = permit;
                                                    let settled = run_read(
                                                        ycoding_core::exec::CorePool::global(),
                                                        None,
                                                        bound,
                                                        None,
                                                        async move {
                                                            if !control.current(intent.generation) {
                                                                return None;
                                                            }
                                                            dispatcher
                                                                .invoke_remote(
                                                                    environment,
                                                                    connection_id,
                                                                    &peer,
                                                                    start.request,
                                                                )
                                                                .await
                                                        },
                                                    )
                                                    .await
                                                    .ok()
                                                    .flatten();
                                                    let _ = completed
                                                        .send((
                                                            Done::Interest {
                                                                session: start.session,
                                                                token: start.token,
                                                            },
                                                            settled,
                                                        ))
                                                        .await;
                                                },
                                            ));
                                        }
                                    }
                                    Some(v5::control::Kind::QuotaPaceResult(result)) => {
                                        tasks.pacing.quota.settle(&result)
                                    }
                                    _ => {
                                        tracing::debug!("remote control has no connector handler");
                                        return Err(Error::Incompatible);
                                    }
                                }
                                driver.consume(ordinal)?;
                            }
                            Decision::CancelWork {
                                target,
                                mutation: _,
                            } => {
                                let started = Instant::now();
                                driver.cancel(&target);
                                operations::record_workload(
                                    Metric::CancelLatencyMicros,
                                    started.elapsed().as_micros() as u64,
                                    Outcome::Ok,
                                    2,
                                    0,
                                );
                            }
                            Decision::TrackStalled { track_id } => driver.stall_track(&track_id)?,
                            Decision::EventBatchReleased { .. } => {}
                            Decision::Closed(close) => {
                                let reason = close.reason();
                                tracing::info!(
                                    connection = %driver.epoch,
                                    initiator = "local",
                                    category = ?close.category,
                                    code = close.code,
                                    "remote connection closed while receiving"
                                );
                                carrier.close(close.code, reason.as_ref()).await;
                                return Err(driver.protocol_close(close.category));
                            }
                            Decision::Send(_) => {}
                            _ => {
                                tracing::debug!("remote decision has no connector handler");
                                return Err(Error::Incompatible);
                            }
                        }
                    }
                    processed += 1;
                    next = (processed < 16).then(|| carrier.try_recv()).flatten();
                }
            }
        }
    }
}

fn mutation_lane_key(scope: &v5::Scope, operation: u32) -> Option<String> {
    match &scope.target {
        Some(v5::scope::Target::Session(id)) => Some(format!("session:{id}")),
        Some(v5::scope::Target::Form(id)) => Some(format!("form:{id}")),
        Some(v5::scope::Target::GlobalForm(_)) => Some("global-form".into()),
        Some(v5::scope::Target::Workspace(id)) => Some(format!("workspace:{id}")),
        Some(v5::scope::Target::Machine(_)) => Some(format!("machine:{operation}")),
        Some(v5::scope::Target::Global(_)) => Some(format!("global:{operation}")),
        _ => None,
    }
}

fn pump_outgoing(
    driver: &mut Driver,
    carrier: &mut ycoding_moq::Carrier,
    control: &Control,
    generation: u64,
) -> Result<bool, Error> {
    const MAX_BATCH: usize = 32;
    let mut control_cap = carrier.send_capacity();
    if control_cap == 0 {
        let decisions = driver.machine.advance(driver.now());
        driver.log_ping_timeout(carrier);
        for decision in decisions {
            match decision {
                Decision::TrackStalled { track_id } => driver.stall_track(&track_id)?,
                Decision::Closed(close) => return Err(driver.protocol_close(close.category)),
                _ => {}
            }
        }
    }
    let mut pumped = 0usize;
    while pumped < MAX_BATCH {
        let Some(prepared) = driver.machine.prepare_handoff(driver.now()) else {
            return Ok(false);
        };
        let is_bound = prepared
            .track_id()
            .is_some_and(|tid| driver.bound_tracks.contains_key(tid));
        if !is_bound && control_cap == 0 {
            driver
                .machine
                .abort_prepared(prepared)
                .map_err(protocol_error)?;
            return Ok(false);
        }
        let track_id = prepared.track_id().map(str::to_owned);
        let end_track = matches!(
            prepared.frame().body,
            Some(v5::frame::Body::BulkEnd(_) | v5::frame::Body::StreamEnd(_))
        );
        let ended_transfer = match &prepared.frame().body {
            Some(v5::frame::Body::BulkEnd(end)) => Some(end.transfer_id.clone()),
            _ => None,
        };
        let bytes = prepared.frame().encode_to_vec();
        let association = match &prepared.frame().body {
            Some(v5::frame::Body::Result(result)) => Some(result.request_id.clone()),
            _ => None,
        };
        let length = bytes.len() as u64;
        if !control.current(generation) {
            return Err(local_fault("pump_outgoing_failed"));
        }
        let decisions = driver
            .machine
            .handoff(prepared, length, driver.now())
            .map_err(protocol_error)?;
        let mut handed = false;
        for decision in decisions {
            match decision {
                Decision::Send(_) => handed = true,
                Decision::TrackStalled { track_id } => driver.stall_track(&track_id)?,
                Decision::Closed(close) => {
                    tracing::info!(connection = %driver.epoch, initiator = "local", category = ?close.category, code = close.code, length, "remote connection closed at handoff");
                    return Err(driver.protocol_close(close.category));
                }
                _ => {}
            }
        }
        if !handed {
            return Ok(false);
        }
        if let Some(transfer_id) = ended_transfer {
            driver.active_transfers.remove(&transfer_id);
        }
        if let Some(tid) = track_id.as_deref()
            && driver.bound_tracks.contains_key(tid)
        {
            let delivered = driver
                .bound_tracks
                .get(tid)
                .is_some_and(|publisher| publisher.send(bytes));
            if !delivered {
                driver.stall_track(tid)?;
            } else if end_track && let Some(publisher) = driver.bound_tracks.remove(tid) {
                publisher.end(PublishDoneCode::TrackEnded, "complete");
            }
        } else {
            if !carrier.send(bytes) {
                return Err(ConnectionFailure::Write.into());
            }
            control_cap = control_cap.saturating_sub(1);
        }
        if let Some(id) = association {
            driver.settle_subscription(&id)?;
        }
        pumped += 1;
    }
    Ok(true)
}

fn reserve_lane<F: Future>(wait: F) -> impl Future<Output = F::Output> {
    let mut wait = Box::pin(wait);
    let guard = wait.as_mut().now_or_never();
    async move {
        match guard {
            Some(guard) => guard,
            None => wait.await,
        }
    }
}

async fn run_request<F>(
    session: Option<&str>,
    future: F,
    bound: Duration,
    deadline: Option<Instant>,
    descriptor: v5::OperationDescriptor,
    request_id: String,
    completed: async_channel::Sender<(Done, Option<Settled>)>,
) where
    F: Future<Output = ()> + Send + 'static,
{
    let result = if descriptor.mutation == v5::MutationClass::Mutation as i32 {
        run_mutation(session, &descriptor.diagnostic_name, future)
            .await
            .map_err(ReadFailure::Worker)
    } else {
        run_read(
            ycoding_core::exec::CorePool::global(),
            None,
            bound,
            deadline,
            future,
        )
        .await
    };
    let Err(error) = result else {
        return;
    };
    tracing::warn!(
        operation = %descriptor.diagnostic_name,
        ?error,
        "remote request did not complete"
    );
    let message = match error {
        ReadFailure::Worker(TaskError::Overloaded) => crate::wire_trace::REMOTE_OVERLOAD,
        ReadFailure::Worker(TaskError::Cancelled | TaskError::Panicked) => {
            "remote request worker is unavailable"
        }
        ReadFailure::Deadline => crate::wire_trace::READ_TIMEOUT,
    };
    let failure = if descriptor
        .error_types
        .contains(&v5::ConnectorError::full_name())
    {
        crate::Failure::Connector {
            code: v5::ConnectorErrorCode::InternalError as i32,
            message,
        }
    } else {
        crate::Failure::Unavailable(message.into())
    };
    let settled = Settled::Result(v5::Result {
        request_id: request_id.clone(),
        operation_id: descriptor.operation_id,
        settlement: descriptor.settlement,
        outcome: Some(v5::result::Outcome::Error(failure.payload(&descriptor))),
    });
    let _ = completed
        .send((Done::Request(request_id), Some(settled)))
        .await;
}

fn renewal_delay(expires_at: i64, now: i64) -> Duration {
    let remaining = expires_at.saturating_sub(now).max(0) as u64;
    let lead = (remaining / 4).min(60_000);
    Duration::from_millis(remaining.saturating_sub(lead))
}

fn closed(
    code: Option<u16>,
    established: bool,
    reused: bool,
    credentials: &dyn Credentials,
) -> Error {
    match code {
        Some(4401) if established || reused => {
            credentials.invalidate();
            ConnectionFailure::CredentialRenewal.into()
        }
        Some(4401) => {
            credentials.invalidate();
            Error::Unauthorized
        }
        Some(4403) => {
            credentials.invalidate();
            Error::Forbidden
        }
        Some(4409) => Error::Conflict,
        code => ConnectionFailure::Closed { code, established }.into(),
    }
}

fn protocol_error(error: ProtocolError) -> Error {
    tracing::debug!(?error, "remote protocol operation failed");
    match error {
        ProtocolError::Limit
        | ProtocolError::Closed
        | ProtocolError::Clock
        | ProtocolError::Timeout
        | ProtocolError::Unknown => Error::Transport,
        _ => Error::Incompatible,
    }
}

impl Driver {
    fn protocol_close(&self, category: ProtocolError) -> Error {
        if self.established {
            protocol_error(category)
        } else {
            Error::Incompatible
        }
    }

    /// A close raised by the machine's own clock. Before Ready it is the handshake deadline: the relay was slow
    /// or unreachable, which says nothing about its protocol version, so the connector retries.
    fn timer_close(&self, category: ProtocolError) -> Error {
        if self.established {
            protocol_error(category)
        } else {
            ConnectionFailure::HandshakeTimedOut.into()
        }
    }

    fn now(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    fn log_ping_timeout(&self, carrier: &mut ycoding_moq::Carrier) {
        if self.machine.close_cause() == Some("ping_timeout") {
            tracing::warn!(
                silent_ms = ?self.machine.silent_ms(self.now()),
                waiting_frames = crate::wire_trace::waiting_frames(carrier),
                queued_bytes = self.machine.ping_timeout_backlog().map(|at| at.queued_bytes), unacknowledged_bytes = self.machine.ping_timeout_backlog().map(|at| at.unacknowledged_bytes),
                "remote ping timeout"
            );
        }
    }

    fn reserve(&self, ledger: v5::LedgerClass, body: v5::frame::Body) -> u64 {
        v5::Frame {
            revision: 5,
            connection_epoch: Some(self.epoch.clone()),
            ledger: Some(ledger as i32),
            delivery_ordinal: Some(u64::MAX),
            tiny_consumed_through: Some(u64::MAX),
            body: Some(body),
        }
        .encoded_len() as u64
    }

    fn consume(&mut self, ordinal: Option<u64>) -> Result<(), Error> {
        self.machine
            .consume(
                v5::LedgerClass::Normal,
                ordinal.ok_or(Error::Incompatible)?,
                self.now(),
            )
            .map(|_| ())
            .map_err(protocol_error)
    }

    fn queue_result(&mut self, result: v5::Result) {
        self.responses.push_back(Response { result, bulk: None });
    }

    fn feed_responses(&mut self, dispatcher: &Dispatcher) -> Result<(), Error> {
        let mut skipped = 0usize;
        while skipped < self.responses.len() {
            let mut best = None;
            for index in 0..(self.responses.len() - skipped) {
                let priority = dispatcher
                    .descriptor(self.responses[index].result.operation_id)
                    .map(|descriptor| {
                        ycoding_protocol::connection::request_priority(&descriptor.diagnostic_name)
                    })
                    .unwrap_or(ycoding_protocol::connection::RequestPriority::Ordinary);
                let rank = self.response_turns.rank(priority);
                if best.is_none_or(|(best_rank, _)| rank > best_rank) {
                    best = Some((rank, index));
                }
            }
            let Some((_, index)) = best else {
                break;
            };
            let mut response = self.responses.remove(index).unwrap();
            let priority = dispatcher
                .descriptor(response.result.operation_id)
                .map(|descriptor| {
                    ycoding_protocol::connection::request_priority(&descriptor.diagnostic_name)
                })
                .unwrap_or(ycoding_protocol::connection::RequestPriority::Ordinary);
            let mut replaced = false;
            loop {
                let reserved = self.reserve(
                    v5::LedgerClass::Normal,
                    v5::frame::Body::Result(response.result.clone()),
                );
                let headroom = normal_response_headroom(priority);
                if self
                    .machine
                    .can_fit_normal_result(&response.result, reserved)
                    && !self.machine.has_normal_headroom(reserved, headroom)
                {
                    self.responses.push_back(response);
                    skipped += 1;
                    break;
                }
                match self
                    .machine
                    .respond(response.result.clone(), reserved, self.now())
                {
                    Ok(()) => {
                        self.response_turns.record(priority);
                        if let Some(bulk) = response.bulk {
                            self.push_transfer(bulk)?;
                        }
                        break;
                    }
                    Err(ProtocolError::Unknown) => {
                        self.forget_deferred(&response.result.request_id);
                        break;
                    }
                    Err(ProtocolError::Limit)
                        if self
                            .machine
                            .can_fit_normal_result(&response.result, reserved) =>
                    {
                        self.responses.push_back(response);
                        skipped += 1;
                        break;
                    }
                    Err(ProtocolError::Limit) if !replaced => {
                        let result = &mut response.result;
                        let descriptor = dispatcher
                            .descriptor(result.operation_id)
                            .ok_or_else(|| local_fault("feed_responses_failed"))?;
                        self.forget_deferred(&result.request_id);
                        result.outcome = Some(v5::result::Outcome::Error(
                            crate::Failure::Unavailable(
                                "Response exceeds connection wire limit".into(),
                            )
                            .payload(descriptor),
                        ));
                        response.bulk = None;
                        replaced = true;
                    }
                    Err(error) => return Err(protocol_error(error)),
                }
            }
        }
        Ok(())
    }

    fn complete(
        &mut self,
        settled: Settled,
        scope: v5::Scope,
        dispatcher: &Dispatcher,
    ) -> Result<(), Error> {
        let (bulk, metadata) = match settled {
            Settled::Result(result) => {
                if let Some(result) = self.subscription_result(result, scope)? {
                    self.queue_result(result);
                }
                return Ok(());
            }
            Settled::Bulk(bulk) => (bulk, None),
            Settled::Asset { metadata, bulk } => (bulk, Some(metadata)),
        };
        let queued: usize = self
            .active_transfers
            .values()
            .map(|(_, bytes)| *bytes)
            .chain(
                self.responses
                    .iter()
                    .filter_map(|response| response.bulk.as_ref())
                    .map(|bulk| bulk.body.len()),
            )
            .sum();
        if queued + bulk.body.len() > limits::BULK_MESSAGE_BYTES as usize {
            let descriptor = dispatcher
                .descriptor(bulk.operation_id)
                .ok_or_else(|| local_fault("complete_failed"))?;
            tracing::warn!(
                operation = %descriptor.diagnostic_name,
                "result refused because queued bulk transfers exceed the message bound"
            );
            self.queue_result(v5::Result {
                request_id: bulk.request_id,
                operation_id: bulk.operation_id,
                settlement: descriptor.settlement,
                outcome: Some(v5::result::Outcome::Error(
                    crate::Failure::Unavailable("bulk transfer backlog is full".into())
                        .payload(descriptor),
                )),
            });
            return Ok(());
        }
        if let Some(result) = metadata {
            self.responses.push_back(Response {
                result,
                bulk: Some(bulk),
            });
            return Ok(());
        }
        self.push_transfer(bulk)
    }

    fn push_transfer(&mut self, bulk: Bulk) -> Result<(), Error> {
        let id = format!("connector-{}", self.next_transfer);
        self.next_transfer = self
            .next_transfer
            .checked_add(1)
            .ok_or_else(|| local_fault("transfer_id_exhausted"))?;
        self.active_transfers
            .insert(id.clone(), (bulk.request_id.clone(), bulk.body.len()));
        self.transfers.push_back(Transfer {
            bulk,
            id,
            started: false,
            offset: 0,
            index: 0,
        });
        Ok(())
    }

    fn cancel(&mut self, target: &v5::cancel::Target) {
        if let v5::cancel::Target::RequestId(id) = target {
            self.responses
                .retain(|response| response.result.request_id != *id);
            self.forget_deferred(id);
        }
        let removed = self
            .active_transfers
            .iter()
            .filter_map(|(transfer_id, (request_id, _))| {
                let matches = match target {
                    v5::cancel::Target::RequestId(id) => request_id == id,
                    v5::cancel::Target::TransferId(id) => transfer_id == id,
                };
                matches.then(|| transfer_id.clone())
            })
            .collect::<Vec<_>>();
        self.transfers
            .retain(|transfer| !removed.contains(&transfer.id));
        for transfer_id in removed {
            self.active_transfers.remove(&transfer_id);
            if let Some(publisher) = self.bound_tracks.remove(&format!("bulk/{transfer_id}")) {
                publisher.end(PublishDoneCode::TrackEnded, "cancelled");
            }
        }
        if let v5::cancel::Target::RequestId(id) = target
            && let Some(work) = self.work.remove(id)
        {
            if let Some(trace) = work.trace {
                trace.abandoned("remote", &self.epoch, id, "cancelled");
            }
            work.cancel.cancel();
        }
    }

    fn stall_track(&mut self, track_id: &str) -> Result<(), Error> {
        operations::record_keyed(
            Metric::MoqTrackBackpressure,
            1,
            Outcome::Timeout,
            crate::wire_trace::connection_key(&self.epoch),
        );
        operations::record_keyed(
            Metric::MoqTransport,
            1,
            Outcome::Timeout,
            crate::wire_trace::connection_key(&self.epoch),
        );
        if let Some(publisher) = self.bound_tracks.remove(track_id) {
            publisher.end(PublishDoneCode::TooFarBehind, "track stalled");
        }
        if let Some(transfer_id) = track_id.strip_prefix("bulk/") {
            self.transfers.retain(|transfer| transfer.id != transfer_id);
            self.active_transfers.remove(transfer_id);
        }
        self.events.drop_track(track_id, &self.epoch);
        for decision in self.machine.reset_track(track_id, self.now()) {
            if let Decision::Closed(close) = decision {
                return Err(self.protocol_close(close.category));
            }
        }
        Ok(())
    }

    pub(super) fn observed(&self) -> bool {
        !self.hidden
            && (!self.presence_reported
                || std::sync::Arc::strong_count(&self.index_watchers) > 1
                || self.machine.has_relay_interest())
    }

    fn relay_priority(&mut self, mode: i32) {
        self.hidden = mode == v5::PriorityMode::Background as i32;
        if !self.hidden {
            self.notification_watched();
        }
    }

    fn pace(&mut self) -> Duration {
        let coalesce = if self.observed() {
            self.watched_budgets.interactive_coalesce_ms
        } else {
            self.watched_budgets.background_coalesce_ms
        };
        self.machine
            .set_pacing(self.watched_budgets.ping_interval_ms, coalesce);
        Duration::from_millis(coalesce)
    }

    fn invalidation_window(&self) -> Duration {
        if self.observed() {
            INVALIDATION_WINDOW
        } else {
            UNOBSERVED_INVALIDATION_WINDOW
        }
    }

    fn handle_track_request(&mut self, request: TrackRequest, core: &crate::Core) {
        if !self.established {
            request.reject(REQUEST_ERROR_UNAUTHORIZED, "connection not established");
            return;
        }
        let Some((track, request)) = self.dynamic_tracks.admit(request) else {
            return;
        };
        let source_epoch = self
            .events
            .environment
            .services
            .identity
            .source_epoch
            .clone();
        let epoch = self.epoch.clone();
        let stop = self
            .dynamic_tracks
            .open(&request, &self.machine, self.track_stop.subscribe());
        let core = core.clone();
        match track {
            crate::tracks::TrackName::Index => {
                let publisher = request.accept(1);
                self.notification_watched();
                let watcher = self.index_watchers.clone();
                spawn_read_stream(async move {
                    crate::tracks::run_index_track(
                        publisher,
                        core,
                        epoch,
                        source_epoch,
                        true,
                        stop,
                    )
                    .await;
                    drop(watcher);
                })
                .detach();
            }
            crate::tracks::TrackName::SessionLive(session_id) => {
                let Ok(id) = session::Id::new(session_id.as_str()) else {
                    request.reject(REQUEST_ERROR_DOES_NOT_EXIST, "invalid session id");
                    return;
                };
                spawn_read_stream(async move {
                    match verify_track_owner(&core, &id).await {
                        Ok(owner) => {
                            crate::tracks::run_session_live_track(
                                request,
                                core,
                                id,
                                epoch,
                                source_epoch,
                                Some(owner),
                                stop,
                            )
                            .await
                        }
                        Err((code, reason)) => request.reject(code, reason),
                    }
                })
                .detach();
            }
            crate::tracks::TrackName::SessionLog { session, sub_id } => {
                let Ok(id) = session::Id::new(session.as_str()) else {
                    request.reject(REQUEST_ERROR_DOES_NOT_EXIST, "invalid session id");
                    return;
                };
                let (after, follow) = self
                    .events
                    .take_log_for_track(&id, &sub_id, &self.epoch)
                    .unwrap_or((None, false));
                spawn_read_stream(async move {
                    match verify_track_owner(&core, &id).await {
                        Ok(owner) => {
                            crate::tracks::run_session_log_track(
                                request.accept(1),
                                core,
                                id,
                                sub_id,
                                after,
                                follow,
                                epoch,
                                source_epoch,
                                Some(owner),
                                stop,
                            )
                            .await
                        }
                        Err((code, reason)) => request.reject(code, reason),
                    }
                })
                .detach();
            }
            crate::tracks::TrackName::SessionInteraction { .. } => {
                request.reject(
                    REQUEST_ERROR_UNAUTHORIZED,
                    "interaction tracks are local only",
                );
            }
            crate::tracks::TrackName::Bulk(transfer_id) => {
                let known = self
                    .transfers
                    .iter()
                    .any(|transfer| transfer.id == transfer_id)
                    || self.active_transfers.contains_key(&transfer_id);
                if !known {
                    request.reject(REQUEST_ERROR_DOES_NOT_EXIST, "transfer not found");
                    return;
                }
                let publisher = request.accept(3);
                self.bound_tracks
                    .insert(format!("bulk/{transfer_id}"), publisher);
            }
        }
    }

    fn feed_transfers(&mut self) -> Result<(), Error> {
        let mut blocked = 0;
        while blocked < self.transfers.len() {
            let transfer = &self.transfers[0];
            let end =
                (transfer.offset + limits::BULK_PIECE_BYTES as usize).min(transfer.bulk.body.len());
            let (ledger, body) = if !transfer.started {
                (
                    v5::LedgerClass::Normal,
                    v5::frame::Body::BulkStart(v5::BulkStart {
                        request_id: transfer.bulk.request_id.clone(),
                        transfer_id: transfer.id.clone(),
                        operation_id: transfer.bulk.operation_id,
                        type_name: transfer.bulk.type_name.clone(),
                        content_kind: transfer.bulk.content_kind as i32,
                        byte_count: transfer.bulk.body.len() as u64,
                        chunk_count: transfer
                            .bulk
                            .body
                            .len()
                            .div_ceil(limits::BULK_PIECE_BYTES as usize)
                            as u32,
                    }),
                )
            } else if transfer.offset < transfer.bulk.body.len() {
                (
                    v5::LedgerClass::Bulk,
                    v5::frame::Body::BulkPiece(v5::BulkPiece {
                        transfer_id: transfer.id.clone(),
                        index: transfer.index,
                        offset: transfer.offset as u64,
                        data: transfer.bulk.body[transfer.offset..end].to_vec(),
                    }),
                )
            } else {
                (
                    v5::LedgerClass::Normal,
                    v5::frame::Body::BulkEnd(v5::BulkEnd {
                        transfer_id: transfer.id.clone(),
                        byte_count: transfer.bulk.body.len() as u64,
                        outcome: Some(v5::bulk_end::Outcome::Success(v5::Empty {})),
                    }),
                )
            };
            let ending = matches!(body, v5::frame::Body::BulkEnd(_));
            let reserved = self.reserve(ledger, body.clone());
            if ledger == v5::LedgerClass::Normal
                && !self.machine.has_normal_headroom(
                    reserved,
                    normal_response_headroom(operation_priority(transfer.bulk.operation_id)),
                )
            {
                self.transfers.rotate_left(1);
                blocked += 1;
                continue;
            }
            match self.machine.enqueue(body, reserved, self.now()) {
                Ok(()) if ending => {
                    self.transfers.pop_front();
                    blocked = 0;
                    continue;
                }
                Ok(()) => {
                    let transfer = &mut self.transfers[0];
                    if transfer.started {
                        transfer.offset = end;
                        transfer.index += 1;
                    }
                    transfer.started = true;
                    blocked = 0;
                }
                Err(ProtocolError::Limit) => blocked += 1,
                Err(error) => return Err(protocol_error(error)),
            }
            self.transfers.rotate_left(1);
        }
        Ok(())
    }
}

async fn verify_track_owner(
    core: &crate::Core,
    id: &session::Id,
) -> Result<session::Info, (u64, &'static str)> {
    let map_failure = |failure: crate::Failure| match failure {
        crate::Failure::Forbidden(_)
        | crate::Failure::Unauthorized(_)
        | crate::Failure::Connector { code: 12, .. } => {
            (REQUEST_ERROR_UNAUTHORIZED, "unauthorized")
        }
        crate::Failure::Connector { code: 1 | 5, .. } | crate::Failure::SessionNotFound(_) => {
            (REQUEST_ERROR_DOES_NOT_EXIST, "session not found")
        }
        _ => (
            REQUEST_ERROR_INTERNAL_ERROR,
            "session placement unavailable",
        ),
    };
    let owner = crate::remote_derived::target::verify_recorded_async(core, id)
        .await
        .map_err(map_failure)?;
    if let Some(parent) = &owner.parent_id {
        crate::remote_derived::target::verify_recorded_async(core, parent)
            .await
            .map_err(map_failure)?;
    }
    Ok(owner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_failures_preserve_jitter_at_the_reconnect_ceiling() {
        let settings = Settings::new(Arc::new(
            ycoding_core::remote::Device::new(&std::env::temp_dir()).unwrap(),
        ));
        for (attempt, low) in [
            (0, 250),
            (1, 500),
            (2, 1000),
            (3, 1600),
            (30, 1600),
            (u32::MAX, 1600),
        ] {
            let base = settings.reconnect_base(attempt, false);
            assert_eq!(base, Duration::from_millis(low));
            let high = super::super::wake::jitter_duration(base, 10_000);
            assert!(base < high && high <= Duration::from_secs(2));
        }
        assert_eq!(
            settings.reconnect_base(30, true),
            Duration::from_millis(500)
        );
    }

    #[test]
    fn local_state_faults_reconnect_and_peer_frame_faults_stay_incompatible() {
        for local in [
            ProtocolError::Limit,
            ProtocolError::Closed,
            ProtocolError::Clock,
            ProtocolError::Timeout,
            ProtocolError::Unknown,
        ] {
            assert_eq!(protocol_error(local), Error::Transport, "{local:?}");
        }
        for peer in [
            ProtocolError::Malformed,
            ProtocolError::Incompatible,
            ProtocolError::Revision(6),
            ProtocolError::UnsupportedVariant,
            ProtocolError::Direction,
            ProtocolError::Epoch,
        ] {
            assert_eq!(protocol_error(peer), Error::Incompatible, "{peer:?}");
        }
    }

    #[test]
    fn critical_writes_reserve_remote_lane_before_workers_poll_and_skip_cancelled_waiters() {
        let lane = Arc::new(Mutex::new(()));
        let model = reserve_lane(lane.clone().lock_owned());
        let cancelled = reserve_lane(lane.clone().lock_owned());
        let mut send = Box::pin(reserve_lane(lane.clone().lock_owned()));
        let mut interrupt = Box::pin(reserve_lane(lane.clone().lock_owned()));
        assert!(interrupt.as_mut().now_or_never().is_none());
        assert!(send.as_mut().now_or_never().is_none());
        drop(cancelled);
        let selected = model.now_or_never().unwrap();
        assert!(send.as_mut().now_or_never().is_none());
        drop(selected);
        assert!(interrupt.as_mut().now_or_never().is_none());
        drop(send.now_or_never().unwrap());
        drop(interrupt.now_or_never().unwrap());
        assert!(lane.try_lock().is_some());
    }

    #[test]
    fn mutation_lane_key_isolates_sessions_without_collapsing_global_or_location() {
        let session = v5::Scope {
            target: Some(v5::scope::Target::Session("ses_1".into())),
        };
        let form = v5::Scope {
            target: Some(v5::scope::Target::Form("frm_1".into())),
        };
        let global_form = v5::Scope {
            target: Some(v5::scope::Target::GlobalForm(v5::GlobalFormScope::default())),
        };
        let workspace = v5::Scope {
            target: Some(v5::scope::Target::Workspace("ws_1".into())),
        };
        let global = v5::Scope {
            target: Some(v5::scope::Target::Global(v5::Empty {})),
        };
        let machine = v5::Scope {
            target: Some(v5::scope::Target::Machine(v5::Empty {})),
        };
        assert_eq!(
            mutation_lane_key(&session, 1).as_deref(),
            Some("session:ses_1")
        );
        assert_eq!(mutation_lane_key(&form, 1).as_deref(), Some("form:frm_1"));
        assert_eq!(
            mutation_lane_key(&global_form, 1).as_deref(),
            Some("global-form")
        );
        assert_eq!(
            mutation_lane_key(&workspace, 1).as_deref(),
            Some("workspace:ws_1")
        );
        assert_eq!(mutation_lane_key(&global, 1).as_deref(), Some("global:1"));
        assert_ne!(mutation_lane_key(&global, 1), mutation_lane_key(&global, 2));
        assert_eq!(mutation_lane_key(&machine, 1).as_deref(), Some("machine:1"));
        assert_ne!(
            mutation_lane_key(&machine, 1),
            mutation_lane_key(&machine, 2)
        );
    }

    #[compio::test]
    async fn wait_reconnect_backoff_wakes_on_network_restoration_and_preserves_conflict() {
        let (_intent_tx, mut intent) = watch::channel(super::super::Intent {
            enabled: true,
            generation: 1,
        });
        let (_stop, mut stopped) = watch::channel(false);
        let (mut wake_monitor, tx) = super::super::wake::WakeMonitor::for_test();

        tx.try_send(()).unwrap();
        let started = Instant::now();
        let outcome = wait_reconnect_backoff(
            Duration::from_secs(30),
            true,
            &mut wake_monitor,
            &mut intent,
            &mut stopped,
        )
        .await;
        assert_eq!(outcome, BackoffOutcome::Retry);
        assert!(started.elapsed() < Duration::from_secs(1));

        tx.try_send(()).unwrap();
        let conflict_started = Instant::now();
        let conflict_outcome = wait_reconnect_backoff(
            Duration::from_millis(40),
            false,
            &mut wake_monitor,
            &mut intent,
            &mut stopped,
        )
        .await;
        assert_eq!(conflict_outcome, BackoffOutcome::Retry);
        assert!(conflict_started.elapsed() >= Duration::from_millis(40));
    }

    #[test]
    fn a_ping_timeout_with_the_relay_gone_is_logged_at_once() {
        crate::wire_trace::departed_peer::closes_within_five_seconds(|progress| async move {
            let _guard = tracing::subscriber::set_default(
                tracing_subscriber::fmt()
                    .with_writer(std::io::sink)
                    .finish(),
            );
            let environment = crate::server::test_shared(
                crate::Services {
                    identity: crate::Identity {
                        version: "test".into(),
                        pid: 1,
                        source_epoch: "source".into(),
                    },
                    auth: crate::LocalAuth::disabled(),
                    cors: vec![],
                    budgets: Default::default(),
                    core: None,
                },
                crate::handlers::standard().unwrap(),
            )
            .environment
            .clone();
            let config = |local_role, peer_role, connection_epoch: &str| Config {
                local_role,
                peer_role,
                source_epoch: "source".into(),
                connection_epoch: connection_epoch.into(),
                budgets: ycoding_protocol::connection::Budgets {
                    ping_interval_ms: 1_000,
                    ..Default::default()
                },
                authorized_sessions: BTreeSet::new(),
                authorized_workspaces: BTreeSet::new(),
                reservation: None,
                event_types: BTreeSet::from([v5::PublicEvent::full_name()]),
                tracks: false,
            };
            let mut machine = Connection::new(
                config(v5::PeerRole::Agent, v5::PeerRole::Relay, ""),
                ycoding_protocol::OPERATIONS.clone(),
                0,
            )
            .unwrap();
            let mut relay = Connection::new(
                config(v5::PeerRole::Relay, v5::PeerRole::Agent, "epoch"),
                ycoding_protocol::OPERATIONS.clone(),
                0,
            )
            .unwrap();
            let transfer = |from: &mut Connection, to: &mut Connection, now| {
                while let Some(prepared) = from.prepare_handoff(now) {
                    let bytes = prepared.frame().encode_to_vec();
                    let frame = ycoding_protocol::decode_strict::<v5::Frame>(&bytes).unwrap();
                    from.handoff(prepared, bytes.len() as u64, now).unwrap();
                    let token = to.admit_incoming(bytes.len() as u64).unwrap();
                    to.accept_incoming(&token, frame, now).unwrap();
                }
            };
            machine.set_pong_timeout_ms(ycoding_protocol::connection::RELAY_PONG_TIMEOUT_MS);
            machine.start(0).unwrap();
            for _ in 0..8 {
                transfer(&mut machine, &mut relay, 0);
                transfer(&mut relay, &mut machine, 0);
            }
            assert!(machine.is_established());
            let _ = machine.advance(2_000);
            while let Some(prepared) = machine.prepare_handoff(2_000) {
                let bytes = prepared.frame().encode_to_vec().len() as u64;
                machine.handoff(prepared, bytes, 2_000).unwrap();
            }
            let _ = machine.advance(60_000);
            assert_eq!(machine.close_cause(), Some("ping_timeout"));
            let wake = Arc::new(WaitQueue::new());
            let driver = Driver {
                machine,
                peer: Peer::authenticate(
                    &crate::connector::Enrolled::new("https://example.test", "device".into())
                        .unwrap(),
                    &crate::connector::Credential::new(
                        "token".into(),
                        1,
                        "https://example.test".into(),
                        "device".into(),
                    ),
                    0,
                )
                .unwrap(),
                epoch: "epoch".into(),
                started: Instant::now(),
                work: BTreeMap::new(),
                responses: VecDeque::new(),
                response_turns: Default::default(),
                transfers: VecDeque::new(),
                active_transfers: BTreeMap::new(),
                next_transfer: 1,
                established: true,
                events: events::Interests::new(environment, wake),
                notifications: notifications::Notifications::new(),
                track_stop: watch::channel(false).0,
                dynamic_tracks: crate::tracks::DynamicTracks::default(),
                bound_tracks: BTreeMap::new(),
                presence_reported: false,
                hidden: false,
                index_watchers: Default::default(),
                watched_budgets: Default::default(),
            };
            let mut carrier = crate::wire_trace::departed_peer::carrier().await;
            progress.send(()).unwrap();
            driver.log_ping_timeout(&mut carrier);
        });
    }
}
