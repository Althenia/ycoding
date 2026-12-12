use super::*;
use std::time::Instant;
use ycoding_core::{exec, session::execution::Execution};

const RESULT_WINDOW: Duration = Duration::from_secs(2);
const MAX_BATCH_BYTES: usize = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Profile {
    Supervisor,
    Decisions,
    Milestones,
    Verbose,
}

impl Profile {
    const ALL: [Self; 4] = [
        Self::Supervisor,
        Self::Decisions,
        Self::Milestones,
        Self::Verbose,
    ];

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Supervisor => "supervisor",
            Self::Decisions => "decisions",
            Self::Milestones => "milestones",
            Self::Verbose => "verbose",
        }
    }

    pub(super) fn parse(value: Option<&JsonValue>) -> Option<Self> {
        if value.is_none() {
            return Some(Self::Supervisor);
        }
        Self::ALL
            .into_iter()
            .find(|profile| Some(profile.name()) == text(value))
    }

    pub(super) fn schema() -> JsonValue {
        ObjectEncoder::new()
            .field("type", "string")
            .field(
                "enum",
                &Self::ALL.map(|p| LosslessString::from(p.name())).to_vec(),
            )
            .field("default", Self::Supervisor.name())
            .finish()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Verbose,
    Decision,
    Urgent,
    Result,
    CheckReply,
}

fn classify(
    profile: Profile,
    direct: bool,
    event: &MappedEvent,
    view: &Presentation,
) -> Option<Kind> {
    if profile == Profile::Verbose {
        return Some(Kind::Verbose);
    }
    let watched = direct || event.parent_session_id.is_none();
    let milestones = profile == Profile::Milestones;
    match (event.name, event.state.as_str()) {
        ("session.task.updated", "question_asked") | (_, "pending" | "deferred" | "escalated")
            if view.actionable =>
        {
            Some(Kind::Decision)
        }
        ("coordination.updated", _) if view.actionable => Some(Kind::Urgent),
        _ if profile == Profile::Decisions => None,
        ("session.completed", _) if event.reason.as_deref() == Some("work_completed") => {
            watched.then_some(Kind::Result)
        }
        ("session.completed", _) if direct => Some(Kind::CheckReply),
        ("session.error", "interrupted") if event.reason.as_deref() == Some("superseded") => None,
        ("session.error", _) if watched => Some(Kind::Urgent),
        ("session.autonomy.updated", "stalled" | "exhausted" | "failed") if watched => {
            Some(Kind::Urgent)
        }
        ("session.task.updated", "failed" | "lost" | "blocked") if watched || milestones => {
            Some(Kind::Urgent)
        }
        ("session.task.updated", "completed") if milestones || direct => Some(Kind::Result),
        ("coordination.updated", _) if milestones && view.milestone => Some(Kind::Result),
        _ => None,
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Key {
    session: String,
    kind: &'static str,
    identity: String,
}

#[derive(Clone)]
struct Wake {
    delegation: Option<delegation::Route>,
    key: Key,
    kind: Kind,
    owners: Vec<String>,
    client_id: String,
    body: String,
    ready: Instant,
    request: Option<String>,
    item: Option<String>,
}

impl Wake {
    fn new(sub: &SubscriptionEntry, kind: Kind, event: &MappedEvent, view: &Presentation) -> Self {
        let mut presentation = view.clone();
        let session = event.session_id.clone().unwrap_or_default();
        let mut key = Key {
            session,
            kind: "source",
            identity: event.source_id.clone(),
        };
        match kind {
            Kind::Decision => {
                key.kind = if event.state == "deferred" {
                    "review"
                } else {
                    "request"
                };
                if let Some(id) = event.item_id.as_ref().or(event.request_id.as_ref()) {
                    key.identity.clone_from(id);
                }
            }
            Kind::Result if event.name == "session.completed" => {
                presentation.change = "verified complete".into();
                key.kind = "work";
            }
            Kind::CheckReply => presentation.change = "reply available".into(),
            Kind::Result if event.name == "session.task.updated" => {
                presentation.next = Some("inspect it with session_family_activity.".into());
                key.kind = "task";
            }
            Kind::Result if event.name == "coordination.updated" => {
                presentation.next = Some("open the board with coordination_board.".into());
            }
            Kind::Urgent if event.name == "session.autonomy.updated" => {
                key.kind = "goal";
                key.identity = format!("{}:{:?}:{:?}", event.state, event.category, event.reason);
            }
            Kind::Urgent if event.name == "session.error" => key.kind = "error",
            _ => {}
        }
        let mut body = presentation.with_references(event, sub.next_seq);
        let client_id = if let Some(route) = &sub.delegation {
            body.push_str(&format!(
                "\nDelegation: {} · Session {}",
                route.task(),
                route.session()
            ));
            format!(
                "evw-{}",
                ycoding_core::session::prompt_cache::sha256(&format!(
                    "{}:{}:{}",
                    route.task(),
                    key.kind,
                    key.identity
                ))
            )
        } else {
            format!("evw-{}-{}", sub.id, sub.next_seq)
        };
        Self {
            delegation: sub.delegation.clone(),
            key,
            kind,
            owners: vec![sub.id.clone()],
            client_id,
            body,
            ready: Instant::now()
                + if kind == Kind::Result {
                    RESULT_WINDOW
                } else {
                    Duration::ZERO
                },
            request: event.request_id.clone(),
            item: event.item_id.clone(),
        }
    }

    fn pending(&self, reader: &PendingReader) -> bool {
        if self.kind != Kind::Decision || (self.request.is_none() && self.item.is_none()) {
            return true;
        }
        reader(Some(&self.key.session), false, &default_subscribe_events())
            .iter()
            .any(|p| {
                p.session_id == self.key.session
                    && (Some(&p.request_id) == self.request.as_ref()
                        || Some(&p.request_id) == self.item.as_ref())
            })
    }
}

pub(super) struct ThreadQueue {
    pending: VecDeque<Wake>,
    recent: VecDeque<Key>,
    notify: async_channel::Sender<()>,
    _worker: exec::TaskHandle<()>,
}

impl ThreadQueue {
    pub(super) fn new(
        inner: &Arc<RouterInner>,
        thread: String,
        messenger: Arc<dyn DotMessenger>,
    ) -> Self {
        let (notify, rx) = async_channel::bounded(1);
        let worker = exec::spawn(run(Arc::downgrade(inner), thread, messenger, rx));
        Self {
            pending: VecDeque::new(),
            recent: VecDeque::new(),
            notify,
            _worker: worker,
        }
    }

    pub(super) fn unsubscribe(&mut self, id: &str) {
        self.pending.retain_mut(|wake| {
            wake.owners.retain(|owner| owner != id);
            !wake.owners.is_empty()
        });
    }

    pub(super) fn observe(&mut self, event: &MappedEvent) {
        if matches!(
            event.state.as_str(),
            "resolved" | "cancelled" | "question_answered" | "question_timed_out" | "deferred"
        ) {
            self.pending.retain(|wake| {
                wake.kind != Kind::Decision
                    || Some(&wake.key.session) != event.session_id.as_ref()
                    || (event.state == "deferred" && wake.key.kind == "review")
                    || !(wake.request.is_some() && wake.request == event.request_id
                        || wake.item.is_some() && wake.item == event.item_id)
            });
        }
        if event.name == "session.progress"
            || event.name == "session.autonomy.updated" && event.state == "waiting"
        {
            let stale = |key: &Key| {
                Some(&key.session) == event.session_id.as_ref()
                    && (key.kind == "goal"
                        || event.name == "session.progress"
                            && matches!(key.kind, "error" | "reply"))
            };
            self.recent.retain(|key| {
                !stale(key)
                    && !(event.name == "session.progress"
                        && key.kind == "work"
                        && Some(&key.session) == event.session_id.as_ref())
            });
            self.pending.retain(|wake| !stale(&wake.key));
        }
    }

    pub(super) fn route(
        &mut self,
        inner: &Arc<RouterInner>,
        sub: &mut SubscriptionEntry,
        profile: Profile,
        event: &MappedEvent,
        view: &Presentation,
    ) {
        let direct = event.session_id.is_some() && sub.fingerprint.session_id == event.session_id;
        let Some(kind) = classify(profile, direct, event, view) else {
            sub.stats.suppressed += 1;
            return;
        };
        let mut wake = Wake::new(sub, kind, event, view);
        if kind == Kind::CheckReply {
            let weak = Arc::downgrade(inner);
            let Some(client) = inner.store_client.get().cloned() else {
                sub.stats.suppressed += 1;
                return;
            };
            let sessions = inner.sessions.clone();
            let session = wake.key.session.clone();
            let success = event.source_id.clone();
            sub.reply_check = Some(exec::spawn(async move {
                if let (Some(execution), Ok(id)) =
                    (Execution::global(), session::Id::new(session.as_str()))
                {
                    execution.await_idle(&id).await;
                }
                let reply = exec::spawn_blocking(move || {
                    reply::ordinary(&sessions, &client, &session, &success)
                })
                .await;
                let Some(inner) = weak.upgrade() else { return };
                let mut state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                let RouterState {
                    threads,
                    subscriptions,
                    ..
                } = &mut *state;
                let Some(sub) = subscriptions.get_mut(&wake.owners[0]) else {
                    return;
                };
                let Ok(Some(id)) = reply else {
                    sub.stats.suppressed += 1;
                    return;
                };
                let SubscriptionDelivery::DotThread {
                    resolved_thread_id, ..
                } = &sub.fingerprint.delivery
                else {
                    return;
                };
                if let Some(queue) = threads.get_mut(resolved_thread_id) {
                    wake.kind = Kind::Result;
                    wake.key.kind = "reply";
                    wake.key.identity = id;
                    wake.ready = Instant::now() + RESULT_WINDOW;
                    queue.push(sub, wake);
                }
            }));
            return;
        }
        if direct
            && (event.name == "session.completed"
                || event.name == "session.task.updated" && event.state == "completed")
        {
            sub.reply_check = None;
        }
        if kind != Kind::Verbose && event.name == "session.task.updated" {
            let alias = match event.state.as_str() {
                "completed" => Some("work"),
                "failed" | "lost" => Some("error"),
                _ => None,
            };
            if let Some(alias) = alias
                && let Some(key) = self
                    .pending
                    .iter()
                    .map(|p| &p.key)
                    .chain(&self.recent)
                    .rev()
                    .find(|key| key.session == wake.key.session && key.kind == alias)
            {
                wake.key = key.clone();
            }
        }
        self.push(sub, wake);
    }

    fn push(&mut self, sub: &mut SubscriptionEntry, wake: Wake) {
        if wake.key.kind == "task" {
            self.pending
                .retain(|p| p.key.kind != "reply" || p.key.session != wake.key.session);
        }
        if let Some(other) = self.pending.iter_mut().find(|p| p.key == wake.key) {
            if !other.owners.contains(&sub.id) {
                other.owners.push(sub.id.clone());
            }
            sub.stats.coalesced += 1;
            return;
        }
        if self.recent.contains(&wake.key) {
            sub.stats.suppressed += 1;
            return;
        }
        if self.pending.len() >= SUBSCRIPTION_QUEUE_CAPACITY {
            sub.last_error = Some("delivery queue full".into());
            return;
        }
        if matches!(wake.kind, Kind::Decision | Kind::Urgent) {
            let index = self
                .pending
                .iter()
                .position(|entry| entry.kind == Kind::Result)
                .unwrap_or(self.pending.len());
            self.pending.insert(index, wake);
        } else {
            self.pending.push_back(wake);
        }
        let _ = self.notify.try_send(());
    }

    fn batch(&self) -> Vec<Wake> {
        let mut bytes = 0;
        self.pending
            .iter()
            .take_while(|wake| {
                if bytes > 0
                    && (wake.kind == Kind::Verbose
                        || wake.delegation.is_some()
                        || self.pending[0].delegation.is_some()
                        || self.pending[0].kind == Kind::Verbose
                        || bytes + wake.body.len() + 2 > MAX_BATCH_BYTES)
                {
                    return false;
                }
                bytes += wake.body.len() + 2;
                true
            })
            .cloned()
            .collect()
    }
}

fn payload(thread: &str, batch: &[Wake]) -> JsonValue {
    let body = batch
        .iter()
        .map(|w| w.body.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    ObjectEncoder::new()
        .field(
            "params",
            &ObjectEncoder::new().field("threadID", thread).finish(),
        )
        .field(
            "payload",
            &ObjectEncoder::new()
                .field("text", body.as_str())
                .field("clientMessageID", batch[0].client_id.as_str())
                .field("mode", "queue")
                .finish(),
        )
        .finish()
}

async fn recheck(inner: &RouterInner, thread: &str, batch: &mut Vec<Wake>) {
    let mut stale = BTreeSet::new();
    if let Some(reader) = inner.pending_reader.get().cloned()
        && batch.iter().any(|w| w.kind == Kind::Decision)
    {
        let checks = batch.clone();
        stale = exec::spawn_blocking(move || {
            checks
                .into_iter()
                .filter(|w| !w.pending(&reader))
                .map(|w| w.client_id)
                .collect::<BTreeSet<_>>()
        })
        .await
        .unwrap_or_default();
    }
    let mut state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let RouterState {
        threads,
        subscriptions,
        ..
    } = &mut *state;
    let Some(queue) = threads.get_mut(thread) else {
        batch.clear();
        return;
    };
    queue.pending.retain(|w| {
        if !stale.contains(&w.client_id) {
            return true;
        }
        if let Some(sub) = subscriptions.get_mut(&w.owners[0]) {
            sub.stats.suppressed += 1;
        }
        false
    });
    batch.retain(|w| queue.pending.iter().any(|p| p.client_id == w.client_id));
}

fn finish(inner: &RouterInner, thread: &str, batch: &[Wake], outcome: DeliveryOutcome) {
    let now = crate::ids::now_millis();
    let mut state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let RouterState {
        threads,
        subscriptions,
        ..
    } = &mut *state;
    let Some(queue) = threads.get_mut(thread) else {
        return;
    };
    let mut sent = false;
    for wake in batch {
        if let Some(index) = queue
            .pending
            .iter()
            .position(|p| p.client_id == wake.client_id)
        {
            let entry = queue.pending.remove(index).unwrap();
            if matches!(
                outcome,
                DeliveryOutcome::Delivered(_) | DeliveryOutcome::Unknown
            ) {
                queue.recent.push_back(entry.key);
                if queue.recent.len() > MAX_RECENT_DEDUP_KEYS {
                    queue.recent.pop_front();
                }
            }
            if let Some(sub) = subscriptions.get_mut(&entry.owners[0]) {
                match &outcome {
                    DeliveryOutcome::Delivered(admission) => {
                        if sent {
                            sub.stats.coalesced += 1;
                        } else {
                            sub.stats.admitted(*admission, now);
                        }
                        sub.last_error = None;
                    }
                    DeliveryOutcome::Unknown => {
                        if sent {
                            sub.stats.coalesced += 1;
                        } else {
                            sub.stats.admission_unknown(now);
                        }
                        sub.last_error = Some("delivery admission unknown".into());
                    }
                    DeliveryOutcome::Failed(err)
                    | DeliveryOutcome::Rejected(err)
                    | DeliveryOutcome::Busy(err) => sub.last_error = Some(err.clone()),
                }
                sent = true;
            }
        }
    }
}

async fn run(
    weak: std::sync::Weak<RouterInner>,
    thread: String,
    messenger: Arc<dyn DotMessenger>,
    rx: async_channel::Receiver<()>,
) {
    let mut idle = messenger.subscribe_turn_idle();
    let mut busy = 0usize;
    loop {
        let Some(inner) = weak.upgrade() else { return };
        let mut batch = {
            let state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(queue) = state.threads.get(&thread) else {
                return;
            };
            queue.batch()
        };
        let Some(ready) = batch.iter().map(|w| w.ready).min() else {
            drop(inner);
            if rx.recv().await.is_err() {
                return;
            }
            continue;
        };
        if let Some(delay) = ready.checked_duration_since(Instant::now()) {
            drop(inner);
            let _ = exec::timeout(delay, rx.recv()).await;
            continue;
        }
        recheck(&inner, &thread, &mut batch).await;
        if batch.is_empty() {
            continue;
        }
        let input = payload(&thread, &batch);
        let mut delays = inner.retry_delays.iter();
        loop {
            let delegated = batch[0].delegation.as_ref();
            let kind = batch[0].key.kind;
            if let Some(route) = delegated {
                match route.checkpoint(&inner, kind, "sending").await {
                    Ok(true) if route.current(&inner) => {}
                    Err(_) => {
                        exec::sleep(Duration::from_secs(2)).await;
                        break;
                    }
                    _ => {
                        finish(
                            &inner,
                            &thread,
                            &batch,
                            DeliveryOutcome::Rejected("Delegation retired".into()),
                        );
                        break;
                    }
                }
            }
            if let Some(receiver) = idle.as_mut() {
                while receiver.try_recv().is_ok() {}
            }
            let outcome = classify_send_result(
                messenger
                    .call(conversation::Operation::Send, input.clone())
                    .await,
            );
            if let Some(route) = delegated
                && matches!(kind, "work" | "reply" | "error")
            {
                let state = match &outcome {
                    DeliveryOutcome::Busy(_) | DeliveryOutcome::Failed(_) => "watching",
                    DeliveryOutcome::Unknown => "unknown",
                    DeliveryOutcome::Rejected(_) => "rejected",
                    DeliveryOutcome::Delivered(_) => "delivered",
                };
                if route.checkpoint(&inner, kind, state).await.is_err() {
                    tracing::warn!("Dots delegation delivery checkpoint unavailable");
                }
                if state != "watching" {
                    finish(&inner, &thread, &batch, outcome);
                    inner
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove_subscription(route.task());
                    break;
                }
            }
            match outcome {
                DeliveryOutcome::Busy(error) => {
                    if let Some(sub) = inner
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .subscriptions
                        .get_mut(&batch[0].owners[0])
                    {
                        sub.last_error = Some(error);
                    }
                    let delay = inner
                        .retry_delays
                        .get(busy)
                        .or_else(|| inner.retry_delays.last())
                        .copied()
                        .unwrap_or(Duration::from_secs(5));
                    busy = busy.saturating_add(1);
                    let _ = exec::timeout(delay, wait_for_thread_idle(&mut idle, &thread)).await;
                    break;
                }
                DeliveryOutcome::Failed(_) if !delays.as_slice().is_empty() => {
                    exec::sleep(*delays.next().unwrap()).await;
                    let count = batch.len();
                    recheck(&inner, &thread, &mut batch).await;
                    if batch.len() != count {
                        break;
                    }
                }
                _ => {
                    busy = 0;
                    finish(&inner, &thread, &batch, outcome);
                    break;
                }
            }
        }
    }
}
