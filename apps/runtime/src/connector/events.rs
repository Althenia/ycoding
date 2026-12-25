use super::Driver;
use crate::{
    Environment, Settled,
    connector::{
        Error,
        feeds::{Backoff, local_fault},
    },
    convert,
    dispatch::Failure,
};
use prost::{Message, Name};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque, btree_map::Entry},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::{Duration, Instant},
};
use ycoding_core::{
    event_feed::{Feed, Item, Payload, SUBSCRIBER_CAPACITY, Scope, Subscriber},
    exec::{TaskError, TaskHandle, spawn, spawn_read_blocking},
    ycoding_schema::session,
    ycoding_store::analytics::operations::{self, Metric, Outcome},
};
use ycoding_moq::PublishDoneCode;
use ycoding_protocol::{
    connection::{Decision, Direction, EventMetadata, ProtocolError},
    decode_compatible, decode_strict, v5,
};

pub(super) struct Interests {
    pending_logs: BTreeMap<String, v5::SessionLogRequest>,
    bindings: BTreeMap<String, LogBinding>,
    logs: BTreeMap<String, Log>,
    pub(super) environment: Arc<Environment>,
    identities: BTreeMap<String, String>,
    associations: BTreeMap<String, (String, v5::Scope)>,
    ready: BTreeSet<String>,
    observer: Option<Subscriber>,
    pub(super) older_peer: bool,
    source: Option<Feed>,
    reopen_at: Option<Instant>,
    backoff: Backoff,
    lagged: Vec<Lagged>,
    wake: Arc<maitake_sync::WaitQueue>,
    pending: BTreeMap<String, VecDeque<(Arc<Item>, usize)>>,
    pending_bytes: usize,
    observed_reads: BTreeMap<String, Read<ObservedRecord>>,
    pending_count: usize,
    starting: BTreeMap<String, Starting>,
    unavailable: BTreeSet<String>,
    next_start: u64,
}

/// A Session interest whose `event.subscribe` runs off the connector thread. Remote `event.subscribe` and
/// `session.log` results for the Session wait here so its `ResyncRequired` always precedes them.
struct Starting {
    token: u64,
    deferred: Vec<(v5::Result, v5::Scope)>,
}

pub(super) struct Start {
    pub(super) session: String,
    pub(super) token: u64,
    pub(super) request: v5::Request,
}

struct Log {
    session: session::Id,
    owner: session::Info,
    scope: v5::Scope,
    after: Option<i64>,
    follow: bool,
    dirty: bool,
    created: i64,
    replay: Replay,
}

struct LogBinding {
    result: v5::Result,
    id: String,
    scope: v5::Scope,
    session: session::Id,
    query: v5::SessionLogRequestQuery,
    owner: Read<Result<session::Info, Error>>,
}

struct Lagged {
    session: String,
    id: String,
    due: Instant,
}

const LOG_PAGE: usize = 128;
type ObservedRecord = Result<Option<v5::EventRecord>, crate::message::Unrepresentable>;
type LogRead = Result<Option<LogPage>, Error>;

struct LogPage {
    records: VecDeque<LogRecord>,
    synced: bool,
}

struct LogRecord {
    seq: Option<i64>,
    record: Option<v5::EventRecord>,
}

enum Replay {
    Idle,
    Reading(Read<LogRead>),
    Page(LogPage),
    Ending,
}

enum Read<T> {
    Pending(TaskHandle<T>),
    Ready(Result<T, TaskError>),
}

impl<T> Read<T> {
    fn poll(&mut self, cx: &mut Context<'_>) -> bool {
        if let Self::Pending(job) = self
            && let Poll::Ready(result) = Pin::new(job).poll(cx)
        {
            *self = Self::Ready(result);
            return true;
        }
        false
    }
}

impl Interests {
    fn discard_pending(&mut self, session: &str) {
        if let Some(pending) = self.pending.remove(session) {
            self.pending_count -= pending.len();
            self.pending_bytes -= pending.iter().map(|(_, bytes)| bytes).sum::<usize>();
        }
    }

    pub(super) fn new(environment: Arc<Environment>, wake: Arc<maitake_sync::WaitQueue>) -> Self {
        Self {
            pending_logs: BTreeMap::new(),
            bindings: BTreeMap::new(),
            logs: BTreeMap::new(),
            environment,
            identities: BTreeMap::new(),
            associations: BTreeMap::new(),
            ready: BTreeSet::new(),
            observer: None,
            older_peer: false,
            source: None,
            reopen_at: None,
            backoff: Backoff::default(),
            lagged: Vec::new(),
            wake,
            pending: BTreeMap::new(),
            pending_bytes: 0,
            observed_reads: BTreeMap::new(),
            pending_count: 0,
            starting: BTreeMap::new(),
            unavailable: BTreeSet::new(),
            next_start: 0,
        }
    }

    fn open_observer(&mut self) -> Result<(), Error> {
        if self.observer.is_some() {
            return Ok(());
        }
        if self.source.is_none() {
            let core = self.environment.services.core.as_ref();
            self.source = Some(core.ok_or(Error::Setup)?.events.clone());
        }
        let wake = self.wake.clone();
        self.observer = self
            .source
            .as_ref()
            .map(|feed| {
                feed.subscribe_with_watermark(Scope::Global, None, move || wake.wake())
                    .map(|(subscriber, _)| subscriber)
                    .map_err(|_| local_fault("event_subscribe"))
            })
            .transpose()?;
        Ok(())
    }

    pub(super) fn lag_deadline(&self) -> Option<Instant> {
        let now = Instant::now();
        self.lagged
            .iter()
            .map(|lagged| lagged.due)
            .chain(self.reopen_at)
            .filter(|due| *due > now)
            .min()
    }

    pub(super) async fn read_ready(&mut self) {
        std::future::poll_fn(|cx| {
            if self
                .bindings
                .values_mut()
                .any(|binding| binding.owner.poll(cx))
                || self.logs.values_mut().any(|log| match &mut log.replay {
                    Replay::Reading(read) => read.poll(cx),
                    _ => false,
                })
                || self.observed_reads.values_mut().any(|read| read.poll(cx))
            {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await
    }

    pub(super) fn take_log_for_track(
        &mut self,
        session: &ycoding_core::ycoding_schema::session::Id,
        sub_id: &str,
        epoch: &str,
    ) -> Option<(Option<i64>, bool)> {
        if self
            .logs
            .get(sub_id)
            .is_some_and(|log| log.session == *session)
        {
            let log = self.logs.remove(sub_id)?;
            self.ready.remove(sub_id);
            self.environment.subscriptions.remove(epoch, sub_id);
            return Some((log.after, log.follow));
        }
        None
    }

    pub(super) fn drop_track(&mut self, track_id: &str, epoch: &str) {
        if let Some(session) = track_id
            .strip_prefix("session/")
            .and_then(|rest| rest.strip_suffix("/live"))
        {
            self.discard_pending(session);
            self.observed_reads.remove(session);
            if let Some(id) = self.identities.remove(session) {
                self.ready.remove(&id);
                self.environment.subscriptions.remove(epoch, &id);
            }
            return;
        }
        if let Some(rest) = track_id.strip_prefix("session/")
            && let Some((session, sub_id)) = rest.split_once("/log/")
            && self
                .logs
                .get(sub_id)
                .is_some_and(|log| log.session.as_lossless().as_str() == Some(session))
        {
            self.logs.remove(sub_id);
            self.ready.remove(sub_id);
            self.environment.subscriptions.remove(epoch, sub_id);
        }
    }
}

impl Driver {
    pub(super) fn stash_log(&mut self, request: &v5::Request, name: &str) -> Result<(), Error> {
        if name == "session.log" {
            self.events.pending_logs.insert(
                request.request_id.clone(),
                decode_compatible(&request.payload).map_err(|_| Error::Incompatible)?,
            );
        }
        Ok(())
    }
    /// Applies a relay interest snapshot and returns the interests to start. A Session whose interest failed is
    /// retried when a later snapshot names it again.
    pub(super) fn snapshot(
        &mut self,
        snapshot: v5::SubscriptionSnapshot,
        operation_id: u32,
    ) -> Result<Vec<Start>, Error> {
        let named = snapshot.session_ids.clone();
        let observed = self.observed();
        let delta = self
            .machine
            .update_relay_interests(snapshot, self.now())
            .map_err(super::protocol_error)?;
        if !observed && self.observed() {
            self.notification_watched();
        }
        for session in delta.removed {
            self.events.discard_pending(&session);
            self.events.observed_reads.remove(&session);
            if let Some(id) = self.events.identities.remove(&session) {
                self.events.ready.remove(&id);
                self.events
                    .environment
                    .subscriptions
                    .remove(&self.epoch, &id);
            }
            self.events.unavailable.remove(&session);
            if let Some(starting) = self.events.starting.remove(&session) {
                for (result, scope) in starting.deferred {
                    if let Some(result) = self.subscription_result(result, scope)? {
                        self.queue_result(result);
                    }
                }
            }
        }
        if self.events.identities.is_empty() && self.events.logs.is_empty() {
            self.events.observer = None;
            self.events.pending.clear();
            self.events.pending_count = 0;
            self.events.pending_bytes = 0;
        }
        let retried = named
            .into_iter()
            .filter(|session| self.events.unavailable.remove(session))
            .collect::<Vec<_>>();
        Ok(delta
            .added
            .into_iter()
            .chain(retried)
            .map(|session| {
                self.events.next_start += 1;
                let token = self.events.next_start;
                self.events.starting.insert(
                    session.clone(),
                    Starting {
                        token,
                        deferred: Vec::new(),
                    },
                );
                let scope = v5::Scope {
                    target: Some(v5::scope::Target::Session(session.clone())),
                };
                Start {
                    request: v5::Request {
                        request_id: format!("interest:{session}"),
                        operation_id,
                        scope: scope.clone(),
                        payload: v5::EventSubscribeRequest { scope }.encode_to_vec(),
                    },
                    session,
                    token,
                }
            })
            .collect())
    }

    /// Settles an interest started by [`Driver::snapshot`] on the connector thread: it registers the identity and
    /// queues `ResyncRequired` before any remote `event.subscribe` result that waited for it. A failed interest
    /// settles those results as unavailable and leaves the connection running.
    pub(super) fn interest_settled(
        &mut self,
        session: String,
        token: u64,
        settled: Option<Settled>,
    ) -> Result<(), Error> {
        let (session, starting) = match self.events.starting.entry(session) {
            Entry::Occupied(entry) if entry.get().token == token => entry.remove_entry(),
            _ => return Ok(()),
        };
        match settled {
            Some(Settled::Result(v5::Result {
                outcome: Some(v5::result::Outcome::Success(payload)),
                ..
            })) => {
                let accepted = decode_strict::<v5::EventSubscribeResult>(&payload.payload)
                    .map_err(|_| Error::Incompatible)?;
                let id = convert::domain(&accepted.subscription_id)
                    .map_err(|_| Error::Incompatible)?
                    .to_utf8()
                    .map_err(|_| Error::Incompatible)?;
                self.register_interest(session, id)?;
                operations::record_keyed(
                    Metric::RemoteReconciliation,
                    1,
                    Outcome::Ok,
                    crate::wire_trace::connection_key(&self.epoch),
                );
            }
            settled => {
                let outcome = match &settled {
                    Some(Settled::Result(v5::Result {
                        outcome: Some(v5::result::Outcome::Error(error)),
                        ..
                    })) => error.type_name.as_str(),
                    _ => "unsettled",
                };
                tracing::warn!(
                    session = %session,
                    outcome,
                    "remote event interest is unavailable until the relay names the Session again"
                );
                operations::record_keyed(
                    Metric::RemoteReconciliation,
                    1,
                    Outcome::Failed,
                    crate::wire_trace::connection_key(&self.epoch),
                );
                self.events.unavailable.insert(session);
            }
        }
        for (result, scope) in starting.deferred {
            if let Some(result) = self.subscription_result(result, scope)? {
                self.queue_result(result);
            }
        }
        Ok(())
    }

    fn register_interest(&mut self, session: String, id: String) -> Result<(), Error> {
        self.events.open_observer()?;
        let epoch = self
            .events
            .environment
            .services
            .identity
            .source_epoch
            .clone();
        self.machine
            .register_relay_interest(session.clone(), id.clone(), epoch.clone(), self.now())
            .map_err(super::protocol_error)?;
        self.events
            .environment
            .subscriptions
            .arm(&self.epoch, id.clone());
        let scope = v5::Scope {
            target: Some(v5::scope::Target::Session(session.clone())),
        };
        self.events.identities.insert(session, id);
        let body = v5::frame::Body::Control(v5::Control {
            kind: Some(v5::control::Kind::ResyncRequired(v5::ResyncRequired {
                scope,
                source_epoch: epoch,
                message_id: None,
            })),
        });
        self.machine
            .enqueue(
                body.clone(),
                self.reserve(v5::LedgerClass::Normal, body),
                self.now(),
            )
            .map_err(super::protocol_error)
    }

    pub(super) fn forget_deferred(&mut self, request_id: &str) {
        self.events.pending_logs.remove(request_id);
        self.events.bindings.remove(request_id);
        if let Some((id, _)) = self.events.associations.remove(request_id)
            && self.events.logs.remove(&id).is_some()
        {
            self.events
                .environment
                .subscriptions
                .remove(&self.epoch, &id);
        }
        for starting in self.events.starting.values_mut() {
            starting
                .deferred
                .retain(|(result, _)| result.request_id != request_id);
        }
    }

    /// Rewrites a remote subscription result for the relay. `None` means the result waits for its Session interest.
    pub(super) fn subscription_result(
        &mut self,
        mut result: v5::Result,
        scope: v5::Scope,
    ) -> Result<Option<v5::Result>, Error> {
        if self.events.pending_logs.contains_key(&result.request_id)
            && matches!(result.outcome, Some(v5::result::Outcome::Success(_)))
            && let Some(v5::scope::Target::Session(session)) = scope.target.clone()
            && !self.events.identities.contains_key(&session)
        {
            if let Some(starting) = self.events.starting.get_mut(&session) {
                starting.deferred.push((result, scope));
                return Ok(None);
            }
            self.events.pending_logs.remove(&result.request_id);
            return Ok(Some(unavailable_log_interest(result)?));
        }
        if let Some(request) = self.events.pending_logs.remove(&result.request_id) {
            if let Some(v5::result::Outcome::Success(payload)) = &result.outcome {
                let answer = decode_strict::<v5::SessionLogResult>(&payload.payload)
                    .map_err(|_| Error::Incompatible)?;
                let id = convert::readable(
                    &convert::domain(&answer.subscription_id).map_err(|_| Error::Incompatible)?,
                );
                let session: session::Id = convert::identifier(&request.params.session_id)
                    .map_err(|_| Error::Incompatible)?;
                let core = self
                    .events
                    .environment
                    .services
                    .core
                    .clone()
                    .ok_or(Error::Setup)?;
                let checked = session.clone();
                let owner = Read::Pending(spawn(async move {
                    crate::remote_derived::target::verify_recorded_async(&core, &checked)
                        .await
                        .map_err(|_| local_fault("subscription_result_failed"))
                }));
                self.events.bindings.insert(
                    result.request_id.clone(),
                    LogBinding {
                        result,
                        id,
                        scope,
                        session,
                        query: request.query,
                        owner,
                    },
                );
                return Ok(None);
            }
            return Ok(Some(result));
        }
        let Some(descriptor) = ycoding_protocol::OPERATIONS.iter().find(|operation| {
            operation.operation_id == result.operation_id
                && operation.diagnostic_name == "event.subscribe"
        }) else {
            return Ok(Some(result));
        };
        if !matches!(result.outcome, Some(v5::result::Outcome::Success(_))) {
            return Ok(Some(result));
        }
        let Some(v5::scope::Target::Session(session)) = scope.target.clone() else {
            return Err(Error::Incompatible);
        };
        if let Some(starting) = self.events.starting.get_mut(&session) {
            starting.deferred.push((result, scope));
            return Ok(None);
        }
        let Some(id) = self.events.identities.get(&session).cloned() else {
            result.outcome = Some(v5::result::Outcome::Error(
                Failure::Unavailable("Session event interest is unavailable".into())
                    .payload(descriptor),
            ));
            return Ok(Some(result));
        };
        result.outcome = Some(v5::result::Outcome::Success(v5::TypedPayload {
            type_name: descriptor.result_type.clone(),
            payload: v5::EventSubscribeResult {
                subscription_id: convert::text(&id),
            }
            .encode_to_vec(),
        }));
        self.events
            .associations
            .insert(result.request_id.clone(), (id, scope));
        Ok(Some(result))
    }

    pub(super) fn settle_subscription(&mut self, request_id: &str) -> Result<(), Error> {
        let Some((id, scope)) = self.events.associations.remove(request_id) else {
            return Ok(());
        };
        self.machine
            .accept_subscription(
                request_id,
                id.clone(),
                scope,
                self.now(),
                Direction::Send,
                Some(
                    self.events
                        .environment
                        .services
                        .identity
                        .source_epoch
                        .clone(),
                ),
            )
            .map_err(super::protocol_error)?;
        self.events.ready.insert(id);
        Ok(())
    }

    fn finish_log_bindings(&mut self) -> Result<(), Error> {
        let ready = self
            .events
            .bindings
            .extract_if(.., |_, binding| matches!(binding.owner, Read::Ready(_)));
        for (request_id, binding) in ready.collect::<Vec<_>>() {
            if let Some(v5::scope::Target::Session(session)) = &binding.scope.target
                && !self.events.identities.contains_key(session)
            {
                self.queue_result(unavailable_log_interest(binding.result)?);
                continue;
            }
            let Read::Ready(owner) = binding.owner else {
                unreachable!();
            };
            let owner = owner.map_err(|_| local_fault("log_owner_read"))??;
            self.events.open_observer()?;
            self.events
                .environment
                .subscriptions
                .arm(&self.epoch, binding.id.clone());
            self.events.logs.insert(
                binding.id.clone(),
                Log {
                    session: binding.session,
                    owner,
                    scope: binding.scope.clone(),
                    after: binding.query.after.map(|after| after as i64),
                    follow: binding.query.follow.unwrap_or(false),
                    dirty: true,
                    created: 0,
                    replay: Replay::Idle,
                },
            );
            self.events
                .associations
                .insert(request_id, (binding.id, binding.scope));
            self.queue_result(binding.result);
        }
        Ok(())
    }

    pub(super) fn feed_events(&mut self) -> Result<(), Error> {
        self.finish_log_bindings()?;
        self.end_lagged()?;
        self.reopen_observer();
        self.feed_logs()?;
        if self.events.observer.is_none() {
            return Ok(());
        }
        let pending_sessions = self.events.pending.keys().cloned().collect::<Vec<_>>();
        for session in pending_sessions {
            while let Some((item, bytes)) = self
                .events
                .pending
                .get(&session)
                .and_then(|pending| pending.front())
                .cloned()
            {
                if !self.enqueue_observed(&session, &item)? {
                    break;
                }
                if let Some(pending) = self.events.pending.get_mut(&session) {
                    pending.pop_front();
                    self.events.pending_count -= 1;
                    self.events.pending_bytes -= bytes;
                }
            }
            if self
                .events
                .pending
                .get(&session)
                .is_some_and(VecDeque::is_empty)
            {
                self.events.pending.remove(&session);
            }
        }
        loop {
            let item = match self.events.observer.as_ref().map(Subscriber::next) {
                Some(Ok(Some(item))) => item,
                Some(Ok(None)) | None => return self.feed_logs(),
                Some(Err(_)) => {
                    self.observer_overflowed();
                    return self.feed_logs();
                }
            };
            let session = match &item.payload {
                Payload::Durable(event) => event
                    .aggregate_id
                    .to_utf8()
                    .map_err(|_| Error::Incompatible)?,
                Payload::Ephemeral(event) => match &event.session {
                    Some(id) => id
                        .as_lossless()
                        .to_utf8()
                        .map_err(|_| Error::Incompatible)?,
                    None => continue,
                },
            };
            for log in self.events.logs.values_mut() {
                if log.session.as_lossless().as_str() == Some(session.as_str()) {
                    log.dirty = true;
                }
            }
            if !self.events.identities.contains_key(&session) {
                continue;
            }
            let item = if self.events.older_peer {
                crate::older_peer::readable(item)
            } else {
                item
            };
            if self.events.pending.contains_key(&session)
                || !self.enqueue_observed(&session, &item)?
            {
                let bytes = item.retained_bytes();
                while self.events.pending_count >= SUBSCRIBER_CAPACITY
                    || self.events.pending_bytes.saturating_add(bytes)
                        > ycoding_core::event_feed::MAX_SUBSCRIBER_BYTES
                {
                    let victim = self
                        .events
                        .pending
                        .iter()
                        .max_by_key(|(_, queue)| queue.iter().map(|(_, size)| size).sum::<usize>())
                        .map(|(id, _)| id.clone())
                        .unwrap_or_else(|| session.clone());
                    tracing::warn!(
                        session = %victim,
                        pending = self.events.pending_count,
                        "retiring stalled remote event interest after pending queue reached capacity"
                    );
                    operations::record_keyed(
                        Metric::MoqTrackBackpressure,
                        1,
                        Outcome::Busy,
                        crate::wire_trace::connection_key(&self.epoch),
                    );
                    if !self.retire_interest(&victim)? {
                        return Err(local_fault("interest_retire_refused"));
                    }
                    if victim == session {
                        break;
                    }
                }
                if !self.events.identities.contains_key(&session) {
                    continue;
                }
                self.events
                    .pending
                    .entry(session)
                    .or_default()
                    .push_back((item, bytes));
                self.events.pending_count += 1;
                self.events.pending_bytes += bytes;
            }
        }
    }

    fn observer_overflowed(&mut self) {
        let now = Instant::now();
        let wait = self.events.backoff.next(now);
        self.events.observer = None;
        let lagged = std::mem::take(&mut self.events.identities);
        tracing::warn!(
            cause = "event_feed_overflow",
            interests = lagged.len(),
            wait_ms = wait.as_millis() as u64,
            "local event subscription overflowed; ending its tracks"
        );
        for (session, id) in lagged {
            self.events.ready.remove(&id);
            self.events.observed_reads.remove(&session);
            self.events.discard_pending(&session);
            self.events
                .environment
                .subscriptions
                .remove(&self.epoch, &id);
            self.events.lagged.push(Lagged {
                session,
                id,
                due: now + wait,
            });
        }
        self.events.reopen_at = Some(now);
        self.reopen_observer();
    }

    fn reopen_observer(&mut self) {
        let now = Instant::now();
        if self.events.reopen_at.is_none_or(|due| due > now) {
            return;
        }
        if self.events.open_observer().is_err() {
            let wait = self
                .events
                .backoff
                .next(now)
                .max(Duration::from_millis(250));
            self.events.reopen_at = Some(now + wait);
            return;
        }
        self.events.reopen_at = None;
        for log in self.events.logs.values_mut() {
            log.dirty = true;
        }
    }

    fn end_lagged(&mut self) -> Result<(), Error> {
        let now = Instant::now();
        let mut index = 0;
        while index < self.events.lagged.len() {
            let lagged = &self.events.lagged[index];
            if lagged.due > now {
                index += 1;
                continue;
            }
            let track = format!("session/{}/live", lagged.session);
            let id = lagged.id.clone();
            let replaced = self.events.identities.contains_key(&lagged.session);
            if let Some(publisher) = (!replaced)
                .then(|| self.bound_tracks.remove(&track))
                .flatten()
            {
                publisher.end(PublishDoneCode::TooFarBehind, "subscription overflowed");
                for decision in self.machine.reset_track(&track, self.now()) {
                    if let Decision::Closed(close) = decision {
                        return Err(self.protocol_close(close.category));
                    }
                }
            } else if !(replaced && self.bound_tracks.contains_key(&track)) {
                let body = v5::frame::Body::StreamEnd(v5::StreamEnd {
                    subscription_id: id,
                });
                match self.machine.enqueue(
                    body.clone(),
                    self.reserve(v5::LedgerClass::Event, body),
                    self.now(),
                ) {
                    Ok(()) => {}
                    Err(ProtocolError::Limit) => {
                        index += 1;
                        continue;
                    }
                    Err(error) => return Err(super::protocol_error(error)),
                }
            }
            self.events.lagged.remove(index);
        }
        Ok(())
    }

    fn enqueue_observed(&mut self, session: &str, item: &Arc<Item>) -> Result<bool, Error> {
        let Some(id) = self.events.identities.get(session).cloned() else {
            return Ok(true);
        };
        if !self.events.ready.contains(&id) {
            return Ok(false);
        }
        let source_epoch = self
            .events
            .environment
            .services
            .identity
            .source_epoch
            .clone();
        let record = if matches!(
            &item.payload,
            Payload::Durable(event) if event.type_.as_str() == Some("session.shell.started.1")
        ) {
            match self.events.observed_reads.entry(session.into()) {
                Entry::Vacant(entry) => {
                    let item = item.clone();
                    let epoch = source_epoch.as_str().into();
                    let core = self.events.environment.services.core.clone();
                    entry.insert(Read::Pending(spawn_read_blocking(move || {
                        crate::connection::event_streams::event_record(&item, &epoch, core.as_ref())
                    })));
                    return Ok(false);
                }
                Entry::Occupied(entry) => match entry.get() {
                    Read::Pending(_) => return Ok(false),
                    Read::Ready(Ok(Ok(record))) => Ok(record.clone()),
                    Read::Ready(Ok(Err(error))) => Err(crate::message::Unrepresentable(error.0)),
                    Read::Ready(Err(_)) => Err(crate::message::Unrepresentable("shell metadata")),
                },
            }
        } else {
            crate::connection::event_streams::event_record(
                item,
                &source_epoch.as_str().into(),
                None,
            )
        };
        let record = match record {
            Ok(Some(record)) => record,
            Ok(None) => {
                self.events.observed_reads.remove(session);
                return Ok(true);
            }
            Err(error) => {
                tracing::warn!(
                    subscription = %id,
                    event_type = crate::connection::event_streams::item_type(item),
                    reason = error.0,
                    "remote event stream ended because an event has no wire shape"
                );
                return self.retire_interest(session);
            }
        };
        match self.machine.enqueue_event(
            record,
            EventMetadata {
                subscription_id: id,
                scope: v5::Scope {
                    target: Some(v5::scope::Target::Session(session.into())),
                },
                source_epoch: source_epoch.clone(),
                message_id: None,
                priority: v5::PriorityMode::Interactive,
            },
            self.now(),
        ) {
            Ok(()) => {
                self.events.observed_reads.remove(session);
                Ok(true)
            }
            Err(ProtocolError::Limit) => Ok(false),
            Err(error) => Err(super::protocol_error(error)),
        }
    }

    fn retire_interest(&mut self, session: &str) -> Result<bool, Error> {
        let Some(id) = self.events.identities.get(session).cloned() else {
            return Ok(true);
        };
        let body = v5::frame::Body::StreamEnd(v5::StreamEnd {
            subscription_id: id.clone(),
        });
        match self.machine.enqueue(
            body.clone(),
            self.reserve(v5::LedgerClass::Event, body),
            self.now(),
        ) {
            Ok(()) => {}
            Err(ProtocolError::Limit) => return Ok(false),
            Err(error) => return Err(super::protocol_error(error)),
        }
        self.events.identities.remove(session);
        self.events.ready.remove(&id);
        self.events.observed_reads.remove(session);
        self.events.discard_pending(session);
        self.events
            .environment
            .subscriptions
            .remove(&self.epoch, &id);
        Ok(true)
    }

    fn feed_logs(&mut self) -> Result<(), Error> {
        let core = self
            .events
            .environment
            .services
            .core
            .as_ref()
            .ok_or(Error::Setup)?;
        let epoch = self
            .events
            .environment
            .services
            .identity
            .source_epoch
            .clone();
        let now = self.now();
        let mut ended = Vec::new();
        for (id, log) in &mut self.events.logs {
            if !self.events.ready.contains(id) {
                continue;
            }
            if self.events.environment.subscriptions.ended(&self.epoch, id) == Some(true) {
                log.replay = Replay::Ending;
            }
            if matches!(log.replay, Replay::Reading(Read::Ready(_))) {
                let Replay::Reading(Read::Ready(page)) =
                    std::mem::replace(&mut log.replay, Replay::Ending)
                else {
                    unreachable!();
                };
                if let Some(page) = page.map_err(|_| local_fault("log_page_read"))?? {
                    log.replay = Replay::Page(page);
                }
            }
            if let Replay::Page(page) = &mut log.replay {
                while let Some(item) = page.records.front() {
                    let Some(record) = &item.record else {
                        log.after = item.seq;
                        page.records.pop_front();
                        continue;
                    };
                    match self.machine.enqueue_event(
                        record.clone(),
                        EventMetadata {
                            subscription_id: id.clone(),
                            scope: log.scope.clone(),
                            source_epoch: epoch.clone(),
                            message_id: None,
                            priority: v5::PriorityMode::Interactive,
                        },
                        now,
                    ) {
                        Ok(()) => {
                            if let Some(seq) = item.seq {
                                log.after = Some(seq);
                                log.created = record.created_ms;
                            }
                            page.records.pop_front();
                        }
                        Err(ProtocolError::Limit) => break,
                        Err(ProtocolError::UnsupportedVariant) => {
                            tracing::warn!(
                                subscription = %id,
                                sequence = item.seq,
                                "remote log stream ended because the event requires a track transfer"
                            );
                            log.replay = Replay::Ending;
                            break;
                        }
                        Err(error) => return Err(super::protocol_error(error)),
                    }
                }
                if let Replay::Page(page) = &log.replay
                    && page.records.is_empty()
                {
                    if page.synced && !log.follow {
                        log.replay = Replay::Ending;
                    } else {
                        log.dirty |= !page.synced;
                        log.replay = Replay::Idle;
                    }
                }
            }
            match log.replay {
                Replay::Idle if log.dirty => {
                    let core = core.clone();
                    let owner = log.owner.clone();
                    let epoch = epoch.clone();
                    let id = id.clone();
                    let after = log.after;
                    let created = log.created;
                    log.dirty = false;
                    log.replay = Replay::Reading(Read::Pending(spawn(async move {
                        let current =
                            crate::remote_derived::target::verify_recorded_async(&core, &owner.id)
                                .await
                                .map_err(|_| local_fault("feed_logs_failed"))?;
                        if current.parent_id != owner.parent_id
                            || current.location != owner.location
                            || current.project_id != owner.project_id
                        {
                            return Err(local_fault("feed_logs_failed"));
                        }
                        spawn_read_blocking(move || {
                            read_log(&core, &owner.id, after, created, &epoch, &id)
                        })
                        .await
                        .map_err(|_| local_fault("feed_logs_failed"))?
                    })));
                }
                Replay::Ending => ended.push(id.clone()),
                _ => {}
            }
        }
        for id in ended {
            let body = v5::frame::Body::StreamEnd(v5::StreamEnd {
                subscription_id: id.clone(),
            });
            match self.machine.enqueue(
                body.clone(),
                self.reserve(v5::LedgerClass::Event, body),
                self.now(),
            ) {
                Ok(()) => {}
                Err(ProtocolError::Limit) => continue,
                Err(error) => return Err(super::protocol_error(error)),
            }
            self.events.logs.remove(&id);
            self.events.ready.remove(&id);
            self.events
                .environment
                .subscriptions
                .remove(&self.epoch, &id);
        }
        Ok(())
    }
}

fn unavailable_log_interest(mut result: v5::Result) -> Result<v5::Result, Error> {
    let descriptor = ycoding_protocol::OPERATIONS
        .iter()
        .find(|operation| operation.operation_id == result.operation_id)
        .ok_or(Error::Incompatible)?;
    result.outcome = Some(v5::result::Outcome::Error(
        Failure::Unavailable("Session event interest is unavailable".into()).payload(descriptor),
    ));
    Ok(result)
}

fn read_log(
    core: &crate::Core,
    session: &session::Id,
    after: Option<i64>,
    created: i64,
    epoch: &str,
    subscription: &str,
) -> LogRead {
    let Ok(page) = core.sessions.log(session, after, LOG_PAGE) else {
        tracing::warn!(
            subscription,
            "remote event stream ended because its Session log could not be read"
        );
        return Ok(None);
    };
    let mut records = VecDeque::with_capacity(page.events.len());
    let source_epoch = epoch.into();
    for entry in &page.events {
        let event_type = entry.event.0.event_type.as_str().unwrap_or("unreadable");
        let versioned = format!("{event_type}.{}", entry.version);
        let record = if crate::log::excluded(&versioned) {
            None
        } else {
            let record = match crate::log::record(entry, session, &source_epoch) {
                Ok(record) => record,
                Err(error) => {
                    tracing::warn!(
                        subscription,
                        event_type,
                        reason = error.0,
                        "remote event stream ended because an event has no wire shape"
                    );
                    return Ok(None);
                }
            };
            Some(v5::EventRecord {
                event_id: record.event_id,
                created_ms: record.created_ms,
                durable: Some(v5::DurablePosition {
                    aggregate_id: convert::readable(session.as_lossless()),
                    sequence: record.seq,
                    version: record.version,
                }),
                event: v5::TypedPayload {
                    type_name: v5::SessionLogItem::full_name(),
                    payload: record.item.encode_to_vec(),
                },
            })
        };
        records.push_back(LogRecord {
            seq: Some(entry.seq),
            record,
        });
    }
    let synced = page.events.len() < LOG_PAGE;
    if synced {
        records.push_back(LogRecord {
            seq: None,
            record: Some(v5::EventRecord {
                event_id: format!("log-synced-{}", page.watermark.unwrap_or(-1)),
                created_ms: created,
                durable: Some(v5::DurablePosition {
                    aggregate_id: convert::readable(session.as_lossless()),
                    sequence: page.watermark.unwrap_or(0) as u64,
                    version: 1,
                }),
                event: v5::TypedPayload {
                    type_name: v5::SessionLogItem::full_name(),
                    payload: crate::log::synced(session, page.watermark, &source_epoch)
                        .encode_to_vec(),
                },
            }),
        });
    }
    Ok(Some(LogPage { records, synced }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Configuration, Core, Identity, LocalAuth, Services, SnapshotSettings};
    use std::{collections::VecDeque, path::PathBuf, time::Instant};
    use ycoding_core::{
        event_feed::{Data, Ephemeral, Feed, SUBSCRIBER_CAPACITY, ephemeral::Fragment},
        process::guardrails::{Limits, Settings},
        resources::agent,
        session::{execution, run_coordinator, store::Service as SessionStore},
        ycoding_schema::{
            DomainDecode, parse_json, schema::NonNegativeInt, session, session_message,
        },
        ycoding_store::{Metadata, Options, Store, native},
    };
    use ycoding_protocol::connection::{Budgets, Config, Connection};

    struct NoLocations;

    impl execution::Locations for NoLocations {
        fn get(
            &self,
            _: &session::Info,
        ) -> Result<Arc<dyn execution::Runner>, run_coordinator::Error> {
            Err(run_coordinator::Error::Closed)
        }
    }

    fn transfer(from: &mut Connection, to: &mut Connection) {
        let prepared = from.prepare_handoff(0).unwrap();
        let frame = prepared.frame().clone();
        let size = frame.encoded_len() as u64;
        from.handoff(prepared, size, 0).unwrap();
        let token = to.admit_incoming(size).unwrap();
        to.accept_incoming(&token, frame, 0).unwrap();
    }

    struct Fixture {
        driver: Driver,
        relay: Connection,
        feed: Feed,
        _store: Store,
    }

    fn fixture(budgets: Budgets, a_ready: bool) -> Fixture {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([9; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let execution = execution::Execution::install(
            SessionStore::new(client.clone()),
            Arc::new(NoLocations),
            ycoding_core::job::Jobs::new(),
            None,
        )
        .unwrap();
        let configuration = Configuration {
            agents: Arc::new(agent::Service::new(vec![])),
            publisher: Arc::new(|_| Ok(())),
            helpers: None,
            guardrails: Settings {
                workdir: "/synthetic".into(),
                custom: Arc::new(Vec::new),
                enabled: true,
                limits: Limits::default(),
            },
            snapshots: SnapshotSettings {
                git: Arc::new(ycoding_core::platform::git::Service::new(1024)),
                data: PathBuf::from("/synthetic"),
                enabled: false,
            },
        };
        let core = Core::new(
            client,
            execution,
            configuration,
            ycoding_core::generation_activity::Service::new(0, 0),
            PathBuf::from("/synthetic"),
        );
        let feed = core.events.clone();
        let environment = Arc::new(Environment {
            services: Services {
                identity: Identity {
                    version: "test".into(),
                    pid: 1,
                    source_epoch: "source".into(),
                },
                auth: LocalAuth::disabled(),
                cors: vec![],
                budgets: budgets.clone(),
                core: Some(core),
            },
            urls: vec![],
            subscriptions: Default::default(),
            uploads: Default::default(),
        });
        let config = |local_role, peer_role| Config {
            local_role,
            peer_role,
            source_epoch: "source".into(),
            connection_epoch: "epoch".into(),
            budgets: budgets.clone(),
            authorized_sessions: BTreeSet::new(),
            authorized_workspaces: BTreeSet::new(),
            reservation: None,
            event_types: BTreeSet::from([
                v5::PublicEvent::full_name(),
                v5::SessionLogItem::full_name(),
                v5::IndexNotice::full_name(),
            ]),
            tracks: false,
        };
        let mut machine = Connection::new(
            config(v5::PeerRole::Agent, v5::PeerRole::Relay),
            ycoding_protocol::OPERATIONS.clone(),
            0,
        )
        .unwrap();
        let mut relay = Connection::new(
            config(v5::PeerRole::Relay, v5::PeerRole::Agent),
            ycoding_protocol::OPERATIONS.clone(),
            0,
        )
        .unwrap();
        machine.start(0).unwrap();
        transfer(&mut machine, &mut relay);
        transfer(&mut relay, &mut machine);
        transfer(&mut machine, &mut relay);
        transfer(&mut relay, &mut machine);
        machine
            .update_relay_interests(
                v5::SubscriptionSnapshot {
                    client_id: "client".into(),
                    session_ids: vec!["ses_a".into(), "ses_b".into()],
                },
                0,
            )
            .unwrap();
        for (session, id) in [("ses_a", "sub_a"), ("ses_b", "sub_b")] {
            machine
                .register_relay_interest(session.into(), id.into(), "source".into(), 0)
                .unwrap();
        }
        let credential = crate::connector::Credential::new(
            "synthetic".into(),
            i64::MAX,
            "https://example.test".into(),
            "device".into(),
        );
        let enrolled =
            crate::connector::Enrolled::new("https://example.test", "device".into()).unwrap();
        let (track_stop, _) = see::sync::channel(false);
        let mut driver = Driver {
            machine,
            peer: credential.authenticate(&enrolled, 0).unwrap(),
            epoch: "epoch".into(),
            started: Instant::now(),
            work: BTreeMap::new(),
            responses: VecDeque::new(),
            response_turns: ycoding_protocol::connection::RequestTurns::default(),
            transfers: VecDeque::new(),
            active_transfers: BTreeMap::new(),
            next_transfer: 1,
            established: true,
            events: Interests::new(environment, Arc::new(maitake_sync::WaitQueue::new())),
            notifications: super::super::notifications::Notifications::new(),
            track_stop,
            dynamic_tracks: crate::tracks::DynamicTracks::default(),
            bound_tracks: BTreeMap::new(),
            presence_reported: false,
            hidden: false,
            index_watchers: Default::default(),
            watched_budgets: Default::default(),
        };
        driver.events.observer = Some(
            feed.subscribe_with_watermark(Scope::Global, None, || {})
                .unwrap()
                .0,
        );
        driver
            .events
            .identities
            .insert("ses_a".into(), "sub_a".into());
        driver
            .events
            .identities
            .insert("ses_b".into(), "sub_b".into());
        if a_ready {
            driver.events.ready.insert("sub_a".into());
        }
        driver.events.ready.insert("sub_b".into());
        Fixture {
            driver,
            relay,
            feed,
            _store: store,
        }
    }

    fn isolated(name: &str) -> bool {
        const CHILD: &str = "YCODING_CONNECTOR_EVENTS_TEST";
        if std::env::var(CHILD).as_deref() == Ok(name) {
            return true;
        }
        let path = format!("{}::{name}", module_path!());
        let test_name = path.split_once("::").unwrap().1;
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test_name, "--nocapture"])
            .env(CHILD, name)
            .output()
            .unwrap();
        assert!(
            result.status.success()
                && String::from_utf8_lossy(&result.stdout).contains("running 1 test"),
            "child test failed:\n{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        false
    }

    fn publish(feed: &Feed, session: &str, event: &str, delta: &str) {
        let id = session::Id::new(session).unwrap();
        feed.publish(Ephemeral {
            id: event.into(),
            created: 0,
            session: Some(id.clone()),
            location: None,
            metadata: None,
            data: Data::SessionTextDelta(Box::new(Fragment {
                session_id: id,
                assistant_message_id: session_message::Id::new("msg_test").unwrap(),
                ordinal: NonNegativeInt::new(0).unwrap(),
                delta: delta.into(),
            })),
        });
    }

    fn next_event(driver: &mut Driver) -> (String, Vec<String>) {
        let now = driver.now();
        let prepared = driver
            .machine
            .prepare_handoff(now)
            .expect("event must be queued");
        let Some(v5::frame::Body::EventBatch(batch)) = &prepared.frame().body else {
            panic!("event batch expected")
        };
        let result = (
            batch.subscription_id.clone(),
            batch
                .events
                .iter()
                .map(|event| event.event_id.clone())
                .collect(),
        );
        let bytes = prepared.frame().encoded_len() as u64;
        driver.machine.handoff(prepared, bytes, now).unwrap();
        result
    }

    fn budgets() -> Budgets {
        Budgets {
            interactive_coalesce_ms: 0,
            ..Budgets::default()
        }
    }

    #[test]
    fn transport_audit_connector_cancel_after_end_enqueue_releases_transfer_owner() {
        if !isolated("transport_audit_connector_cancel_after_end_enqueue_releases_transfer_owner") {
            return;
        }
        let mut fixture = fixture(budgets(), true);
        let relay = &mut fixture.relay;
        let driver = &mut fixture.driver;
        let op = ycoding_protocol::OPERATIONS
            .iter()
            .find(|op| op.diagnostic_name == "workspace.list")
            .unwrap();
        let id = relay
            .request(
                op.operation_id,
                v5::Scope {
                    target: Some(v5::scope::Target::Machine(v5::Empty {})),
                },
                v5::WorkspaceListRequest {
                    payload: Default::default(),
                }
                .encode_to_vec(),
                256,
                0,
            )
            .unwrap();
        transfer(relay, &mut driver.machine);
        assert_eq!(driver.machine.stats().pending_requests, 1);
        let body = v5::WorkspaceListResult {
            data: v5::WorkspaceListResultData {
                items: (0..100)
                    .map(|i| v5::ConnectorWorkspace {
                        id: convert::text(&format!("wsp_{i}")),
                        project_id: convert::text("prj_fixture"),
                        directory: convert::text("/fixture"),
                        workspace_id: None,
                        name: Some(convert::text(&"x".repeat(800))),
                        branch: None,
                    })
                    .collect(),
            },
        }
        .encode_to_vec();
        let pieces = body
            .len()
            .div_ceil(ycoding_protocol::limits::BULK_PIECE_BYTES as usize);
        assert!(pieces > 1);
        driver
            .push_transfer(crate::Bulk {
                request_id: id.clone(),
                operation_id: op.operation_id,
                type_name: op.result_type.clone(),
                body,
                content_kind: v5::ContentKind::TypedMessage,
            })
            .unwrap();
        for _ in 0..pieces + 2 {
            driver.feed_transfers().unwrap();
        }
        assert!(driver.machine.stats().queued_bytes[2] > 0);
        let now = driver.now();
        relay.cancel_request(&id, now).unwrap();
        let prepared = relay.prepare_handoff(now).unwrap();
        let frame = prepared.frame().clone();
        let bytes = frame.encoded_len() as u64;
        relay.handoff(prepared, bytes, now).unwrap();
        let token = driver.machine.admit_incoming(bytes).unwrap();
        let decisions = driver.machine.accept_incoming(&token, frame, now).unwrap();
        let [ycoding_protocol::connection::Decision::CancelWork { target, .. }] =
            decisions.as_slice()
        else {
            panic!("expected cancellation of the relay request")
        };
        driver.cancel(target);
        assert_eq!(driver.machine.stats().pending_requests, 0);
        assert_eq!(driver.machine.stats().queued_bytes[2], 0);
        assert!(driver.transfers.is_empty());
        assert!(driver.active_transfers.is_empty());
        assert!(!driver.machine.is_closed());
    }

    #[compio::test]
    async fn observed_event_starts_log_replay_without_blocking_sibling_events() {
        if !isolated("observed_event_starts_log_replay_without_blocking_sibling_events") {
            return;
        }
        let mut fixture = fixture(budgets(), true);
        let owner = session::Info::decode(&parse_json(r#"{"id":"ses_a","projectID":"prj_a","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},"time":{"created":1,"updated":1},"title":"Synthetic","location":{"directory":"/synthetic"}}"#).unwrap()).unwrap();
        fixture.driver.events.logs.insert(
            "log_a".into(),
            Log {
                session: session::Id::new("ses_a").unwrap(),
                owner,
                scope: v5::Scope {
                    target: Some(v5::scope::Target::Session("ses_a".into())),
                },
                after: None,
                follow: true,
                dirty: false,
                created: 0,
                replay: Replay::Idle,
            },
        );
        fixture.driver.events.ready.insert("log_a".into());
        publish(&fixture.feed, "ses_a", "event_a", "delta");
        fixture.driver.feed_events().unwrap();
        assert_eq!(
            next_event(&mut fixture.driver),
            ("sub_a".into(), vec!["event_a".into()])
        );
        let log = fixture.driver.events.logs.get_mut("log_a").unwrap();
        let Replay::Reading(Read::Pending(job)) = std::mem::replace(&mut log.replay, Replay::Idle)
        else {
            panic!("the observed event must start a replay worker");
        };
        let (release, gate) = futures_channel::oneshot::channel();
        fixture.driver.events.logs.get_mut("log_a").unwrap().replay =
            Replay::Reading(Read::Pending(ycoding_core::exec::spawn_local(async move {
                gate.await.unwrap();
                job.await.unwrap()
            })));
        publish(&fixture.feed, "ses_b", "event_b", "independent");
        fixture.driver.feed_events().unwrap();
        assert_eq!(
            next_event(&mut fixture.driver),
            ("sub_b".into(), vec!["event_b".into()])
        );
        assert!(matches!(
            fixture.driver.events.logs["log_a"].replay,
            Replay::Reading(Read::Pending(_))
        ));
        release.send(()).unwrap();
        ycoding_core::exec::timeout(
            std::time::Duration::from_secs(2),
            fixture.driver.events.read_ready(),
        )
        .await
        .unwrap();
        assert!(matches!(
            fixture.driver.feed_events(),
            Err(Error::Transport)
        ));
    }

    #[test]
    fn unready_session_does_not_block_other_session() {
        if !isolated("unready_session_does_not_block_other_session") {
            return;
        }
        let mut fixture = fixture(budgets(), false);
        publish(&fixture.feed, "ses_a", "a_first", "first");
        publish(&fixture.feed, "ses_b", "b_first", "other");
        publish(&fixture.feed, "ses_a", "a_second", "second");
        fixture.driver.feed_events().unwrap();
        assert_eq!(
            next_event(&mut fixture.driver),
            ("sub_b".into(), vec!["b_first".into()])
        );
        fixture.driver.events.ready.insert("sub_a".into());
        fixture.driver.feed_events().unwrap();
        assert_eq!(
            next_event(&mut fixture.driver),
            ("sub_a".into(), vec!["a_first".into()])
        );
        assert_eq!(
            next_event(&mut fixture.driver),
            ("sub_a".into(), vec!["a_second".into()])
        );
    }

    #[test]
    fn limited_large_event_does_not_block_fitting_event() {
        if !isolated("limited_large_event_does_not_block_fitting_event") {
            return;
        }
        let mut limits = budgets();
        limits.event_queue_bytes = 4096;
        let mut fixture = fixture(limits, true);
        publish(&fixture.feed, "ses_b", "b_fill", &"x".repeat(2500));
        publish(&fixture.feed, "ses_a", "a_first", &"x".repeat(2500));
        publish(&fixture.feed, "ses_b", "b_small", "small");
        publish(&fixture.feed, "ses_a", "a_second", "second");
        fixture.driver.feed_events().unwrap();
        assert_eq!(
            next_event(&mut fixture.driver),
            ("sub_b".into(), vec!["b_fill".into()])
        );
        assert_eq!(
            next_event(&mut fixture.driver),
            ("sub_b".into(), vec!["b_small".into()])
        );
        fixture.driver.feed_events().unwrap();
        assert_eq!(
            next_event(&mut fixture.driver),
            ("sub_a".into(), vec!["a_first".into()])
        );
        assert_eq!(
            next_event(&mut fixture.driver),
            ("sub_a".into(), vec!["a_second".into()])
        );
    }

    #[test]
    fn pending_bytes_retire_stalled_interest_before_item_limit() {
        if !isolated("pending_bytes_retire_stalled_interest_before_item_limit") {
            return;
        }
        let mut fixture = fixture(budgets(), false);
        let delta = "q".repeat(128 * 1024);
        for index in 0..257 {
            publish(&fixture.feed, "ses_a", &format!("a_{index}"), &delta);
            fixture.driver.feed_events().unwrap();
        }
        assert!(!fixture.driver.events.identities.contains_key("ses_a"));
        assert_eq!(fixture.driver.events.pending_count, 0);
        publish(&fixture.feed, "ses_b", "b_after_pressure", "ok");
        fixture.driver.feed_events().unwrap();
        assert!(matches!(
            next_body(&mut fixture.driver),
            v5::frame::Body::StreamEnd(_)
        ));
        assert_eq!(
            next_event(&mut fixture.driver),
            ("sub_b".into(), vec!["b_after_pressure".into()])
        );
    }

    #[test]
    fn pending_overflow_retires_stalled_session_and_keeps_sibling_delivering() {
        if !isolated("pending_overflow_retires_stalled_session_and_keeps_sibling_delivering") {
            return;
        }
        let mut fixture = fixture(budgets(), false);
        for chunk in 0..SUBSCRIBER_CAPACITY / 256 {
            for index in 0..256 {
                publish(&fixture.feed, "ses_a", &format!("a_{chunk}_{index}"), "x");
            }
            fixture.driver.feed_events().unwrap();
        }
        publish(&fixture.feed, "ses_a", "overflow", "x");
        publish(&fixture.feed, "ses_b", "b_still_live", "ok");
        fixture.driver.feed_events().unwrap();
        assert_eq!(fixture.driver.events.pending_count, 0);
        assert!(!fixture.driver.events.pending.contains_key("ses_a"));
        assert!(!fixture.driver.events.identities.contains_key("ses_a"));
        assert!(fixture.driver.events.identities.contains_key("ses_b"));
        assert_eq!(
            next_body(&mut fixture.driver),
            v5::frame::Body::StreamEnd(v5::StreamEnd {
                subscription_id: "sub_a".into(),
            })
        );
        assert_eq!(
            next_event(&mut fixture.driver),
            ("sub_b".into(), vec!["b_still_live".into()])
        );
    }

    fn next_body(driver: &mut Driver) -> v5::frame::Body {
        let now = driver.now();
        let prepared = driver
            .machine
            .prepare_handoff(now)
            .expect("frame must be queued");
        let body = prepared.frame().body.clone().expect("frame body expected");
        let bytes = prepared.frame().encoded_len() as u64;
        driver.machine.handoff(prepared, bytes, now).unwrap();
        body
    }

    fn unrepresentable_durable_item(session: &str, id: &str, seq: i64) -> Item {
        Item {
            position: seq as u64,
            payload: Payload::Durable(ycoding_core::ycoding_store::session::Event {
                id: id.into(),
                aggregate_id: session.into(),
                seq,
                created: 42,
                type_: "session.future.99".into(),
                data: parse_json(&format!(r#"{{"sessionID":"{session}"}}"#)).unwrap(),
            }),
        }
    }

    #[test]
    fn unrepresentable_observed_event_ends_only_its_interest_and_keeps_sibling_delivering() {
        if !isolated(
            "unrepresentable_observed_event_ends_only_its_interest_and_keeps_sibling_delivering",
        ) {
            return;
        }
        let mut fixture = fixture(budgets(), true);
        let bad = Arc::new(unrepresentable_durable_item("ses_a", "evt_future_a", 1));
        assert!(fixture.driver.enqueue_observed("ses_a", &bad).unwrap());
        assert!(!fixture.driver.events.identities.contains_key("ses_a"));
        assert!(!fixture.driver.events.ready.contains("sub_a"));
        assert_eq!(
            next_body(&mut fixture.driver),
            v5::frame::Body::StreamEnd(v5::StreamEnd {
                subscription_id: "sub_a".into(),
            })
        );
        publish(&fixture.feed, "ses_a", "a_ignored_after_end", "ignored");
        publish(&fixture.feed, "ses_b", "b_after_a_ended", "still live");
        fixture.driver.feed_events().unwrap();
        assert_eq!(
            next_event(&mut fixture.driver),
            ("sub_b".into(), vec!["b_after_a_ended".into()])
        );
    }

    #[test]
    fn queued_unrepresentable_event_retires_pending_interest_without_breaking_sibling() {
        if !isolated(
            "queued_unrepresentable_event_retires_pending_interest_without_breaking_sibling",
        ) {
            return;
        }
        let mut fixture = fixture(budgets(), false);
        let item = Arc::new(unrepresentable_durable_item(
            "ses_a",
            "evt_pending_future_a",
            1,
        ));
        let bytes = item.retained_bytes();
        fixture
            .driver
            .events
            .pending
            .insert("ses_a".into(), VecDeque::from([(item, bytes)]));
        fixture.driver.events.pending_bytes = bytes;
        fixture.driver.events.pending_count = 1;
        fixture.driver.events.ready.insert("sub_a".into());
        publish(&fixture.feed, "ses_b", "b_while_a_retires", "still live");
        fixture.driver.feed_events().unwrap();
        assert_eq!(fixture.driver.events.pending_count, 0);
        assert!(!fixture.driver.events.pending.contains_key("ses_a"));
        assert!(!fixture.driver.events.identities.contains_key("ses_a"));
        assert_eq!(
            next_body(&mut fixture.driver),
            v5::frame::Body::StreamEnd(v5::StreamEnd {
                subscription_id: "sub_a".into(),
            })
        );
        assert_eq!(
            next_event(&mut fixture.driver),
            ("sub_b".into(), vec!["b_while_a_retires".into()])
        );
    }

    #[test]
    fn overflowed_feed_ends_its_tracks_and_a_new_interest_on_the_same_connection_delivers() {
        if !isolated(
            "overflowed_feed_ends_its_tracks_and_a_new_interest_on_the_same_connection_delivers",
        ) {
            return;
        }
        let mut fixture = fixture(budgets(), true);
        fixture.driver.events.source = Some(fixture.feed.clone());
        for index in 0..=SUBSCRIBER_CAPACITY {
            publish(&fixture.feed, "ses_a", &format!("overflow_{index}"), "x");
        }
        fixture.driver.feed_events().unwrap();
        fixture.driver.feed_events().unwrap();
        let mut ended = [
            next_body(&mut fixture.driver),
            next_body(&mut fixture.driver),
        ]
        .map(|body| match body {
            v5::frame::Body::StreamEnd(end) => end.subscription_id,
            body => panic!("unexpected {body:?}"),
        });
        ended.sort();
        assert_eq!(ended, ["sub_a", "sub_b"]);
        assert!(fixture.driver.events.identities.is_empty());
        assert!(fixture.driver.events.observer.is_some());
        fixture
            .driver
            .register_interest("ses_b".into(), "sub_b2".into())
            .unwrap();
        assert!(matches!(
            next_body(&mut fixture.driver),
            v5::frame::Body::Control(v5::Control {
                kind: Some(v5::control::Kind::ResyncRequired(_))
            })
        ));
        fixture.driver.events.ready.insert("sub_b2".into());
        publish(&fixture.feed, "ses_b", "after_resubscribe", "ok");
        fixture.driver.feed_events().unwrap();
        assert_eq!(
            next_event(&mut fixture.driver),
            ("sub_b2".into(), vec!["after_resubscribe".into()])
        );
    }

    #[test]
    fn repeated_feed_overflow_delays_the_track_end_and_delivers_nothing_past_the_gap() {
        if !isolated(
            "repeated_feed_overflow_delays_the_track_end_and_delivers_nothing_past_the_gap",
        ) {
            return;
        }
        let mut fixture = fixture(budgets(), true);
        fixture.driver.events.source = Some(fixture.feed.clone());
        fixture.driver.events.backoff.next(Instant::now());
        for index in 0..=SUBSCRIBER_CAPACITY {
            publish(&fixture.feed, "ses_a", &format!("overflow_{index}"), "x");
        }
        fixture.driver.feed_events().unwrap();
        publish(&fixture.feed, "ses_a", "after_gap", "x");
        fixture.driver.feed_events().unwrap();
        assert!(fixture.driver.events.lag_deadline().is_some());
        assert_eq!(fixture.driver.events.lagged.len(), 2);
        assert_eq!(fixture.driver.events.pending_count, 0);
    }
}
