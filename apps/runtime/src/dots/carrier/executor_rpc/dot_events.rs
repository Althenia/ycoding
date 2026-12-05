use super::{core_adapter::StdioContext, native_events};
use crate::connector::mcp::direct_outcome;
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Notify, watch};
use ycoding_core::{
    dots::{
        conversation,
        native::{self, Configuration, direct::Authority},
    },
    event_feed::{Feed, Item, Payload as FeedPayload, Scope},
    session::store,
    tools::{code_mode::Cancellation, external},
    ycoding_ai::llm::{ToolDefinition, ToolOutput},
    ycoding_schema::{
        DomainDecode, DomainEncode, JsonObject, JsonValue, LosslessString, ObjectEncoder, Presence,
        mcp_events, schema::NonNegativeInt, session, session_error,
    },
};

const NON_APPROVAL_DISCLAIMER: &str =
    "Event delivery informs the Dot; it approves nothing and answers no decision.";
const SUBSCRIPTION_INSTRUCTIONS: &str = "Subscription active. End your turn now and do not poll; YCoding will wake this thread with a [YCoding Event] message when matching events fire.";
const WAKE_END_TURN_GUIDANCE: &str = "Act on this event; if the Session continues running, end your turn and wait for the next pushed event without polling.";
const DEFAULT_RETRY_DELAYS_MS: [u64; 7] = [500, 1_000, 2_000, 4_000, 8_000, 15_000, 30_000];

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
    "session.guardrail.escalated.1",
    "session.guardrail.decided.1",
    "session.guardrail.approved.1",
    "session.guardrail.dismissed.1",
    "permission.asked",
    "permission.replied",
    "permission.deferred",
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
                .map_err(|error| error.message.to_owned())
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

#[derive(Clone, Debug)]
struct SubscriptionEntry {
    id: String,
    request_id: String,
    fingerprint: SubscriptionFingerprint,
    created_at: i64,
    delivered_count: u64,
    last_delivered_at: Option<i64>,
    last_error: Option<String>,
    next_seq: u64,
}

impl SubscriptionEntry {
    fn encode(&self) -> JsonValue {
        let events = self
            .fingerprint
            .events
            .iter()
            .map(|name| JsonValue::String(name.as_str().into()))
            .collect::<Vec<_>>();
        ObjectEncoder::new()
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
            .field("instructions", SUBSCRIPTION_INSTRUCTIONS)
            .field("createdAt", &(self.created_at as f64))
            .field("deliveredCount", &(self.delivered_count as f64))
            .optional(
                "lastDeliveredAt",
                &self.last_delivered_at.map(|value| value as f64),
            )
            .optional(
                "lastError",
                &self.last_error.as_deref().map(LosslessString::from),
            )
            .finish()
    }
}

#[derive(Default)]
struct RouterState {
    subscriptions: BTreeMap<String, SubscriptionEntry>,
    by_request: BTreeMap<String, String>,
    unsubscribed_requests: BTreeMap<String, (String, bool)>,
    webhook_requests: BTreeMap<String, (JsonValue, JsonValue)>,
}

struct RouterInner {
    feed: Feed,
    sessions: store::Service,
    messenger: Option<Arc<dyn DotMessenger>>,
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
            let check_host = host.clone();
            let subscription = host.subscribe_configuration(Arc::new(move || {
                if !matches!(
                    check_host.configuration(),
                    Ok(Configuration::Enabled { .. })
                ) && let Some(inner) = weak.upgrade()
                {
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
        if let Ok(subscriber) =
            feed.subscribe_types(Scope::Global, FEED_TYPES, move || wake.notify_one())
        {
            let weak = Arc::downgrade(&router.0);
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
                            tracing::error!("Dot event router subscription overflowed");
                            break;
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
    }

    pub fn retire_all(&self) {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.subscriptions.clear();
        state.by_request.clear();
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
        let Some(mapped) = map_item(item, &self.0.sessions, seq) else {
            return;
        };
        let chain = mapped
            .session_id
            .as_deref()
            .map(|id| ancestor_chain(&self.0.sessions, id))
            .unwrap_or_default();
        let matches = {
            let mut state = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let mut deliveries = Vec::new();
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
                sub.next_seq += 1;
                let sub_seq = sub.next_seq;
                deliveries.push((
                    sub.id.clone(),
                    sub.fingerprint.resolved_thread_id.clone(),
                    sub_seq,
                ));
            }
            deliveries
        };
        let Some(messenger) = self.0.messenger.clone() else {
            return;
        };
        for (subscription_id, thread_id, sub_seq) in matches {
            let client_message_id = format!("evw-{subscription_id}-{sub_seq}");
            let wake_text = format_wake_message(&mapped, sub_seq);
            let payload = ObjectEncoder::new()
                .field(
                    "params",
                    &ObjectEncoder::new()
                        .field("threadID", thread_id.as_str())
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
            let weak = Arc::downgrade(&self.0);
            let messenger = messenger.clone();
            let mut stopped = self.0.stop.subscribe();
            let retry_delays = self.0.retry_delays.clone();
            tokio::spawn(async move {
                let mut attempt = 0usize;
                loop {
                    if *stopped.borrow() {
                        break;
                    }
                    let Some(inner) = weak.upgrade() else {
                        break;
                    };
                    let active = inner
                        .state
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .subscriptions
                        .contains_key(&subscription_id);
                    if !active {
                        break;
                    }
                    let outcome = messenger
                        .call(conversation::Operation::Send, payload.clone())
                        .await;
                    let now = crate::ids::now_millis();
                    let finished = {
                        let mut state = inner
                            .state
                            .lock()
                            .unwrap_or_else(|error| error.into_inner());
                        match outcome {
                            Ok(_) => {
                                if let Some(sub) = state.subscriptions.get_mut(&subscription_id) {
                                    sub.delivered_count += 1;
                                    sub.last_delivered_at = Some(now);
                                    sub.last_error = None;
                                }
                                true
                            }
                            Err(error) => {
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
                        _ = stopped.changed() => break,
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
            });
        }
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
        let delivery_modes = if self.0.messenger.is_some() {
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
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(existing_id) = state.by_request.get(&request_id).cloned()
            && let Some(existing) = state.subscriptions.get(&existing_id)
        {
            if existing.fingerprint == fingerprint {
                return completed(existing.encode());
            }
            return failed(
                "tool.conflict",
                "requestID was already used for a different subscription",
            );
        }
        let id = format!("evsub_{}", self.0.next_id.fetch_add(1, Ordering::Relaxed));
        let entry = SubscriptionEntry {
            id: id.clone(),
            request_id: request_id.clone(),
            fingerprint,
            created_at: crate::ids::now_millis(),
            delivered_count: 0,
            last_delivered_at: None,
            last_error: None,
            next_seq: 0,
        };
        let encoded = entry.encode();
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
        let Some(messenger) = self.0.messenger.as_ref() else {
            return Err((
                "tool.unavailable",
                "Dot conversation delivery is unavailable in standalone mode; use events_wait or enable Dots",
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
                    "Unable to inspect Dot threads; ensure Dots access is enabled",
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
                "No active Dot root thread is available for event delivery",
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
                    "target threadID is not an active Dot thread",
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
        if self.0.messenger.is_some() {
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
                        if let Some(mapped) = map_item(&item, &self.0.sessions, seq) {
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
            description: "List supported YCoding event names, delivery modes, current calling Dot threadID, and active event subscriptions.".into(),
            input_schema: record([], []),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        },
        ToolDefinition {
            name: "events_subscribe".into(),
            description: "Subscribe once to YCoding Session or machine-wide events with push delivery (to the calling thread, a target threadID, or a webhook). After subscribing and prompting a Session, end your turn without polling and act when YCoding fires an event. Event delivery is informational; it approves nothing and answers no decision.".into(),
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

fn map_item(item: &Item, sessions: &store::Service, seq: u64) -> Option<MappedEvent> {
    let (raw_type, source_id, created, data) = match &item.payload {
        FeedPayload::Durable(event) => (
            event.type_.as_str()?,
            event.id.as_str().unwrap_or("").to_owned(),
            event.created,
            event.data.clone(),
        ),
        FeedPayload::Ephemeral(event) => (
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
        "guardrail.decided" => {
            let decision = text(get(&data, "decision"));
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
        "form.created" => {
            let form = get(&data, "form")?;
            session_id = text(get(form, "sessionID")).map(str::to_owned);
            request_id = text(get(form, "id")).map(str::to_owned);
            ("session.form.changed", "pending".to_owned())
        }
        "form.replied" => {
            request_id = text(get(&data, "id")).map(str::to_owned);
            item_id = text(get(&data, "itemID")).map(str::to_owned);
            ("session.form.changed", "resolved".to_owned())
        }
        "form.cancelled" => {
            request_id = text(get(&data, "id")).map(str::to_owned);
            item_id = text(get(&data, "itemID")).map(str::to_owned);
            ("session.form.changed", "cancelled".to_owned())
        }
        "form.timed_out" => {
            request_id = text(get(&data, "id")).map(str::to_owned);
            item_id = text(get(&data, "itemID")).map(str::to_owned);
            reason = Some("timed_out".to_owned());
            ("session.form.changed", "cancelled".to_owned())
        }
        "form.deferred" => {
            request_id = text(get(&data, "id")).map(str::to_owned);
            item_id = text(get(&data, "itemID")).map(str::to_owned);
            ("session.form.changed", "deferred".to_owned())
        }
        "session.review.deferred" | "session.review.decided" | "session.review.withdrawn" => {
            let payload = get(&data, "payload");
            let origin = get(&data, "origin");
            item_id = text(get(&data, "itemID")).map(str::to_owned);
            request_id = text(payload.and_then(|value| get(value, "requestID")))
                .or_else(|| text(origin.and_then(|value| get(value, "requestID"))))
                .or_else(|| text(origin.and_then(|value| get(value, "questionID"))))
                .map(str::to_owned);
            category = text(get(&data, "kind")).map(str::to_owned);
            reason = if kind == "session.review.withdrawn" {
                text(get(&data, "reason")).map(str::to_owned)
            } else {
                text(get(&data, "decision").and_then(|value| get(value, "reply")))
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
    if !events.iter().any(|candidate| candidate == event.name) {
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

fn follow_up_tools(event_name: &str) -> &'static [&'static str] {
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
        follow_up_tools(event.name).join(", ")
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
        threads_response: Mutex<JsonValue>,
        readable_threads: Mutex<BTreeMap<String, JsonValue>>,
    }

    impl MockMessenger {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                sent: Mutex::new(Vec::new()),
                attempts: Mutex::new(Vec::new()),
                fail_next_sends: Mutex::new(0),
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
}
