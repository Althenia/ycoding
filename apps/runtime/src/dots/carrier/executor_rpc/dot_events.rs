use super::{core_adapter::StdioContext, native_events};
use crate::connector::mcp::direct_outcome;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    future::Future,
    ops::Bound,
    pin::Pin,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Notify, mpsc, watch};
use ycoding_core::{
    dots::{
        access::ConversationError,
        conversation,
        native::{self, Configuration, direct::Authority},
    },
    event_feed::{self, Feed, Item, Scope},
    session::{orchestration, review_fold, store},
    tools::{code_mode::Cancellation, external},
    ycoding_ai::llm::{ToolDefinition, ToolOutput},
    ycoding_schema::{
        DomainDecode, DomainEncode, JsonObject, JsonValue, LosslessString, ObjectEncoder, Presence,
        mcp_events, schema::NonNegativeInt, session, session_error, session_review,
    },
    ycoding_store::{self, TableSpec, session::SessionTable},
};

const NON_APPROVAL_DISCLAIMER: &str =
    "Event delivery is informational; it approves nothing and answers no decision.";
const SUBSCRIPTION_INSTRUCTIONS: &str = "Subscription active. End your turn now and do not poll; YCoding will wake this thread with a [YCoding Event] message when matching events fire.";
const PENDING_SUBSCRIPTION_INSTRUCTIONS: &str = "Subscription active, and pending decisions already exist. Inspect and resolve the listed pending items first using their followUpTools before ending your turn; future events will be pushed automatically.";
const WAKE_END_TURN_GUIDANCE: &str = "Act on this event; if the Session continues running, end your turn and wait for the next pushed event without polling.";
const DEFAULT_RETRY_DELAYS_MS: [u64; 3] = [2_000, 5_000, 15_000];
const MAX_RECENT_DEDUP_KEYS: usize = 256;
const MAX_TRACKED_METADATA: usize = 512;
const SUBSCRIPTION_QUEUE_CAPACITY: usize = 256;

pub const FEED_TYPES: &[&str] = &[
    "question.asked",
    "question.replied",
    "question.rejected",
    "question.timed_out",
    "question.deferred",
    "guardrail.asked",
    "guardrail.replied",
    "guardrail.deferred",
    "guardrail.decided",
    "guardrail.cancelled",
    "session.guardrail.escalated.1",
    "session.guardrail.decided.1",
    "session.guardrail.approved.1",
    "session.guardrail.dismissed.1",
    "permission.asked",
    "permission.replied",
    "permission.deferred",
    "permission.cancelled",
    "form.created",
    "form.replied",
    "form.cancelled",
    "form.timed_out",
    "form.deferred",
    "session.review.deferred.1",
    "session.review.decided.1",
    "session.review.withdrawn.1",
    "session.task.updated.1",
    "session.execution.started.1",
    "session.execution.succeeded.1",
    "session.work.completed.1",
    "session.execution.failed.1",
    "session.execution.interrupted.1",
    "coordination.updated",
];

pub const SUPPORTED_EVENTS: [(&str, &str); 10] = [
    (
        "session.question.changed",
        "Pending, answered, rejected, timed-out, or deferred Session questions.",
    ),
    (
        "session.guardrail.changed",
        "Pending, approved, decided, dismissed, or deferred Session guardrail reviews.",
    ),
    (
        "session.permission.changed",
        "Pending, answered, or deferred Session permission requests.",
    ),
    (
        "session.form.changed",
        "Pending, answered, cancelled, timed-out, or deferred Session forms.",
    ),
    (
        "session.review.changed",
        "Deferred, decided, or withdrawn Session review items.",
    ),
    (
        "session.task.updated",
        "Managed subagent or task lifecycle updates.",
    ),
    ("session.progress", "Session execution started."),
    (
        "session.completed",
        "Session execution succeeded or work completed.",
    ),
    (
        "session.error",
        "Session execution failed or was interrupted.",
    ),
    (
        "coordination.updated",
        "Project coordination group state updated.",
    ),
];

pub type MessengerFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait DotMessenger: Send + Sync {
    fn call<'a>(
        &'a self,
        operation: conversation::Operation,
        input: JsonValue,
    ) -> MessengerFuture<'a, Result<JsonValue, String>>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingDecision {
    pub kind: &'static str,
    pub session_id: String,
    pub request_id: String,
    pub summary: String,
    pub follow_up_tools: Vec<&'static str>,
}

impl PendingDecision {
    fn encode(&self) -> JsonValue {
        let tools = self
            .follow_up_tools
            .iter()
            .map(|tool| JsonValue::String((*tool).into()))
            .collect::<Vec<_>>();
        ObjectEncoder::new()
            .field("kind", self.kind)
            .field("sessionID", self.session_id.as_str())
            .field("requestID", self.request_id.as_str())
            .field("summary", self.summary.as_str())
            .field("followUpTools", &tools)
            .finish()
    }
}

pub type PendingReader =
    Arc<dyn Fn(Option<&str>, bool, &[String]) -> Vec<PendingDecision> + Send + Sync>;

fn format_conversation_error(error: &ConversationError) -> String {
    let Some(rejection) = error.rejection.as_deref() else {
        return error.message.to_owned();
    };
    let mut parts = Vec::new();
    if let Some(code) = rejection.code {
        parts.push(format!("code={}", code.get()));
    }
    if let Some(error_type) = rejection.error_type.as_ref().and_then(|v| v.0.as_str()) {
        parts.push(format!("type={error_type}"));
    }
    if let Some(error_code) = rejection.error_code.as_ref().and_then(|v| v.0.as_str()) {
        parts.push(format!("errorCode={error_code}"));
    }
    if let Some(message) = rejection.message.as_ref().and_then(|v| v.0.as_str()) {
        parts.push(format!("message={message}"));
    }
    if parts.is_empty() {
        return error.message.to_owned();
    }
    format!("{} ({})", error.message, parts.join(", "))
}

enum DeliveryOutcome {
    Delivered,
    Unknown,
    Failed(String),
}

fn classify_send_result(result: Result<JsonValue, String>) -> DeliveryOutcome {
    match result {
        Ok(value) => match text(get(&value, "admission")) {
            Some("started" | "steered" | "duplicate") => DeliveryOutcome::Delivered,
            _ => DeliveryOutcome::Unknown,
        },
        Err(error) => DeliveryOutcome::Failed(error),
    }
}

struct ConversationMessenger(conversation::Service);

impl DotMessenger for ConversationMessenger {
    fn call<'a>(
        &'a self,
        operation: conversation::Operation,
        input: JsonValue,
    ) -> MessengerFuture<'a, Result<JsonValue, String>> {
        Box::pin(async move {
            self.0
                .call(operation, input)
                .await
                .map_err(|error| format_conversation_error(&error))
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
struct MappedEvent {
    name: &'static str,
    state: String,
    session_id: Option<String>,
    root_session_id: Option<String>,
    source_id: String,
    request_id: Option<String>,
    item_id: Option<String>,
    task_id: Option<String>,
    category: Option<String>,
    reason: Option<String>,
    created: i64,
    seq: u64,
    is_question_form: bool,
}

impl MappedEvent {
    fn encode(&self) -> JsonValue {
        ObjectEncoder::new()
            .field("name", self.name)
            .field("state", self.state.as_str())
            .optional(
                "sessionID",
                &self.session_id.as_deref().map(LosslessString::from),
            )
            .optional(
                "rootSessionID",
                &self.root_session_id.as_deref().map(LosslessString::from),
            )
            .optional(
                "requestID",
                &self.request_id.as_deref().map(LosslessString::from),
            )
            .optional("itemID", &self.item_id.as_deref().map(LosslessString::from))
            .optional("taskID", &self.task_id.as_deref().map(LosslessString::from))
            .optional(
                "category",
                &self.category.as_deref().map(LosslessString::from),
            )
            .optional("reason", &self.reason.as_deref().map(LosslessString::from))
            .field("seq", &(self.seq as f64))
            .field("createdAt", &(self.created as f64))
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SubscriptionFingerprint {
    session_id: Option<String>,
    include_descendants: bool,
    events: Vec<String>,
    target: String,
    resolved_thread_id: String,
}

struct CancelOnDrop(watch::Sender<bool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        let _ = self.0.send(true);
    }
}

struct QueuedWake {
    payload: JsonValue,
}

type DedupKey = (&'static str, String, String);

struct SubscriptionEntry {
    id: String,
    request_id: String,
    fingerprint: SubscriptionFingerprint,
    created_at: i64,
    delivered_count: u64,
    last_delivered_at: Option<i64>,
    last_error: Option<String>,
    next_seq: u64,
    recent_keys: BTreeSet<DedupKey>,
    recent_order: VecDeque<DedupKey>,
    sender: Option<mpsc::Sender<QueuedWake>>,
    _cancel: Option<CancelOnDrop>,
}

impl SubscriptionEntry {
    fn record_dedup(&mut self, event_name: &'static str, request_id: &str, state: &str) -> bool {
        let key = (event_name, request_id.to_owned(), state.to_owned());
        if !self.recent_keys.insert(key.clone()) {
            return false;
        }
        self.recent_order.push_back(key);
        while self.recent_order.len() > MAX_RECENT_DEDUP_KEYS {
            if let Some(evicted) = self.recent_order.pop_front() {
                self.recent_keys.remove(&evicted);
            }
        }
        true
    }

    fn encode(&self) -> JsonValue {
        self.encode_with_pending(None)
    }

    fn encode_with_pending(&self, pending: Option<&[PendingDecision]>) -> JsonValue {
        let events = self
            .fingerprint
            .events
            .iter()
            .map(|name| JsonValue::String(name.as_str().into()))
            .collect::<Vec<_>>();
        let has_pending = pending.is_some_and(|items| !items.is_empty());
        let instructions = if has_pending {
            PENDING_SUBSCRIPTION_INSTRUCTIONS
        } else {
            SUBSCRIPTION_INSTRUCTIONS
        };
        let mut encoder = ObjectEncoder::new()
            .field("subscriptionID", self.id.as_str())
            .optional(
                "sessionID",
                &self
                    .fingerprint
                    .session_id
                    .as_deref()
                    .map(LosslessString::from),
            )
            .field("includeDescendants", &self.fingerprint.include_descendants)
            .field("events", &events)
            .field("target", self.fingerprint.target.as_str())
            .field(
                "resolvedThreadID",
                self.fingerprint.resolved_thread_id.as_str(),
            )
            .field("deliveryMode", "dot_thread")
            .field("instructions", instructions)
            .field("createdAt", &(self.created_at as f64))
            .field("deliveredCount", &(self.delivered_count as f64))
            .optional(
                "lastDeliveredAt",
                &self.last_delivered_at.map(|value| value as f64),
            )
            .optional(
                "lastError",
                &self.last_error.as_deref().map(LosslessString::from),
            );
        if let Some(pending) = pending {
            let encoded = pending
                .iter()
                .map(PendingDecision::encode)
                .collect::<Vec<_>>();
            encoder = encoder
                .field("pendingCount", &(pending.len() as f64))
                .field("pending", &encoded)
                .field("nextAction", instructions);
        }
        encoder.finish()
    }
}

#[derive(Default)]
struct RouterState {
    subscriptions: BTreeMap<String, SubscriptionEntry>,
    by_request: BTreeMap<String, String>,
    unsubscribed_requests: BTreeMap<String, (String, bool)>,
    webhook_requests: BTreeMap<String, (JsonValue, JsonValue)>,
    question_forms: BTreeSet<String>,
    question_forms_order: VecDeque<String>,
    review_meta: BTreeMap<String, (Option<String>, Option<String>)>,
    review_meta_order: VecDeque<String>,
}

impl RouterState {
    fn track_question_form(&mut self, form_id: String) {
        if !self.question_forms.insert(form_id.clone()) {
            return;
        }
        self.question_forms_order.push_back(form_id);
        while self.question_forms_order.len() > MAX_TRACKED_METADATA {
            if let Some(evicted) = self.question_forms_order.pop_front() {
                self.question_forms.remove(&evicted);
            }
        }
    }

    fn take_question_form(&mut self, form_id: &str) -> bool {
        self.question_forms.remove(form_id)
    }

    fn track_review_meta(
        &mut self,
        item_id: String,
        kind: Option<String>,
        request_id: Option<String>,
    ) {
        if self
            .review_meta
            .insert(item_id.clone(), (kind, request_id))
            .is_some()
        {
            return;
        }
        self.review_meta_order.push_back(item_id);
        while self.review_meta_order.len() > MAX_TRACKED_METADATA {
            if let Some(evicted) = self.review_meta_order.pop_front() {
                self.review_meta.remove(&evicted);
            }
        }
    }

    fn take_review_meta(&mut self, item_id: &str) -> Option<(Option<String>, Option<String>)> {
        self.review_meta.remove(item_id)
    }
}

struct RouterInner {
    feed: Feed,
    sessions: store::Service,
    messenger: Option<Arc<dyn DotMessenger>>,
    host: Option<native::Host>,
    pending_reader: OnceLock<PendingReader>,
    store_client: OnceLock<ycoding_store::Client>,
    retry_delays: Vec<Duration>,
    state: Mutex<RouterState>,
    next_id: AtomicU64,
    next_seq: AtomicU64,
    stop: watch::Sender<bool>,
    worker: Mutex<Option<tokio::task::JoinHandle<()>>>,
    _host_subscription: Mutex<Option<native::Subscription>>,
}

#[derive(Clone)]
pub struct DotEventRouter(Arc<RouterInner>);

impl DotEventRouter {
    pub fn new(
        feed: Feed,
        conversation: conversation::Service,
        sessions: store::Service,
        host: native::Host,
    ) -> Self {
        Self::with_messenger(
            feed,
            sessions,
            Some(Arc::new(ConversationMessenger(conversation))),
            Some(host),
        )
    }

    pub fn local(feed: Feed, sessions: store::Service) -> Self {
        Self::with_messenger(feed, sessions, None, None)
    }

    pub fn with_messenger(
        feed: Feed,
        sessions: store::Service,
        messenger: Option<Arc<dyn DotMessenger>>,
        host: Option<native::Host>,
    ) -> Self {
        Self::with_messenger_and_retries(
            feed,
            sessions,
            messenger,
            host,
            DEFAULT_RETRY_DELAYS_MS
                .into_iter()
                .map(Duration::from_millis)
                .collect(),
        )
    }

    pub fn with_messenger_and_retries(
        feed: Feed,
        sessions: store::Service,
        messenger: Option<Arc<dyn DotMessenger>>,
        host: Option<native::Host>,
        retry_delays: Vec<Duration>,
    ) -> Self {
        let (stop, mut stopped) = watch::channel(false);
        let router = Self(Arc::new(RouterInner {
            feed: feed.clone(),
            sessions,
            messenger,
            host: host.clone(),
            pending_reader: OnceLock::new(),
            store_client: OnceLock::new(),
            retry_delays,
            state: Mutex::new(RouterState::default()),
            next_id: AtomicU64::new(1),
            next_seq: AtomicU64::new(1),
            stop,
            worker: Mutex::new(None),
            _host_subscription: Mutex::new(None),
        }));
        if let Some(host) = host {
            let weak = Arc::downgrade(&router.0);
            let subscription = host.subscribe_configuration(Arc::new(move || {
                if let Some(inner) = weak.upgrade() {
                    DotEventRouter(inner).retire_all();
                }
            }));
            *router
                .0
                ._host_subscription
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(subscription);
        }
        let notify = Arc::new(Notify::new());
        let wake = notify.clone();
        if let Ok(mut subscriber) =
            feed.subscribe_types(Scope::Global, FEED_TYPES, move || wake.notify_one())
        {
            let weak = Arc::downgrade(&router.0);
            let feed = feed.clone();
            let handle = tokio::spawn(async move {
                loop {
                    if *stopped.borrow() {
                        break;
                    }
                    match subscriber.next() {
                        Ok(Some(item)) => {
                            let Some(inner) = weak.upgrade() else {
                                break;
                            };
                            DotEventRouter(inner).handle_item(&item).await;
                        }
                        Ok(None) => {
                            tokio::select! {
                                biased;
                                _ = stopped.changed() => break,
                                _ = notify.notified() => {}
                            }
                        }
                        Err(_) => {
                            tracing::warn!(
                                "Event router feed subscription overflowed; resubscribing"
                            );
                            let wake = notify.clone();
                            match feed.subscribe_types(Scope::Global, FEED_TYPES, move || {
                                wake.notify_one()
                            }) {
                                Ok(next_subscriber) => {
                                    subscriber = next_subscriber;
                                }
                                Err(_) => {
                                    tokio::select! {
                                        biased;
                                        _ = stopped.changed() => break,
                                        _ = tokio::time::sleep(Duration::from_millis(250)) => {}
                                    }
                                }
                            }
                        }
                    }
                }
            });
            *router
                .0
                .worker
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(handle);
        }
        router
    }

    pub fn with_pending_reader(self, reader: PendingReader) -> Self {
        let _ = self.0.pending_reader.set(reader);
        self
    }

    pub fn with_locations(
        self,
        locations: crate::Locations,
        orchestration: orchestration::Service,
    ) -> Self {
        let _ = self.0.store_client.set(locations.client().clone());
        let reader = locations_pending_reader(locations, self.0.sessions.clone(), orchestration);
        self.with_pending_reader(reader)
    }

    pub async fn shutdown(&self) {
        let _ = self.0.stop.send(true);
        let handle = self
            .0
            .worker
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        if let Some(handle) = handle {
            let _ = handle.await;
        }
        self.retire_all();
        self.0
            ._host_subscription
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
    }

    pub fn has_dot_delivery(&self) -> bool {
        self.0.messenger.is_some()
            && self.0.host.as_ref().is_none_or(|host| {
                matches!(host.configuration(), Ok(Configuration::Enabled { .. }))
            })
    }

    pub fn retire_all(&self) {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.subscriptions.clear();
        state.by_request.clear();
        state.unsubscribed_requests.clear();
        state.webhook_requests.clear();
    }

    fn pending_decisions(
        &self,
        session_id: Option<&str>,
        include_descendants: bool,
        events: &[String],
    ) -> Vec<PendingDecision> {
        self.0
            .pending_reader
            .get()
            .map(|reader| reader(session_id, include_descendants, events))
            .unwrap_or_default()
    }

    pub async fn thread_name(&self, thread_id: &str) -> Option<String> {
        let messenger = self.0.messenger.as_ref()?;
        if let Ok(listed) = messenger
            .call(
                conversation::Operation::Threads,
                ObjectEncoder::new().finish(),
            )
            .await
            && let Some(JsonValue::Array(threads)) = get(&listed, "threads")
            && let Some(name) = threads.iter().find_map(|thread| {
                if text(get(thread, "threadID")) != Some(thread_id) {
                    return None;
                }
                text(get(thread, "name"))
                    .or_else(|| text(get(thread, "title")))
                    .filter(|name| !name.trim().is_empty())
                    .map(str::to_owned)
            })
        {
            return Some(name);
        }
        let read = messenger
            .call(
                conversation::Operation::Read,
                ObjectEncoder::new()
                    .field(
                        "params",
                        &ObjectEncoder::new().field("threadID", thread_id).finish(),
                    )
                    .field("query", &ObjectEncoder::new().field("limit", &1.0).finish())
                    .finish(),
            )
            .await
            .ok()?;
        let thread = get(&read, "thread")?;
        text(get(thread, "name"))
            .or_else(|| text(get(thread, "title")))
            .filter(|name| !name.trim().is_empty())
            .map(str::to_owned)
    }

    async fn handle_item(&self, item: &Item) {
        let seq = self.0.next_seq.fetch_add(1, Ordering::Relaxed);
        let Some(mapped) = self.map_item_tracked(item, seq) else {
            return;
        };
        let chain = mapped
            .session_id
            .as_deref()
            .map(|id| ancestor_chain(&self.0.sessions, id))
            .unwrap_or_default();
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        for sub in state.subscriptions.values_mut() {
            if !matches_filter(
                &mapped,
                &chain,
                sub.fingerprint.session_id.as_deref(),
                sub.fingerprint.include_descendants,
                &sub.fingerprint.events,
            ) {
                continue;
            }
            if let Some(req_id) = mapped.request_id.as_deref()
                && !sub.record_dedup(mapped.name, req_id, &mapped.state)
            {
                continue;
            }
            let Some(sender) = sub.sender.as_ref() else {
                continue;
            };
            sub.next_seq += 1;
            let sub_seq = sub.next_seq;
            let client_message_id = format!("evw-{}-{sub_seq}", sub.id);
            let wake_text = format_wake_message(&mapped, sub_seq);
            let payload = ObjectEncoder::new()
                .field(
                    "params",
                    &ObjectEncoder::new()
                        .field("threadID", sub.fingerprint.resolved_thread_id.as_str())
                        .finish(),
                )
                .field(
                    "payload",
                    &ObjectEncoder::new()
                        .field("text", wake_text.as_str())
                        .field("clientMessageID", client_message_id.as_str())
                        .field("mode", "send")
                        .finish(),
                )
                .finish();
            if let Err(mpsc::error::TrySendError::Full(_)) = sender.try_send(QueuedWake { payload })
            {
                sub.last_error = Some("delivery queue full".to_owned());
            }
        }
    }

    fn map_item_tracked(&self, item: &Item, seq: u64) -> Option<MappedEvent> {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        map_item(
            item,
            &self.0.sessions,
            self.0.store_client.get(),
            &mut state,
            seq,
        )
    }

    pub async fn call(
        &self,
        name: &str,
        arguments: &JsonValue,
        context: &StdioContext,
        native_events: Option<(&native_events::Connection, &Authority)>,
        cancellation: Cancellation,
    ) -> Option<(JsonValue, bool)> {
        if !matches_tool(name) {
            return None;
        }
        let outcome = match name {
            "events_list" => self.tool_list(arguments, context).await,
            "events_subscriptions" => self.tool_subscriptions(arguments),
            "events_subscribe" => self.tool_subscribe(arguments, context, native_events).await,
            "events_unsubscribe" => self.tool_unsubscribe(arguments, native_events).await,
            "events_wait" => self.tool_wait(arguments, cancellation).await,
            _ => return None,
        };
        Some(direct_outcome(outcome))
    }

    async fn tool_list(&self, arguments: &JsonValue, context: &StdioContext) -> external::Outcome {
        if let Err(message) = check_object_keys(arguments, &[]) {
            return invalid(message);
        }
        let events = SUPPORTED_EVENTS
            .iter()
            .map(|(name, description)| {
                ObjectEncoder::new()
                    .field("name", *name)
                    .field("description", *description)
                    .finish()
            })
            .collect::<Vec<_>>();
        let delivery_modes = if self.has_dot_delivery() {
            vec![
                JsonValue::String("dot_thread".into()),
                JsonValue::String("webhook".into()),
            ]
        } else {
            vec![JsonValue::String("wait".into())]
        };
        let subscriptions = self.list_subscriptions();
        let (root_thread_id, threads) = match self.0.messenger.as_ref() {
            Some(messenger) => match messenger
                .call(
                    conversation::Operation::Threads,
                    ObjectEncoder::new().finish(),
                )
                .await
            {
                Ok(listed) => (
                    text(get(&listed, "rootThreadID")).map(LosslessString::from),
                    match get(&listed, "threads") {
                        Some(JsonValue::Array(items)) => Some(items.clone()),
                        _ => None,
                    },
                ),
                Err(_) => (None, None),
            },
            None => (None, None),
        };
        completed(
            ObjectEncoder::new()
                .field("events", &events)
                .field("deliveryModes", &delivery_modes)
                .optional(
                    "currentThreadID",
                    &context.thread_id.as_deref().map(LosslessString::from),
                )
                .optional("rootThreadID", &root_thread_id)
                .optional("threads", &threads)
                .field("subscriptions", &subscriptions)
                .finish(),
        )
    }

    fn tool_subscriptions(&self, arguments: &JsonValue) -> external::Outcome {
        if let Err(message) = check_object_keys(arguments, &[]) {
            return invalid(message);
        }
        completed(
            ObjectEncoder::new()
                .field("subscriptions", &self.list_subscriptions())
                .finish(),
        )
    }

    fn list_subscriptions(&self) -> Vec<JsonValue> {
        self.0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .subscriptions
            .values()
            .map(SubscriptionEntry::encode)
            .collect()
    }

    async fn tool_subscribe(
        &self,
        arguments: &JsonValue,
        context: &StdioContext,
        native_events: Option<(&native_events::Connection, &Authority)>,
    ) -> external::Outcome {
        if let Err(message) = check_object_keys(
            arguments,
            &[
                "requestID",
                "sessionID",
                "includeDescendants",
                "events",
                "target",
                "delivery",
            ],
        ) {
            return invalid(message);
        }
        let Some(request_id) = required_id(arguments, "requestID") else {
            return invalid("requestID must be nonempty text (1-256 characters)");
        };
        let session_id = match optional_session_id(arguments) {
            Ok(session_id) => session_id,
            Err(message) => return invalid(message),
        };
        let include_descendants = match optional_bool(arguments, "includeDescendants", true) {
            Ok(value) => value,
            Err(message) => return invalid(message),
        };
        let events = match parse_events_filter(arguments) {
            Ok(events) => events,
            Err(message) => return invalid(message),
        };
        if let Some(delivery) = get(arguments, "delivery") {
            return self
                .subscribe_webhook(
                    &request_id,
                    session_id.as_deref(),
                    include_descendants,
                    &events,
                    delivery,
                    native_events,
                )
                .await;
        }
        let target = match get(arguments, "target") {
            None | Some(JsonValue::Null) => {
                if context.thread_id.is_some() {
                    "current".to_owned()
                } else {
                    "dot".to_owned()
                }
            }
            Some(JsonValue::String(value))
                if value.as_str().is_some_and(|text| !text.trim().is_empty()) =>
            {
                value.as_str().unwrap().to_owned()
            }
            _ => return invalid("target must be a nonempty string"),
        };
        let resolved_thread_id = match self.resolve_target(&target, context).await {
            Ok(thread_id) => thread_id,
            Err((code, message)) => return failed(code, message),
        };
        let fingerprint = SubscriptionFingerprint {
            session_id,
            include_descendants,
            events,
            target,
            resolved_thread_id,
        };
        let pending = self.pending_decisions(
            fingerprint.session_id.as_deref(),
            fingerprint.include_descendants,
            &fingerprint.events,
        );
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(existing_id) = state.by_request.get(&request_id).cloned()
            && let Some(existing) = state.subscriptions.get(&existing_id)
        {
            if existing.fingerprint == fingerprint {
                return completed(existing.encode_with_pending(Some(&pending)));
            }
            return failed(
                "tool.conflict",
                "requestID was already used for a different subscription",
            );
        }
        let id = format!("evsub_{}", self.0.next_id.fetch_add(1, Ordering::Relaxed));
        let (sender, cancel) = match self.0.messenger.clone() {
            Some(messenger) => {
                let (tx, rx) = mpsc::channel(SUBSCRIPTION_QUEUE_CAPACITY);
                let (cancel_tx, cancel_rx) = watch::channel(false);
                tokio::spawn(run_subscription_worker(
                    Arc::downgrade(&self.0),
                    id.clone(),
                    messenger,
                    self.0.retry_delays.clone(),
                    self.0.stop.subscribe(),
                    cancel_rx,
                    rx,
                ));
                (Some(tx), Some(CancelOnDrop(cancel_tx)))
            }
            None => (None, None),
        };
        let entry = SubscriptionEntry {
            id: id.clone(),
            request_id: request_id.clone(),
            fingerprint,
            created_at: crate::ids::now_millis(),
            delivered_count: 0,
            last_delivered_at: None,
            last_error: None,
            next_seq: 0,
            recent_keys: BTreeSet::new(),
            recent_order: VecDeque::new(),
            sender,
            _cancel: cancel,
        };
        let encoded = entry.encode_with_pending(Some(&pending));
        state.subscriptions.insert(id.clone(), entry);
        state.by_request.insert(request_id, id);
        completed(encoded)
    }

    async fn subscribe_webhook(
        &self,
        request_id: &str,
        session_id: Option<&str>,
        include_descendants: bool,
        events: &[String],
        delivery: &JsonValue,
        native_events: Option<(&native_events::Connection, &Authority)>,
    ) -> external::Outcome {
        let Some(session_id) = session_id else {
            return invalid("webhook delivery requires sessionID");
        };
        let Ok(session_id) = session::Id::new(session_id) else {
            return invalid("sessionID must name a Session");
        };
        if let Err(message) =
            check_object_keys(delivery, &["mode", "url", "secret", "cursor", "ttlMs"])
        {
            return invalid(message);
        }
        if text(get(delivery, "mode")) != Some("webhook") {
            return invalid("delivery.mode must be \"webhook\"");
        }
        let Some(url) = text(get(delivery, "url")).filter(|value| !value.is_empty()) else {
            return invalid("delivery.url must be nonempty text");
        };
        let Some(secret) = text(get(delivery, "secret")).filter(|value| !value.is_empty()) else {
            return invalid("delivery.secret must be nonempty text");
        };
        let cursor = match get(delivery, "cursor") {
            None => Presence::Absent,
            Some(JsonValue::Null) => Presence::Null,
            Some(JsonValue::String(value)) => Presence::Value(value.clone()),
            _ => return invalid("delivery.cursor must be text"),
        };
        let ttl_ms = match get(delivery, "ttlMs") {
            None => Presence::Absent,
            Some(JsonValue::Null) => Presence::Null,
            Some(value) => match NonNegativeInt::decode(value) {
                Ok(ttl) => Presence::Value(ttl),
                Err(_) => return invalid("delivery.ttlMs must be a non-negative integer"),
            },
        };
        let mut names = Vec::new();
        for event in events {
            if let Ok(name) = mcp_events::Name::decode(&JsonValue::String(event.as_str().into())) {
                names.push(name);
            }
        }
        if names.is_empty() {
            return invalid("webhook delivery requires at least one webhook-compatible event name");
        }
        let key = ObjectEncoder::new()
            .field("sessionID", &session_id)
            .field("includeDescendants", &include_descendants)
            .field("url", url)
            .field(
                "events",
                &names
                    .iter()
                    .map(|name| JsonValue::String(name.as_str().into()))
                    .collect::<Vec<_>>(),
            )
            .finish();
        {
            let state = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if let Some((saved_key, saved_result)) = state.webhook_requests.get(request_id) {
                if saved_key == &key {
                    return completed(saved_result.clone());
                }
                return failed(
                    "tool.conflict",
                    "requestID was already used for a different webhook subscription",
                );
            }
        }
        let Some((connection, authority)) = native_events else {
            return failed(
                "tool.unavailable",
                "Webhook MCP Events delivery requires an active native Dots connection",
            );
        };
        let mut subscriptions = Vec::new();
        for name in names {
            let input = mcp_events::Subscribe {
                name,
                arguments: mcp_events::Arguments {
                    session_id: session_id.clone(),
                    include_descendants,
                },
                delivery: mcp_events::Delivery {
                    mode: "webhook".into(),
                    url: url.into(),
                    secret: secret.into(),
                },
                cursor: cursor.clone(),
                ttl_ms: ttl_ms.clone(),
            };
            match connection.subscribe(authority, input).await {
                Ok(subscription) => subscriptions.push(
                    ObjectEncoder::new()
                        .field("name", name.as_str())
                        .field("subscription", &subscription.encode())
                        .finish(),
                ),
                Err(error) => {
                    return failed(
                        "tool.unavailable",
                        &format!(
                            "Webhook subscription failed ({}: {})",
                            error.category.as_str(),
                            error.reason.as_str()
                        ),
                    );
                }
            }
        }
        let result = ObjectEncoder::new()
            .field("mode", "webhook")
            .field("subscriptions", &subscriptions)
            .finish();
        self.0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .webhook_requests
            .insert(request_id.to_owned(), (key, result.clone()));
        completed(result)
    }

    async fn resolve_target(
        &self,
        target: &str,
        context: &StdioContext,
    ) -> Result<String, (&'static str, &'static str)> {
        if !self.has_dot_delivery() {
            return Err((
                "tool.unavailable",
                "Push thread delivery is unavailable; use events_wait or enable push delivery access",
            ));
        }
        let Some(messenger) = self.0.messenger.as_ref() else {
            return Err((
                "tool.unavailable",
                "Push thread delivery is unavailable in standalone mode; use events_wait",
            ));
        };
        let listed = messenger
            .call(
                conversation::Operation::Threads,
                ObjectEncoder::new().finish(),
            )
            .await
            .map_err(|_| {
                (
                    "tool.unavailable",
                    "Unable to inspect threads; ensure push delivery access is enabled",
                )
            })?;
        let root_thread = text(get(&listed, "rootThreadID")).map(str::to_owned);
        let thread_ids = match get(&listed, "threads") {
            Some(JsonValue::Array(items)) => items
                .iter()
                .filter_map(|item| text(get(item, "threadID")).map(str::to_owned))
                .collect::<BTreeSet<_>>(),
            _ => BTreeSet::new(),
        };
        let desired = match target {
            "current" => context
                .thread_id
                .as_deref()
                .map(str::to_owned)
                .ok_or((
                    "tool.invalid_arguments",
                    "current threadID was not provided by the host; pass an explicit threadID or use target: \"dot\" for the root thread",
                ))?,
            "dot" => root_thread.ok_or((
                "tool.unavailable",
                "No active root thread is available for event delivery",
            ))?,
            literal => literal.to_owned(),
        };
        if thread_ids.contains(&desired) {
            return Ok(desired);
        }
        if !thread_ids.is_empty() {
            let probe = ObjectEncoder::new()
                .field(
                    "params",
                    &ObjectEncoder::new()
                        .field("threadID", desired.as_str())
                        .finish(),
                )
                .field("query", &ObjectEncoder::new().field("limit", &1.0).finish())
                .finish();
            if messenger
                .call(conversation::Operation::Read, probe)
                .await
                .is_err()
            {
                return Err((
                    "tool.invalid_arguments",
                    "target threadID is not an active thread",
                ));
            }
        }
        Ok(desired)
    }

    async fn tool_unsubscribe(
        &self,
        arguments: &JsonValue,
        native_events: Option<(&native_events::Connection, &Authority)>,
    ) -> external::Outcome {
        if let Err(message) = check_object_keys(
            arguments,
            &[
                "requestID",
                "subscriptionID",
                "sessionID",
                "includeDescendants",
                "name",
                "delivery",
            ],
        ) {
            return invalid(message);
        }
        let Some(request_id) = required_id(arguments, "requestID") else {
            return invalid("requestID must be nonempty text (1-256 characters)");
        };
        if let Some(delivery) = get(arguments, "delivery") {
            return self
                .unsubscribe_webhook(arguments, delivery, native_events)
                .await;
        }
        let Some(subscription_id) = required_id(arguments, "subscriptionID") else {
            return invalid("subscriptionID must be nonempty text");
        };
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some((saved_sub, removed)) = state.unsubscribed_requests.get(&request_id) {
            if saved_sub == &subscription_id {
                return completed(
                    ObjectEncoder::new()
                        .field("subscriptionID", subscription_id.as_str())
                        .field("removed", removed)
                        .finish(),
                );
            }
            return failed(
                "tool.conflict",
                "requestID was already used for a different unsubscribe",
            );
        }
        let removed = if let Some(entry) = state.subscriptions.remove(&subscription_id) {
            state.by_request.remove(&entry.request_id);
            true
        } else {
            false
        };
        state
            .unsubscribed_requests
            .insert(request_id, (subscription_id.clone(), removed));
        completed(
            ObjectEncoder::new()
                .field("subscriptionID", subscription_id.as_str())
                .field("removed", &removed)
                .finish(),
        )
    }

    async fn unsubscribe_webhook(
        &self,
        arguments: &JsonValue,
        delivery: &JsonValue,
        native_events: Option<(&native_events::Connection, &Authority)>,
    ) -> external::Outcome {
        let Some((connection, authority)) = native_events else {
            return failed(
                "tool.unavailable",
                "Webhook MCP Events unsubscribe requires an active native Dots connection",
            );
        };
        let Some(name) =
            get(arguments, "name").and_then(|value| mcp_events::Name::decode(value).ok())
        else {
            return invalid("webhook unsubscribe requires a valid event name");
        };
        let Some(session_id) =
            text(get(arguments, "sessionID")).and_then(|id| session::Id::new(id).ok())
        else {
            return invalid("webhook unsubscribe requires a valid sessionID");
        };
        let include_descendants = match optional_bool(arguments, "includeDescendants", true) {
            Ok(value) => value,
            Err(message) => return invalid(message),
        };
        let Ok(delivery) = mcp_events::UnsubscribeDelivery::decode(delivery) else {
            return invalid("delivery must specify mode \"webhook\" and url");
        };
        match connection
            .unsubscribe(
                authority,
                mcp_events::Unsubscribe {
                    name,
                    arguments: mcp_events::Arguments {
                        session_id,
                        include_descendants,
                    },
                    delivery,
                },
            )
            .await
        {
            Ok(()) => completed(ObjectEncoder::new().field("removed", &true).finish()),
            Err(error) => failed(
                "tool.unavailable",
                &format!(
                    "Webhook unsubscribe failed ({}: {})",
                    error.category.as_str(),
                    error.reason.as_str()
                ),
            ),
        }
    }

    async fn tool_wait(
        &self,
        arguments: &JsonValue,
        cancellation: Cancellation,
    ) -> external::Outcome {
        if self.has_dot_delivery() {
            return invalid(
                "events_wait is unavailable when push event delivery is active; subscribe once with events_subscribe and end your turn to act on fired events without polling.",
            );
        }
        if let Err(message) = check_object_keys(
            arguments,
            &[
                "sessionID",
                "includeDescendants",
                "events",
                "timeoutMs",
                "maxEvents",
            ],
        ) {
            return invalid(message);
        }
        let session_id = match optional_session_id(arguments) {
            Ok(session_id) => session_id,
            Err(message) => return invalid(message),
        };
        let include_descendants = match optional_bool(arguments, "includeDescendants", true) {
            Ok(value) => value,
            Err(message) => return invalid(message),
        };
        let events = match parse_events_filter(arguments) {
            Ok(events) => events,
            Err(message) => return invalid(message),
        };
        let timeout_ms = match optional_u64(arguments, "timeoutMs", 30_000, 1_000, 120_000) {
            Ok(value) => value,
            Err(message) => return invalid(message),
        };
        let max_events = match optional_u64(arguments, "maxEvents", 10, 1, 50) {
            Ok(value) => value as usize,
            Err(message) => return invalid(message),
        };
        let notify = Arc::new(Notify::new());
        let wake = notify.clone();
        let Ok(subscriber) = self
            .0
            .feed
            .subscribe_types(Scope::Global, FEED_TYPES, move || wake.notify_one())
        else {
            return failed("tool.unavailable", "Event feed is unavailable");
        };
        let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
        let mut collected = Vec::new();
        loop {
            let notified = notify.notified();
            while collected.len() < max_events {
                match subscriber.next() {
                    Ok(Some(item)) => {
                        let seq = self.0.next_seq.fetch_add(1, Ordering::Relaxed);
                        if let Some(mapped) = self.map_item_tracked(&item, seq) {
                            let chain = mapped
                                .session_id
                                .as_deref()
                                .map(|id| ancestor_chain(&self.0.sessions, id))
                                .unwrap_or_default();
                            if matches_filter(
                                &mapped,
                                &chain,
                                session_id.as_deref(),
                                include_descendants,
                                &events,
                            ) {
                                collected.push(mapped.encode());
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(_) => {
                        return failed("tool.unavailable", "Event subscription overflowed");
                    }
                }
            }
            if !collected.is_empty() {
                return completed(
                    ObjectEncoder::new()
                        .field("matched", &true)
                        .field("timedOut", &false)
                        .field("events", &collected)
                        .finish(),
                );
            }
            if cancellation.is_cancelled() {
                return external::Outcome::Cancelled;
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return completed(
                    ObjectEncoder::new()
                        .field("matched", &false)
                        .field("timedOut", &true)
                        .field("events", &collected)
                        .finish(),
                );
            }
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => return external::Outcome::Cancelled,
                _ = notified => {}
                _ = tokio::time::sleep_until(deadline) => {
                    return completed(
                        ObjectEncoder::new()
                            .field("matched", &false)
                            .field("timedOut", &true)
                            .field("events", &collected)
                            .finish(),
                    );
                }
            }
        }
    }
}

pub fn matches_tool(name: &str) -> bool {
    matches!(
        name,
        "events_list"
            | "events_subscribe"
            | "events_subscriptions"
            | "events_unsubscribe"
            | "events_wait"
    )
}

pub fn definitions_for(has_dot_delivery: bool) -> Vec<ToolDefinition> {
    let event_enum = SUPPORTED_EVENTS
        .iter()
        .map(|(name, _)| JsonValue::String((*name).into()))
        .collect::<Vec<_>>();
    let events_array_schema = ObjectEncoder::new()
        .field("type", "array")
        .field(
            "items",
            &ObjectEncoder::new()
                .field("type", "string")
                .field("enum", &event_enum)
                .finish(),
        )
        .finish();
    let delivery_schema = ObjectEncoder::new()
        .field("type", "object")
        .field(
            "properties",
            &ObjectEncoder::new()
                .field(
                    "mode",
                    &ObjectEncoder::new()
                        .field("type", "string")
                        .field("enum", &vec![JsonValue::String("webhook".into())])
                        .finish(),
                )
                .field("url", &text_schema(2048))
                .field("secret", &text_schema(256))
                .field("cursor", &text_schema(1024))
                .field("ttlMs", &integer_schema(0, 86_400_000))
                .finish(),
        )
        .field(
            "required",
            &vec![
                LosslessString::from("mode"),
                LosslessString::from("url"),
                LosslessString::from("secret"),
            ],
        )
        .field("additionalProperties", &false)
        .finish();
    let unsubscribe_delivery_schema = ObjectEncoder::new()
        .field("type", "object")
        .field(
            "properties",
            &ObjectEncoder::new()
                .field(
                    "mode",
                    &ObjectEncoder::new()
                        .field("type", "string")
                        .field("enum", &vec![JsonValue::String("webhook".into())])
                        .finish(),
                )
                .field("url", &text_schema(2048))
                .finish(),
        )
        .field(
            "required",
            &vec![LosslessString::from("mode"), LosslessString::from("url")],
        )
        .field("additionalProperties", &false)
        .finish();

    let mut tools = vec![
        ToolDefinition {
            name: "events_list".into(),
            description: "List supported YCoding event names, delivery modes, current calling threadID, and active event subscriptions.".into(),
            input_schema: record([], []),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        },
        ToolDefinition {
            name: "events_subscribe".into(),
            description: "Subscribe once to YCoding Session or machine-wide events with push delivery (to the calling thread, a target threadID, or a webhook). Any already-pending decisions for the subscribed scope are returned immediately so you can resolve them before ending your turn; otherwise end your turn without polling and act when YCoding fires an event. Event delivery is informational; it approves nothing and answers no decision.".into(),
            input_schema: record(
                [
                    ("requestID", text_schema(256)),
                    ("sessionID", session_schema()),
                    ("includeDescendants", bool_schema()),
                    ("events", events_array_schema.clone()),
                    ("target", text_schema(256)),
                    ("delivery", delivery_schema),
                ],
                ["requestID"],
            ),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        },
        ToolDefinition {
            name: "events_subscriptions".into(),
            description: "List active server-side YCoding event subscriptions and their delivery counts.".into(),
            input_schema: record([], []),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        },
        ToolDefinition {
            name: "events_unsubscribe".into(),
            description: "Cancel an active YCoding event subscription by subscriptionID (or webhook parameters).".into(),
            input_schema: record(
                [
                    ("requestID", text_schema(256)),
                    ("subscriptionID", text_schema(256)),
                    ("sessionID", session_schema()),
                    ("includeDescendants", bool_schema()),
                    (
                        "name",
                        ObjectEncoder::new()
                            .field("type", "string")
                            .field("enum", &event_enum)
                            .finish(),
                    ),
                    ("delivery", unsubscribe_delivery_schema),
                ],
                ["requestID"],
            ),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        },
    ];
    if !has_dot_delivery {
        tools.push(ToolDefinition {
            name: "events_wait".into(),
            description:
                "Blocking live wait on the runtime Feed for clients without push event delivery."
                    .into(),
            input_schema: record(
                [
                    ("sessionID", session_schema()),
                    ("includeDescendants", bool_schema()),
                    ("events", events_array_schema),
                    ("timeoutMs", integer_schema(1_000, 120_000)),
                    ("maxEvents", integer_schema(1, 50)),
                ],
                [],
            ),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        });
    }
    tools
}

async fn run_subscription_worker(
    weak: std::sync::Weak<RouterInner>,
    subscription_id: String,
    messenger: Arc<dyn DotMessenger>,
    retry_delays: Vec<Duration>,
    mut stopped: watch::Receiver<bool>,
    mut cancel: watch::Receiver<bool>,
    mut rx: mpsc::Receiver<QueuedWake>,
) {
    loop {
        if *stopped.borrow() || *cancel.borrow() {
            break;
        }
        let wake = tokio::select! {
            biased;
            _ = stopped.changed() => break,
            _ = cancel.changed() => break,
            next = rx.recv() => match next {
                Some(wake) => wake,
                None => break,
            },
        };
        let mut attempt = 0usize;
        loop {
            if *stopped.borrow() || *cancel.borrow() {
                return;
            }
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let active = inner
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .subscriptions
                .contains_key(&subscription_id);
            if !active {
                return;
            }
            let outcome = classify_send_result(
                messenger
                    .call(conversation::Operation::Send, wake.payload.clone())
                    .await,
            );
            let now = crate::ids::now_millis();
            let finished = {
                let mut state = inner
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                match outcome {
                    DeliveryOutcome::Delivered => {
                        if let Some(sub) = state.subscriptions.get_mut(&subscription_id) {
                            sub.delivered_count += 1;
                            sub.last_delivered_at = Some(now);
                            sub.last_error = None;
                        }
                        true
                    }
                    DeliveryOutcome::Unknown => {
                        if let Some(sub) = state.subscriptions.get_mut(&subscription_id) {
                            sub.last_error = Some("delivery admission unknown".to_owned());
                        }
                        true
                    }
                    DeliveryOutcome::Failed(error) => {
                        if let Some(sub) = state.subscriptions.get_mut(&subscription_id) {
                            sub.last_error = Some(error);
                            false
                        } else {
                            true
                        }
                    }
                }
            };
            if finished {
                break;
            }
            let Some(&delay) = retry_delays.get(attempt) else {
                break;
            };
            attempt += 1;
            tokio::select! {
                biased;
                _ = stopped.changed() => return,
                _ = cancel.changed() => return,
                _ = tokio::time::sleep(delay) => {}
            }
        }
    }
}

pub fn locations_pending_reader(
    locations: crate::Locations,
    sessions: store::Service,
    orchestration: orchestration::Service,
) -> PendingReader {
    Arc::new(
        move |filter_session_id: Option<&str>, include_descendants: bool, events: &[String]| {
            let wants = |name: &str| events.iter().any(|candidate| candidate == name);
            let in_scope = |candidate: &str| match filter_session_id {
                None => true,
                Some(target) if candidate == target => true,
                Some(target) => {
                    include_descendants
                        && ancestor_chain(&sessions, candidate)
                            .iter()
                            .any(|ancestor| ancestor == target)
                }
            };
            let mut found = Vec::new();
            for group in locations.loaded_groups() {
                if wants("session.permission.changed") {
                    let mut list = group
                        .iter()
                        .flat_map(|set| set.permissions.list_ordered())
                        .collect::<Vec<_>>();
                    list.sort_by_key(|(order, _)| *order);
                    for (_, request) in list {
                        let Some(sid) = request.session_id.as_lossless().as_str() else {
                            continue;
                        };
                        if !in_scope(sid) {
                            continue;
                        }
                        let Some(id) = encoded_id(&request.id) else {
                            continue;
                        };
                        let action = request.action.as_str().unwrap_or("permission");
                        let resources = join_lossless(&request.resources, ", ");
                        let summary = if resources.is_empty() {
                            action.to_owned()
                        } else {
                            format!("{action}: {resources}")
                        };
                        found.push(PendingDecision {
                            kind: "permission",
                            session_id: sid.to_owned(),
                            request_id: id,
                            summary,
                            follow_up_tools: follow_up_tools("session.permission.changed", "")
                                .to_vec(),
                        });
                    }
                }
                if wants("session.guardrail.changed") {
                    let mut list = group
                        .iter()
                        .flat_map(|set| set.guardrails.list_ordered())
                        .collect::<Vec<_>>();
                    list.sort_by_key(|(order, _)| *order);
                    for (_, request) in list {
                        let Some(sid) = request.session_id.as_lossless().as_str() else {
                            continue;
                        };
                        if !in_scope(sid) {
                            continue;
                        }
                        let Some(id) = encoded_id(&request.id) else {
                            continue;
                        };
                        let action = request.action.as_str().unwrap_or("guardrail");
                        let resources = join_lossless(&request.resources, ", ");
                        let reason = request.reason.as_str().unwrap_or("");
                        let summary = match (resources.is_empty(), reason.is_empty()) {
                            (true, true) => action.to_owned(),
                            (false, true) => format!("{action}: {resources}"),
                            (true, false) => format!("{action} — {reason}"),
                            (false, false) => format!("{action}: {resources} — {reason}"),
                        };
                        found.push(PendingDecision {
                            kind: "guardrail",
                            session_id: sid.to_owned(),
                            request_id: id,
                            summary,
                            follow_up_tools: follow_up_tools("session.guardrail.changed", "")
                                .to_vec(),
                        });
                    }
                }
                if wants("session.question.changed") {
                    let mut list = group
                        .iter()
                        .flat_map(|set| set.questions.list_ordered())
                        .collect::<Vec<_>>();
                    list.sort_by_key(|(order, _)| *order);
                    for (_, request) in list {
                        let Some(sid) = request.session_id.as_lossless().as_str() else {
                            continue;
                        };
                        if !in_scope(sid) {
                            continue;
                        }
                        let Some(id) = encoded_id(&request.id) else {
                            continue;
                        };
                        let summary = request
                            .questions
                            .iter()
                            .filter_map(|q| q.question.as_str())
                            .collect::<Vec<_>>()
                            .join("; ");
                        found.push(PendingDecision {
                            kind: "question",
                            session_id: sid.to_owned(),
                            request_id: id,
                            summary,
                            follow_up_tools: follow_up_tools("session.question.changed", "")
                                .to_vec(),
                        });
                    }
                }
                if wants("session.form.changed") || wants("session.question.changed") {
                    let mut list = group
                        .iter()
                        .flat_map(|set| set.forms.list_ordered(None))
                        .collect::<Vec<_>>();
                    list.sort_by_key(|(order, _)| *order);
                    for (_, request) in list {
                        let is_question = request.metadata.as_ref().is_some_and(|meta| {
                            meta.get(&"kind".into()) == Some(&JsonValue::String("question".into()))
                        });
                        if !wants("session.form.changed")
                            && !(is_question && wants("session.question.changed"))
                        {
                            continue;
                        }
                        let Some(sid) = request.session_id.as_str() else {
                            continue;
                        };
                        if !in_scope(sid) {
                            continue;
                        }
                        let Some(id) = encoded_id(&request.id) else {
                            continue;
                        };
                        let summary = request.title.as_str().unwrap_or("Form").to_owned();
                        found.push(PendingDecision {
                            kind: "form",
                            session_id: sid.to_owned(),
                            request_id: id,
                            summary,
                            follow_up_tools: follow_up_tools("session.form.changed", "").to_vec(),
                        });
                    }
                }
            }
            let need_reviews = wants("session.review.changed");
            let need_subagent_questions =
                wants("session.task.updated") || wants("session.question.changed");
            if (need_reviews || need_subagent_questions)
                && let Ok(snapshot) = locations.client().snapshot()
            {
                let mut scope_ids = Vec::new();
                let mut parent_ids = BTreeSet::new();
                let mut after: Option<Vec<u8>> = None;
                loop {
                    let Ok(rows) = snapshot.scan::<SessionTable>(
                        after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                        Bound::Unbounded,
                        128,
                    ) else {
                        break;
                    };
                    let Some(last) = rows.last() else {
                        break;
                    };
                    after = Some(SessionTable::primary_key(last));
                    for row in rows {
                        if row.time_archived.is_some() {
                            continue;
                        }
                        if row.id.as_str().is_some_and(&in_scope) {
                            if let Some(parent_id) =
                                row.parent_id.as_ref().and_then(|id| id.as_str())
                            {
                                parent_ids.insert(parent_id.to_owned());
                            }
                            scope_ids.push(row.id);
                        }
                    }
                }
                if need_reviews
                    && !scope_ids.is_empty()
                    && let Ok(folded) = review_fold::fold(&snapshot, &scope_ids)
                {
                    for item in folded.iter().filter(|item| item.is_open()) {
                        let Some(sid) = item.session_id.as_lossless().as_str() else {
                            continue;
                        };
                        let Some(item_id) = encoded_id(&item.item_id) else {
                            continue;
                        };
                        found.push(PendingDecision {
                            kind: "review",
                            session_id: sid.to_owned(),
                            request_id: item_id,
                            summary: review_payload_summary(&item.deferral.payload),
                            follow_up_tools: follow_up_tools("session.review.changed", "").to_vec(),
                        });
                    }
                }
                if need_subagent_questions && !scope_ids.is_empty() {
                    let scope_set = scope_ids
                        .iter()
                        .filter_map(|id| id.as_str().map(str::to_owned))
                        .collect::<BTreeSet<_>>();
                    for parent_str in parent_ids {
                        let Ok(parent_id) = session::Id::new(parent_str.as_str()) else {
                            continue;
                        };
                        let Ok(snapshots) = orchestration.question_snapshots(&parent_id) else {
                            continue;
                        };
                        for snapshot in snapshots {
                            let Some(child_id) = snapshot.task.session_id.as_lossless().as_str()
                            else {
                                continue;
                            };
                            if !scope_set.contains(child_id) {
                                continue;
                            }
                            let Some(question) = snapshot.task.question else {
                                continue;
                            };
                            if question.deferred == Some(true) {
                                continue;
                            }
                            let Some(qid) = encoded_id(&question.id) else {
                                continue;
                            };
                            found.push(PendingDecision {
                                kind: "subagent_question",
                                session_id: child_id.to_owned(),
                                request_id: qid,
                                summary: question
                                    .text
                                    .as_str()
                                    .unwrap_or("Subagent question")
                                    .to_owned(),
                                follow_up_tools: follow_up_tools(
                                    "session.task.updated",
                                    "question_asked",
                                )
                                .to_vec(),
                            });
                        }
                    }
                }
            }
            found
        },
    )
}

fn encoded_id(value: &(impl DomainEncode + ?Sized)) -> Option<String> {
    match value.encode() {
        JsonValue::String(text) => text.as_str().map(str::to_owned),
        _ => None,
    }
}

fn join_lossless(values: &[LosslessString], sep: &str) -> String {
    values
        .iter()
        .filter_map(|value| value.as_str())
        .collect::<Vec<_>>()
        .join(sep)
}

fn review_payload_summary(payload: &session_review::Payload) -> String {
    match payload {
        session_review::Payload::Permission(p) => {
            format!(
                "{}: {}",
                p.action.as_str().unwrap_or("permission"),
                join_lossless(&p.resources, ", ")
            )
        }
        session_review::Payload::Guardrail(p) => {
            format!(
                "{}: {} — {}",
                p.action.as_str().unwrap_or("guardrail"),
                join_lossless(&p.resources, ", "),
                p.reason.as_str().unwrap_or("")
            )
        }
        session_review::Payload::Question(p) => p
            .questions
            .iter()
            .filter_map(|q| q.question.as_str())
            .collect::<Vec<_>>()
            .join("; "),
        session_review::Payload::Form(p) => p.title.as_str().unwrap_or("Form").to_owned(),
        session_review::Payload::SubagentQuestion(p) => {
            p.text.as_str().unwrap_or("Subagent question").to_owned()
        }
        session_review::Payload::Recovery(p) => {
            let names = p
                .tools
                .iter()
                .filter_map(|tool| tool.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            format!("Recovery: {names}")
        }
    }
}

fn lookup_folded_review(
    store_client: Option<&ycoding_store::Client>,
    session_id: Option<&str>,
    item_id: Option<&str>,
) -> (Option<String>, Option<String>) {
    let (Some(client), Some(session_id), Some(item_id)) = (store_client, session_id, item_id)
    else {
        return (None, None);
    };
    let Ok(snapshot) = client.snapshot() else {
        return (None, None);
    };
    let Ok(folded) = review_fold::fold(&snapshot, &[LosslessString::from(session_id)]) else {
        return (None, None);
    };
    let Some(item) = folded
        .into_iter()
        .find(|entry| encoded_id(&entry.item_id).as_deref() == Some(item_id))
    else {
        return (None, None);
    };
    let kind = encoded_id(&item.deferral.kind);
    let request_id = match &item.deferral.payload {
        session_review::Payload::Permission(p) => encoded_id(&p.request_id),
        session_review::Payload::Guardrail(p) => encoded_id(&p.request_id),
        _ => match &item.deferral.origin {
            session_review::Origin::Request { request_id, .. } => {
                request_id.as_str().map(str::to_owned)
            }
            session_review::Origin::Question { question_id } => encoded_id(question_id),
            session_review::Origin::Tool { .. } => None,
        },
    };
    (kind, request_id)
}

fn map_item(
    item: &Item,
    sessions: &store::Service,
    store_client: Option<&ycoding_store::Client>,
    state_tracker: &mut RouterState,
    seq: u64,
) -> Option<MappedEvent> {
    let (raw_type, source_id, created, data) = match &item.payload {
        event_feed::Payload::Durable(event) => (
            event.type_.as_str()?,
            event.id.as_str().unwrap_or("").to_owned(),
            event.created,
            event.data.clone(),
        ),
        event_feed::Payload::Ephemeral(event) => (
            event.data.name(),
            event.id.as_str().unwrap_or("").to_owned(),
            event.created,
            event.data.encode(),
        ),
    };
    let kind = raw_type.strip_suffix(".1").unwrap_or(raw_type);
    let mut session_id = text(get(&data, "sessionID")).map(str::to_owned);
    let mut request_id = None;
    let mut item_id = None;
    let mut task_id = None;
    let mut category = None;
    let mut reason = None;
    let mut is_question_form = false;
    let (name, state) = match kind {
        "question.asked" => {
            request_id = text(get(&data, "id")).map(str::to_owned);
            ("session.question.changed", "pending".to_owned())
        }
        "question.replied" => {
            request_id = text(get(&data, "requestID")).map(str::to_owned);
            ("session.question.changed", "resolved".to_owned())
        }
        "question.rejected" => {
            request_id = text(get(&data, "requestID")).map(str::to_owned);
            reason = Some("rejected".to_owned());
            ("session.question.changed", "cancelled".to_owned())
        }
        "question.timed_out" => {
            request_id = text(get(&data, "requestID")).map(str::to_owned);
            reason = Some("timed_out".to_owned());
            ("session.question.changed", "cancelled".to_owned())
        }
        "question.deferred" => {
            request_id = text(get(&data, "requestID")).map(str::to_owned);
            item_id = text(get(&data, "itemID")).map(str::to_owned);
            ("session.question.changed", "deferred".to_owned())
        }
        "guardrail.asked" => {
            request_id = text(get(&data, "id")).map(str::to_owned);
            ("session.guardrail.changed", "pending".to_owned())
        }
        "guardrail.replied" => {
            request_id = text(get(&data, "requestID")).map(str::to_owned);
            reason = text(get(&data, "reply")).map(str::to_owned);
            ("session.guardrail.changed", "resolved".to_owned())
        }
        "guardrail.deferred" => {
            request_id = text(get(&data, "requestID")).map(str::to_owned);
            item_id = text(get(&data, "itemID")).map(str::to_owned);
            ("session.guardrail.changed", "deferred".to_owned())
        }
        "guardrail.cancelled" => {
            request_id = text(get(&data, "requestID")).map(str::to_owned);
            reason = text(get(&data, "reason")).map(str::to_owned);
            ("session.guardrail.changed", "cancelled".to_owned())
        }
        "guardrail.decided" => {
            let decision = text(get(&data, "decision"));
            if decision == Some("allow") {
                return None;
            }
            reason = decision.map(str::to_owned);
            let state = if decision == Some("ask") {
                "pending"
            } else {
                "resolved"
            };
            ("session.guardrail.changed", state.to_owned())
        }
        "session.guardrail.escalated" => {
            request_id = text(get(&data, "requestID")).map(str::to_owned);
            ("session.guardrail.changed", "pending".to_owned())
        }
        "session.guardrail.decided" => {
            request_id = text(get(&data, "requestID")).map(str::to_owned);
            if let Some(review_session) = text(get(&data, "reviewSessionID")) {
                session_id = Some(review_session.to_owned());
            }
            reason = text(get(&data, "reply")).map(str::to_owned);
            ("session.guardrail.changed", "resolved".to_owned())
        }
        "session.guardrail.approved" => {
            request_id = text(get(&data, "requestID")).map(str::to_owned);
            reason = Some("approved".to_owned());
            ("session.guardrail.changed", "resolved".to_owned())
        }
        "session.guardrail.dismissed" => {
            request_id = text(get(&data, "requestID")).map(str::to_owned);
            if let Some(review_session) = text(get(&data, "reviewSessionID")) {
                session_id = Some(review_session.to_owned());
            }
            category = text(get(&data, "ruleID")).map(str::to_owned);
            reason = Some("dismissed".to_owned());
            ("session.guardrail.changed", "resolved".to_owned())
        }
        "permission.asked" => {
            request_id = text(get(&data, "id")).map(str::to_owned);
            category = text(get(&data, "action")).map(str::to_owned);
            ("session.permission.changed", "pending".to_owned())
        }
        "permission.replied" => {
            request_id = text(get(&data, "requestID")).map(str::to_owned);
            reason = text(get(&data, "reply")).map(str::to_owned);
            ("session.permission.changed", "resolved".to_owned())
        }
        "permission.deferred" => {
            request_id = text(get(&data, "requestID")).map(str::to_owned);
            item_id = text(get(&data, "itemID")).map(str::to_owned);
            ("session.permission.changed", "deferred".to_owned())
        }
        "permission.cancelled" => {
            request_id = text(get(&data, "requestID")).map(str::to_owned);
            ("session.permission.changed", "cancelled".to_owned())
        }
        "form.created" => {
            let form = get(&data, "form")?;
            session_id = text(get(form, "sessionID")).map(str::to_owned);
            request_id = text(get(form, "id")).map(str::to_owned);
            if text(get(form, "metadata").and_then(|meta| get(meta, "kind"))) == Some("question") {
                is_question_form = true;
                category = Some("question".to_owned());
                if let Some(form_id) = request_id.clone() {
                    state_tracker.track_question_form(form_id);
                }
            }
            ("session.form.changed", "pending".to_owned())
        }
        "form.replied" | "form.answered" => {
            request_id = text(get(&data, "id")).map(str::to_owned);
            item_id = text(get(&data, "itemID")).map(str::to_owned);
            if text(get(&data, "metadata").and_then(|meta| get(meta, "kind"))) == Some("question")
                || request_id
                    .as_deref()
                    .is_some_and(|id| state_tracker.take_question_form(id))
            {
                is_question_form = true;
                category = Some("question".to_owned());
            }
            ("session.form.changed", "resolved".to_owned())
        }
        "form.cancelled" | "form.dismissed" => {
            request_id = text(get(&data, "id")).map(str::to_owned);
            item_id = text(get(&data, "itemID")).map(str::to_owned);
            if text(get(&data, "metadata").and_then(|meta| get(meta, "kind"))) == Some("question")
                || request_id
                    .as_deref()
                    .is_some_and(|id| state_tracker.take_question_form(id))
            {
                is_question_form = true;
                category = Some("question".to_owned());
            }
            ("session.form.changed", "cancelled".to_owned())
        }
        "form.timed_out" => {
            request_id = text(get(&data, "id")).map(str::to_owned);
            item_id = text(get(&data, "itemID")).map(str::to_owned);
            if text(get(&data, "metadata").and_then(|meta| get(meta, "kind"))) == Some("question")
                || request_id
                    .as_deref()
                    .is_some_and(|id| state_tracker.take_question_form(id))
            {
                is_question_form = true;
                category = Some("question".to_owned());
            }
            reason = Some("timed_out".to_owned());
            ("session.form.changed", "cancelled".to_owned())
        }
        "form.deferred" => {
            request_id = text(get(&data, "id")).map(str::to_owned);
            item_id = text(get(&data, "itemID")).map(str::to_owned);
            if text(get(&data, "metadata").and_then(|meta| get(meta, "kind"))) == Some("question")
                || request_id
                    .as_deref()
                    .is_some_and(|id| state_tracker.take_question_form(id))
            {
                is_question_form = true;
                category = Some("question".to_owned());
            }
            ("session.form.changed", "deferred".to_owned())
        }
        "session.review.deferred" | "session.review.decided" | "session.review.withdrawn" => {
            let payload = get(&data, "payload");
            let origin = get(&data, "origin");
            let decision = get(&data, "decision");
            item_id = text(get(&data, "itemID")).map(str::to_owned);
            request_id = text(get(&data, "requestID"))
                .or_else(|| text(payload.and_then(|value| get(value, "requestID"))))
                .or_else(|| text(origin.and_then(|value| get(value, "requestID"))))
                .or_else(|| text(origin.and_then(|value| get(value, "questionID"))))
                .map(str::to_owned);
            category = text(get(&data, "kind"))
                .or_else(|| text(decision.and_then(|value| get(value, "kind"))))
                .map(str::to_owned);
            if kind == "session.review.deferred" {
                if let Some(id) = item_id.clone() {
                    state_tracker.track_review_meta(id, category.clone(), request_id.clone());
                }
            } else {
                if let Some(id) = item_id.as_deref()
                    && let Some((saved_kind, saved_req)) = state_tracker.take_review_meta(id)
                {
                    if category.is_none() {
                        category = saved_kind;
                    }
                    if request_id.is_none() {
                        request_id = saved_req;
                    }
                }
                if category.is_none() || request_id.is_none() {
                    let (folded_kind, folded_req) = lookup_folded_review(
                        store_client,
                        session_id.as_deref(),
                        item_id.as_deref(),
                    );
                    if category.is_none() {
                        category = folded_kind;
                    }
                    if request_id.is_none() {
                        request_id = folded_req;
                    }
                }
            }
            reason = if kind == "session.review.withdrawn" {
                text(get(&data, "reason")).map(str::to_owned)
            } else {
                text(decision.and_then(|value| get(value, "reply")))
                    .or_else(|| text(decision.and_then(|value| get(value, "choice"))))
                    .or_else(|| {
                        (decision.and_then(|value| get(value, "dismissed"))
                            == Some(&JsonValue::Bool(true)))
                        .then_some("dismissed")
                    })
                    .map(str::to_owned)
            };
            let state = match kind {
                "session.review.deferred" => "deferred",
                "session.review.decided" => "resolved",
                _ => "cancelled",
            };
            ("session.review.changed", state.to_owned())
        }
        "session.task.updated" => {
            let change = get(&data, "change")?;
            let state = text(get(change, "type"))?;
            task_id = session_id.clone();
            request_id = text(get(change, "question").and_then(|value| get(value, "id")))
                .or_else(|| text(get(change, "answer").and_then(|value| get(value, "questionID"))))
                .or_else(|| text(get(change, "questionID")))
                .map(str::to_owned);
            ("session.task.updated", state.to_owned())
        }
        "session.execution.started" => ("session.progress", "started".to_owned()),
        "session.execution.succeeded" => ("session.completed", "completed".to_owned()),
        "session.work.completed" => {
            reason = Some("work_completed".to_owned());
            ("session.completed", "completed".to_owned())
        }
        "session.execution.failed" => {
            category =
                text(get(&data, "error").and_then(|value| get(value, "type"))).map(str::to_owned);
            ("session.error", "failed".to_owned())
        }
        "session.execution.interrupted" => {
            reason = text(get(&data, "reason")).map(str::to_owned);
            ("session.error", "interrupted".to_owned())
        }
        "coordination.updated" => {
            item_id = text(get(&data, "groupID")).map(str::to_owned);
            ("coordination.updated", "updated".to_owned())
        }
        _ => return None,
    };
    let root_session_id = session_id
        .as_deref()
        .and_then(|id| ancestor_chain(sessions, id).into_iter().last());
    Some(MappedEvent {
        name,
        state,
        session_id,
        root_session_id,
        source_id,
        request_id,
        item_id,
        task_id,
        category,
        reason,
        created,
        seq,
        is_question_form,
    })
}

fn ancestor_chain(sessions: &store::Service, session_id: &str) -> Vec<String> {
    let mut chain = Vec::new();
    let mut current = Some(session_id.to_owned());
    while let Some(id) = current {
        if chain.len() >= 64 || chain.contains(&id) {
            break;
        }
        chain.push(id.clone());
        current = session::Id::new(id.as_str())
            .ok()
            .and_then(|parsed| sessions.get(&parsed).ok().flatten())
            .and_then(|info| info.parent_id)
            .and_then(|parent| parent.as_lossless().as_str().map(str::to_owned));
    }
    chain
}

fn matches_filter(
    event: &MappedEvent,
    chain: &[String],
    filter_session_id: Option<&str>,
    include_descendants: bool,
    events: &[String],
) -> bool {
    let matches_name = events.iter().any(|candidate| {
        candidate == event.name
            || (event.is_question_form && candidate == "session.question.changed")
    });
    if !matches_name {
        return false;
    }
    let Some(target) = filter_session_id else {
        return true;
    };
    if event.session_id.as_deref() == Some(target) {
        return true;
    }
    include_descendants && chain.iter().any(|ancestor| ancestor == target)
}

fn follow_up_tools(event_name: &str, state: &str) -> &'static [&'static str] {
    match event_name {
        "session.question.changed" => &[
            "mcp__ycoding_app__session_question_list",
            "mcp__ycoding_app__session_question_reply",
        ],
        "session.guardrail.changed" => &[
            "mcp__ycoding_app__session_guardrail_request_list",
            "mcp__ycoding_app__session_guardrail_reply",
        ],
        "session.permission.changed" => &[
            "mcp__ycoding_app__session_permission_list",
            "mcp__ycoding_app__session_permission_reply",
        ],
        "session.form.changed" => &[
            "mcp__ycoding_app__session_form_list",
            "mcp__ycoding_app__session_form_reply",
        ],
        "session.review.changed" => &[
            "mcp__ycoding_app__session_review_list",
            "mcp__ycoding_app__session_review_decide",
        ],
        "session.task.updated" if state == "question_asked" => &[
            "mcp__ycoding_app__session_subagent_list",
            "mcp__ycoding_app__session_subagent_answer",
        ],
        "session.task.updated" => &[
            "mcp__ycoding_app__session_subagent_list",
            "mcp__ycoding_app__session_family_activity",
        ],
        "coordination.updated" => &[
            "mcp__ycoding_app__coordination_board",
            "mcp__ycoding_app__coordination_get",
        ],
        _ => &[
            "mcp__ycoding_app__session_snapshot",
            "mcp__ycoding_app__session_messages",
        ],
    }
}

fn format_wake_message(event: &MappedEvent, seq: u64) -> String {
    let mut lines = vec![format!(
        "[YCoding Event] {} (state={}, seq={})",
        event.name, event.state, seq
    )];
    if let Some(session_id) = &event.session_id {
        lines.push(format!("sessionID: {session_id}"));
    }
    if let Some(root_session_id) = &event.root_session_id {
        lines.push(format!("rootSessionID: {root_session_id}"));
    }
    if let Some(request_id) = &event.request_id {
        lines.push(format!("requestID: {request_id}"));
    }
    if let Some(item_id) = &event.item_id {
        lines.push(format!("itemID: {item_id}"));
    }
    if let Some(task_id) = &event.task_id {
        lines.push(format!("taskID: {task_id}"));
    }
    if let Some(category) = &event.category {
        lines.push(format!("category: {category}"));
    }
    if let Some(reason) = &event.reason {
        lines.push(format!("reason: {reason}"));
    }
    if !event.source_id.is_empty() {
        lines.push(format!("sourceID: {}", event.source_id));
    }
    lines.push(format!(
        "Follow-up tools: {}",
        follow_up_tools(event.name, &event.state).join(", ")
    ));
    lines.push(WAKE_END_TURN_GUIDANCE.to_owned());
    lines.push(NON_APPROVAL_DISCLAIMER.to_owned());
    lines.join("\n")
}

fn default_subscribe_events() -> Vec<String> {
    SUPPORTED_EVENTS
        .iter()
        .filter(|(name, _)| *name != "session.progress")
        .map(|(name, _)| (*name).to_owned())
        .collect()
}

fn parse_events_filter(arguments: &JsonValue) -> Result<Vec<String>, &'static str> {
    let supported = SUPPORTED_EVENTS
        .iter()
        .map(|(name, _)| *name)
        .collect::<BTreeSet<_>>();
    match get(arguments, "events") {
        None | Some(JsonValue::Null) => Ok(default_subscribe_events()),
        Some(JsonValue::Array(items)) if items.is_empty() => Ok(default_subscribe_events()),
        Some(JsonValue::Array(items)) => {
            let mut result = BTreeSet::new();
            for item in items {
                let Some(name) = text(Some(item)) else {
                    return Err("events entries must be supported event name strings");
                };
                if !supported.contains(name) {
                    return Err("events contains an unsupported event name");
                }
                result.insert(name.to_owned());
            }
            Ok(result.into_iter().collect())
        }
        _ => Err("events must be an array of supported event names"),
    }
}

fn optional_session_id(arguments: &JsonValue) -> Result<Option<String>, &'static str> {
    match get(arguments, "sessionID") {
        None | Some(JsonValue::Null) => Ok(None),
        Some(value) => session::Id::decode(value)
            .map(|id| id.as_lossless().as_str().map(str::to_owned))
            .map_err(|_| "sessionID must name a valid Session"),
    }
}

fn optional_bool(arguments: &JsonValue, key: &str, default: bool) -> Result<bool, &'static str> {
    match get(arguments, key) {
        None | Some(JsonValue::Null) => Ok(default),
        Some(&JsonValue::Bool(value)) => Ok(value),
        _ => Err("boolean parameter has invalid type"),
    }
}

fn optional_u64(
    arguments: &JsonValue,
    key: &str,
    default: u64,
    min: u64,
    max: u64,
) -> Result<u64, &'static str> {
    match get(arguments, key) {
        None | Some(JsonValue::Null) => Ok(default),
        Some(&JsonValue::Number(value))
            if value.is_finite()
                && value.fract() == 0.0
                && value >= min as f64
                && value <= max as f64 =>
        {
            Ok(value as u64)
        }
        _ => Err("numeric parameter is out of allowed range"),
    }
}

fn required_id(arguments: &JsonValue, key: &str) -> Option<String> {
    text(get(arguments, key))
        .filter(|value| !value.is_empty() && value.encode_utf16().count() <= 256)
        .map(str::to_owned)
}

fn check_object_keys(arguments: &JsonValue, allowed: &[&str]) -> Result<(), &'static str> {
    let JsonValue::Object(entries) = arguments else {
        return Err("arguments must be an object");
    };
    for (key, _) in entries.iter() {
        let Some(name) = key.as_str() else {
            return Err("unknown argument");
        };
        if !allowed.contains(&name) {
            return Err("unknown argument");
        }
    }
    Ok(())
}

fn get<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(entries) => entries.get(&key.into()),
        _ => None,
    }
}

fn text(value: Option<&JsonValue>) -> Option<&str> {
    match value? {
        JsonValue::String(value) => value.as_str(),
        _ => None,
    }
}

fn completed(structured: JsonValue) -> external::Outcome {
    external::Outcome::Completed(ToolOutput {
        structured,
        content: Vec::new(),
    })
}

fn invalid(message: &str) -> external::Outcome {
    failed("tool.invalid_arguments", message)
}

fn failed(code: &str, message: &str) -> external::Outcome {
    external::Outcome::Failed(session_error::Error {
        r#type: code.into(),
        message: message.into(),
    })
}

fn record<const N: usize, const R: usize>(
    properties: [(&str, JsonValue); N],
    required: [&str; R],
) -> JsonValue {
    let mut fields = JsonObject::new();
    for (name, schema) in properties {
        fields.insert(name.into(), schema);
    }
    let mut encoder = ObjectEncoder::new()
        .field("type", "object")
        .field("properties", &fields);
    if !required.is_empty() {
        encoder = encoder.field("required", &required.map(LosslessString::from).to_vec());
    }
    encoder.field("additionalProperties", &false).finish()
}

fn text_schema(maximum: usize) -> JsonValue {
    ObjectEncoder::new()
        .field("type", "string")
        .field("minLength", &1.0)
        .field("maxLength", &(maximum as f64))
        .finish()
}

fn session_schema() -> JsonValue {
    ObjectEncoder::new()
        .field("type", "string")
        .field("minLength", &1.0)
        .field("maxLength", &128.0)
        .field("pattern", "^ses[A-Za-z0-9_-]+$")
        .finish()
}

fn bool_schema() -> JsonValue {
    ObjectEncoder::new().field("type", "boolean").finish()
}

fn integer_schema(min: u64, max: u64) -> JsonValue {
    ObjectEncoder::new()
        .field("type", "integer")
        .field("minimum", &(min as f64))
        .field("maximum", &(max as f64))
        .finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dots::carrier::test_support::HostFixture;
    use ycoding_core::{
        event_feed::{Data, Ephemeral},
        ycoding_schema::{coordination, form, guardrail, location, permission, question},
        ycoding_store::session::NewEvent,
    };

    struct MockMessenger {
        sent: Mutex<Vec<JsonValue>>,
        attempts: Mutex<Vec<JsonValue>>,
        fail_next_sends: Mutex<usize>,
        send_outcomes: Mutex<std::collections::VecDeque<(Duration, Result<JsonValue, String>)>>,
        threads_response: Mutex<JsonValue>,
        readable_threads: Mutex<BTreeMap<String, JsonValue>>,
    }

    impl MockMessenger {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                sent: Mutex::new(Vec::new()),
                attempts: Mutex::new(Vec::new()),
                fail_next_sends: Mutex::new(0),
                send_outcomes: Mutex::new(std::collections::VecDeque::new()),
                threads_response: Mutex::new(
                    ObjectEncoder::new()
                        .field("dotID", "dot_1")
                        .field("rootThreadID", "thr_root_1")
                        .field(
                            "threads",
                            &vec![
                                ObjectEncoder::new()
                                    .field("threadID", "thr_root_1")
                                    .field("kind", "root")
                                    .field("name", "Root Dot Thread")
                                    .finish(),
                                ObjectEncoder::new()
                                    .field("threadID", "thr_task_1")
                                    .field("kind", "task")
                                    .field("name", "Fresh V native smoke test")
                                    .finish(),
                            ],
                        )
                        .field("tasks", &Vec::<JsonValue>::new())
                        .finish(),
                ),
                readable_threads: Mutex::new(BTreeMap::new()),
            })
        }

        fn fail_sends(&self, count: usize) {
            *self.fail_next_sends.lock().unwrap() = count;
        }

        fn push_send_outcome(&self, delay: Duration, outcome: Result<JsonValue, String>) {
            self.send_outcomes
                .lock()
                .unwrap()
                .push_back((delay, outcome));
        }

        fn attempts(&self) -> Vec<JsonValue> {
            self.attempts.lock().unwrap().clone()
        }

        fn allow_subagent(&self, thread_id: &str, name: &str, parent_id: &str) {
            self.readable_threads.lock().unwrap().insert(
                thread_id.to_owned(),
                ObjectEncoder::new()
                    .field(
                        "thread",
                        &ObjectEncoder::new()
                            .field("threadID", thread_id)
                            .field("kind", "subagent")
                            .field("name", name)
                            .field("parentThreadID", parent_id)
                            .finish(),
                    )
                    .field("turns", &Vec::<JsonValue>::new())
                    .finish(),
            );
        }

        fn sent(&self) -> Vec<JsonValue> {
            self.sent.lock().unwrap().clone()
        }
    }

    impl DotMessenger for MockMessenger {
        fn call<'a>(
            &'a self,
            operation: conversation::Operation,
            input: JsonValue,
        ) -> MessengerFuture<'a, Result<JsonValue, String>> {
            Box::pin(async move {
                match operation {
                    conversation::Operation::Threads => {
                        Ok(self.threads_response.lock().unwrap().clone())
                    }
                    conversation::Operation::Read => {
                        let thread_id = get(&input, "params")
                            .and_then(|params| text(get(params, "threadID")))
                            .unwrap_or_default();
                        self.readable_threads
                            .lock()
                            .unwrap()
                            .get(thread_id)
                            .cloned()
                            .ok_or_else(|| "This thread does not belong to your Dot.".into())
                    }
                    conversation::Operation::Send => {
                        self.attempts.lock().unwrap().push(input.clone());
                        let scripted = self.send_outcomes.lock().unwrap().pop_front();
                        if let Some((delay, outcome)) = scripted {
                            if !delay.is_zero() {
                                tokio::time::sleep(delay).await;
                            }
                            if outcome.is_ok() {
                                self.sent.lock().unwrap().push(input);
                            }
                            return outcome;
                        }
                        let mut remaining = self.fail_next_sends.lock().unwrap();
                        if *remaining > 0 {
                            *remaining -= 1;
                            return Err("durable stream reconnecting".into());
                        }
                        drop(remaining);
                        self.sent.lock().unwrap().push(input);
                        Ok(ObjectEncoder::new().field("admission", "started").finish())
                    }
                    _ => Err("unsupported".into()),
                }
            })
        }
    }

    async fn create_session(
        sessions: &store::Service,
        project_id: &ycoding_core::ycoding_schema::project::Id,
        location: &location::Ref,
        id: &str,
        parent_id: Option<&str>,
    ) {
        let now = crate::ids::now_millis();
        let mut data = ObjectEncoder::new()
            .field("sessionID", id)
            .field("projectID", project_id)
            .field("scope", &session::Scope::Bound)
            .field("location", location)
            .field("title", "Test Session")
            .field("created", &(now as f64));
        if let Some(parent_id) = parent_id {
            data = data.field("parentID", parent_id);
        }
        sessions
            .create(NewEvent {
                id: format!("evt_create_{id}").into(),
                aggregate_id: id.into(),
                created: now,
                type_: "session.created.2".into(),
                data: data.finish(),
            })
            .await
            .unwrap();
    }

    async fn wait_for_sent(messenger: &MockMessenger, expected: usize) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            if messenger.sent().len() >= expected {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!(
            "timed out waiting for {expected} Dot wake deliveries; got {}",
            messenger.sent().len()
        );
    }

    fn structured(outcome: (JsonValue, bool)) -> JsonValue {
        get(&outcome.0, "structuredContent")
            .cloned()
            .unwrap_or_else(|| panic!("missing structuredContent: {:?}", outcome.0))
    }

    #[tokio::test]
    async fn dot_event_router_delivers_all_categories_for_session_descendants_and_machine_wide() {
        let production = crate::production::tests::fixture("{}", "{}");
        let client = production.client();
        let sessions = production.sessions();
        let locations = production.locations();
        let (root, _) = production.root_location(&locations);
        let feed = Feed::attach(&client);
        let messenger = MockMessenger::new();
        let host = HostFixture::new().await;
        let router = DotEventRouter::with_messenger(
            feed.clone(),
            sessions.clone(),
            Some(messenger.clone()),
            Some(host.host.clone()),
        );

        create_session(
            &sessions,
            &root.project_id,
            &root.location,
            "ses_root_1",
            None,
        )
        .await;
        create_session(
            &sessions,
            &root.project_id,
            &root.location,
            "ses_child_1",
            Some("ses_root_1"),
        )
        .await;
        create_session(
            &sessions,
            &root.project_id,
            &root.location,
            "ses_other_1",
            None,
        )
        .await;

        let ctx = StdioContext {
            thread_id: Some("thr_task_1".into()),
            cwd: Some("/tmp".into()),
        };

        let listed = structured(
            router
                .call(
                    "events_list",
                    &ObjectEncoder::new().finish(),
                    &ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        assert_eq!(text(get(&listed, "currentThreadID")), Some("thr_task_1"));
        assert!(matches!(
            get(&listed, "events"),
            Some(JsonValue::Array(items)) if items.len() == SUPPORTED_EVENTS.len()
        ));

        let sub = structured(
            router
                .call(
                    "events_subscribe",
                    &ObjectEncoder::new()
                        .field("requestID", "req-sub-session")
                        .field("sessionID", "ses_root_1")
                        .field("includeDescendants", &true)
                        .finish(),
                    &ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        let sub_id = text(get(&sub, "subscriptionID")).unwrap().to_owned();
        assert_eq!(text(get(&sub, "resolvedThreadID")), Some("thr_task_1"));

        let now = crate::ids::now_millis();
        feed.publish(Ephemeral {
            id: "evt_q1".into(),
            created: now,
            session: Some(session::Id::new("ses_child_1").unwrap()),
            location: None,
            metadata: None,
            data: Data::QuestionAsked(Box::new(
                question::Request::decode(
                    &ycoding_core::ycoding_schema::parse_json(
                        r#"{"id":"que_1","sessionID":"ses_child_1","questions":[{"header":"H","question":"Proceed?","options":[{"label":"Yes","description":"Ok"}]}]}"#,
                    )
                    .unwrap(),
                )
                .unwrap(),
            )),
        });
        feed.publish(Ephemeral {
            id: "evt_g1".into(),
            created: now,
            session: Some(session::Id::new("ses_root_1").unwrap()),
            location: None,
            metadata: None,
            data: Data::GuardrailAsked(Box::new(
                guardrail::Request::decode(
                    &ycoding_core::ycoding_schema::parse_json(
                        r#"{"id":"grq_1","rootSessionID":"ses_root_1","sessionID":"ses_root_1","action":"bash","resources":["rm -rf /tmp/x"],"ruleIDs":["destructive"],"reason":"Dangerous","standard":true}"#,
                    )
                    .unwrap(),
                )
                .unwrap(),
            )),
        });
        feed.publish(Ephemeral {
            id: "evt_p1".into(),
            created: now,
            session: Some(session::Id::new("ses_root_1").unwrap()),
            location: None,
            metadata: None,
            data: Data::PermissionAsked(Box::new(
                permission::Request::decode(
                    &ycoding_core::ycoding_schema::parse_json(
                        r#"{"id":"per_1","sessionID":"ses_root_1","action":"bash","resources":["*"],"metadata":{},"always":[]}"#,
                    )
                    .unwrap(),
                )
                .unwrap(),
            )),
        });
        feed.publish(Ephemeral {
            id: "evt_f1".into(),
            created: now,
            session: Some(session::Id::new("ses_root_1").unwrap()),
            location: None,
            metadata: None,
            data: Data::FormCreated(Box::new(form::CreatedData {
                form: form::Info {
                    id: form::Id::decode(&JsonValue::String("frm_1".into())).unwrap(),
                    session_id: "ses_root_1".into(),
                    title: "Input".into(),
                    metadata: None,
                    fields: form::Fields(vec![form::Field::External(form::ExternalField {
                        key: "k1".into(),
                        title: Some("Confirm".into()),
                        description: None,
                        url: "https://example.invalid".into(),
                    })]),
                    coordination_escalation: None,
                    assessment: None,
                },
            })),
        });

        let append_durable = |event_id: &str, agg: &str, event_type: &str, data: JsonValue| {
            let sessions = sessions.clone();
            let event_id = event_id.to_owned();
            let agg = agg.to_owned();
            let event_type = event_type.to_owned();
            async move {
                sessions
                    .publish(NewEvent {
                        id: event_id.into(),
                        aggregate_id: agg.into(),
                        created: now,
                        type_: event_type.into(),
                        data,
                    })
                    .await
                    .unwrap();
            }
        };

        append_durable(
            "evt_r1",
            "ses_root_1",
            "session.review.deferred.1",
            ObjectEncoder::new()
                .field("sessionID", "ses_root_1")
                .field("itemID", "rvw_1")
                .field("kind", "permission")
                .field("reason", "escalated")
                .field(
                    "origin",
                    &ObjectEncoder::new()
                        .field("requestID", "per_1")
                        .field("executor", &true)
                        .finish(),
                )
                .field(
                    "payload",
                    &ObjectEncoder::new()
                        .field("type", "permission")
                        .field("action", "bash")
                        .field("resources", &vec![JsonValue::String("*".into())])
                        .field("fingerprint", "a".repeat(64).as_str())
                        .field("fingerprintVersion", &1.0)
                        .field("requestID", "per_1")
                        .finish(),
                )
                .finish(),
        )
        .await;
        let launched = ycoding_core::ycoding_schema::session_orchestration::Change::Launched {
            parent_id: session::Id::new("ses_root_1").unwrap(),
            source: ycoding_core::ycoding_schema::tool_invocation::Source::External(
                ycoding_core::ycoding_schema::tool_invocation::ExternalSource {
                    invocation_id: "inv_1".into(),
                },
            ),
            invocation_id: "inv_1".into(),
            input_id: ycoding_core::ycoding_schema::session_message::Id::decode(
                &JsonValue::String("msg_task_1".into()),
            )
            .unwrap(),
            description: "Inspect repository".into(),
            agent: ycoding_core::ycoding_schema::agent::Id::decode(&JsonValue::String(
                "general".into(),
            ))
            .unwrap(),
            model: Box::new(ycoding_core::ycoding_schema::model::Ref {
                provider_id: ycoding_core::ycoding_schema::provider::Id("openai".into()),
                id: "gpt-5".into(),
                variant: None,
                profile: None,
            }),
            prompt_digest: "a".repeat(64).into(),
            background: true,
            delivery: ycoding_core::ycoding_schema::session_delivery::Delivery::Queue,
            usage_anchor: Box::new(None),
        };
        append_durable(
            "evt_t1",
            "ses_child_1",
            "session.task.updated.1",
            ObjectEncoder::new()
                .field("sessionID", "ses_child_1")
                .field("change", &launched)
                .finish(),
        )
        .await;
        append_durable(
            "evt_w1",
            "ses_root_1",
            "session.work.completed.1",
            ObjectEncoder::new()
                .field("sessionID", "ses_root_1")
                .field("inputID", "msg_input_1")
                .field("assistantMessageID", "msg_assistant_1")
                .finish(),
        )
        .await;
        append_durable(
            "evt_e1",
            "ses_root_1",
            "session.execution.failed.1",
            ObjectEncoder::new()
                .field("sessionID", "ses_root_1")
                .field(
                    "error",
                    &ObjectEncoder::new()
                        .field("type", "provider.timeout")
                        .field("message", "Provider timed out")
                        .finish(),
                )
                .finish(),
        )
        .await;

        wait_for_sent(&messenger, 8).await;
        let delivered = messenger.sent();
        assert_eq!(delivered.len(), 8);
        for message in &delivered {
            assert_eq!(
                text(get(message, "params").and_then(|p| get(p, "threadID"))),
                Some("thr_task_1")
            );
            let payload = get(message, "payload").unwrap();
            assert_eq!(text(get(payload, "mode")), Some("send"));
            let body = text(get(payload, "text")).unwrap();
            assert!(body.contains(NON_APPROVAL_DISCLAIMER));
            assert!(body.contains("mcp__ycoding_app__"));
        }
        let bodies = delivered
            .iter()
            .filter_map(|msg| text(get(msg, "payload").and_then(|p| get(p, "text"))))
            .collect::<Vec<_>>();
        assert!(
            bodies.iter().any(|b| b.contains("session.question.changed")
                && b.contains("rootSessionID: ses_root_1"))
        );
        assert!(
            bodies
                .iter()
                .any(|b| b.contains("session.guardrail.changed"))
        );
        assert!(
            bodies
                .iter()
                .any(|b| b.contains("session.permission.changed"))
        );
        assert!(bodies.iter().any(|b| b.contains("session.form.changed")));
        assert!(bodies.iter().any(|b| b.contains("session.review.changed")));
        assert!(bodies.iter().any(|b| b.contains("session.task.updated")));
        assert!(
            bodies
                .iter()
                .any(|b| b.contains("session.completed") && b.contains("work_completed"))
        );
        assert!(
            bodies
                .iter()
                .any(|b| b.contains("session.error") && b.contains("provider.timeout"))
        );

        let subs = structured(
            router
                .call(
                    "events_subscriptions",
                    &ObjectEncoder::new().finish(),
                    &ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        let JsonValue::Array(sub_list) = get(&subs, "subscriptions").unwrap() else {
            panic!("expected subscriptions array");
        };
        assert_eq!(sub_list.len(), 1);
        assert_eq!(
            get(&sub_list[0], "deliveredCount"),
            Some(&JsonValue::Number(8.0))
        );

        let unsub = structured(
            router
                .call(
                    "events_unsubscribe",
                    &ObjectEncoder::new()
                        .field("requestID", "req-unsub-1")
                        .field("subscriptionID", sub_id.as_str())
                        .finish(),
                    &ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        assert_eq!(get(&unsub, "removed"), Some(&JsonValue::Bool(true)));

        let global_sub = structured(
            router
                .call(
                    "events_subscribe",
                    &ObjectEncoder::new()
                        .field("requestID", "req-sub-global")
                        .field("target", "dot")
                        .finish(),
                    &ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        assert_eq!(
            text(get(&global_sub, "resolvedThreadID")),
            Some("thr_root_1")
        );

        feed.publish(Ephemeral {
            id: "evt_c1".into(),
            created: now,
            session: None,
            location: None,
            metadata: None,
            data: Data::CoordinationUpdated(Box::new(coordination::UpdatedData {
                group_id: coordination::GroupId::new("cgrp_test_1").unwrap(),
                revision: coordination::Revision::new(1).unwrap(),
                session_id: Some(session::Id::new("ses_other_1").unwrap()),
            })),
        });
        wait_for_sent(&messenger, 9).await;
        let last = messenger.sent().pop().unwrap();
        assert_eq!(
            text(get(&last, "params").and_then(|p| get(p, "threadID"))),
            Some("thr_root_1")
        );
        assert!(
            text(get(&last, "payload").and_then(|p| get(p, "text")))
                .unwrap()
                .contains("coordination.updated")
        );

        host.access.set(false, 1).await.unwrap();
        tokio::time::sleep(Duration::from_millis(40)).await;
        let after_off = structured(
            router
                .call(
                    "events_subscriptions",
                    &ObjectEncoder::new().finish(),
                    &ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        assert_eq!(
            get(&after_off, "subscriptions"),
            Some(&JsonValue::Array(Vec::new()))
        );

        router.shutdown().await;
    }

    #[tokio::test]
    async fn events_wait_returns_immediately_on_matching_event_and_times_out_cleanly() {
        let production = crate::production::tests::fixture("{}", "{}");
        let client = production.client();
        let sessions = production.sessions();
        let locations = production.locations();
        let (root, _) = production.root_location(&locations);
        let feed = Feed::attach(&client);
        let router = DotEventRouter::local(feed.clone(), sessions.clone());
        create_session(
            &sessions,
            &root.project_id,
            &root.location,
            "ses_wait_1",
            None,
        )
        .await;

        let ctx = StdioContext::default();
        let waiter = {
            let router = router.clone();
            let ctx = ctx.clone();
            tokio::spawn(async move {
                router
                    .call(
                        "events_wait",
                        &ObjectEncoder::new()
                            .field("sessionID", "ses_wait_1")
                            .field(
                                "events",
                                &vec![JsonValue::String("session.completed".into())],
                            )
                            .field("timeoutMs", &5_000.0)
                            .finish(),
                        &ctx,
                        None,
                        Cancellation::default(),
                    )
                    .await
                    .unwrap()
            })
        };

        tokio::time::sleep(Duration::from_millis(30)).await;
        let now = crate::ids::now_millis();
        sessions
            .publish(NewEvent {
                id: "evt_wait_done".into(),
                aggregate_id: "ses_wait_1".into(),
                created: now,
                type_: "session.execution.succeeded.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_wait_1")
                    .finish(),
            })
            .await
            .unwrap();

        let result = structured(waiter.await.unwrap());
        assert_eq!(get(&result, "matched"), Some(&JsonValue::Bool(true)));
        assert_eq!(get(&result, "timedOut"), Some(&JsonValue::Bool(false)));
        let JsonValue::Array(events) = get(&result, "events").unwrap() else {
            panic!("expected events array");
        };
        assert_eq!(events.len(), 1);
        assert_eq!(text(get(&events[0], "name")), Some("session.completed"));

        let timed_out = structured(
            router
                .call(
                    "events_wait",
                    &ObjectEncoder::new()
                        .field("sessionID", "ses_wait_1")
                        .field("timeoutMs", &1_000.0)
                        .finish(),
                    &ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        assert_eq!(get(&timed_out, "matched"), Some(&JsonValue::Bool(false)));
        assert_eq!(get(&timed_out, "timedOut"), Some(&JsonValue::Bool(true)));
        assert_eq!(
            get(&timed_out, "events"),
            Some(&JsonValue::Array(Vec::new()))
        );

        router.shutdown().await;
    }

    #[tokio::test]
    async fn subagent_thread_owns_event_subscription_and_current_without_host_id_fails_closed() {
        let production = crate::production::tests::fixture("{}", "{}");
        let client = production.client();
        let sessions = production.sessions();
        let locations = production.locations();
        let (root, _) = production.root_location(&locations);
        let feed = Feed::attach(&client);
        let messenger = MockMessenger::new();
        messenger.allow_subagent("thr_subagent_1", "Approval research worker", "thr_task_1");
        let host = HostFixture::new().await;
        let router = DotEventRouter::with_messenger(
            feed.clone(),
            sessions.clone(),
            Some(messenger.clone()),
            Some(host.host.clone()),
        );
        create_session(
            &sessions,
            &root.project_id,
            &root.location,
            "ses_sub_1",
            None,
        )
        .await;

        let subagent_ctx = StdioContext {
            thread_id: Some("thr_subagent_1".into()),
            cwd: Some("/tmp".into()),
        };
        let (sub_payload, sub_err) = router
            .call(
                "events_subscribe",
                &ObjectEncoder::new()
                    .field("requestID", "req-subagent-current")
                    .field("sessionID", "ses_sub_1")
                    .field("target", "current")
                    .finish(),
                &subagent_ctx,
                None,
                Cancellation::default(),
            )
            .await
            .unwrap();
        assert_ne!(
            get(&sub_payload, "isError"),
            Some(&JsonValue::Bool(true)),
            "subagent target=current should succeed: {sub_payload:?}"
        );
        let sub_data = structured((sub_payload, sub_err));
        assert_eq!(
            text(get(&sub_data, "resolvedThreadID")),
            Some("thr_subagent_1")
        );

        let now = crate::ids::now_millis();
        sessions
            .publish(NewEvent {
                id: "evt_sub_done".into(),
                aggregate_id: "ses_sub_1".into(),
                created: now,
                type_: "session.execution.succeeded.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_sub_1")
                    .finish(),
            })
            .await
            .unwrap();
        wait_for_sent(&messenger, 1).await;
        let sent = messenger.sent().pop().unwrap();
        assert_eq!(
            text(get(&sent, "params").and_then(|p| get(p, "threadID"))),
            Some("thr_subagent_1")
        );

        let empty_ctx = StdioContext::default();
        let (explicit_payload, explicit_err) = router
            .call(
                "events_subscribe",
                &ObjectEncoder::new()
                    .field("requestID", "req-subagent-explicit")
                    .field("sessionID", "ses_sub_1")
                    .field("target", "thr_subagent_1")
                    .finish(),
                &empty_ctx,
                None,
                Cancellation::default(),
            )
            .await
            .unwrap();
        assert_ne!(
            get(&explicit_payload, "isError"),
            Some(&JsonValue::Bool(true)),
            "explicit subagent threadID should succeed: {explicit_payload:?}"
        );
        assert_eq!(
            text(get(
                &structured((explicit_payload, explicit_err)),
                "resolvedThreadID"
            )),
            Some("thr_subagent_1")
        );

        let (missing_current, _) = router
            .call(
                "events_subscribe",
                &ObjectEncoder::new()
                    .field("requestID", "req-missing-current")
                    .field("sessionID", "ses_sub_1")
                    .field("target", "current")
                    .finish(),
                &empty_ctx,
                None,
                Cancellation::default(),
            )
            .await
            .unwrap();
        assert_eq!(
            get(&missing_current, "isError"),
            Some(&JsonValue::Bool(true)),
            "target=current without host threadID must not silently fall back to root: {missing_current:?}"
        );

        let (foreign_payload, _) = router
            .call(
                "events_subscribe",
                &ObjectEncoder::new()
                    .field("requestID", "req-foreign-thread")
                    .field("sessionID", "ses_sub_1")
                    .field("target", "thr_foreign_99")
                    .finish(),
                &empty_ctx,
                None,
                Cancellation::default(),
            )
            .await
            .unwrap();
        assert_eq!(
            get(&foreign_payload, "isError"),
            Some(&JsonValue::Bool(true)),
            "foreign threadID must be rejected: {foreign_payload:?}"
        );

        assert_eq!(
            router.thread_name("thr_subagent_1").await.as_deref(),
            Some("Approval research worker")
        );

        router.shutdown().await;
    }

    #[tokio::test]
    async fn dot_mode_disables_events_wait_and_retries_transient_push_deliveries() {
        let dot_defs = definitions_for(true);
        assert!(
            !dot_defs
                .iter()
                .any(|tool| tool.name.as_str() == Some("events_wait"))
        );
        assert!(
            dot_defs
                .iter()
                .any(|tool| tool.name.as_str() == Some("events_subscribe"))
        );
        let local_defs = definitions_for(false);
        assert!(
            local_defs
                .iter()
                .any(|tool| tool.name.as_str() == Some("events_wait"))
        );

        let production = crate::production::tests::fixture("{}", "{}");
        let client = production.client();
        let sessions = production.sessions();
        let locations = production.locations();
        let (root, _) = production.root_location(&locations);
        let feed = Feed::attach(&client);
        let messenger = MockMessenger::new();
        messenger.allow_subagent("thr_sub_retry", "Connection lane", "thr_task_1");
        let host = HostFixture::new().await;
        let router = DotEventRouter::with_messenger_and_retries(
            feed.clone(),
            sessions.clone(),
            Some(messenger.clone()),
            Some(host.host.clone()),
            vec![Duration::from_millis(10), Duration::from_millis(10)],
        );
        create_session(
            &sessions,
            &root.project_id,
            &root.location,
            "ses_retry_1",
            None,
        )
        .await;

        let ctx = StdioContext {
            thread_id: Some("thr_sub_retry".into()),
            cwd: Some("/tmp".into()),
        };

        let listed = structured(
            router
                .call(
                    "events_list",
                    &ObjectEncoder::new().finish(),
                    &ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        assert_eq!(
            get(&listed, "deliveryModes"),
            Some(&JsonValue::Array(vec![
                JsonValue::String("dot_thread".into()),
                JsonValue::String("webhook".into()),
            ]))
        );

        let (wait_payload, _) = router
            .call(
                "events_wait",
                &ObjectEncoder::new()
                    .field("sessionID", "ses_retry_1")
                    .field("timeoutMs", &1_000.0)
                    .finish(),
                &ctx,
                None,
                Cancellation::default(),
            )
            .await
            .unwrap();
        assert_eq!(
            get(&wait_payload, "isError"),
            Some(&JsonValue::Bool(true)),
            "events_wait must fail closed in Dot mode: {wait_payload:?}"
        );

        let sub = structured(
            router
                .call(
                    "events_subscribe",
                    &ObjectEncoder::new()
                        .field("requestID", "req-sub-retry")
                        .field("sessionID", "ses_retry_1")
                        .field("target", "current")
                        .finish(),
                    &ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        assert_eq!(text(get(&sub, "deliveryMode")), Some("dot_thread"));
        assert!(
            text(get(&sub, "instructions"))
                .unwrap_or_default()
                .contains("End your turn")
        );
        let JsonValue::Array(default_events) = get(&sub, "events").unwrap() else {
            panic!("expected default events array");
        };
        assert!(
            !default_events.contains(&JsonValue::String("session.progress".into())),
            "default subscription must not wake spuriously on session.progress"
        );

        let now = crate::ids::now_millis();
        sessions
            .publish(NewEvent {
                id: "evt_started_noise".into(),
                aggregate_id: "ses_retry_1".into(),
                created: now,
                type_: "session.execution.started.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_retry_1")
                    .finish(),
            })
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(
            messenger.attempts().is_empty(),
            "session.execution.started must not wake default subscribers"
        );

        messenger.fail_sends(2);
        sessions
            .publish(NewEvent {
                id: "evt_retry_done".into(),
                aggregate_id: "ses_retry_1".into(),
                created: now,
                type_: "session.execution.succeeded.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_retry_1")
                    .finish(),
            })
            .await
            .unwrap();
        wait_for_sent(&messenger, 1).await;

        let attempts = messenger.attempts();
        assert_eq!(attempts.len(), 3);
        let ids = attempts
            .iter()
            .map(|entry| {
                text(get(entry, "payload").and_then(|payload| get(payload, "clientMessageID")))
                    .unwrap()
            })
            .collect::<BTreeSet<_>>();
        assert_eq!(ids.len(), 1, "retries must reuse identical clientMessageID");
        let delivered = messenger.sent().pop().unwrap();
        let wake_text =
            text(get(&delivered, "payload").and_then(|payload| get(payload, "text"))).unwrap();
        assert!(wake_text.contains("session.completed"));
        assert!(wake_text.contains("without polling"));

        let subs = structured(
            router
                .call(
                    "events_subscriptions",
                    &ObjectEncoder::new().finish(),
                    &ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        let JsonValue::Array(items) = get(&subs, "subscriptions").unwrap() else {
            panic!("expected subscriptions array");
        };
        assert_eq!(
            get(&items[0], "deliveredCount"),
            Some(&JsonValue::Number(1.0))
        );
        assert_eq!(get(&items[0], "lastError"), None);

        router.shutdown().await;
    }

    #[tokio::test]
    async fn admission_unknown_is_not_counted_delivered_and_does_not_retry() {
        let production = crate::production::tests::fixture("{}", "{}");
        let client = production.client();
        let sessions = production.sessions();
        let locations = production.locations();
        let (root, _) = production.root_location(&locations);
        let feed = Feed::attach(&client);
        let messenger = MockMessenger::new();
        messenger.push_send_outcome(
            Duration::ZERO,
            Ok(ObjectEncoder::new().field("admission", "unknown").finish()),
        );
        let host = HostFixture::new().await;
        let router = DotEventRouter::with_messenger_and_retries(
            feed.clone(),
            sessions.clone(),
            Some(messenger.clone()),
            Some(host.host.clone()),
            vec![Duration::from_millis(10), Duration::from_millis(10)],
        );
        create_session(
            &sessions,
            &root.project_id,
            &root.location,
            "ses_unknown_1",
            None,
        )
        .await;
        let ctx = StdioContext {
            thread_id: Some("thr_task_1".into()),
            cwd: Some("/tmp".into()),
        };
        router
            .call(
                "events_subscribe",
                &ObjectEncoder::new()
                    .field("requestID", "req-sub-unknown")
                    .field("sessionID", "ses_unknown_1")
                    .finish(),
                &ctx,
                None,
                Cancellation::default(),
            )
            .await
            .unwrap();
        let now = crate::ids::now_millis();
        sessions
            .publish(NewEvent {
                id: "evt_unknown_1".into(),
                aggregate_id: "ses_unknown_1".into(),
                created: now,
                type_: "session.execution.succeeded.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_unknown_1")
                    .finish(),
            })
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(messenger.attempts().len(), 1);
        let subs = structured(
            router
                .call(
                    "events_subscriptions",
                    &ObjectEncoder::new().finish(),
                    &ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        let JsonValue::Array(items) = get(&subs, "subscriptions").unwrap() else {
            panic!("expected subscriptions array");
        };
        assert_eq!(
            get(&items[0], "deliveredCount"),
            Some(&JsonValue::Number(0.0))
        );
        assert_eq!(
            text(get(&items[0], "lastError")),
            Some("delivery admission unknown")
        );
        router.shutdown().await;
    }

    #[tokio::test]
    async fn per_subscription_deliveries_preserve_fifo_order_across_retries() {
        let production = crate::production::tests::fixture("{}", "{}");
        let client = production.client();
        let sessions = production.sessions();
        let locations = production.locations();
        let (root, _) = production.root_location(&locations);
        let feed = Feed::attach(&client);
        let messenger = MockMessenger::new();
        messenger.push_send_outcome(
            Duration::from_millis(40),
            Err("temporary disconnect".into()),
        );
        messenger.push_send_outcome(
            Duration::from_millis(40),
            Ok(ObjectEncoder::new().field("admission", "started").finish()),
        );
        messenger.push_send_outcome(
            Duration::ZERO,
            Ok(ObjectEncoder::new().field("admission", "steered").finish()),
        );
        let host = HostFixture::new().await;
        let router = DotEventRouter::with_messenger_and_retries(
            feed.clone(),
            sessions.clone(),
            Some(messenger.clone()),
            Some(host.host.clone()),
            vec![Duration::from_millis(15)],
        );
        create_session(
            &sessions,
            &root.project_id,
            &root.location,
            "ses_fifo_1",
            None,
        )
        .await;
        let ctx = StdioContext {
            thread_id: Some("thr_task_1".into()),
            cwd: Some("/tmp".into()),
        };
        router
            .call(
                "events_subscribe",
                &ObjectEncoder::new()
                    .field("requestID", "req-sub-fifo")
                    .field("sessionID", "ses_fifo_1")
                    .finish(),
                &ctx,
                None,
                Cancellation::default(),
            )
            .await
            .unwrap();
        let now = crate::ids::now_millis();
        sessions
            .publish(NewEvent {
                id: "evt_fifo_1".into(),
                aggregate_id: "ses_fifo_1".into(),
                created: now,
                type_: "session.execution.succeeded.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_fifo_1")
                    .finish(),
            })
            .await
            .unwrap();
        sessions
            .publish(NewEvent {
                id: "evt_fifo_2".into(),
                aggregate_id: "ses_fifo_1".into(),
                created: now + 1,
                type_: "session.work.completed.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_fifo_1")
                    .field("inputID", "msg_in_1")
                    .field("assistantMessageID", "msg_out_1")
                    .finish(),
            })
            .await
            .unwrap();
        wait_for_sent(&messenger, 2).await;
        let sent = messenger.sent();
        let first_id =
            text(get(&sent[0], "payload").and_then(|p| get(p, "clientMessageID"))).unwrap();
        let second_id =
            text(get(&sent[1], "payload").and_then(|p| get(p, "clientMessageID"))).unwrap();
        assert!(first_id.ends_with("-1"), "first sent was {first_id}");
        assert!(second_id.ends_with("-2"), "second sent was {second_id}");
        router.shutdown().await;
    }

    #[tokio::test]
    async fn decision_events_cover_cancellations_suppress_allow_noise_dedup_and_extract_metadata() {
        let production = crate::production::tests::fixture("{}", "{}");
        let client = production.client();
        let sessions = production.sessions();
        let locations = production.locations();
        let (root, _) = production.root_location(&locations);
        let feed = Feed::attach(&client);
        let messenger = MockMessenger::new();
        let host = HostFixture::new().await;
        create_session(
            &sessions,
            &root.project_id,
            &root.location,
            "ses_meta_root",
            None,
        )
        .await;
        create_session(
            &sessions,
            &root.project_id,
            &root.location,
            "ses_meta_child",
            Some("ses_meta_root"),
        )
        .await;
        let now = crate::ids::now_millis();
        sessions
            .publish(NewEvent {
                id: "evt_meta_launch".into(),
                aggregate_id: "ses_meta_child".into(),
                created: now,
                type_: "session.task.updated.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_meta_child")
                    .field(
                        "change",
                        &ycoding_core::ycoding_schema::session_orchestration::Change::Launched {
                            parent_id: session::Id::new("ses_meta_root").unwrap(),
                            source: ycoding_core::ycoding_schema::tool_invocation::Source::External(
                                ycoding_core::ycoding_schema::tool_invocation::ExternalSource {
                                    invocation_id: "inv_meta_1".into(),
                                },
                            ),
                            invocation_id: "inv_meta_1".into(),
                            input_id: ycoding_core::ycoding_schema::session_message::Id::decode(
                                &JsonValue::String("msg_meta_task".into()),
                            )
                            .unwrap(),
                            description: "Subagent task".into(),
                            agent: ycoding_core::ycoding_schema::agent::Id::decode(
                                &JsonValue::String("general".into()),
                            )
                            .unwrap(),
                            model: Box::new(ycoding_core::ycoding_schema::model::Ref {
                                provider_id: ycoding_core::ycoding_schema::provider::Id(
                                    "openai".into(),
                                ),
                                id: "gpt-5".into(),
                                variant: None,
                                profile: None,
                            }),
                            prompt_digest: "c".repeat(64).into(),
                            background: true,
                            delivery:
                                ycoding_core::ycoding_schema::session_delivery::Delivery::Queue,
                            usage_anchor: Box::new(None),
                        },
                    )
                    .finish(),
            })
            .await
            .unwrap();
        sessions
            .publish(NewEvent {
                id: "evt_meta_start".into(),
                aggregate_id: "ses_meta_child".into(),
                created: now,
                type_: "session.task.updated.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_meta_child")
                    .field(
                        "change",
                        &ycoding_core::ycoding_schema::session_orchestration::Change::Started,
                    )
                    .finish(),
            })
            .await
            .unwrap();
        let router = DotEventRouter::with_messenger(
            feed.clone(),
            sessions.clone(),
            Some(messenger.clone()),
            Some(host.host.clone()),
        );
        let ctx = StdioContext {
            thread_id: Some("thr_task_1".into()),
            cwd: Some("/tmp".into()),
        };
        router
            .call(
                "events_subscribe",
                &ObjectEncoder::new()
                    .field("requestID", "req-sub-meta")
                    .field("sessionID", "ses_meta_root")
                    .field("includeDescendants", &true)
                    .finish(),
                &ctx,
                None,
                Cancellation::default(),
            )
            .await
            .unwrap();
        feed.publish(Ephemeral {
            id: "evt_pc_1".into(),
            created: now,
            session: Some(session::Id::new("ses_meta_root").unwrap()),
            location: None,
            metadata: None,
            data: Data::PermissionCancelled(Box::new(
                permission::CancelledData::decode(
                    &ycoding_core::ycoding_schema::parse_json(
                        r#"{"sessionID":"ses_meta_root","requestID":"per_cancel_1"}"#,
                    )
                    .unwrap(),
                )
                .unwrap(),
            )),
        });
        feed.publish(Ephemeral {
            id: "evt_gc_1".into(),
            created: now,
            session: Some(session::Id::new("ses_meta_root").unwrap()),
            location: None,
            metadata: None,
            data: Data::GuardrailCancelled(Box::new(
                guardrail::CancelledData::decode(
                    &ycoding_core::ycoding_schema::parse_json(
                        r#"{"rootSessionID":"ses_meta_root","sessionID":"ses_meta_root","requestID":"grq_cancel_1","reason":"expired"}"#,
                    )
                    .unwrap(),
                )
                .unwrap(),
            )),
        });
        feed.publish(Ephemeral {
            id: "evt_gd_allow".into(),
            created: now,
            session: Some(session::Id::new("ses_meta_root").unwrap()),
            location: None,
            metadata: None,
            data: Data::GuardrailDecided(Box::new(
                guardrail::DecidedData::decode(
                    &ycoding_core::ycoding_schema::parse_json(
                        r#"{"rootSessionID":"ses_meta_root","sessionID":"ses_meta_root","action":"read","ruleIDs":[],"decision":"allow"}"#,
                    )
                    .unwrap(),
                )
                .unwrap(),
            )),
        });
        feed.publish(Ephemeral {
            id: "evt_gd_deny".into(),
            created: now,
            session: Some(session::Id::new("ses_meta_root").unwrap()),
            location: None,
            metadata: None,
            data: Data::GuardrailDecided(Box::new(
                guardrail::DecidedData::decode(
                    &ycoding_core::ycoding_schema::parse_json(
                        r#"{"rootSessionID":"ses_meta_root","sessionID":"ses_meta_root","action":"bash","ruleIDs":["deny-rule"],"decision":"deny"}"#,
                    )
                    .unwrap(),
                )
                .unwrap(),
            )),
        });
        sessions
            .publish(NewEvent {
                id: "evt_ge_dup".into(),
                aggregate_id: "ses_meta_root".into(),
                created: now,
                type_: "session.guardrail.escalated.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_meta_root")
                    .field("requestID", "grq_dup_1")
                    .finish(),
            })
            .await
            .unwrap();
        feed.publish(Ephemeral {
            id: "evt_ga_dup".into(),
            created: now,
            session: Some(session::Id::new("ses_meta_root").unwrap()),
            location: None,
            metadata: None,
            data: Data::GuardrailAsked(Box::new(
                guardrail::Request::decode(
                    &ycoding_core::ycoding_schema::parse_json(
                        r#"{"id":"grq_dup_1","rootSessionID":"ses_meta_root","sessionID":"ses_meta_root","action":"bash","resources":["rm"],"ruleIDs":["r1"],"reason":"Unsafe","standard":true}"#,
                    )
                    .unwrap(),
                )
                .unwrap(),
            )),
        });
        sessions
            .publish(NewEvent {
                id: "evt_gdec_dup".into(),
                aggregate_id: "ses_meta_root".into(),
                created: now,
                type_: "session.guardrail.decided.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_meta_root")
                    .field("reviewSessionID", "ses_meta_root")
                    .field("requestID", "grq_dup_1")
                    .field("reply", "once")
                    .finish(),
            })
            .await
            .unwrap();
        feed.publish(Ephemeral {
            id: "evt_grep_dup".into(),
            created: now,
            session: Some(session::Id::new("ses_meta_root").unwrap()),
            location: None,
            metadata: None,
            data: Data::GuardrailReplied(Box::new(
                guardrail::RepliedData::decode(
                    &ycoding_core::ycoding_schema::parse_json(
                        r#"{"rootSessionID":"ses_meta_root","sessionID":"ses_meta_root","requestID":"grq_dup_1","reply":"once"}"#,
                    )
                    .unwrap(),
                )
                .unwrap(),
            )),
        });
        sessions
            .publish(NewEvent {
                id: "evt_subq_1".into(),
                aggregate_id: "ses_meta_child".into(),
                created: now,
                type_: "session.task.updated.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_meta_child")
                    .field(
                        "change",
                        &ycoding_core::ycoding_schema::session_orchestration::Change::QuestionAsked {
                            question: ycoding_core::ycoding_schema::session_orchestration::Question::decode(
                                &ycoding_core::ycoding_schema::parse_json(
                                    r#"{"id":"qst_sub_1","text":"Which branch?","time":100}"#,
                                )
                                .unwrap(),
                            )
                            .unwrap(),
                        },
                    )
                    .finish(),
            })
            .await
            .unwrap();
        sessions
            .publish(NewEvent {
                id: "evt_rvw_dec_rec".into(),
                aggregate_id: "ses_meta_root".into(),
                created: now,
                type_: "session.review.decided.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_meta_root")
                    .field("itemID", "rvw_rec_1")
                    .field(
                        "decision",
                        &ObjectEncoder::new()
                            .field("kind", "recovery")
                            .field("choice", "continue")
                            .finish(),
                    )
                    .finish(),
            })
            .await
            .unwrap();
        sessions
            .publish(NewEvent {
                id: "evt_rvw_dec_dis".into(),
                aggregate_id: "ses_meta_root".into(),
                created: now,
                type_: "session.review.decided.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_meta_root")
                    .field("itemID", "rvw_dis_1")
                    .field(
                        "decision",
                        &ObjectEncoder::new()
                            .field("kind", "question")
                            .field("dismissed", &true)
                            .finish(),
                    )
                    .finish(),
            })
            .await
            .unwrap();
        sessions
            .publish(NewEvent {
                id: "evt_rvw_def_w".into(),
                aggregate_id: "ses_meta_root".into(),
                created: now,
                type_: "session.review.deferred.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_meta_root")
                    .field("itemID", "rvw_w_1")
                    .field("kind", "permission")
                    .field("reason", "escalated")
                    .field(
                        "origin",
                        &ObjectEncoder::new()
                            .field("requestID", "per_w_1")
                            .field("executor", &true)
                            .finish(),
                    )
                    .field(
                        "payload",
                        &ObjectEncoder::new()
                            .field("type", "permission")
                            .field("action", "bash")
                            .field("resources", &vec![JsonValue::String("*".into())])
                            .field("fingerprint", "a".repeat(64).as_str())
                            .field("fingerprintVersion", &1.0)
                            .field("requestID", "per_w_1")
                            .finish(),
                    )
                    .finish(),
            })
            .await
            .unwrap();
        sessions
            .publish(NewEvent {
                id: "evt_rvw_withdrawn".into(),
                aggregate_id: "ses_meta_root".into(),
                created: now,
                type_: "session.review.withdrawn.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_meta_root")
                    .field("itemID", "rvw_w_1")
                    .field("reason", "reverted")
                    .finish(),
            })
            .await
            .unwrap();

        wait_for_sent(&messenger, 10).await;
        tokio::time::sleep(Duration::from_millis(60)).await;
        let sent = messenger.sent();
        let bodies = sent
            .iter()
            .filter_map(|msg| text(get(msg, "payload").and_then(|p| get(p, "text"))))
            .collect::<Vec<_>>();
        assert_eq!(bodies.len(), 10, "unexpected wake count: {bodies:#?}");
        assert!(bodies.iter().any(
            |b| b.contains("session.permission.changed (state=cancelled")
                && b.contains("requestID: per_cancel_1")
        ));
        assert!(
            bodies
                .iter()
                .any(|b| b.contains("session.guardrail.changed (state=cancelled")
                    && b.contains("requestID: grq_cancel_1")
                    && b.contains("reason: expired"))
        );
        assert!(!bodies.iter().any(|b| b.contains("reason: allow")));
        assert!(
            bodies
                .iter()
                .any(|b| b.contains("session.guardrail.changed (state=resolved")
                    && b.contains("reason: deny"))
        );
        assert_eq!(
            bodies
                .iter()
                .filter(|b| b.contains("requestID: grq_dup_1") && b.contains("state=pending"))
                .count(),
            1
        );
        assert_eq!(
            bodies
                .iter()
                .filter(|b| b.contains("requestID: grq_dup_1") && b.contains("state=resolved"))
                .count(),
            1
        );
        assert!(
            bodies
                .iter()
                .any(|b| b.contains("session.task.updated (state=question_asked")
                    && b.contains("requestID: qst_sub_1")
                    && b.contains("mcp__ycoding_app__session_subagent_answer"))
        );
        assert!(bodies.iter().any(|b| b.contains("itemID: rvw_rec_1")
            && b.contains("category: recovery")
            && b.contains("reason: continue")));
        assert!(bodies.iter().any(|b| b.contains("itemID: rvw_dis_1")
            && b.contains("category: question")
            && b.contains("reason: dismissed")));
        assert!(bodies.iter().any(|b| b.contains("itemID: rvw_w_1")
            && b.contains("state=cancelled")
            && b.contains("category: permission")
            && b.contains("requestID: per_w_1")
            && b.contains("reason: reverted")));

        router.shutdown().await;
    }

    #[tokio::test]
    async fn question_kind_form_matches_question_only_subscriber() {
        let production = crate::production::tests::fixture("{}", "{}");
        let client = production.client();
        let sessions = production.sessions();
        let locations = production.locations();
        let (root, _) = production.root_location(&locations);
        let feed = Feed::attach(&client);
        let messenger = MockMessenger::new();
        let host = HostFixture::new().await;
        let router = DotEventRouter::with_messenger(
            feed.clone(),
            sessions.clone(),
            Some(messenger.clone()),
            Some(host.host.clone()),
        );
        create_session(
            &sessions,
            &root.project_id,
            &root.location,
            "ses_qform_1",
            None,
        )
        .await;
        let ctx = StdioContext {
            thread_id: Some("thr_task_1".into()),
            cwd: Some("/tmp".into()),
        };
        router
            .call(
                "events_subscribe",
                &ObjectEncoder::new()
                    .field("requestID", "req-sub-qform")
                    .field("sessionID", "ses_qform_1")
                    .field(
                        "events",
                        &vec![JsonValue::String("session.question.changed".into())],
                    )
                    .finish(),
                &ctx,
                None,
                Cancellation::default(),
            )
            .await
            .unwrap();
        let now = crate::ids::now_millis();
        let mut metadata = JsonObject::new();
        metadata.insert("kind".into(), JsonValue::String("question".into()));
        feed.publish(Ephemeral {
            id: "evt_qf_create".into(),
            created: now,
            session: Some(session::Id::new("ses_qform_1").unwrap()),
            location: None,
            metadata: None,
            data: Data::FormCreated(Box::new(form::CreatedData {
                form: form::Info {
                    id: form::Id::decode(&JsonValue::String("frm_q_1".into())).unwrap(),
                    session_id: "ses_qform_1".into(),
                    title: "Questions".into(),
                    metadata: Some(metadata),
                    fields: form::Fields(vec![form::Field::External(form::ExternalField {
                        key: "q0".into(),
                        title: Some("Pick".into()),
                        description: None,
                        url: "https://example.invalid".into(),
                    })]),
                    coordination_escalation: None,
                    assessment: None,
                },
            })),
        });
        feed.publish(Ephemeral {
            id: "evt_plain_form".into(),
            created: now,
            session: Some(session::Id::new("ses_qform_1").unwrap()),
            location: None,
            metadata: None,
            data: Data::FormCreated(Box::new(form::CreatedData {
                form: form::Info {
                    id: form::Id::decode(&JsonValue::String("frm_plain_1".into())).unwrap(),
                    session_id: "ses_qform_1".into(),
                    title: "Plain".into(),
                    metadata: None,
                    fields: form::Fields(vec![form::Field::External(form::ExternalField {
                        key: "k1".into(),
                        title: Some("Confirm".into()),
                        description: None,
                        url: "https://example.invalid".into(),
                    })]),
                    coordination_escalation: None,
                    assessment: None,
                },
            })),
        });
        feed.publish(Ephemeral {
            id: "evt_qf_reply".into(),
            created: now,
            session: Some(session::Id::new("ses_qform_1").unwrap()),
            location: None,
            metadata: None,
            data: Data::FormReplied(Box::new(form::RepliedData {
                source: None,
                id: form::Id::decode(&JsonValue::String("frm_q_1".into())).unwrap(),
                session_id: "ses_qform_1".into(),
                answer: form::Answer(JsonObject::new()),
            })),
        });
        wait_for_sent(&messenger, 2).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        let sent = messenger.sent();
        let bodies = sent
            .iter()
            .filter_map(|msg| text(get(msg, "payload").and_then(|p| get(p, "text"))))
            .collect::<Vec<_>>();
        assert_eq!(bodies.len(), 2, "bodies: {bodies:#?}");
        assert!(
            bodies
                .iter()
                .any(|b| b.contains("requestID: frm_q_1") && b.contains("state=pending"))
        );
        assert!(
            bodies
                .iter()
                .any(|b| b.contains("requestID: frm_q_1") && b.contains("state=resolved"))
        );
        assert!(!bodies.iter().any(|b| b.contains("frm_plain_1")));
        router.shutdown().await;
    }

    #[tokio::test]
    async fn configuration_change_retires_all_state_and_gates_has_dot_delivery() {
        let production = crate::production::tests::fixture("{}", "{}");
        let client = production.client();
        let sessions = production.sessions();
        let feed = Feed::attach(&client);
        let messenger = MockMessenger::new();
        let host = HostFixture::new().await;
        let router = DotEventRouter::with_messenger(
            feed.clone(),
            sessions.clone(),
            Some(messenger.clone()),
            Some(host.host.clone()),
        );
        assert!(router.has_dot_delivery());
        let ctx = StdioContext {
            thread_id: Some("thr_task_1".into()),
            cwd: Some("/tmp".into()),
        };
        let sub = structured(
            router
                .call(
                    "events_subscribe",
                    &ObjectEncoder::new()
                        .field("requestID", "req-sub-cfg-1")
                        .finish(),
                    &ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        let sub_id = text(get(&sub, "subscriptionID")).unwrap().to_owned();
        router
            .call(
                "events_unsubscribe",
                &ObjectEncoder::new()
                    .field("requestID", "req-unsub-cfg")
                    .field("subscriptionID", sub_id.as_str())
                    .finish(),
                &ctx,
                None,
                Cancellation::default(),
            )
            .await
            .unwrap();
        router
            .call(
                "events_subscribe",
                &ObjectEncoder::new()
                    .field("requestID", "req-sub-cfg-2")
                    .finish(),
                &ctx,
                None,
                Cancellation::default(),
            )
            .await
            .unwrap();

        host.grant_scope().await;
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(router.has_dot_delivery());
        let subs = structured(
            router
                .call(
                    "events_subscriptions",
                    &ObjectEncoder::new().finish(),
                    &ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        assert_eq!(
            get(&subs, "subscriptions"),
            Some(&JsonValue::Array(Vec::new())),
            "Enabled(A) -> Enabled(B) must retire subscriptions"
        );
        let (reused_unsub, _) = router
            .call(
                "events_unsubscribe",
                &ObjectEncoder::new()
                    .field("requestID", "req-unsub-cfg")
                    .field("subscriptionID", "evsub_different")
                    .finish(),
                &ctx,
                None,
                Cancellation::default(),
            )
            .await
            .unwrap();
        assert_ne!(
            get(&reused_unsub, "isError"),
            Some(&JsonValue::Bool(true)),
            "retire_all must clear unsubscribed_requests: {reused_unsub:?}"
        );

        let rev = host.access.get().unwrap().revision;
        host.access.set(false, rev).await.unwrap();
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(!router.has_dot_delivery());
        router.shutdown().await;
    }

    #[tokio::test]
    async fn feed_overflow_resubscribes_and_continues_delivering() {
        let production = crate::production::tests::fixture("{}", "{}");
        let client = production.client();
        let sessions = production.sessions();
        let locations = production.locations();
        let (root, _) = production.root_location(&locations);
        let feed = Feed::attach_with(&client, 4, 2);
        let messenger = MockMessenger::new();
        let host = HostFixture::new().await;
        let router = DotEventRouter::with_messenger(
            feed.clone(),
            sessions.clone(),
            Some(messenger.clone()),
            Some(host.host.clone()),
        );
        create_session(
            &sessions,
            &root.project_id,
            &root.location,
            "ses_overflow_1",
            None,
        )
        .await;
        let ctx = StdioContext {
            thread_id: Some("thr_task_1".into()),
            cwd: Some("/tmp".into()),
        };
        router
            .call(
                "events_subscribe",
                &ObjectEncoder::new()
                    .field("requestID", "req-sub-overflow")
                    .field("sessionID", "ses_overflow_1")
                    .finish(),
                &ctx,
                None,
                Cancellation::default(),
            )
            .await
            .unwrap();
        let now = crate::ids::now_millis();
        for index in 0..8 {
            feed.publish(Ephemeral {
                id: format!("evt_flood_{index}").into(),
                created: now,
                session: Some(session::Id::new("ses_overflow_1").unwrap()),
                location: None,
                metadata: None,
                data: Data::PermissionAsked(Box::new(
                    permission::Request::decode(
                        &ycoding_core::ycoding_schema::parse_json(&format!(
                            r#"{{"id":"per_flood_{index}","sessionID":"ses_overflow_1","action":"bash","resources":["*"],"metadata":{{}},"always":[]}}"#
                        ))
                        .unwrap(),
                    )
                    .unwrap(),
                )),
            });
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        let before = messenger.sent().len();
        sessions
            .publish(NewEvent {
                id: "evt_after_overflow".into(),
                aggregate_id: "ses_overflow_1".into(),
                created: now + 1,
                type_: "session.execution.succeeded.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_overflow_1")
                    .finish(),
            })
            .await
            .unwrap();
        wait_for_sent(&messenger, before + 1).await;
        let sent = messenger.sent();
        assert!(sent.iter().any(|msg| {
            text(get(msg, "payload").and_then(|p| get(p, "text")))
                .unwrap_or_default()
                .contains("session.completed")
        }));
        router.shutdown().await;
    }

    #[test]
    fn conversation_error_preserves_upstream_rejection_details() {
        let plain = ConversationError {
            code: ycoding_core::dots::access::ConversationErrorCode::Unavailable,
            message: "ChatGPT refused the request.",
            rejection: None,
        };
        assert_eq!(
            format_conversation_error(&plain),
            "ChatGPT refused the request."
        );

        let detailed = ConversationError {
            code: ycoding_core::dots::access::ConversationErrorCode::Unavailable,
            message: "ChatGPT refused the request.",
            rejection: Some(Box::new(ycoding_core::dots::access::Rejection {
                code: Some(ycoding_core::ycoding_schema::schema::Int::new(400).unwrap()),
                error_type: Some(ycoding_core::ycoding_schema::dots::RejectionLabel(
                    "invalid_request_error".into(),
                )),
                error_code: Some(ycoding_core::ycoding_schema::dots::RejectionLabel(
                    "thread_archived".into(),
                )),
                message: Some(ycoding_core::ycoding_schema::dots::RejectionMessage(
                    "Thread is archived".into(),
                )),
            })),
        };
        let rendered = format_conversation_error(&detailed);
        assert!(rendered.contains("ChatGPT refused the request."));
        assert!(rendered.contains("code=400"));
        assert!(rendered.contains("type=invalid_request_error"));
        assert!(rendered.contains("errorCode=thread_archived"));
        assert!(rendered.contains("message=Thread is archived"));
    }

    #[tokio::test]
    async fn events_subscribe_returns_already_pending_decisions_and_adjusts_next_action() {
        let production = crate::production::tests::fixture("{}", "{}");
        let client = production.client();
        let sessions = production.sessions();
        let locations = production.locations();
        let (root, held) = production.root_location(&locations);
        let feed = Feed::attach(&client);
        let messenger = MockMessenger::new();
        let host = HostFixture::new().await;
        let orchestration =
            orchestration::Service::new(sessions.clone(), Arc::new(NoopOrchestrationExecution));
        let router = DotEventRouter::with_messenger(
            feed.clone(),
            sessions.clone(),
            Some(messenger.clone()),
            Some(host.host.clone()),
        )
        .with_locations(locations.clone(), orchestration);

        create_session(
            &sessions,
            &root.project_id,
            &root.location,
            "ses_pend_root",
            None,
        )
        .await;
        create_session(
            &sessions,
            &root.project_id,
            &root.location,
            "ses_pend_child",
            Some("ses_pend_root"),
        )
        .await;
        create_session(
            &sessions,
            &root.project_id,
            &root.location,
            "ses_pend_other",
            None,
        )
        .await;

        let ctx = StdioContext {
            thread_id: Some("thr_task_1".into()),
            cwd: Some("/tmp".into()),
        };

        let empty_sub = structured(
            router
                .call(
                    "events_subscribe",
                    &ObjectEncoder::new()
                        .field("requestID", "req-sub-empty-pending")
                        .field("sessionID", "ses_pend_other")
                        .finish(),
                    &ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        assert_eq!(
            get(&empty_sub, "pendingCount"),
            Some(&JsonValue::Number(0.0))
        );
        assert_eq!(
            get(&empty_sub, "pending"),
            Some(&JsonValue::Array(Vec::new()))
        );
        assert!(
            text(get(&empty_sub, "nextAction"))
                .unwrap_or_default()
                .contains("End your turn")
        );

        let now = crate::ids::now_millis();
        sessions
            .publish(NewEvent {
                id: "evt_pend_rvw".into(),
                aggregate_id: "ses_pend_root".into(),
                created: now,
                type_: "session.review.deferred.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_pend_root")
                    .field("itemID", "rvw_pend_1")
                    .field("kind", "permission")
                    .field("reason", "escalated")
                    .field(
                        "origin",
                        &ObjectEncoder::new()
                            .field("requestID", "per_pend_1")
                            .field("executor", &true)
                            .finish(),
                    )
                    .field(
                        "payload",
                        &ObjectEncoder::new()
                            .field("type", "permission")
                            .field("action", "bash")
                            .field("resources", &vec![JsonValue::String("git push".into())])
                            .field("fingerprint", "b".repeat(64).as_str())
                            .field("fingerprintVersion", &1.0)
                            .field("requestID", "per_pend_1")
                            .finish(),
                    )
                    .finish(),
            })
            .await
            .unwrap();
        let mut qmeta = JsonObject::new();
        qmeta.insert("kind".into(), JsonValue::String("question".into()));
        let _form_wait = held
            .forms
            .ask(form::Info {
                id: form::Id::decode(&JsonValue::String("frm_pend_child".into())).unwrap(),
                session_id: "ses_pend_child".into(),
                title: "Confirm deployment target".into(),
                metadata: Some(qmeta),
                fields: form::Fields(vec![form::Field::External(form::ExternalField {
                    key: "target".into(),
                    title: Some("Target".into()),
                    description: None,
                    url: "https://example.invalid".into(),
                })]),
                coordination_escalation: None,
                assessment: None,
            })
            .unwrap();

        let sub_with_desc = structured(
            router
                .call(
                    "events_subscribe",
                    &ObjectEncoder::new()
                        .field("requestID", "req-sub-pending-desc")
                        .field("sessionID", "ses_pend_root")
                        .field("includeDescendants", &true)
                        .finish(),
                    &ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        assert_eq!(
            get(&sub_with_desc, "pendingCount"),
            Some(&JsonValue::Number(2.0))
        );
        let JsonValue::Array(pending_items) = get(&sub_with_desc, "pending").unwrap() else {
            panic!("expected pending array");
        };
        assert_eq!(pending_items.len(), 2);
        assert!(pending_items.iter().any(|item| {
            text(get(item, "kind")) == Some("review")
                && text(get(item, "sessionID")) == Some("ses_pend_root")
                && text(get(item, "requestID")) == Some("rvw_pend_1")
                && text(get(item, "summary"))
                    .unwrap_or_default()
                    .contains("bash")
        }));
        assert!(pending_items.iter().any(|item| {
            text(get(item, "kind")) == Some("form")
                && text(get(item, "sessionID")) == Some("ses_pend_child")
                && text(get(item, "requestID")) == Some("frm_pend_child")
                && text(get(item, "summary")) == Some("Confirm deployment target")
        }));
        let next_action = text(get(&sub_with_desc, "nextAction")).unwrap_or_default();
        assert!(next_action.contains("pending"));
        assert!(next_action.contains("followUpTools"));
        assert!(!next_action.contains("Dot"));

        let sub_no_desc = structured(
            router
                .call(
                    "events_subscribe",
                    &ObjectEncoder::new()
                        .field("requestID", "req-sub-pending-root-only")
                        .field("sessionID", "ses_pend_root")
                        .field("includeDescendants", &false)
                        .finish(),
                    &ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        assert_eq!(
            get(&sub_no_desc, "pendingCount"),
            Some(&JsonValue::Number(1.0))
        );

        let sub_q_only = structured(
            router
                .call(
                    "events_subscribe",
                    &ObjectEncoder::new()
                        .field("requestID", "req-sub-pending-q-only")
                        .field("sessionID", "ses_pend_root")
                        .field("includeDescendants", &true)
                        .field(
                            "events",
                            &vec![JsonValue::String("session.question.changed".into())],
                        )
                        .finish(),
                    &ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        assert_eq!(
            get(&sub_q_only, "pendingCount"),
            Some(&JsonValue::Number(1.0))
        );

        router.shutdown().await;
    }

    struct NoopOrchestrationExecution;
    impl orchestration::Execution for NoopOrchestrationExecution {
        fn wake(&self, _: &session::Id) -> ycoding_core::session::run_coordinator::Outcome {
            Ok(())
        }
        fn resume(&self, _: &session::Id) -> ycoding_core::session::run_coordinator::RunFuture {
            Box::pin(async { Ok(()) })
        }
        fn interrupt(&self, _: &session::Id) -> ycoding_core::session::run_coordinator::RunFuture {
            Box::pin(async { Ok(()) })
        }
    }
}
