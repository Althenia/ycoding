use super::{
    core_adapter::{StdioContext, StdioPush},
    native_events,
};
pub(super) mod delegation;
mod present;
mod reply;
mod wake;
use wake::{Profile, ThreadQueue};

use crate::connector::mcp::direct_outcome;
use maitake_sync::WaitQueue;
pub use present::{BoardReader, BoardSummary};
use present::{Presentation, board_change, board_presentation, describe, label};
use see::sync as watch;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use ycoding_core::{
    dots::{
        access::{ConversationError, ConversationErrorCode},
        conversation,
        native::{self, Configuration, direct::Authority},
    },
    event_feed::{self, Feed, Item, Scope},
    session::{index::SessionIndexSnapshot, orchestration, review_fold, store},
    tools::{code_mode::Cancellation, external},
    ycoding_ai::llm::{ToolDefinition, ToolOutput},
    ycoding_schema::{
        DomainDecode, DomainEncode, JsonObject, JsonValue, LosslessString, ObjectEncoder, Presence,
        mcp_events, schema::NonNegativeInt, session, session_error, session_review, stringify_json,
    },
    ycoding_store,
};

const ANCESTOR_CHAIN_LIMIT: usize = 64;
const NON_APPROVAL_DISCLAIMER: &str =
    "Event delivery is informational; it approves nothing and answers no decision.";
const SUBSCRIPTION_INSTRUCTIONS: &str = "Subscription active. End your turn now and do not poll; YCoding will wake this thread with a short event message when matching events fire.";
const PENDING_SUBSCRIPTION_INSTRUCTIONS: &str = "Subscription active, and pending decisions already exist. Inspect and resolve the listed pending items first using their followUpTools before ending your turn; future events will be pushed automatically.";
const MCP_SUBSCRIPTION_INSTRUCTIONS: &str = "Subscription bound to the established MCP connection (notifications/message). Frames written to the connection are transport sends only: YCoding has no host receipt or wake confirmation for them, so do not end your turn expecting a wake. Call events_wait while the connection stays open, or have a deliverable coordinator Dot thread subscribe for idle-turn wakes.";
const MCP_FALLBACK_SUBSCRIPTION_INSTRUCTIONS: &str = "Subscription bound to the established MCP connection (notifications/message) because the Dots push wake endpoint could not resolve this thread. Frames written to the connection are transport sends only: YCoding has no host receipt or wake confirmation for them, so do not end your turn expecting a wake. Call events_wait while the connection stays open, or have a deliverable coordinator Dot thread subscribe for idle-turn wakes.";
const PENDING_MCP_SUBSCRIPTION_INSTRUCTIONS: &str = "Subscription bound to the established MCP connection (notifications/message), and pending decisions already exist. Inspect and resolve the listed pending items first using their followUpTools. Frames written to the connection are transport sends only, with no host receipt or wake confirmation, so call events_wait while the connection stays open instead of ending your turn to wait.";
const WAKE_UNSUPPORTED_CODE: &str = "wake.unsupported";
const WAKE_UNSUPPORTED_MESSAGE: &str = "The MCP connection carries notifications only. No documented host capability confirms that a notification reaches an idle operator or starts its next turn, so YCoding counts frames written to the connection as transport sends and never as host receipt or wake.";
const WAKE_UNSUPPORTED_ACTION: &str = "Do not end your turn expecting a wake. Call events_wait while this connection stays open, or have a deliverable coordinator Dot thread subscribe for the wake.";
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
    "session.guardrail.approved.2",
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
    "session.status",
    "session.retry.scheduled.1",
    "session.autonomy.updated.1",
    "coordination.subagent.request.blocked.1",
    "coordination.request.escalated",
    "coordination.updated",
];

pub const SUPPORTED_EVENTS: [(&str, &str); 12] = [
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
    (
        "session.status",
        "Session lifecycle status transitions such as idle or retry. Idle is not work completion and can coexist with pending work or decisions.",
    ),
    (
        "session.autonomy.updated",
        "Autonomous goal blocking or terminal states such as waiting, stalled, exhausted, or failed goal generation.",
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessengerErrorKind {
    Transient,
    Busy,
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MessengerError {
    pub message: String,
    pub kind: MessengerErrorKind,
}

impl MessengerError {
    pub fn transient(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind: MessengerErrorKind::Transient,
        }
    }

    pub fn busy(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind: MessengerErrorKind::Busy,
        }
    }

    pub fn rejected(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind: MessengerErrorKind::Rejected,
        }
    }
}

impl From<String> for MessengerError {
    fn from(message: String) -> Self {
        Self::transient(message)
    }
}

impl From<&str> for MessengerError {
    fn from(message: &str) -> Self {
        Self::transient(message)
    }
}

pub type MessengerFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait DotMessenger: Send + Sync {
    fn call<'a>(
        &'a self,
        operation: conversation::Operation,
        input: JsonValue,
    ) -> MessengerFuture<'a, Result<JsonValue, MessengerError>>;

    fn subscribe_turn_idle(&self) -> Option<async_broadcast::Receiver<String>> {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingDecision {
    pub kind: &'static str,
    pub session_id: String,
    pub parent_session_id: Option<String>,
    pub request_id: String,
    pub summary: String,
    pub follow_up_tools: Vec<&'static str>,
    pub is_question_form: bool,
}

impl PendingDecision {
    fn live_event(&self) -> Option<(&'static str, &'static str)> {
        Some(match self.kind {
            "permission" => ("session.permission.changed", "pending"),
            "guardrail" => ("session.guardrail.changed", "pending"),
            "question" => ("session.question.changed", "pending"),
            "form" => ("session.form.changed", "pending"),
            "subagent_question" => ("session.task.updated", "question_asked"),
            _ => return None,
        })
    }

    fn encode(&self) -> JsonValue {
        let tools = self
            .follow_up_tools
            .iter()
            .map(|tool| JsonValue::String((*tool).into()))
            .collect::<Vec<_>>();
        ObjectEncoder::new()
            .field("kind", self.kind)
            .field("sessionID", self.session_id.as_str())
            .optional(
                "parentSessionID",
                &self.parent_session_id.as_deref().map(LosslessString::from),
            )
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

fn is_turn_already_active(error: &ConversationError) -> bool {
    let Some(rejection) = error.rejection.as_deref() else {
        return false;
    };
    if rejection
        .error_type
        .as_ref()
        .and_then(|v| v.0.as_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("turn_already_active"))
        || rejection
            .error_code
            .as_ref()
            .and_then(|v| v.0.as_str())
            .is_some_and(|value| value.eq_ignore_ascii_case("turn_already_active"))
    {
        return true;
    }
    rejection
        .message
        .as_ref()
        .and_then(|v| v.0.as_str())
        .is_some_and(|message| message.to_ascii_lowercase().contains("turn already active"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Admission {
    Started,
    Steered,
    Duplicate,
}

enum DeliveryOutcome {
    Delivered(Admission),
    Unknown,
    Busy(String),
    Rejected(String),
    Failed(String),
}

fn classify_send_result(result: Result<JsonValue, MessengerError>) -> DeliveryOutcome {
    match result {
        Ok(value) => match text(get(&value, "admission")) {
            Some("started") => DeliveryOutcome::Delivered(Admission::Started),
            Some("steered") => DeliveryOutcome::Delivered(Admission::Steered),
            Some("duplicate") => DeliveryOutcome::Delivered(Admission::Duplicate),
            _ => DeliveryOutcome::Unknown,
        },
        Err(error) => match error.kind {
            MessengerErrorKind::Busy => DeliveryOutcome::Busy(error.message),
            MessengerErrorKind::Rejected => DeliveryOutcome::Rejected(error.message),
            MessengerErrorKind::Transient => DeliveryOutcome::Failed(error.message),
        },
    }
}

struct ConversationMessenger(conversation::Service);

impl DotMessenger for ConversationMessenger {
    fn call<'a>(
        &'a self,
        operation: conversation::Operation,
        input: JsonValue,
    ) -> MessengerFuture<'a, Result<JsonValue, MessengerError>> {
        Box::pin(async move {
            self.0.call(operation, input).await.map_err(|error| {
                let message = format_conversation_error(&error);
                if is_turn_already_active(&error) {
                    return MessengerError::busy(message);
                }
                let retryable = error.rejection.is_none()
                    && error.code == ConversationErrorCode::Unavailable
                    && matches!(
                        error.message,
                        "The Dots conversation connection is not ready. Try again shortly."
                            | "Your Dot could not be reached. Try again."
                    );
                if retryable {
                    MessengerError::transient(message)
                } else {
                    MessengerError::rejected(message)
                }
            })
        })
    }

    fn subscribe_turn_idle(&self) -> Option<async_broadcast::Receiver<String>> {
        Some(self.0.subscribe_turn_idle())
    }
}

#[derive(Clone, Debug, PartialEq)]
struct MappedEvent {
    name: &'static str,
    state: String,
    session_id: Option<String>,
    parent_session_id: Option<String>,
    root_session_id: Option<String>,
    source_id: String,
    request_id: Option<String>,
    item_id: Option<String>,
    task_id: Option<String>,
    category: Option<String>,
    reason: Option<String>,
    created: i64,
    seq: u64,
    revision: Option<u64>,
    is_question_form: bool,
    is_child_question: bool,
}

impl MappedEvent {
    fn encode(&self) -> JsonValue {
        self.encoder().finish()
    }

    fn encode_with_summary(&self, summary: &str) -> JsonValue {
        self.encoder().field("summary", summary).finish()
    }

    fn encoder(&self) -> ObjectEncoder {
        ObjectEncoder::new()
            .field("name", self.name)
            .field("state", self.state.as_str())
            .optional(
                "sessionID",
                &self.session_id.as_deref().map(LosslessString::from),
            )
            .optional(
                "parentSessionID",
                &self.parent_session_id.as_deref().map(LosslessString::from),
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
            .optional(
                "sourceID",
                &Some(self.source_id.as_str())
                    .filter(|id| !id.is_empty())
                    .map(LosslessString::from),
            )
            .optional("revision", &self.revision.map(|value| value as f64))
            .field("seq", &(self.seq as f64))
            .field("createdAt", &(self.created as f64))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SubscriptionDelivery {
    DotThread {
        target: String,
        resolved_thread_id: String,
        profile: Profile,
    },
    Mcp {
        connection_id: String,
        current_thread_id: Option<String>,
        fallback_reason: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SubscriptionFingerprint {
    session_id: Option<String>,
    include_descendants: bool,
    events: Vec<String>,
    delivery: SubscriptionDelivery,
}

impl SubscriptionFingerprint {
    fn same_route(&self, other: &Self) -> bool {
        self.session_id == other.session_id
            && self.include_descendants == other.include_descendants
            && self.events == other.events
            && match (&self.delivery, &other.delivery) {
                (
                    SubscriptionDelivery::DotThread {
                        resolved_thread_id: left,
                        profile: left_profile,
                        ..
                    },
                    SubscriptionDelivery::DotThread {
                        resolved_thread_id: right,
                        profile: right_profile,
                        ..
                    },
                ) => left == right && left_profile == right_profile,
                (
                    SubscriptionDelivery::Mcp {
                        connection_id: left,
                        ..
                    },
                    SubscriptionDelivery::Mcp {
                        connection_id: right,
                        ..
                    },
                ) => left == right,
                _ => false,
            }
    }
}

fn wake_required_failure(reason: Option<&str>) -> external::Outcome {
    let message = match reason {
        Some(reason) => {
            format!("{WAKE_UNSUPPORTED_MESSAGE} {WAKE_UNSUPPORTED_ACTION} (Dot push: {reason})")
        }
        None => format!("{WAKE_UNSUPPORTED_MESSAGE} {WAKE_UNSUPPORTED_ACTION}"),
    };
    failed(WAKE_UNSUPPORTED_CODE, &message)
}

#[derive(Default)]
struct DeliveryStats {
    suppressed: u64,
    coalesced: u64,
    transport_sent: u64,
    host_received: u64,
    recipient_woke: u64,
    last_transport_sent_at: Option<i64>,
    last_host_received_at: Option<i64>,
    last_recipient_wake_at: Option<i64>,
}

impl DeliveryStats {
    fn frame_written(&mut self, now: i64) {
        self.transport_sent += 1;
        self.last_transport_sent_at = Some(now);
    }

    fn admission_unknown(&mut self, now: i64) {
        self.frame_written(now);
    }

    fn admitted(&mut self, admission: Admission, now: i64) {
        self.frame_written(now);
        self.host_received += 1;
        self.last_host_received_at = Some(now);
        if admission == Admission::Started {
            self.recipient_woke += 1;
            self.last_recipient_wake_at = Some(now);
        }
    }
}

type DedupKey = (&'static str, String, String);

struct SubscriptionEntry {
    delegation: Option<delegation::Route>,
    id: String,
    fingerprint: SubscriptionFingerprint,
    created_at: i64,
    stats: DeliveryStats,
    last_error: Option<String>,
    next_seq: u64,
    recent_keys: BTreeSet<DedupKey>,
    recent_order: VecDeque<DedupKey>,
    mcp_push: Option<StdioPush>,
    reply_check: Option<ycoding_core::exec::TaskHandle<()>>,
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

    fn is_visible_to(&self, context: &StdioContext) -> bool {
        if self.delegation.is_some() {
            return false;
        }
        match &self.fingerprint.delivery {
            SubscriptionDelivery::DotThread { .. } => true,
            SubscriptionDelivery::Mcp { connection_id, .. } => context
                .push
                .as_ref()
                .is_some_and(|push| &push.connection_id == connection_id),
        }
    }

    fn encode_with_pending(&self, pending: Option<&[PendingDecision]>) -> JsonValue {
        let events = self
            .fingerprint
            .events
            .iter()
            .map(|name| JsonValue::String(name.as_str().into()))
            .collect::<Vec<_>>();
        let has_pending = pending.is_some_and(|items| !items.is_empty());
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
            .field("events", &events);
        let instructions = match &self.fingerprint.delivery {
            SubscriptionDelivery::DotThread {
                target,
                resolved_thread_id,
                profile,
            } => {
                let instructions = if has_pending {
                    PENDING_SUBSCRIPTION_INSTRUCTIONS
                } else {
                    SUBSCRIPTION_INSTRUCTIONS
                };
                encoder = encoder
                    .field("profile", profile.name())
                    .field("suppressedCount", &(self.stats.suppressed as f64))
                    .field("coalescedCount", &(self.stats.coalesced as f64))
                    .field("target", target.as_str())
                    .field("resolvedThreadID", resolved_thread_id.as_str())
                    .field(
                        "receiver",
                        &ObjectEncoder::new()
                            .field("kind", "dot_thread")
                            .field("threadID", resolved_thread_id.as_str())
                            .finish(),
                    )
                    .field(
                        "wake",
                        &ObjectEncoder::new()
                            .field("support", "supported")
                            .field("signal", "dot_admission")
                            .finish(),
                    )
                    .field("deliveryMode", "dot_thread")
                    .optional(
                        "mcpConnectionID",
                        &self
                            .mcp_push
                            .as_ref()
                            .map(|push| LosslessString::from(push.connection_id.as_str())),
                    );
                instructions
            }
            SubscriptionDelivery::Mcp {
                connection_id,
                current_thread_id,
                fallback_reason,
            } => {
                let instructions = if has_pending {
                    PENDING_MCP_SUBSCRIPTION_INSTRUCTIONS
                } else if fallback_reason.is_some() {
                    MCP_FALLBACK_SUBSCRIPTION_INSTRUCTIONS
                } else {
                    MCP_SUBSCRIPTION_INSTRUCTIONS
                };
                encoder = encoder
                    .field(
                        "receiver",
                        &ObjectEncoder::new()
                            .field("kind", "mcp_connection")
                            .field("connectionID", connection_id.as_str())
                            .optional(
                                "threadID",
                                &current_thread_id.as_deref().map(LosslessString::from),
                            )
                            .finish(),
                    )
                    .field("wake", &wake_unsupported())
                    .field("deliveryMode", "mcp")
                    .field("mcpConnectionID", connection_id.as_str())
                    .optional(
                        "currentThreadID",
                        &current_thread_id.as_deref().map(LosslessString::from),
                    )
                    .optional(
                        "dotPushUnavailableReason",
                        &fallback_reason.as_deref().map(LosslessString::from),
                    );
                instructions
            }
        };
        encoder = encoder
            .field("instructions", instructions)
            .field("createdAt", &(self.created_at as f64))
            .field("transportSentCount", &(self.stats.transport_sent as f64))
            .field("hostReceivedCount", &(self.stats.host_received as f64))
            .field("recipientWakeCount", &(self.stats.recipient_woke as f64))
            .optional(
                "lastTransportSentAt",
                &self.stats.last_transport_sent_at.map(|value| value as f64),
            )
            .optional(
                "lastHostReceivedAt",
                &self.stats.last_host_received_at.map(|value| value as f64),
            )
            .optional(
                "lastRecipientWakeAt",
                &self.stats.last_recipient_wake_at.map(|value| value as f64),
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

fn wake_unsupported() -> JsonValue {
    ObjectEncoder::new()
        .field("support", "unsupported")
        .field("code", WAKE_UNSUPPORTED_CODE)
        .field("message", WAKE_UNSUPPORTED_MESSAGE)
        .field("action", WAKE_UNSUPPORTED_ACTION)
        .field("receipt", "none")
        .finish()
}

const MAX_TRACKED_BOARDS: usize = 128;

pub(crate) fn board_reader(runtime: ycoding_core::coordination::runtime::Runtime) -> BoardReader {
    Arc::new(move |group| {
        let runtime = runtime.clone();
        Box::pin(async move {
            let group_id = ycoding_core::ycoding_schema::coordination::GroupId::new(group).ok()?;
            let info = runtime.coordination().get(&group_id).ok()?;
            let board = runtime.board(&group_id).await.ok()?;
            let count = |state: ycoding_core::ycoding_schema::coordination::TaskState| {
                board
                    .tasks
                    .iter()
                    .filter(|task| task.state == state)
                    .count() as u32
            };
            Some(BoardSummary {
                name: info.name.as_str().unwrap_or_default().to_owned(),
                revision: info.revision.get().max(0) as u64,
                paused: info.paused_reason.is_some(),
                members: info.member_session_ids.len() as u32,
                completed: count(ycoding_core::ycoding_schema::coordination::TaskState::Completed),
                failed: count(ycoding_core::ycoding_schema::coordination::TaskState::Failed),
                blocked: count(ycoding_core::ycoding_schema::coordination::TaskState::Blocked),
                running: count(ycoding_core::ycoding_schema::coordination::TaskState::Running),
                queued: count(ycoding_core::ycoding_schema::coordination::TaskState::Queued),
                reviews: board.reviews.len() as u32,
            })
        })
    })
}

#[derive(Default)]
struct RouterState {
    threads: BTreeMap<String, ThreadQueue>,
    subscriptions: BTreeMap<String, SubscriptionEntry>,
    by_request: BTreeMap<String, String>,
    unsubscribed_requests: BTreeMap<String, (String, bool)>,
    webhook_requests: BTreeMap<String, (JsonValue, JsonValue)>,
    question_forms: BTreeSet<String>,
    question_forms_order: VecDeque<String>,
    review_meta: BTreeMap<String, (Option<String>, Option<String>)>,
    review_meta_order: VecDeque<String>,
    boards: BTreeMap<String, BoardSummary>,
    boards_order: VecDeque<String>,
    resume: Option<i64>,
    seen: Option<i64>,
    handled: BTreeMap<LosslessString, i64>,
}

impl RouterState {
    fn remember_board(&mut self, group: &str, summary: BoardSummary) {
        if self.boards.insert(group.to_owned(), summary).is_none() {
            self.boards_order.push_back(group.to_owned());
            while self.boards_order.len() > MAX_TRACKED_BOARDS {
                if let Some(evicted) = self.boards_order.pop_front() {
                    self.boards.remove(&evicted);
                }
            }
        }
    }

    fn retire_closed_connections(&mut self) {
        let closed = self
            .subscriptions
            .iter()
            .filter(|(_, entry)| {
                matches!(entry.fingerprint.delivery, SubscriptionDelivery::Mcp { .. })
                    && !entry.mcp_push.as_ref().is_some_and(StdioPush::is_open)
            })
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in closed {
            self.remove_subscription(&id);
        }
        for entry in self.subscriptions.values_mut() {
            if matches!(
                entry.fingerprint.delivery,
                SubscriptionDelivery::DotThread { .. }
            ) && entry.mcp_push.as_ref().is_some_and(|push| !push.is_open())
            {
                entry.mcp_push = None;
            }
        }
    }

    fn remove_subscription(&mut self, id: &str) -> bool {
        let Some(removed) = self.subscriptions.remove(id) else {
            return false;
        };
        if let SubscriptionDelivery::DotThread {
            resolved_thread_id, ..
        } = removed.fingerprint.delivery
        {
            let shared = self.subscriptions.values().any(|entry| {
                matches!(&entry.fingerprint.delivery,
                    SubscriptionDelivery::DotThread { resolved_thread_id: other, .. }
                    if other == &resolved_thread_id)
            });
            if shared {
                if let Some(queue) = self.threads.get_mut(&resolved_thread_id) {
                    queue.unsubscribe(id);
                }
            } else {
                self.threads.remove(&resolved_thread_id);
            }
        }
        self.by_request.retain(|_, subscription| subscription != id);
        true
    }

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
    delegating: async_lock::Mutex<()>,
    feed: Feed,
    sessions: store::Service,
    facts: store::FactHold,
    messenger: Option<Arc<dyn DotMessenger>>,
    host: Option<native::Host>,
    pending_reader: OnceLock<PendingReader>,
    board_reader: OnceLock<BoardReader>,
    store_client: OnceLock<ycoding_store::Client>,
    retry_delays: Vec<Duration>,
    state: Mutex<RouterState>,
    next_id: AtomicU64,
    next_seq: AtomicU64,
    stop: watch::Sender<bool>,
    worker: Mutex<Option<ycoding_core::exec::TaskHandle<()>>>,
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
        let (stop, stopped) = watch::channel(false);
        let router = Self(Arc::new(RouterInner {
            delegating: async_lock::Mutex::new(()),
            feed: feed.clone(),
            facts: sessions.hold_facts(),
            sessions,
            messenger,
            host: host.clone(),
            pending_reader: OnceLock::new(),
            board_reader: OnceLock::new(),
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
        let notify = Arc::new(WaitQueue::new());
        let wake = notify.clone();
        if let Ok(mut subscriber) =
            feed.subscribe_types(Scope::Global, FEED_TYPES, move || wake.wake())
        {
            let weak = Arc::downgrade(&router.0);
            let feed = feed.clone();
            let handle = ycoding_core::exec::spawn(async move {
                use futures_util::FutureExt;
                loop {
                    if *stopped.borrow() {
                        break;
                    }
                    match subscriber.next() {
                        Ok(Some(item)) => {
                            let Some(inner) = weak.upgrade() else {
                                break;
                            };
                            let router = DotEventRouter(inner);
                            if router.first_delivery(&item) {
                                router.handle_item(item).await;
                            }
                        }
                        Ok(None) => {
                            if let Some(inner) = weak.upgrade() {
                                DotEventRouter(inner).advance_resume().await;
                            }
                            let mut stop = std::pin::pin!(stopped.changed().fuse());
                            let mut wait = std::pin::pin!(notify.wait().fuse());
                            futures_util::select_biased! {
                                _ = stop => break,
                                _ = wait => {}
                            }
                        }
                        Err(_) => {
                            tracing::warn!(
                                "Event router feed subscription overflowed; resubscribing"
                            );
                            let wake = notify.clone();
                            match feed
                                .subscribe_types(Scope::Global, FEED_TYPES, move || wake.wake())
                            {
                                Ok(next_subscriber) => {
                                    subscriber = next_subscriber;
                                    if let Some(inner) = weak.upgrade() {
                                        DotEventRouter(inner).catch_up().await;
                                    }
                                }
                                Err(_) => {
                                    let mut stop = std::pin::pin!(stopped.changed().fuse());
                                    let mut timer = std::pin::pin!(
                                        ycoding_core::exec::sleep(Duration::from_millis(250))
                                            .fuse()
                                    );
                                    futures_util::select_biased! {
                                        _ = stop => break,
                                        _ = timer => {}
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

    pub fn with_board_reader(self, reader: BoardReader) -> Self {
        let _ = self.0.board_reader.set(reader);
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
        let _ = self.0.stop.send_replace(true);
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
        self.0.facts.set(None);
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
        state.threads.clear();
        state.subscriptions.clear();
        state.by_request.clear();
        state.unsubscribed_requests.clear();
        state.webhook_requests.clear();
        state.boards.clear();
        state.boards_order.clear();
    }

    async fn pending_decisions(
        &self,
        session_id: Option<&str>,
        include_descendants: bool,
        events: &[String],
    ) -> Vec<PendingDecision> {
        let Some(reader) = self.0.pending_reader.get().cloned() else {
            return Vec::new();
        };
        let (session_id, events) = (session_id.map(str::to_owned), events.to_vec());
        ycoding_core::exec::spawn_blocking(move || {
            reader(session_id.as_deref(), include_descendants, &events)
        })
        .await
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

    async fn handle_item(&self, item: Arc<Item>) {
        self.route_item(item, None).await;
    }

    async fn route_item(&self, item: Arc<Item>, only: Option<&str>) {
        let seq = self.0.next_seq.fetch_add(1, Ordering::Relaxed);
        let Some((mapped, chain)) = self.map_item_tracked(item.clone(), seq).await else {
            return;
        };
        let durable = match &item.payload {
            event_feed::Payload::Durable(event) => Some(event),
            event_feed::Payload::Ephemeral(_) => None,
        };
        self.deliver(mapped, chain, durable, only).await;
    }

    async fn deliver(
        &self,
        mapped: MappedEvent,
        chain: Vec<String>,
        durable: Option<&ycoding_store::session::Event>,
        only: Option<&str>,
    ) {
        let wanted = {
            let mut state = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            state.retire_closed_connections();
            if only.is_none() {
                for queue in state.threads.values_mut() {
                    queue.observe(&mapped);
                }
            }
            state.subscriptions.values().any(|sub| {
                matches_filter(
                    &mapped,
                    &chain,
                    sub.fingerprint.session_id.as_deref(),
                    sub.fingerprint.include_descendants,
                    &sub.fingerprint.events,
                )
            })
        };
        if !wanted {
            return;
        }
        let Some(presentation) = self.present(&mapped, true).await else {
            return;
        };
        let mut mcp_deliveries = Vec::new();
        {
            let mut state = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let RouterState {
                subscriptions,
                threads,
                ..
            } = &mut *state;
            for sub in subscriptions.values_mut() {
                if only.is_some_and(|task| task != sub.id) {
                    continue;
                }
                if let Some(route) = &sub.delegation
                    && mapped.reason.as_deref() == Some("work_completed")
                    && let Some(event) = durable
                    && !route.matches_work(event)
                {
                    continue;
                }
                if !matches_filter(
                    &mapped,
                    &chain,
                    sub.fingerprint.session_id.as_deref(),
                    sub.fingerprint.include_descendants,
                    &sub.fingerprint.events,
                ) {
                    continue;
                }
                let identity = match mapped.request_id.as_deref() {
                    Some(request_id) => Some(request_id.to_owned()),
                    None => (!mapped.source_id.is_empty())
                        .then(|| format!("source:{}", mapped.source_id)),
                };
                if only.is_none()
                    && let Some(identity) = identity
                    && !sub.record_dedup(mapped.name, &identity, &mapped.state)
                {
                    continue;
                }
                sub.next_seq += 1;
                let sub_seq = sub.next_seq;
                match &sub.fingerprint.delivery {
                    SubscriptionDelivery::Mcp { .. } => {
                        if let Some(push) = sub.mcp_push.clone() {
                            let frame =
                                format_mcp_notification(&sub.id, &mapped, sub_seq, &presentation);
                            mcp_deliveries.push((sub.id.clone(), push, frame, true));
                        } else {
                            sub.last_error = Some("established MCP connection closed".to_owned());
                        }
                    }
                    SubscriptionDelivery::DotThread {
                        resolved_thread_id,
                        profile,
                        ..
                    } => {
                        if let Some(push) = sub.mcp_push.clone()
                            && push.is_open()
                        {
                            let frame =
                                format_mcp_notification(&sub.id, &mapped, sub_seq, &presentation);
                            mcp_deliveries.push((sub.id.clone(), push, frame, false));
                        }
                        if let Some(queue) = threads.get_mut(resolved_thread_id) {
                            queue.route(&self.0, sub, *profile, &mapped, &presentation);
                        }
                    }
                }
            }
        }
        for (sub_id, push, frame, primary) in mcp_deliveries {
            let sent = push.send(&frame);
            if primary {
                let now = crate::ids::now_millis();
                let mut state = self
                    .0
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if let Some(sub) = state.subscriptions.get_mut(&sub_id) {
                    if sent {
                        sub.stats.frame_written(now);
                        sub.last_error = None;
                    } else {
                        sub.last_error = Some("established MCP connection closed".to_owned());
                    }
                }
            }
        }
    }

    async fn fact_high_water(&self) -> Option<i64> {
        let sessions = self.0.sessions.clone();
        ycoding_core::exec::spawn_blocking(move || sessions.fact_high_water())
            .await
            .ok()?
            .ok()
    }

    fn watch_from(&self, state: &mut RouterState, high_water: Option<i64>) {
        if state.resume.is_none() {
            state.resume = high_water;
            state.seen = high_water;
            self.0.facts.set(high_water);
        }
    }

    async fn advance_resume(&self) {
        let watching = !self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .subscriptions
            .is_empty();
        let high_water = if watching {
            self.fact_high_water().await
        } else {
            None
        };
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if state.subscriptions.is_empty() {
            state.resume = None;
            state.seen = None;
            state.handled.clear();
        } else if let Some(high_water) = high_water {
            state.resume = state.seen.replace(high_water).or(Some(high_water));
        }
        self.0.facts.set(state.resume);
    }

    fn first_delivery(&self, item: &Item) -> bool {
        match &item.payload {
            event_feed::Payload::Durable(event) => self.first_time(event),
            event_feed::Payload::Ephemeral(_) => true,
        }
    }

    fn first_time(&self, event: &ycoding_store::session::Event) -> bool {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if state.resume.is_none() {
            return true;
        }
        if state
            .handled
            .get(&event.aggregate_id)
            .is_some_and(|seq| *seq >= event.seq)
        {
            return false;
        }
        state.handled.insert(event.aggregate_id.clone(), event.seq);
        true
    }

    async fn catch_up(&self) {
        let resume = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .resume;
        if let Some(mut after) = resume
            && let Some(end) = self.fact_high_water().await
        {
            while after < end {
                let sessions = self.0.sessions.clone();
                let Ok(Ok(page)) =
                    ycoding_core::exec::spawn_blocking(move || sessions.events_after(after)).await
                else {
                    tracing::warn!("Event router could not read the events it missed");
                    break;
                };
                if page.retired {
                    tracing::warn!("Event router lost events that were already retired");
                }
                if page.through <= after {
                    break;
                }
                after = page.through;
                for event in page.events {
                    if event
                        .type_
                        .as_str()
                        .is_some_and(|kind| FEED_TYPES.contains(&kind))
                        && self.first_time(&event)
                    {
                        self.handle_item(Arc::new(Item {
                            position: 0,
                            payload: event_feed::Payload::Durable(event),
                        }))
                        .await;
                    }
                }
            }
        }
        self.resend_pending().await;
    }

    async fn resend_pending(&self) {
        let events = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .subscriptions
            .values()
            .flat_map(|sub| sub.fingerprint.events.iter().cloned())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        if events.is_empty() {
            return;
        }
        for pending in self.pending_decisions(None, true, &events).await {
            let Some((name, event_state)) = pending.live_event() else {
                continue;
            };
            let sessions = self.0.sessions.clone();
            let session_id = pending.session_id.clone();
            let chain =
                ycoding_core::exec::spawn_blocking(move || ancestor_chain(&sessions, &session_id))
                    .await
                    .unwrap_or_default();
            let child_question = pending.kind == "subagent_question";
            let mapped = MappedEvent {
                name,
                state: event_state.to_owned(),
                session_id: Some(pending.session_id.clone()),
                parent_session_id: chain.get(1).cloned(),
                root_session_id: chain.last().cloned(),
                source_id: String::new(),
                request_id: Some(pending.request_id.clone()),
                item_id: None,
                task_id: child_question.then(|| pending.session_id.clone()),
                category: if child_question {
                    Some("subagent_question".to_owned())
                } else if pending.kind == "permission" {
                    pending.summary.split(':').next().map(str::to_owned)
                } else {
                    None
                },
                reason: None,
                created: crate::ids::now_millis(),
                seq: self.0.next_seq.fetch_add(1, Ordering::Relaxed),
                revision: None,
                is_question_form: pending.is_question_form,
                is_child_question: child_question,
            };
            self.deliver(mapped, chain, None, None).await;
        }
    }

    async fn session_label(&self, session_id: Option<&str>, fallback: &str) -> String {
        let Some(id) = session_id.and_then(|id| session::Id::new(id).ok()) else {
            return label(None, fallback);
        };
        let title = self
            .0
            .sessions
            .get_async(&id)
            .await
            .ok()
            .flatten()
            .and_then(|info| info.title.as_str().map(str::to_owned));
        label(title.as_deref(), fallback)
    }

    async fn present(&self, mapped: &MappedEvent, track: bool) -> Option<Presentation> {
        if mapped.name != "coordination.updated" {
            return Some(describe(
                mapped,
                self.session_label(mapped.session_id.as_deref(), "Session")
                    .await,
            ));
        }
        let group = mapped.item_id.clone();
        let summary = match (self.0.board_reader.get(), group.as_ref()) {
            (Some(reader), Some(group)) => reader(group.clone()).await,
            _ => None,
        };
        let (Some(summary), Some(group)) = (summary, group) else {
            return Some(describe(
                mapped,
                self.session_label(mapped.session_id.as_deref(), "Project")
                    .await,
            ));
        };
        let change = {
            let mut state = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let change = board_change(state.boards.get(&group), &summary);
            if track {
                state.remember_board(&group, summary.clone());
                if change.is_unchanged() {
                    return None;
                }
            }
            change
        };
        if change.is_unchanged() {
            return Some(describe(
                mapped,
                self.session_label(mapped.session_id.as_deref(), "Project")
                    .await,
            ));
        }
        let name = Some(summary.name.as_str()).filter(|name| !name.trim().is_empty());
        Some(board_presentation(label(name, "Project"), &change))
    }

    async fn map_item_tracked(
        &self,
        item: Arc<Item>,
        seq: u64,
    ) -> Option<(MappedEvent, Vec<String>)> {
        let inner = self.0.clone();
        ycoding_core::exec::spawn_blocking(move || {
            map_item(
                &item,
                &inner.sessions,
                inner.store_client.get(),
                &inner.state,
                seq,
            )
        })
        .await
        .ok()
        .flatten()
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
        self.0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .retire_closed_connections();
        let outcome = match name {
            "events_list" => self.tool_list(arguments, context).await,
            "events_subscriptions" => self.tool_subscriptions(arguments, context),
            "events_subscribe" => self.tool_subscribe(arguments, context, native_events).await,
            "events_unsubscribe" => {
                self.tool_unsubscribe(arguments, context, native_events)
                    .await
            }
            "events_wait" => self.tool_wait(arguments, context, cancellation).await,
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
        let mut delivery_modes = Vec::new();
        if context.push.is_some() {
            delivery_modes.push(JsonValue::String("mcp".into()));
        }
        if self.has_dot_delivery() {
            delivery_modes.push(JsonValue::String("dot_thread".into()));
            delivery_modes.push(JsonValue::String("webhook".into()));
        } else {
            delivery_modes.push(JsonValue::String("wait".into()));
        }
        let subscriptions = self.list_subscriptions(context);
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
                .field(
                    "deliveryCapabilities",
                    &ObjectEncoder::new()
                        .field(
                            "dot_thread",
                            &ObjectEncoder::new()
                                .field("available", &self.has_dot_delivery())
                                .field("hostReceipt", "dot_admission")
                                .field("wake", "dot_admission")
                                .finish(),
                        )
                        .field(
                            "mcp",
                            &ObjectEncoder::new()
                                .field("available", &context.push.is_some())
                                .field("hostReceipt", "none")
                                .field("wake", "unsupported")
                                .finish(),
                        )
                        .finish(),
                )
                .field("subscriptions", &subscriptions)
                .finish(),
        )
    }

    fn tool_subscriptions(
        &self,
        arguments: &JsonValue,
        context: &StdioContext,
    ) -> external::Outcome {
        if let Err(message) = check_object_keys(arguments, &[]) {
            return invalid(message);
        }
        completed(
            ObjectEncoder::new()
                .field("subscriptions", &self.list_subscriptions(context))
                .finish(),
        )
    }

    fn list_subscriptions(&self, context: &StdioContext) -> Vec<JsonValue> {
        self.0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .subscriptions
            .values()
            .filter(|entry| entry.is_visible_to(context))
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
                "profile",
                "delivery",
                "requireWake",
            ],
        ) {
            return invalid(message);
        }
        let Some(request_id) = required_id(arguments, "requestID") else {
            return invalid("requestID must be nonempty text (1-256 characters)");
        };
        let require_wake = match optional_bool(arguments, "requireWake", false) {
            Ok(value) => value,
            Err(message) => return invalid(message),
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
        let profile = match Profile::parse(get(arguments, "profile")) {
            Some(profile) => profile,
            None => return invalid("profile must be supervisor, decisions, milestones or verbose"),
        };
        if let Some(delivery) = get(arguments, "delivery") {
            if get(arguments, "profile").is_some() {
                return invalid("profile is only for Dot thread delivery");
            }
            return match text(get(delivery, "mode")) {
                Some("mcp") => {
                    if let Err(message) = check_object_keys(delivery, &["mode"]) {
                        return invalid(message);
                    }
                    if get(arguments, "target")
                        .is_some_and(|value| !matches!(value, JsonValue::Null))
                    {
                        return invalid("target cannot be combined with delivery.mode \"mcp\"");
                    }
                    if require_wake {
                        return wake_required_failure(None);
                    }
                    let Some(push) = context.push.clone().filter(StdioPush::is_open) else {
                        return failed(
                            "tool.unavailable",
                            "MCP push delivery requires an established stdio MCP connection",
                        );
                    };
                    self.register_subscription(
                        request_id,
                        SubscriptionFingerprint {
                            session_id,
                            include_descendants,
                            events,
                            delivery: SubscriptionDelivery::Mcp {
                                connection_id: push.connection_id.clone(),
                                current_thread_id: context.thread_id.clone(),
                                fallback_reason: None,
                            },
                        },
                        Some(push),
                    )
                    .await
                }
                Some("webhook") => {
                    if require_wake {
                        return invalid("requireWake does not apply to webhook delivery");
                    }
                    self.subscribe_webhook(
                        &request_id,
                        session_id.as_deref(),
                        include_descendants,
                        &events,
                        delivery,
                        native_events,
                    )
                    .await
                }
                _ => invalid("delivery.mode must be \"mcp\" or \"webhook\""),
            };
        }
        let explicit_target = match get(arguments, "target") {
            None | Some(JsonValue::Null) => false,
            Some(JsonValue::String(value)) if value.as_str() == Some("current") => false,
            _ => true,
        };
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
        match self.resolve_target(&target, context).await {
            Ok(resolved_thread_id) => {
                let events = if profile == Profile::Verbose
                    && !matches!(get(arguments, "events"), Some(JsonValue::Array(list)) if !list.is_empty())
                {
                    SUPPORTED_EVENTS
                        .iter()
                        .map(|(name, _)| (*name).to_owned())
                        .collect()
                } else {
                    events
                };
                self.register_subscription(
                    request_id,
                    SubscriptionFingerprint {
                        session_id,
                        include_descendants,
                        events,
                        delivery: SubscriptionDelivery::DotThread {
                            target,
                            resolved_thread_id,
                            profile,
                        },
                    },
                    context.push.clone().filter(StdioPush::is_open),
                )
                .await
            }
            Err((code, message)) => {
                if !explicit_target
                    && let Some(push) = context.push.clone().filter(StdioPush::is_open)
                {
                    if require_wake {
                        return wake_required_failure(Some(&message));
                    }
                    return self
                        .register_subscription(
                            request_id,
                            SubscriptionFingerprint {
                                session_id,
                                include_descendants,
                                events,
                                delivery: SubscriptionDelivery::Mcp {
                                    connection_id: push.connection_id.clone(),
                                    current_thread_id: context.thread_id.clone(),
                                    fallback_reason: Some(message),
                                },
                            },
                            Some(push),
                        )
                        .await;
                }
                failed(code, &message)
            }
        }
    }

    async fn register_subscription(
        &self,
        request_id: String,
        fingerprint: SubscriptionFingerprint,
        mcp_push: Option<StdioPush>,
    ) -> external::Outcome {
        let high_water = self.fact_high_water().await;
        let pending = self
            .pending_decisions(
                fingerprint.session_id.as_deref(),
                fingerprint.include_descendants,
                &fingerprint.events,
            )
            .await;
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        for item in &pending {
            if item.is_question_form {
                state.track_question_form(item.request_id.clone());
            }
        }
        if let Some(existing_id) = state.by_request.get(&request_id).cloned()
            && let Some(existing) = state.subscriptions.get(&existing_id)
        {
            if existing.fingerprint.same_route(&fingerprint) {
                return completed(existing.encode_with_pending(Some(&pending)));
            }
            return failed(
                "tool.conflict",
                "requestID was already used for a different subscription",
            );
        }
        if let Some(existing_id) = state
            .subscriptions
            .iter()
            .find(|(_, entry)| {
                entry.delegation.is_none() && entry.fingerprint.same_route(&fingerprint)
            })
            .map(|(id, _)| id.clone())
        {
            state.by_request.insert(request_id, existing_id.clone());
            let Some(existing) = state.subscriptions.get_mut(&existing_id) else {
                return failed(
                    "tool.unavailable",
                    "Subscription disappeared during registration",
                );
            };
            if mcp_push.is_some()
                && existing
                    .mcp_push
                    .as_ref()
                    .is_none_or(|push| !push.is_open())
            {
                existing.mcp_push = mcp_push;
            }
            return completed(existing.encode_with_pending(Some(&pending)));
        }
        let id = format!("evsub_{}", self.0.next_id.fetch_add(1, Ordering::Relaxed));
        self.watch_from(&mut state, high_water);
        let entry = self.insert_subscription(&mut state, id.clone(), fingerprint, mcp_push, None);
        let encoded = entry.encode_with_pending(Some(&pending));
        if let Some(entry) = state.subscriptions.get_mut(&id) {
            for item in &pending {
                if let Some((name, event_state)) = item.live_event() {
                    entry.record_dedup(name, &item.request_id, event_state);
                }
            }
        }
        state.by_request.insert(request_id, id);
        completed(encoded)
    }

    fn insert_subscription<'a>(
        &self,
        state: &'a mut RouterState,
        id: String,
        fingerprint: SubscriptionFingerprint,
        mcp_push: Option<StdioPush>,
        delegation: Option<delegation::Route>,
    ) -> &'a SubscriptionEntry {
        if let (
            SubscriptionDelivery::DotThread {
                resolved_thread_id, ..
            },
            Some(messenger),
        ) = (&fingerprint.delivery, &self.0.messenger)
        {
            state
                .threads
                .entry(resolved_thread_id.clone())
                .or_insert_with(|| {
                    ThreadQueue::new(&self.0, resolved_thread_id.clone(), messenger.clone())
                });
        }
        let entry = SubscriptionEntry {
            delegation,
            id: id.clone(),
            fingerprint,
            created_at: crate::ids::now_millis(),
            stats: DeliveryStats::default(),
            last_error: None,
            next_seq: 0,
            recent_keys: BTreeSet::new(),
            recent_order: VecDeque::new(),
            mcp_push,
            reply_check: None,
        };
        state.subscriptions.entry(id).or_insert(entry)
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
    ) -> Result<String, (&'static str, String)> {
        if !self.has_dot_delivery() {
            return Err((
                "tool.unavailable",
                "Push thread delivery is unavailable; use events_wait, delivery.mode \"mcp\", or enable push delivery access".to_owned(),
            ));
        }
        let Some(messenger) = self.0.messenger.as_ref() else {
            return Err((
                "tool.unavailable",
                "Push thread delivery is unavailable in standalone mode; use events_wait or delivery.mode \"mcp\"".to_owned(),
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
                    "Unable to inspect threads; ensure push delivery access is enabled".to_owned(),
                )
            })?;
        let root_thread = text(get(&listed, "rootThreadID")).map(str::to_owned);
        let listed_threads = match get(&listed, "threads") {
            Some(JsonValue::Array(items)) => items
                .iter()
                .filter_map(|item| text(get(item, "threadID")))
                .map(str::to_owned)
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        let desired = match target {
            "current" => context
                .thread_id
                .as_deref()
                .map(str::to_owned)
                .ok_or_else(|| {
                    (
                        "tool.invalid_arguments",
                        "current threadID was not provided by the host; pass an explicit threadID, use delivery.mode \"mcp\", or use target: \"dot\" for the root thread".to_owned(),
                    )
                })?,
            "dot" => root_thread.clone().ok_or_else(|| {
                (
                    "tool.unavailable",
                    "No active root thread is available for event delivery".to_owned(),
                )
            })?,
            literal => literal.to_owned(),
        };
        if let Some(own) = context.thread_id.as_deref()
            && root_thread.as_deref() != Some(own)
            && !listed_threads.iter().any(|thread| thread == own)
            && desired != own
        {
            return Err((
                "tool.forbidden",
                "This connection's thread is not a listed Dot thread, so it can only receive events for itself; subscribe with target \"current\" or delivery.mode \"mcp\"".to_owned(),
            ));
        }
        if root_thread.as_deref() == Some(desired.as_str()) {
            return Ok(desired);
        }
        let probe = ObjectEncoder::new()
            .field(
                "params",
                &ObjectEncoder::new()
                    .field("threadID", desired.as_str())
                    .finish(),
            )
            .finish();
        if let Err(error) = messenger.call(conversation::Operation::Verify, probe).await {
            return Err((
                "tool.invalid_arguments",
                format!(
                    "target threadID is not deliverable on the Dots push endpoint ({})",
                    error.message
                ),
            ));
        }
        Ok(desired)
    }

    async fn tool_unsubscribe(
        &self,
        arguments: &JsonValue,
        context: &StdioContext,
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
        let removable = state
            .subscriptions
            .get(&subscription_id)
            .is_some_and(|entry| entry.is_visible_to(context));
        let aliases = state
            .by_request
            .iter()
            .filter(|(_, id)| **id == subscription_id)
            .map(|(request, _)| request.clone())
            .collect::<Vec<_>>();
        let removed = match aliases.as_slice() {
            _ if !removable => false,
            [_, released, ..] => state.by_request.remove(released).is_some(),
            _ => state.remove_subscription(&subscription_id),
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

    fn allows_mcp_wait(&self, context: &StdioContext) -> bool {
        let Some(push) = context.push.as_ref() else {
            return false;
        };
        if !push.is_open() {
            return false;
        }
        self.0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .subscriptions
            .values()
            .any(|entry| {
                matches!(
                    &entry.fingerprint.delivery,
                    SubscriptionDelivery::Mcp { connection_id, .. }
                        if connection_id == &push.connection_id
                )
            })
    }

    async fn tool_wait(
        &self,
        arguments: &JsonValue,
        context: &StdioContext,
        cancellation: Cancellation,
    ) -> external::Outcome {
        if self.has_dot_delivery() && !self.allows_mcp_wait(context) {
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
        let notify = Arc::new(WaitQueue::new());
        let wake = notify.clone();
        let Ok(subscriber) = self
            .0
            .feed
            .subscribe_types(Scope::Global, FEED_TYPES, move || wake.wake())
        else {
            return failed("tool.unavailable", "Event feed is unavailable");
        };
        let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms);
        let mut collected = Vec::new();
        loop {
            let notified = notify.wait();
            while collected.len() < max_events {
                match subscriber.next() {
                    Ok(Some(item)) => {
                        let seq = self.0.next_seq.fetch_add(1, Ordering::Relaxed);
                        if let Some((mapped, chain)) = self.map_item_tracked(item, seq).await
                            && matches_filter(
                                &mapped,
                                &chain,
                                session_id.as_deref(),
                                include_descendants,
                                &events,
                            )
                            && let Some(presentation) = self.present(&mapped, false).await
                        {
                            collected.push(mapped.encode_with_summary(&presentation.headline()));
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
            let now = std::time::Instant::now();
            if now >= deadline {
                return completed(
                    ObjectEncoder::new()
                        .field("matched", &false)
                        .field("timedOut", &true)
                        .field("events", &collected)
                        .finish(),
                );
            }
            use futures_util::FutureExt;
            let mut cancelled = std::pin::pin!(cancellation.cancelled().fuse());
            let mut wait = std::pin::pin!(notified.fuse());
            let mut timer = std::pin::pin!(ycoding_core::exec::sleep_until(deadline).fuse());
            futures_util::select_biased! {
                _ = cancelled => return external::Outcome::Cancelled,
                _ = wait => {}
                _ = timer => {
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
                        .field(
                            "enum",
                            &vec![
                                JsonValue::String("mcp".into()),
                                JsonValue::String("webhook".into()),
                            ],
                        )
                        .finish(),
                )
                .field("url", &text_schema(2048))
                .field("secret", &text_schema(256))
                .field("cursor", &text_schema(1024))
                .field("ttlMs", &integer_schema(0, 86_400_000))
                .finish(),
        )
        .field("required", &vec![LosslessString::from("mode")])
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
                    ("profile", Profile::schema()),
                    ("target", text_schema(256)),
                    ("delivery", delivery_schema),
                    ("requireWake", bool_schema()),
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

async fn wait_for_thread_idle(
    receiver: &mut Option<async_broadcast::Receiver<String>>,
    thread_id: &str,
) {
    let Some(receiver) = receiver.as_mut() else {
        std::future::pending::<()>().await;
        return;
    };
    loop {
        match receiver.recv().await {
            Ok(id) if id.is_empty() || id == thread_id => return,
            Ok(_) => {}
            Err(async_broadcast::RecvError::Overflowed(_)) => return,
            Err(async_broadcast::RecvError::Closed) => {
                std::future::pending::<()>().await;
                return;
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
                            parent_session_id: None,
                            request_id: id,
                            summary,
                            follow_up_tools: follow_up_tools(
                                "session.permission.changed",
                                "",
                                None,
                            )
                            .to_vec(),
                            is_question_form: false,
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
                            parent_session_id: None,
                            request_id: id,
                            summary,
                            follow_up_tools: follow_up_tools("session.guardrail.changed", "", None)
                                .to_vec(),
                            is_question_form: false,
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
                            parent_session_id: None,
                            request_id: id,
                            summary,
                            follow_up_tools: follow_up_tools("session.question.changed", "", None)
                                .to_vec(),
                            is_question_form: false,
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
                            parent_session_id: None,
                            request_id: id,
                            summary,
                            follow_up_tools: follow_up_tools("session.form.changed", "", None)
                                .to_vec(),
                            is_question_form: is_question,
                        });
                    }
                }
            }
            let need_reviews = wants("session.review.changed");
            let need_subagent_questions =
                wants("session.task.updated") || wants("session.question.changed");
            if (need_reviews || need_subagent_questions)
                && let Ok(index) = sessions.index_snapshot()
            {
                let scope = scoped_sessions(&index, filter_session_id, include_descendants);
                let scoped = |id: &LosslessString| {
                    index.get(id).is_some_and(|entry| {
                        !entry.archived
                            && id.as_str().is_some()
                            && scope.as_ref().is_none_or(|scope| scope.contains(id))
                    })
                };
                if need_reviews {
                    for item in index.open_reviews_unarchived_map().values() {
                        if !scoped(item.session_id.as_lossless()) {
                            continue;
                        }
                        let Some(sid) = item.session_id.as_lossless().as_str() else {
                            continue;
                        };
                        let Some(item_id) = encoded_id(&item.item_id) else {
                            continue;
                        };
                        found.push(PendingDecision {
                            kind: "review",
                            session_id: sid.to_owned(),
                            parent_session_id: None,
                            request_id: item_id,
                            summary: review_payload_summary(&item.deferral.payload),
                            follow_up_tools: follow_up_tools("session.review.changed", "", None)
                                .to_vec(),
                            is_question_form: false,
                        });
                    }
                }
                if need_subagent_questions {
                    let parent_ids = index
                        .status
                        .active_tasks
                        .iter()
                        .filter(|(child, task)| {
                            task.state.as_str() == Some("waiting") && scoped(child)
                        })
                        .map(|(_, task)| &task.parent_id)
                        .filter(|parent| {
                            index
                                .children_of(parent)
                                .iter()
                                .any(|sibling| scoped(sibling.info.id.as_lossless()))
                        })
                        .filter_map(|parent| parent.as_str().map(str::to_owned))
                        .collect::<BTreeSet<_>>();
                    for parent_str in parent_ids {
                        let Ok(parent_id) = session::Id::new(parent_str.as_str()) else {
                            continue;
                        };
                        let Ok(snapshots) = orchestration.question_snapshots(&parent_id) else {
                            continue;
                        };
                        for snapshot in snapshots {
                            if !scoped(snapshot.task.session_id.as_lossless()) {
                                continue;
                            }
                            let Some(child_id) = snapshot.task.session_id.as_lossless().as_str()
                            else {
                                continue;
                            };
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
                                parent_session_id: Some(parent_str.clone()),
                                request_id: qid,
                                summary: question
                                    .text
                                    .as_str()
                                    .unwrap_or("Subagent question")
                                    .to_owned(),
                                follow_up_tools: follow_up_tools(
                                    "session.task.updated",
                                    "question_asked",
                                    None,
                                )
                                .to_vec(),
                                is_question_form: false,
                            });
                        }
                    }
                }
            }
            found
        },
    )
}

fn scoped_sessions(
    index: &SessionIndexSnapshot,
    filter_session_id: Option<&str>,
    include_descendants: bool,
) -> Option<BTreeSet<LosslessString>> {
    let target = LosslessString::from(filter_session_id?);
    let mut scope = BTreeSet::from([target.clone()]);
    if !include_descendants {
        return Some(scope);
    }
    let mut frontier = vec![target];
    for _ in 1..ANCESTOR_CHAIN_LIMIT {
        let next = frontier
            .iter()
            .flat_map(|parent| index.children_of(parent))
            .map(|child| child.info.id.as_lossless().clone())
            .filter(|child| scope.insert(child.clone()))
            .collect::<Vec<_>>();
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    Some(scope)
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
    state: &Mutex<RouterState>,
    seq: u64,
) -> Option<(MappedEvent, Vec<String>)> {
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
    let mut is_child_question = false;
    let mut revision = None;
    let mut state_tracker = state.lock().unwrap_or_else(|error| error.into_inner());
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
        "session.guardrail.approved" | "session.guardrail.approved.2" => {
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
            } else if let Some(id) = item_id.as_deref()
                && let Some((saved_kind, saved_req)) = state_tracker.take_review_meta(id)
            {
                category = category.or(saved_kind);
                request_id = request_id.or(saved_req);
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
            if matches!(
                state,
                "question_asked" | "question_answered" | "question_timed_out"
            ) {
                is_child_question = true;
                category = Some("subagent_question".to_owned());
            }
            if state == "question_asked"
                && get(change, "question").and_then(|q| get(q, "deferred"))
                    == Some(&JsonValue::Bool(true))
            {
                reason = Some("deferred".to_owned());
            }
            ("session.task.updated", state.to_owned())
        }
        "session.status" => {
            let status = get(&data, "status")?;
            match text(get(status, "type")) {
                Some("idle") => ("session.status", "idle".to_owned()),
                Some("retry") => {
                    category = text(get(status, "action").and_then(|a| get(a, "reason")))
                        .map(str::to_owned);
                    reason = text(get(status, "message")).map(str::to_owned);
                    ("session.status", "retry".to_owned())
                }
                _ => return None,
            }
        }
        "session.retry.scheduled" => {
            category = text(get(&data, "error").and_then(|e| get(e, "type"))).map(str::to_owned);
            reason = text(get(&data, "error").and_then(|e| get(e, "message"))).map(str::to_owned);
            ("session.status", "retry".to_owned())
        }
        "session.autonomy.updated" => {
            let autonomy = get(&data, "state")?;
            let state = if let Some(goal) = get(autonomy, "goal") {
                if text(get(goal, "status")) == Some("exhausted") {
                    Some("exhausted")
                } else if text(get(goal, "phase")) == Some("stalled") {
                    category =
                        text(get(goal, "failure").and_then(|f| get(f, "class"))).map(str::to_owned);
                    reason =
                        text(get(goal, "failure").and_then(|f| get(f, "unit"))).map(str::to_owned);
                    Some("stalled")
                } else if text(get(goal, "phase")) == Some("waiting") {
                    reason = text(get(goal, "wait")).map(str::to_owned);
                    Some("waiting")
                } else {
                    None
                }
            } else {
                None
            };
            let state = match state {
                Some(state) => state,
                None => {
                    let goal_request = get(autonomy, "goalRequest")?;
                    if text(get(goal_request, "status")) == Some("failed") {
                        reason = text(get(goal_request, "failure")).map(str::to_owned);
                        "failed"
                    } else {
                        return None;
                    }
                }
            };
            ("session.autonomy.updated", state.to_owned())
        }
        "coordination.subagent.request.blocked" => {
            category = text(get(&data, "agent")).map(str::to_owned);
            reason = text(get(&data, "reason")).map(str::to_owned);
            ("session.task.updated", "blocked".to_owned())
        }
        "coordination.request.escalated" => {
            request_id = text(get(&data, "requestID")).map(str::to_owned);
            category = Some("coordination_escalation".to_owned());
            reason = get(&data, "coordinationEscalation")
                .and_then(|esc| get(esc, "reasons"))
                .and_then(|reasons| match reasons {
                    JsonValue::Array(items) => items.first(),
                    _ => None,
                })
                .and_then(|item| text(get(item, "reason")))
                .map(str::to_owned);
            match text(get(&data, "kind"))? {
                "permission" => ("session.permission.changed", "escalated".to_owned()),
                "review" => ("session.guardrail.changed", "escalated".to_owned()),
                "question"
                    if request_id
                        .as_deref()
                        .is_some_and(|id| id.starts_with("frm_")) =>
                {
                    is_question_form = true;
                    ("session.form.changed", "escalated".to_owned())
                }
                "question" => ("session.question.changed", "escalated".to_owned()),
                _ => return None,
            }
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
            revision = match get(&data, "revision") {
                Some(JsonValue::Number(value)) if *value >= 0.0 => Some(*value as u64),
                _ => None,
            };
            ("coordination.updated", "updated".to_owned())
        }
        _ => return None,
    };
    drop(state_tracker);
    if name == "session.review.changed"
        && kind != "session.review.deferred"
        && (category.is_none() || request_id.is_none())
    {
        let (folded_kind, folded_req) =
            lookup_folded_review(store_client, session_id.as_deref(), item_id.as_deref());
        category = category.or(folded_kind);
        request_id = request_id.or(folded_req);
    }
    let chain = session_id
        .as_deref()
        .map(|id| ancestor_chain(sessions, id))
        .unwrap_or_default();
    let parent_session_id = chain.get(1).cloned();
    let root_session_id = chain.last().cloned();
    Some((
        MappedEvent {
            name,
            state,
            session_id,
            parent_session_id,
            root_session_id,
            source_id,
            request_id,
            item_id,
            task_id,
            category,
            reason,
            created,
            seq,
            revision,
            is_question_form,
            is_child_question,
        },
        chain,
    ))
}

fn ancestor_chain(sessions: &store::Service, session_id: &str) -> Vec<String> {
    let mut chain = Vec::new();
    let mut current = Some(session_id.to_owned());
    while let Some(id) = current {
        if chain.len() >= ANCESTOR_CHAIN_LIMIT || chain.contains(&id) {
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
            || ((event.is_question_form || event.is_child_question)
                && candidate == "session.question.changed")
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

fn follow_up_tools(event_name: &str, state: &str, reason: Option<&str>) -> &'static [&'static str] {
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
        "session.task.updated" if state == "question_asked" && reason == Some("deferred") => &[
            "mcp__ycoding_app__session_review_list",
            "mcp__ycoding_app__session_review_decide",
        ],
        "session.task.updated" if state == "question_asked" => &[
            "mcp__ycoding_app__session_subagent_list",
            "mcp__ycoding_app__session_subagent_answer",
        ],
        "session.task.updated" if state == "blocked" => &[
            "mcp__ycoding_app__session_subagent_list",
            "mcp__ycoding_app__session_family_activity",
            "mcp__ycoding_app__session_snapshot",
        ],
        "session.task.updated" => &[
            "mcp__ycoding_app__session_subagent_list",
            "mcp__ycoding_app__session_family_activity",
        ],
        "session.status" => &[
            "mcp__ycoding_app__session_snapshot",
            "mcp__ycoding_app__session_outstanding",
            "mcp__ycoding_app__session_messages",
        ],
        "session.autonomy.updated" => &[
            "mcp__ycoding_app__session_autonomy_get",
            "mcp__ycoding_app__session_snapshot",
            "mcp__ycoding_app__session_outstanding",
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

fn format_mcp_notification(
    subscription_id: &str,
    event: &MappedEvent,
    seq: u64,
    presentation: &Presentation,
) -> String {
    let tools = follow_up_tools(event.name, &event.state, event.reason.as_deref())
        .iter()
        .map(|tool| JsonValue::String((*tool).into()))
        .collect::<Vec<_>>();
    let summary = ObjectEncoder::new()
        .field("label", presentation.label.as_str())
        .field("change", presentation.change.as_str())
        .optional(
            "next",
            &presentation.next.as_deref().map(LosslessString::from),
        )
        .field("actionable", &presentation.actionable)
        .finish();
    let advice = ObjectEncoder::new()
        .field("followUpTools", &tools)
        .field("disclaimer", NON_APPROVAL_DISCLAIMER)
        .finish();
    let data = ObjectEncoder::new()
        .field("type", "ycoding.event")
        .field("subscriptionID", subscription_id)
        .field("seq", &(seq as f64))
        .field("event", &event.encode())
        .field("wakeText", presentation.compact().as_str())
        .field("presentation", &summary)
        .field("advice", &advice)
        .finish();
    let notification = ObjectEncoder::new()
        .field("jsonrpc", "2.0")
        .field("method", "notifications/message")
        .field(
            "params",
            &ObjectEncoder::new()
                .field("level", "notice")
                .field("logger", "ycoding.events")
                .field("data", &data)
                .finish(),
        )
        .finish();
    stringify_json(&notification)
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
    #[macro_use]
    mod delivery;
    mod presentation;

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
        send_outcomes:
            Mutex<std::collections::VecDeque<(Duration, Result<JsonValue, MessengerError>)>>,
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
                .push_back((delay, outcome.map_err(MessengerError::from)));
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
        ) -> MessengerFuture<'a, Result<JsonValue, MessengerError>> {
            Box::pin(async move {
                match operation {
                    conversation::Operation::Threads => {
                        Ok(self.threads_response.lock().unwrap().clone())
                    }
                    conversation::Operation::Read | conversation::Operation::Verify => {
                        let thread_id = get(&input, "params")
                            .and_then(|params| text(get(params, "threadID")))
                            .unwrap_or_default();
                        if matches!(operation, conversation::Operation::Verify)
                            && matches!(thread_id, "thr_root_1" | "thr_task_1")
                        {
                            return Ok(ObjectEncoder::new()
                                .field("deliverable", &true)
                                .field("threadID", thread_id)
                                .finish());
                        }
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
                                ycoding_core::exec::sleep(delay).await;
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

    pub(super) async fn synthetic_rest_response(
        client: cyper::Client,
        status: u16,
        body: &'static str,
    ) -> Result<cyper::Response, cyper::Error> {
        use compio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
        let address = compio::runtime::spawn(async move {
            let listener = compio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind synthetic rest listener");
            let address = listener.local_addr().expect("synthetic rest address");
            compio::runtime::spawn(async move {
                if let Ok((mut stream, _)) = listener.accept().await {
                    let _ = stream.read(Vec::with_capacity(4096)).await;
                    let response = format!(
                        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.into_bytes()).await;
                    let _ = stream.shutdown().await;
                }
            })
            .detach();
            address
        })
        .await
        .expect("synthetic rest listener task");
        client.get(format!("http://{address}/"))?.send().await
    }

    async fn wait_for_sent(messenger: &MockMessenger, expected: usize) {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            if messenger.sent().len() >= expected {
                return;
            }
            ycoding_core::exec::sleep(Duration::from_millis(10)).await;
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

    #[compio::test]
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
            push: None,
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
                        .field("profile", "verbose")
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
                    created: None,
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
            assert_eq!(text(get(payload, "mode")), Some("queue"));
            let body = text(get(payload, "text")).unwrap();
            assert!(
                !body.contains("[YCoding Event]") && body.len() < 400,
                "{body}"
            );
        }
        let bodies = delivered
            .iter()
            .filter_map(|msg| text(get(msg, "payload").and_then(|p| get(p, "text"))))
            .collect::<Vec<_>>();
        for expected in [
            "waiting for an answer\nNext: answer it with session_question_reply",
            "waiting for a guardrail decision",
            "waiting for a permission decision",
            "session_form_reply",
            "waiting for a review decision",
            "subagent launched",
            ": completed",
            "failed (provider.timeout)",
        ] {
            assert!(
                bodies.iter().any(|b| b.contains(expected)),
                "missing {expected}: {bodies:#?}"
            );
        }
        assert!(
            bodies
                .iter()
                .any(|b| b.contains("session ses_root_1, request"))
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
            get(&sub_list[0], "hostReceivedCount"),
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
                        .field("profile", "verbose")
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
                .contains("board updated")
        );

        host.access.set(false, 1).await.unwrap();
        ycoding_core::exec::sleep(Duration::from_millis(40)).await;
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

    #[compio::test]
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
            ycoding_core::exec::spawn(async move {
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

        ycoding_core::exec::sleep(Duration::from_millis(30)).await;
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

    #[compio::test]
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
            push: None,
        };
        let (sub_payload, sub_err) = router
            .call(
                "events_subscribe",
                &ObjectEncoder::new()
                    .field("requestID", "req-subagent-current")
                    .field("profile", "verbose")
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

    #[compio::test]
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
            push: None,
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
        ycoding_core::exec::sleep(Duration::from_millis(40)).await;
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
                type_: "session.work.completed.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_retry_1")
                    .field("inputID", "msg_retry_input")
                    .field("assistantMessageID", "msg_retry_reply")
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
        assert!(wake_text.contains(": verified complete"), "{wake_text}");
        assert!(!wake_text.contains("without polling"));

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
            get(&items[0], "hostReceivedCount"),
            Some(&JsonValue::Number(1.0))
        );
        assert_eq!(get(&items[0], "lastError"), None);

        router.shutdown().await;
    }

    #[compio::test]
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
            push: None,
        };
        router
            .call(
                "events_subscribe",
                &ObjectEncoder::new()
                    .field("requestID", "req-sub-unknown")
                    .field("profile", "verbose")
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
        ycoding_core::exec::sleep(Duration::from_millis(80)).await;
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
            get(&items[0], "hostReceivedCount"),
            Some(&JsonValue::Number(0.0))
        );
        assert_eq!(
            text(get(&items[0], "lastError")),
            Some("delivery admission unknown")
        );
        router.shutdown().await;
    }

    #[compio::test]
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
            push: None,
        };
        router
            .call(
                "events_subscribe",
                &ObjectEncoder::new()
                    .field("requestID", "req-sub-fifo")
                    .field("profile", "verbose")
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

    #[compio::test]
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
        assert!(client.drain_observers(Duration::from_secs(5)));
        let router = DotEventRouter::with_messenger(
            feed.clone(),
            sessions.clone(),
            Some(messenger.clone()),
            Some(host.host.clone()),
        );
        let ctx = StdioContext {
            thread_id: Some("thr_task_1".into()),
            cwd: Some("/tmp".into()),
            push: None,
        };
        router
            .call(
                "events_subscribe",
                &ObjectEncoder::new()
                    .field("requestID", "req-sub-meta")
                    .field("profile", "verbose")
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
        ycoding_core::exec::sleep(Duration::from_millis(60)).await;
        let sent = messenger.sent();
        let bodies = sent
            .iter()
            .filter_map(|msg| text(get(msg, "payload").and_then(|p| get(p, "text"))))
            .collect::<Vec<_>>();
        assert_eq!(bodies.len(), 10, "unexpected wake count: {bodies:#?}");
        let count = |needle: &str| bodies.iter().filter(|b| b.contains(needle)).count();
        assert_eq!(count("permission request closed"), 1, "{bodies:#?}");
        assert_eq!(count("guardrail review closed"), 1, "{bodies:#?}");
        assert_eq!(count("guardrail decision recorded"), 2, "{bodies:#?}");
        assert_eq!(
            bodies
                .iter()
                .filter(|b| b.contains("request grq_dup_1") && b.contains("waiting for a guardrail"))
                .count(),
            1,
            "{bodies:#?}"
        );
        assert!(
            bodies
                .iter()
                .any(|b| b.contains("subagent is waiting for an answer")
                    && b.contains("request qst_sub_1")
                    && b.contains("session_subagent_answer")),
            "{bodies:#?}"
        );
        assert_eq!(count("review decided"), 2, "{bodies:#?}");
        assert!(
            bodies
                .iter()
                .any(|b| b.contains("waiting for a review decision")
                    && b.contains("item rvw_w_1")
                    && b.contains("request per_w_1")),
            "{bodies:#?}"
        );
        assert_eq!(count("review withdrawn"), 1, "{bodies:#?}");
        assert!(!bodies.iter().any(|b| b.contains("allow")));

        router.shutdown().await;
    }

    #[compio::test]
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
            push: None,
        };
        router
            .call(
                "events_subscribe",
                &ObjectEncoder::new()
                    .field("requestID", "req-sub-qform")
                    .field("profile", "verbose")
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
                    created: None,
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
                    created: None,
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
        ycoding_core::exec::sleep(Duration::from_millis(50)).await;
        let sent = messenger.sent();
        let bodies = sent
            .iter()
            .filter_map(|msg| text(get(msg, "payload").and_then(|p| get(p, "text"))))
            .collect::<Vec<_>>();
        assert_eq!(bodies.len(), 2, "bodies: {bodies:#?}");
        assert!(
            bodies
                .iter()
                .any(|b| b.contains("request frm_q_1") && b.contains("waiting for an answer"))
        );
        assert!(bodies.iter().any(|b| b.contains("form answered")));
        assert!(!bodies.iter().any(|b| b.contains("frm_plain_1")));
        router.shutdown().await;
    }

    #[compio::test]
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
            push: None,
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
        ycoding_core::exec::sleep(Duration::from_millis(40)).await;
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
        ycoding_core::exec::sleep(Duration::from_millis(40)).await;
        assert!(!router.has_dot_delivery());
        router.shutdown().await;
    }

    #[compio::test]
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
            push: None,
        };
        router
            .call(
                "events_subscribe",
                &ObjectEncoder::new()
                    .field("requestID", "req-sub-overflow")
                    .field("profile", "verbose")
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
        ycoding_core::exec::sleep(Duration::from_millis(80)).await;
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
                .contains(": completed")
        }));
        router.shutdown().await;
    }

    #[compio::test]
    async fn a_subscribed_thread_is_woken_for_a_completion_lost_to_a_feed_overflow() {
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
            "ses_lost_done",
            None,
        )
        .await;
        subscribe_lost(&router, "ses_lost_done").await;
        let now = crate::ids::now_millis();
        let completed = NewEvent {
            id: "evt_lost_done".into(),
            aggregate_id: "ses_lost_done".into(),
            created: now,
            type_: "session.execution.succeeded.1".into(),
            data: ObjectEncoder::new()
                .field("sessionID", "ses_lost_done")
                .finish(),
        };
        client
            .submit(move |tx| ycoding_store::session::append(tx, &completed, None).map(|_| ()))
            .unwrap()
            .wait()
            .unwrap();
        assert!(client.drain_observers(Duration::from_secs(2)));
        flood(&feed, "ses_lost_done", now);
        wait_for_sent(&messenger, 1).await;
        ycoding_core::exec::sleep(Duration::from_millis(100)).await;
        let sent = messenger.sent();
        assert_eq!(sent.len(), 1);
        assert!(
            text(get(&sent[0], "payload").and_then(|payload| get(payload, "text")))
                .unwrap_or_default()
                .contains(": completed")
        );
        router.shutdown().await;
    }

    #[compio::test]
    async fn a_subscribed_thread_is_woken_for_a_permission_ask_lost_to_a_feed_overflow() {
        let production = crate::production::tests::fixture("{}", "{}");
        let client = production.client();
        let sessions = production.sessions();
        let locations = production.locations();
        let (root, _) = production.root_location(&locations);
        let feed = Feed::attach_with(&client, 4, 2);
        let messenger = MockMessenger::new();
        let host = HostFixture::new().await;
        let asked = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let router = DotEventRouter::with_messenger(
            feed.clone(),
            sessions.clone(),
            Some(messenger.clone()),
            Some(host.host.clone()),
        )
        .with_pending_reader({
            let asked = asked.clone();
            Arc::new(move |_, _, _| {
                if !asked.load(Ordering::Acquire) {
                    return Vec::new();
                }
                vec![PendingDecision {
                    kind: "permission",
                    session_id: "ses_lost_ask".into(),
                    parent_session_id: None,
                    request_id: "per_lost".into(),
                    summary: "bash: *".into(),
                    follow_up_tools: Vec::new(),
                    is_question_form: false,
                }]
            })
        });
        create_session(
            &sessions,
            &root.project_id,
            &root.location,
            "ses_lost_ask",
            None,
        )
        .await;
        subscribe_lost(&router, "ses_lost_ask").await;
        asked.store(true, Ordering::Release);
        flood(&feed, "ses_lost_ask", crate::ids::now_millis());
        wait_for_sent(&messenger, 1).await;
        ycoding_core::exec::sleep(Duration::from_millis(100)).await;
        let sent = messenger.sent();
        assert_eq!(sent.len(), 1);
        assert!(
            text(get(&sent[0], "payload").and_then(|payload| get(payload, "text")))
                .unwrap_or_default()
                .contains("waiting for a permission decision")
        );
        router.shutdown().await;
    }

    async fn subscribe_lost(router: &DotEventRouter, session_id: &str) {
        router
            .call(
                "events_subscribe",
                &ObjectEncoder::new()
                    .field("requestID", "req-sub-lost")
                    .field("profile", "verbose")
                    .field("sessionID", session_id)
                    .finish(),
                &StdioContext {
                    thread_id: Some("thr_task_1".into()),
                    cwd: Some("/tmp".into()),
                    push: None,
                },
                None,
                Cancellation::default(),
            )
            .await
            .unwrap();
    }

    fn flood(feed: &Feed, session_id: &str, now: i64) {
        for index in 0..8 {
            feed.publish(Ephemeral {
                id: format!("evt_flood_{index}").into(),
                created: now,
                session: Some(session::Id::new(session_id).unwrap()),
                location: None,
                metadata: None,
                data: Data::PermissionAsked(Box::new(
                    permission::Request::decode(
                        &ycoding_core::ycoding_schema::parse_json(&format!(
                            r#"{{"id":"per_flood_{index}","sessionID":"{session_id}","action":"bash","resources":["*"],"metadata":{{}},"always":[]}}"#
                        ))
                        .unwrap(),
                    )
                    .unwrap(),
                )),
            });
        }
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

    #[compio::test]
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
            push: None,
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
                created: None,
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

    #[compio::test]
    async fn question_only_subscription_matches_live_child_questions_and_open_free_text_forms() {
        use ycoding_core::ycoding_schema::{
            agent, model, provider, session_delivery, session_message, session_orchestration,
            tool_invocation,
        };

        let production = crate::production::tests::fixture("{}", "{}");
        let client = production.client();
        let sessions = production.sessions();
        let locations = production.locations();
        let (root, _) = production.root_location(&locations);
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
            "ses_q_root",
            None,
        )
        .await;
        create_session(
            &sessions,
            &root.project_id,
            &root.location,
            "ses_q_child",
            Some("ses_q_root"),
        )
        .await;
        create_session(
            &sessions,
            &root.project_id,
            &root.location,
            "ses_q_grandchild",
            Some("ses_q_child"),
        )
        .await;

        let ctx = StdioContext {
            thread_id: Some("thr_task_1".into()),
            cwd: Some("/tmp".into()),
            push: None,
        };
        router
            .call(
                "events_subscribe",
                &ObjectEncoder::new()
                    .field("requestID", "req-sub-question-only-live")
                    .field("profile", "verbose")
                    .field("sessionID", "ses_q_root")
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
            .unwrap();

        let now = crate::ids::now_millis();
        let mut qmeta = JsonObject::new();
        qmeta.insert("kind".into(), JsonValue::String("question".into()));
        feed.publish(Ephemeral {
            id: "evt_open_form_create".into(),
            created: now,
            session: Some(session::Id::new("ses_q_root").unwrap()),
            location: None,
            metadata: None,
            data: Data::FormCreated(Box::new(form::CreatedData {
                form: form::Info {
                    id: form::Id::decode(&JsonValue::String("frm_open_1".into())).unwrap(),
                    session_id: "ses_q_root".into(),
                    title: "Explain target behavior".into(),
                    metadata: Some(qmeta),
                    fields: form::Fields(vec![form::Field::String(form::StringField {
                        base: form::Base {
                            key: "answer".into(),
                            title: Some("Free-text answer".into()),
                            description: None,
                            required: Some(true),
                            when: None,
                        },
                        format: None,
                        min_length: None,
                        max_length: None,
                        pattern: None,
                        placeholder: Some("Describe the desired behavior".into()),
                        default: None,
                        options: None,
                        custom: Some(true),
                    })]),
                    coordination_escalation: None,
                    assessment: None,
                    created: None,
                },
            })),
        });
        feed.publish(Ephemeral {
            id: "evt_plain_form_2".into(),
            created: now,
            session: Some(session::Id::new("ses_q_root").unwrap()),
            location: None,
            metadata: None,
            data: Data::FormCreated(Box::new(form::CreatedData {
                form: form::Info {
                    id: form::Id::decode(&JsonValue::String("frm_plain_2".into())).unwrap(),
                    session_id: "ses_q_root".into(),
                    title: "Plain confirmation".into(),
                    metadata: None,
                    fields: form::Fields(vec![form::Field::External(form::ExternalField {
                        key: "confirm".into(),
                        title: Some("Confirm".into()),
                        description: None,
                        url: "https://example.invalid".into(),
                    })]),
                    coordination_escalation: None,
                    assessment: None,
                    created: None,
                },
            })),
        });
        feed.publish(Ephemeral {
            id: "evt_open_form_reply".into(),
            created: now,
            session: Some(session::Id::new("ses_q_root").unwrap()),
            location: None,
            metadata: None,
            data: Data::FormReplied(Box::new(form::RepliedData {
                source: None,
                id: form::Id::decode(&JsonValue::String("frm_open_1".into())).unwrap(),
                session_id: "ses_q_root".into(),
                answer: form::Answer(JsonObject::new()),
            })),
        });

        let launched = session_orchestration::Change::Launched {
            parent_id: session::Id::new("ses_q_child").unwrap(),
            source: tool_invocation::Source::External(tool_invocation::ExternalSource {
                invocation_id: "inv_q_1".into(),
            }),
            invocation_id: "inv_q_1".into(),
            input_id: session_message::Id::decode(&JsonValue::String("msg_q_task_1".into()))
                .unwrap(),
            description: "Inspect deployment config".into(),
            agent: agent::Id::decode(&JsonValue::String("general".into())).unwrap(),
            model: Box::new(model::Ref {
                provider_id: provider::Id("openai".into()),
                id: "gpt-5".into(),
                variant: None,
                profile: None,
            }),
            prompt_digest: "c".repeat(64).into(),
            background: true,
            delivery: session_delivery::Delivery::Queue,
            usage_anchor: Box::new(None),
        };
        for (event_id, change) in [
            ("evt_q_task_launch", launched),
            ("evt_q_task_start", session_orchestration::Change::Started),
            (
                "evt_q_task_progress",
                session_orchestration::Change::Progressed {
                    progress: session_orchestration::Progress {
                        text: "Checking repository state".into(),
                        time: NonNegativeInt::new(now).unwrap(),
                    },
                },
            ),
            (
                "evt_q_task_asked",
                session_orchestration::Change::QuestionAsked {
                    question: session_orchestration::Question {
                        id: session_orchestration::QuestionId("qst_child_1".into()),
                        text: "Which environment should I deploy to?".into(),
                        data: None,
                        time: NonNegativeInt::new(now).unwrap(),
                        deferred: None,
                    },
                },
            ),
        ] {
            sessions
                .publish(NewEvent {
                    id: event_id.into(),
                    aggregate_id: "ses_q_grandchild".into(),
                    created: now,
                    type_: "session.task.updated.1".into(),
                    data: ObjectEncoder::new()
                        .field("sessionID", "ses_q_grandchild")
                        .field("change", &change)
                        .finish(),
                })
                .await
                .unwrap();
        }

        let second_sub = structured(
            router
                .call(
                    "events_subscribe",
                    &ObjectEncoder::new()
                        .field("requestID", "req-sub-question-only-pending")
                        .field("profile", "verbose")
                        .field("sessionID", "ses_q_root")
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
            get(&second_sub, "pendingCount"),
            Some(&JsonValue::Number(1.0))
        );
        let JsonValue::Array(pending_items) = get(&second_sub, "pending").unwrap() else {
            panic!("expected pending array");
        };
        assert!(
            pending_items.iter().any(|item| {
                text(get(item, "kind")) == Some("subagent_question")
                    && text(get(item, "sessionID")) == Some("ses_q_grandchild")
                    && text(get(item, "parentSessionID")) == Some("ses_q_child")
                    && text(get(item, "requestID")) == Some("qst_child_1")
            }),
            "expected pending subagent_question with parentSessionID: {pending_items:#?}"
        );
        let second_sub_id = text(get(&second_sub, "subscriptionID")).unwrap().to_owned();
        router
            .call(
                "events_unsubscribe",
                &ObjectEncoder::new()
                    .field("requestID", "req-unsub-question-only-pending")
                    .field("subscriptionID", second_sub_id.as_str())
                    .finish(),
                &ctx,
                None,
                Cancellation::default(),
            )
            .await
            .unwrap();

        sessions
            .publish(NewEvent {
                id: "evt_q_task_answered".into(),
                aggregate_id: "ses_q_grandchild".into(),
                created: now + 1,
                type_: "session.task.updated.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_q_grandchild")
                    .field(
                        "change",
                        &session_orchestration::Change::QuestionAnswered {
                            answer: session_orchestration::Answer {
                                question_id: session_orchestration::QuestionId(
                                    "qst_child_1".into(),
                                ),
                                text: Some("staging".into()),
                                data: None,
                            },
                        },
                    )
                    .finish(),
            })
            .await
            .unwrap();

        wait_for_sent(&messenger, 4).await;
        ycoding_core::exec::sleep(Duration::from_millis(50)).await;
        let sent = messenger.sent();
        let bodies = sent
            .iter()
            .filter_map(|msg| text(get(msg, "payload").and_then(|p| get(p, "text"))))
            .collect::<Vec<_>>();
        assert_eq!(bodies.len(), 4, "bodies: {bodies:#?}");
        assert!(
            bodies.iter().any(|body| {
                body.contains("request frm_open_1")
                    && body.contains("waiting for an answer")
                    && body.contains("session_form_reply")
            }),
            "missing open form pending wake: {bodies:#?}"
        );
        assert!(
            bodies.iter().any(|body| { body.contains("form answered") }),
            "missing open form resolved wake: {bodies:#?}"
        );
        assert!(
            bodies.iter().any(|body| {
                body.contains("subagent is waiting for an answer")
                    && body.contains("session ses_q_grandchild")
                    && body.contains("request qst_child_1")
                    && body.contains("session_subagent_answer")
            }),
            "missing live child question_asked wake: {bodies:#?}"
        );
        assert!(
            bodies
                .iter()
                .any(|body| { body.contains("subagent question answered") }),
            "missing live child question_answered wake: {bodies:#?}"
        );
        assert!(!bodies.iter().any(|body| body.contains("frm_plain_2")));
        assert!(!bodies.iter().any(|body| body.contains("progressed")));

        router.shutdown().await;
    }

    #[compio::test]
    async fn pending_child_questions_follow_the_task_parent_only_when_it_parents_a_scoped_session()
    {
        use ycoding_core::ycoding_schema::{
            agent, model, provider, session_delivery, session_message, session_orchestration,
            tool_invocation,
        };

        let production = crate::production::tests::fixture("{}", "{}");
        let client = production.client();
        let sessions = production.sessions();
        let locations = production.locations();
        let (root, _) = production.root_location(&locations);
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

        for (id, parent) in [
            ("ses_tp_root", None),
            ("ses_tp_child", Some("ses_tp_root")),
            ("ses_tp_crossed", Some("ses_tp_child")),
            ("ses_tp_outside", None),
            ("ses_tp_stray", Some("ses_tp_child")),
        ] {
            create_session(&sessions, &root.project_id, &root.location, id, parent).await;
        }
        let now = crate::ids::now_millis();
        for (child, task_parent, question) in [
            ("ses_tp_crossed", "ses_tp_root", "qst_tp_crossed"),
            ("ses_tp_stray", "ses_tp_outside", "qst_tp_stray"),
        ] {
            let launched = session_orchestration::Change::Launched {
                parent_id: session::Id::new(task_parent).unwrap(),
                source: tool_invocation::Source::External(tool_invocation::ExternalSource {
                    invocation_id: format!("inv_{child}").as_str().into(),
                }),
                invocation_id: format!("inv_{child}").as_str().into(),
                input_id: session_message::Id::decode(&JsonValue::String(
                    format!("msg_{child}").as_str().into(),
                ))
                .unwrap(),
                description: "Synthetic crossed parent".into(),
                agent: agent::Id::decode(&JsonValue::String("general".into())).unwrap(),
                model: Box::new(model::Ref {
                    provider_id: provider::Id("openai".into()),
                    id: "gpt-5".into(),
                    variant: None,
                    profile: None,
                }),
                prompt_digest: "d".repeat(64).into(),
                background: true,
                delivery: session_delivery::Delivery::Queue,
                usage_anchor: Box::new(None),
            };
            for (suffix, change) in [
                ("launch", launched),
                ("start", session_orchestration::Change::Started),
                (
                    "asked",
                    session_orchestration::Change::QuestionAsked {
                        question: session_orchestration::Question {
                            id: session_orchestration::QuestionId(question.into()),
                            text: "Which synthetic target?".into(),
                            data: None,
                            time: NonNegativeInt::new(now).unwrap(),
                            deferred: None,
                        },
                    },
                ),
            ] {
                sessions
                    .publish(NewEvent {
                        id: format!("evt_{child}_{suffix}").as_str().into(),
                        aggregate_id: child.into(),
                        created: now,
                        type_: "session.task.updated.1".into(),
                        data: ObjectEncoder::new()
                            .field("sessionID", child)
                            .field("change", &change)
                            .finish(),
                    })
                    .await
                    .unwrap();
            }
        }

        let ctx = StdioContext {
            thread_id: Some("thr_task_1".into()),
            cwd: Some("/tmp".into()),
            push: None,
        };
        let subscribed = structured(
            router
                .call(
                    "events_subscribe",
                    &ObjectEncoder::new()
                        .field("requestID", "req-sub-task-parent")
                        .field("sessionID", "ses_tp_root")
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
        let JsonValue::Array(pending) = get(&subscribed, "pending").unwrap() else {
            panic!("expected pending array");
        };
        let questions = pending
            .iter()
            .filter(|item| text(get(item, "kind")) == Some("subagent_question"))
            .map(|item| {
                (
                    text(get(item, "sessionID")).unwrap().to_owned(),
                    text(get(item, "parentSessionID")).unwrap().to_owned(),
                    text(get(item, "requestID")).unwrap().to_owned(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            questions,
            [(
                "ses_tp_crossed".to_owned(),
                "ses_tp_root".to_owned(),
                "qst_tp_crossed".to_owned()
            )]
        );
    }

    #[compio::test]
    async fn verbose_status_and_blocking_events_wake_without_conflating_idle_with_completion() {
        use ycoding_core::{
            session::autonomy::{
                Goal, GoalFailure, GoalPhase, GoalStatus, GoalWait, State as AutonomyState,
            },
            ycoding_schema::session_status_event,
        };

        let production = crate::production::tests::fixture("{}", "{}");
        let client = production.client();
        let sessions = production.sessions();
        let locations = production.locations();
        let (root, _) = production.root_location(&locations);
        let feed = Feed::attach(&client);
        let messenger = MockMessenger::new();
        let host = HostFixture::new().await;
        let orchestration =
            orchestration::Service::new(sessions.clone(), Arc::new(NoopOrchestrationExecution));

        create_session(
            &sessions,
            &root.project_id,
            &root.location,
            "ses_blk_root",
            None,
        )
        .await;

        let now = crate::ids::now_millis();
        sessions
            .publish(NewEvent {
                id: "evt_blk_open_rvw".into(),
                aggregate_id: "ses_blk_root".into(),
                created: now,
                type_: "session.review.deferred.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_blk_root")
                    .field("itemID", "rvw_blk_open_1")
                    .field("kind", "permission")
                    .field("reason", "escalated")
                    .field(
                        "origin",
                        &ObjectEncoder::new()
                            .field("requestID", "per_blk_open_1")
                            .field("executor", &true)
                            .finish(),
                    )
                    .field(
                        "payload",
                        &ObjectEncoder::new()
                            .field("type", "permission")
                            .field("action", "bash")
                            .field("resources", &vec![JsonValue::String("git push".into())])
                            .field("fingerprint", "d".repeat(64).as_str())
                            .field("fingerprintVersion", &1.0)
                            .field("requestID", "per_blk_open_1")
                            .finish(),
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
        )
        .with_locations(locations.clone(), orchestration);

        let ctx = StdioContext {
            thread_id: Some("thr_task_1".into()),
            cwd: Some("/tmp".into()),
            push: None,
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
        let JsonValue::Array(listed_events) = get(&listed, "events").unwrap() else {
            panic!("expected events array");
        };
        assert!(
            listed_events
                .iter()
                .any(|entry| text(get(entry, "name")) == Some("session.status")),
            "events_list must expose session.status: {listed_events:#?}"
        );
        assert!(
            listed_events
                .iter()
                .any(|entry| text(get(entry, "name")) == Some("session.autonomy.updated")),
            "events_list must expose session.autonomy.updated: {listed_events:#?}"
        );

        let sub = structured(
            router
                .call(
                    "events_subscribe",
                    &ObjectEncoder::new()
                        .field("requestID", "req-sub-blocking-default")
                        .field("profile", "verbose")
                        .field("sessionID", "ses_blk_root")
                        .field("includeDescendants", &true)
                        .finish(),
                    &ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        let JsonValue::Array(default_events) = get(&sub, "events").unwrap() else {
            panic!("expected default events array");
        };
        assert!(default_events.contains(&JsonValue::String("session.status".into())));
        assert!(default_events.contains(&JsonValue::String("session.autonomy.updated".into())));
        assert!(default_events.contains(&JsonValue::String("session.progress".into())));

        feed.publish(Ephemeral {
            id: "evt_blk_busy".into(),
            created: now + 1,
            session: Some(session::Id::new("ses_blk_root").unwrap()),
            location: None,
            metadata: None,
            data: Data::SessionStatus(Box::new(session_status_event::StatusData {
                session_id: session::Id::new("ses_blk_root").unwrap(),
                status: session_status_event::Info::Busy,
            })),
        });
        ycoding_core::exec::sleep(Duration::from_millis(50)).await;
        assert!(
            messenger.sent().is_empty(),
            "session.status busy must not wake"
        );

        feed.publish(Ephemeral {
            id: "evt_blk_idle".into(),
            created: now + 2,
            session: Some(session::Id::new("ses_blk_root").unwrap()),
            location: None,
            metadata: None,
            data: Data::SessionStatus(Box::new(session_status_event::StatusData {
                session_id: session::Id::new("ses_blk_root").unwrap(),
                status: session_status_event::Info::Idle,
            })),
        });
        wait_for_sent(&messenger, 1).await;
        let idle_wake =
            text(get(&messenger.sent()[0], "payload").and_then(|payload| get(payload, "text")))
                .unwrap()
                .to_owned();
        assert!(
            idle_wake.contains(": idle (not a completion)"),
            "idle wake header mismatch: {idle_wake}"
        );
        assert!(
            idle_wake.contains("session_outstanding"),
            "idle wake must point to session_outstanding: {idle_wake}"
        );
        assert!(!idle_wake.contains("completed"), "{idle_wake}");

        sessions
            .publish(NewEvent {
                id: "evt_blk_retry".into(),
                aggregate_id: "ses_blk_root".into(),
                created: now + 3,
                type_: "session.retry.scheduled.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_blk_root")
                    .field("assistantMessageID", "msg_blk_retry_1")
                    .field("attempt", &1.0)
                    .field("at", &((now + 5_000) as f64))
                    .field(
                        "error",
                        &ObjectEncoder::new()
                            .field("type", "provider.rate_limit")
                            .field("message", "429 rate limited")
                            .finish(),
                    )
                    .finish(),
            })
            .await
            .unwrap();
        wait_for_sent(&messenger, 2).await;
        let retry_wake =
            text(get(&messenger.sent()[1], "payload").and_then(|payload| get(payload, "text")))
                .unwrap()
                .to_owned();
        assert!(
            retry_wake.contains(": retrying (provider.rate_limit)"),
            "retry wake header mismatch: {retry_wake}"
        );
        assert!(
            !retry_wake.contains("429"),
            "retry wake must not carry provider message text: {retry_wake}"
        );

        let routine_goal = Goal::new("Ship clean tests", None, Some(3));
        let routine_state = AutonomyState {
            goal: Some(routine_goal.clone()),
            ..AutonomyState::default()
        };
        sessions
            .publish(NewEvent {
                id: "evt_blk_auto_routine".into(),
                aggregate_id: "ses_blk_root".into(),
                created: now + 4,
                type_: "session.autonomy.updated.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_blk_root")
                    .field("revision", &1.0)
                    .field("state", &routine_state.encode())
                    .field("effectiveChanged", &true)
                    .finish(),
            })
            .await
            .unwrap();
        ycoding_core::exec::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            messenger.sent().len(),
            2,
            "routine active autonomy update must not wake"
        );

        let waiting_state = AutonomyState {
            goal: Some(Goal {
                phase: Some(GoalPhase::Waiting),
                wait: Some(GoalWait::Review),
                ..routine_goal.clone()
            }),
            ..AutonomyState::default()
        };
        let stalled_state = AutonomyState {
            goal: Some(Goal {
                phase: Some(GoalPhase::Stalled),
                stalls: Some(1),
                failure: Some(GoalFailure {
                    fingerprint: "fp_blk_1".into(),
                    class: "test-failure".into(),
                    unit: "runtime".into(),
                    count: 2,
                    recovering: false,
                }),
                ..routine_goal.clone()
            }),
            ..AutonomyState::default()
        };
        let exhausted_state = AutonomyState {
            goal: Some(Goal {
                status: GoalStatus::Exhausted,
                no_progress: 3,
                ..routine_goal
            }),
            ..AutonomyState::default()
        };
        for (event_id, revision, state) in [
            ("evt_blk_auto_wait", 2.0, waiting_state),
            ("evt_blk_auto_stall", 3.0, stalled_state),
            ("evt_blk_auto_exhaust", 4.0, exhausted_state),
        ] {
            sessions
                .publish(NewEvent {
                    id: event_id.into(),
                    aggregate_id: "ses_blk_root".into(),
                    created: now + 5,
                    type_: "session.autonomy.updated.1".into(),
                    data: ObjectEncoder::new()
                        .field("sessionID", "ses_blk_root")
                        .field("revision", &revision)
                        .field("state", &state.encode())
                        .field("effectiveChanged", &true)
                        .finish(),
                })
                .await
                .unwrap();
        }
        wait_for_sent(&messenger, 5).await;
        let autonomy_wakes = messenger.sent()[2..5]
            .iter()
            .filter_map(|msg| {
                text(get(msg, "payload").and_then(|p| get(p, "text"))).map(str::to_owned)
            })
            .collect::<Vec<_>>();
        for expected_state in ["waiting", "stalled", "exhausted"] {
            assert!(
                autonomy_wakes.iter().any(|body| {
                    body.contains(&format!("goal is {expected_state}"))
                        && body.contains("session_autonomy_get")
                }),
                "missing autonomy {expected_state} wake: {autonomy_wakes:#?}"
            );
        }

        let blocked = coordination::SubagentRequestBlockedData {
            session_id: session::Id::new("ses_blk_root").unwrap(),
            agent: "general".into(),
            reason: coordination::SubagentRequestBlockedReason::ConcurrencyCeiling,
            message: "Subagent concurrency ceiling reached".into(),
        };
        let blocked_event = NewEvent {
            id: "evt_blk_subagent".into(),
            aggregate_id: "ses_blk_root".into(),
            created: now + 6,
            type_: "coordination.subagent.request.blocked.1".into(),
            data: blocked.encode(),
        };
        client
            .submit(move |tx| ycoding_store::session::append(tx, &blocked_event, None).map(|_| ()))
            .unwrap()
            .await
            .unwrap();
        wait_for_sent(&messenger, 6).await;
        let blocked_wake =
            text(get(&messenger.sent()[5], "payload").and_then(|payload| get(payload, "text")))
                .unwrap()
                .to_owned();
        assert!(
            blocked_wake.contains(": subagent launch blocked (concurrency-ceiling)"),
            "blocked subagent wake header mismatch: {blocked_wake}"
        );
        assert!(
            blocked_wake.contains("session_family_activity"),
            "blocked subagent wake missing reason: {blocked_wake}"
        );

        sessions
            .publish(NewEvent {
                id: "evt_blk_recovery_rvw".into(),
                aggregate_id: "ses_blk_root".into(),
                created: now + 7,
                type_: "session.review.deferred.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_blk_root")
                    .field("itemID", "rvw_rec_1")
                    .field("kind", "recovery")
                    .field("reason", "restart")
                    .field(
                        "origin",
                        &ObjectEncoder::new()
                            .field("messageID", "msg_rec_1")
                            .field("callID", "call_rec_1")
                            .finish(),
                    )
                    .field(
                        "payload",
                        &ObjectEncoder::new()
                            .field("type", "recovery")
                            .field(
                                "tools",
                                &vec![
                                    ObjectEncoder::new()
                                        .field("messageID", "msg_rec_1")
                                        .field("callID", "call_rec_1")
                                        .field("name", "bash")
                                        .finish(),
                                ],
                            )
                            .finish(),
                    )
                    .finish(),
            })
            .await
            .unwrap();
        wait_for_sent(&messenger, 7).await;
        let recovery_wake =
            text(get(&messenger.sent()[6], "payload").and_then(|payload| get(payload, "text")))
                .unwrap()
                .to_owned();
        assert!(
            recovery_wake.contains(": waiting for a review decision"),
            "recovery review wake header mismatch: {recovery_wake}"
        );
        assert!(recovery_wake.contains("item rvw_rec_1"));
        assert!(recovery_wake.contains("session_review_decide"));

        feed.publish(Ephemeral {
            id: "evt_blk_coord_escalated".into(),
            created: now + 8,
            session: Some(session::Id::new("ses_blk_root").unwrap()),
            location: None,
            metadata: None,
            data: Data::CoordinationRequestEscalated(Box::new(
                coordination::RequestEscalatedData {
                    session_id: session::Id::new("ses_blk_root").unwrap(),
                    root_session_id: Some(session::Id::new("ses_blk_root").unwrap()),
                    kind: coordination::RequestKind::Permission,
                    request_id: "per_esc_1".into(),
                    coordination_escalation: coordination::Escalation {
                        reasons: vec![coordination::EscalationReason {
                            session_id: session::Id::new("ses_blk_root").unwrap(),
                            reason: "Coordinator escalated permission request".into(),
                        }],
                    },
                },
            )),
        });
        wait_for_sent(&messenger, 8).await;
        let escalated_wake =
            text(get(&messenger.sent()[7], "payload").and_then(|payload| get(payload, "text")))
                .unwrap()
                .to_owned();
        assert!(
            escalated_wake.contains(": waiting for a permission decision"),
            "escalated permission wake header mismatch: {escalated_wake}"
        );
        assert!(escalated_wake.contains("request per_esc_1"));

        ycoding_core::exec::sleep(Duration::from_millis(50)).await;
        assert_eq!(messenger.sent().len(), 8);
        router.shutdown().await;
    }

    #[compio::test]
    async fn real_conversation_routing_delivers_to_root_messaging_room_and_verified_subagent_thread_and_handles_rejections()
     {
        use compio_ws::tungstenite::Message as WsMessage;
        use std::sync::atomic::AtomicUsize;
        use ycoding_core::{
            dots::access::{
                ComputerAttach, ComputerDetach, ComputerFuture, ComputerRemove,
                Error as AccessError, StatusFuture, Transport, TransportStatus,
            },
            session::autonomy::{Goal, GoalFailure, GoalPhase, State as AutonomyState},
            ycoding_schema::{
                agent, model, parse_json, provider, session_delivery, session_message,
                session_orchestration, session_status_event, stringify_json, tool_invocation,
            },
        };

        struct NoopTransport;
        impl Transport for NoopTransport {
            fn status(&self) -> StatusFuture<'_> {
                Box::pin(async { Ok(TransportStatus::connecting()) })
            }
            fn computer(&self) -> ComputerFuture<'_> {
                Box::pin(async { Err(AccessError::Unavailable) })
            }
            fn attach_computer(&self, _: ComputerAttach) -> ComputerFuture<'_> {
                Box::pin(async { Err(AccessError::Unavailable) })
            }
            fn detach_computer(&self, _: ComputerDetach) -> ComputerFuture<'_> {
                Box::pin(async { Err(AccessError::Unavailable) })
            }
            fn remove_computer(&self, _: ComputerRemove) -> ComputerFuture<'_> {
                Box::pin(async { Err(AccessError::Unavailable) })
            }
        }

        struct RoutingTestSocket {
            incoming: async_channel::Receiver<WsMessage>,
            replies: async_channel::Sender<WsMessage>,
            connected: Arc<WaitQueue>,
            ws_requests: Arc<Mutex<Vec<(String, JsonValue)>>>,
            initialized: bool,
        }

        impl conversation::Socket for RoutingTestSocket {
            fn ready(
                &mut self,
            ) -> conversation::SocketFuture<'_, Result<(), conversation::SocketError>> {
                Box::pin(async { Ok(()) })
            }

            fn start_send(&mut self, message: WsMessage) -> Result<(), conversation::SocketError> {
                let Ok(raw) = message.to_text() else {
                    return Ok(());
                };
                let Ok(value) = parse_json(raw) else {
                    return Ok(());
                };
                let Some(method) = text(get(&value, "method")) else {
                    return Ok(());
                };
                if method == "initialized" {
                    self.initialized = true;
                    return Ok(());
                }
                let Some(id) = get(&value, "id").cloned() else {
                    return Ok(());
                };
                let params = get(&value, "params").cloned().unwrap_or(JsonValue::Null);
                if matches!(
                    method,
                    "thread/resume" | "turn/start" | "turn/addUserMessage"
                ) {
                    self.ws_requests
                        .lock()
                        .unwrap()
                        .push((method.to_owned(), params.clone()));
                }
                match method {
                    "initialize" => {
                        let reply = ObjectEncoder::new()
                            .field("id", &id)
                            .field("result", &ObjectEncoder::new().finish())
                            .finish();
                        let _ = self
                            .replies
                            .try_send(WsMessage::Text(stringify_json(&reply).into()));
                    }
                    "thread/list" => {
                        let reply = ObjectEncoder::new()
                            .field("id", &id)
                            .field(
                                "result",
                                &ObjectEncoder::new()
                                    .field("data", &Vec::<JsonValue>::new())
                                    .field("nextCursor", &JsonValue::Null)
                                    .finish(),
                            )
                            .finish();
                        let _ = self
                            .replies
                            .try_send(WsMessage::Text(stringify_json(&reply).into()));
                    }
                    "thread/resume" => {
                        let thread_id = text(get(&params, "threadId")).unwrap_or_default();
                        let reply = ObjectEncoder::new()
                            .field("id", &id)
                            .field(
                                "result",
                                &ObjectEncoder::new()
                                    .field(
                                        "thread",
                                        &ObjectEncoder::new()
                                            .field("id", thread_id)
                                            .field("parentThreadId", "thr_root_1")
                                            .field(
                                                "source",
                                                &ObjectEncoder::new()
                                                    .field(
                                                        "subAgent",
                                                        &ObjectEncoder::new()
                                                            .field(
                                                                "thread_spawn",
                                                                &ObjectEncoder::new()
                                                                    .field(
                                                                        "parent_thread_id",
                                                                        "thr_root_1",
                                                                    )
                                                                    .finish(),
                                                            )
                                                            .finish(),
                                                    )
                                                    .finish(),
                                            )
                                            .finish(),
                                    )
                                    .finish(),
                            )
                            .finish();
                        let _ = self
                            .replies
                            .try_send(WsMessage::Text(stringify_json(&reply).into()));
                    }
                    "turn/start" => {
                        let thread_id = text(get(&params, "threadId")).unwrap_or_default();
                        match thread_id {
                            "thr_sub_dead" => {
                                let reply = ObjectEncoder::new()
                                    .field("id", &id)
                                    .field(
                                        "error",
                                        &ObjectEncoder::new()
                                            .field("code", &-32600.0)
                                            .field("message", "thread not found")
                                            .finish(),
                                    )
                                    .finish();
                                let _ = self
                                    .replies
                                    .try_send(WsMessage::Text(stringify_json(&reply).into()));
                            }
                            "thr_sub_uncertain" => {
                                let _ = self.replies.try_send(WsMessage::Close(None));
                            }
                            _ => {
                                let reply = ObjectEncoder::new()
                                    .field("id", &id)
                                    .field(
                                        "result",
                                        &ObjectEncoder::new()
                                            .field(
                                                "turn",
                                                &ObjectEncoder::new()
                                                    .field("id", "turn_sub_ok")
                                                    .finish(),
                                            )
                                            .finish(),
                                    )
                                    .finish();
                                let _ = self
                                    .replies
                                    .try_send(WsMessage::Text(stringify_json(&reply).into()));
                            }
                        }
                    }
                    _ => {
                        let reply = ObjectEncoder::new()
                            .field("id", &id)
                            .field("result", &ObjectEncoder::new().finish())
                            .finish();
                        let _ = self
                            .replies
                            .try_send(WsMessage::Text(stringify_json(&reply).into()));
                    }
                }
                Ok(())
            }

            fn flush(
                &mut self,
            ) -> conversation::SocketFuture<'_, Result<(), conversation::SocketError>> {
                Box::pin(async { Ok(()) })
            }

            fn next(
                &mut self,
            ) -> conversation::SocketFuture<'_, Option<Result<WsMessage, conversation::SocketError>>>
            {
                if std::mem::take(&mut self.initialized) {
                    self.connected.wake();
                }
                Box::pin(async { self.incoming.recv().await.ok().map(Ok) })
            }
        }

        let production = crate::production::tests::fixture("{}", "{}");
        let client = production.client();
        let sessions = production.sessions();
        let locations = production.locations();
        let (root, _) = production.root_location(&locations);
        let feed = Feed::attach(&client);
        let host = HostFixture::new().await;
        let attachment = host
            .access
            .attach_transport(Arc::new(NoopTransport))
            .unwrap();

        let ws_connected = Arc::new(WaitQueue::new());
        let ws_connects = Arc::new(AtomicUsize::new(0));
        let ws_requests = Arc::new(Mutex::new(Vec::<(String, JsonValue)>::new()));
        let room_posts = Arc::new(Mutex::new(Vec::<JsonValue>::new()));

        let connect: conversation::Connect = {
            let ws_connected = ws_connected.clone();
            let ws_connects = ws_connects.clone();
            let ws_requests = ws_requests.clone();
            Arc::new(move |_| {
                ws_connects.fetch_add(1, Ordering::Relaxed);
                let (replies, incoming) = async_channel::unbounded();
                let socket = RoutingTestSocket {
                    incoming,
                    replies,
                    connected: ws_connected.clone(),
                    ws_requests: ws_requests.clone(),
                    initialized: false,
                };
                Box::pin(async move { Ok(Box::new(socket) as Box<dyn conversation::Socket>) })
            })
        };

        let rest: conversation::RestDriver = {
            let room_posts = room_posts.clone();
            Arc::new(move |client, request| {
                let room_posts = room_posts.clone();
                Box::pin(async move {
                    let path = request.url().path().to_owned();
                    let method = request.method().as_str().to_owned();
                    let (status, body) = match (method.as_str(), path.as_str()) {
                        ("GET", "/backend-api/tbo") => (
                            200,
                            r#"{"items":[{"id":"dot_1","status":"active"}],"cursor":null}"#,
                        ),
                        ("GET", "/backend-api/tbo/dot_1/root-thread") => {
                            (200, r#"{"root_thread_id":"thr_root_1"}"#)
                        }
                        ("GET", "/backend-api/tbo/dot_1/threads") => (
                            200,
                            r#"{"items":[{"thread_id":"thr_root_1"}],"cursor":null}"#,
                        ),
                        ("GET", "/backend-api/tbo/dot_1/tasks") => {
                            (200, r#"{"data":[],"next_cursor":null}"#)
                        }
                        ("GET", "/backend-api/tbo/dot_1") => (
                            200,
                            r#"{"id":"dot_1","scope":"personal","messaging_room_id":"room_root_1","is_paused":false}"#,
                        ),
                        ("POST", "/backend-api/messaging/rooms/room_root_1/messages") => {
                            let bytes = request
                                .body()
                                .as_bytes()
                                .expect("room POST must carry a body");
                            let parsed = parse_json(std::str::from_utf8(bytes).unwrap()).unwrap();
                            room_posts.lock().unwrap().push(parsed);
                            (200, r#"{"id":"msg_room_1"}"#)
                        }
                        ("GET", "/v1/threads/thr_sub_1") => (
                            200,
                            r#"{"thread":{"id":"thr_sub_1","name":"Verified Subagent","parentThreadId":"thr_root_1","source":{"subAgent":{"thread_spawn":{"parent_thread_id":"thr_root_1"}}},"status":{"type":"idle"}}}"#,
                        ),
                        ("GET", "/v2/threads/thr_sub_1/turns") => {
                            (200, r#"{"data":[],"nextCursor":null}"#)
                        }
                        ("GET", "/v1/threads/thr_sub_dead") => (
                            200,
                            r#"{"thread":{"id":"thr_sub_dead","name":"Dead Subagent","parentThreadId":"thr_root_1","source":{"subAgent":{"thread_spawn":{"parent_thread_id":"thr_root_1"}}},"status":{"type":"idle"}}}"#,
                        ),
                        ("GET", "/v2/threads/thr_sub_dead/turns") => {
                            (200, r#"{"data":[],"nextCursor":null}"#)
                        }
                        ("GET", "/v1/threads/thr_sub_uncertain") => (
                            200,
                            r#"{"thread":{"id":"thr_sub_uncertain","name":"Uncertain Subagent","parentThreadId":"thr_root_1","source":{"subAgent":{"thread_spawn":{"parent_thread_id":"thr_root_1"}}},"status":{"type":"idle"}}}"#,
                        ),
                        ("GET", "/v2/threads/thr_sub_uncertain/turns") => {
                            (200, r#"{"data":[],"nextCursor":null}"#)
                        }
                        ("GET", "/v1/threads/thr_foreign_1")
                        | ("GET", "/v1/threads/thr_stale_1") => (404, r#"{"detail":"not found"}"#),
                        _ => panic!("unexpected REST request {method} {path}"),
                    };
                    synthetic_rest_response(client, status, body).await
                })
            })
        };

        let conversation = conversation::Service::start(
            host.host.clone(),
            &attachment,
            connect,
            rest,
            watch::channel(None).1,
        )
        .unwrap();
        ycoding_core::exec::timeout(Duration::from_secs(5), ws_connected.wait())
            .await
            .unwrap()
            .unwrap();

        let orchestration =
            orchestration::Service::new(sessions.clone(), Arc::new(NoopOrchestrationExecution));
        let router = DotEventRouter::with_messenger_and_retries(
            feed.clone(),
            sessions.clone(),
            Some(Arc::new(ConversationMessenger(conversation.clone()))),
            Some(host.host.clone()),
            vec![Duration::from_millis(20), Duration::from_millis(20)],
        )
        .with_locations(locations.clone(), orchestration);

        for (id, parent) in [
            ("ses_route_root", None),
            ("ses_route_child", Some("ses_route_root")),
            ("ses_route_sub", None),
            ("ses_route_sub_child", Some("ses_route_sub")),
            ("ses_route_dead", None),
            ("ses_route_uncertain", None),
        ] {
            create_session(&sessions, &root.project_id, &root.location, id, parent).await;
        }

        assert!(router.has_dot_delivery());
        assert!(
            !definitions_for(router.has_dot_delivery())
                .iter()
                .any(|tool| tool.name.as_str() == Some("events_wait"))
        );

        let empty_ctx = StdioContext::default();
        let (wait_payload, _) = router
            .call(
                "events_wait",
                &ObjectEncoder::new()
                    .field("sessionID", "ses_route_root")
                    .field("timeoutMs", &1_000.0)
                    .finish(),
                &empty_ctx,
                None,
                Cancellation::default(),
            )
            .await
            .unwrap();
        assert_eq!(get(&wait_payload, "isError"), Some(&JsonValue::Bool(true)));

        for (req_id, target) in [
            ("req-reject-foreign", "thr_foreign_1"),
            ("req-reject-stale", "thr_stale_1"),
            ("req-reject-missing-current", "current"),
        ] {
            let (rejected, _) = router
                .call(
                    "events_subscribe",
                    &ObjectEncoder::new()
                        .field("requestID", req_id)
                        .field("sessionID", "ses_route_root")
                        .field("target", target)
                        .finish(),
                    &empty_ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap();
            assert_eq!(
                get(&rejected, "isError"),
                Some(&JsonValue::Bool(true)),
                "expected rejection for {target}: {rejected:?}"
            );
        }

        let root_sub = structured(
            router
                .call(
                    "events_subscribe",
                    &ObjectEncoder::new()
                        .field("requestID", "req-route-root")
                        .field("profile", "verbose")
                        .field("sessionID", "ses_route_root")
                        .field("includeDescendants", &true)
                        .field("target", "dot")
                        .finish(),
                    &empty_ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        assert_eq!(text(get(&root_sub, "resolvedThreadID")), Some("thr_root_1"));

        let sub_ctx = StdioContext {
            thread_id: Some("thr_sub_1".into()),
            cwd: Some("/tmp".into()),
            push: None,
        };
        let sub_sub = structured(
            router
                .call(
                    "events_subscribe",
                    &ObjectEncoder::new()
                        .field("requestID", "req-route-sub")
                        .field("profile", "verbose")
                        .field("sessionID", "ses_route_sub")
                        .field("includeDescendants", &false)
                        .field("target", "current")
                        .finish(),
                    &sub_ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        assert_eq!(text(get(&sub_sub, "resolvedThreadID")), Some("thr_sub_1"));

        let now = crate::ids::now_millis();
        feed.publish(Ephemeral {
            id: "evt_rt_q".into(),
            created: now,
            session: Some(session::Id::new("ses_route_root").unwrap()),
            location: None,
            metadata: None,
            data: Data::QuestionAsked(Box::new(
                question::Request::decode(
                    &parse_json(
                        r#"{"id":"que_route_1","sessionID":"ses_route_root","questions":[{"header":"H","question":"Ship release?","options":[{"label":"Yes","description":"Ship"}]}]}"#,
                    )
                    .unwrap(),
                )
                .unwrap(),
            )),
        });
        let mut qmeta = JsonObject::new();
        qmeta.insert("kind".into(), JsonValue::String("question".into()));
        feed.publish(Ephemeral {
            id: "evt_rt_qform".into(),
            created: now,
            session: Some(session::Id::new("ses_route_root").unwrap()),
            location: None,
            metadata: None,
            data: Data::FormCreated(Box::new(form::CreatedData {
                form: form::Info {
                    id: form::Id::decode(&JsonValue::String("frm_route_open_1".into())).unwrap(),
                    session_id: "ses_route_root".into(),
                    title: "Open question".into(),
                    metadata: Some(qmeta),
                    fields: form::Fields(vec![form::Field::String(form::StringField {
                        base: form::Base {
                            key: "notes".into(),
                            title: Some("Notes".into()),
                            description: None,
                            required: Some(true),
                            when: None,
                        },
                        format: None,
                        min_length: None,
                        max_length: None,
                        pattern: None,
                        placeholder: None,
                        default: None,
                        options: None,
                        custom: Some(true),
                    })]),
                    coordination_escalation: None,
                    assessment: None,
                    created: None,
                },
            })),
        });
        feed.publish(Ephemeral {
            id: "evt_rt_perm".into(),
            created: now,
            session: Some(session::Id::new("ses_route_root").unwrap()),
            location: None,
            metadata: None,
            data: Data::PermissionAsked(Box::new(
                permission::Request::decode(
                    &parse_json(
                        r#"{"id":"per_route_1","sessionID":"ses_route_root","action":"bash","resources":["cargo test"],"metadata":{},"always":[]}"#,
                    )
                    .unwrap(),
                )
                .unwrap(),
            )),
        });
        feed.publish(Ephemeral {
            id: "evt_rt_guard".into(),
            created: now,
            session: Some(session::Id::new("ses_route_root").unwrap()),
            location: None,
            metadata: None,
            data: Data::GuardrailAsked(Box::new(
                guardrail::Request::decode(
                    &parse_json(
                        r#"{"id":"grq_route_1","rootSessionID":"ses_route_root","sessionID":"ses_route_root","action":"bash","resources":["rm -rf /tmp/route"],"ruleIDs":["destructive"],"reason":"Dangerous","standard":true}"#,
                    )
                    .unwrap(),
                )
                .unwrap(),
            )),
        });
        sessions
            .publish(NewEvent {
                id: "evt_rt_retry".into(),
                aggregate_id: "ses_route_root".into(),
                created: now + 1,
                type_: "session.retry.scheduled.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_route_root")
                    .field("assistantMessageID", "msg_rt_retry_1")
                    .field("attempt", &1.0)
                    .field("at", &((now + 5_000) as f64))
                    .field(
                        "error",
                        &ObjectEncoder::new()
                            .field("type", "provider.rate_limit")
                            .field("message", "429 rate limited")
                            .finish(),
                    )
                    .finish(),
            })
            .await
            .unwrap();
        let stalled = AutonomyState {
            goal: Some(Goal {
                phase: Some(GoalPhase::Stalled),
                stalls: Some(1),
                failure: Some(GoalFailure {
                    fingerprint: "fp_rt_1".into(),
                    class: "test-failure".into(),
                    unit: "route".into(),
                    count: 2,
                    recovering: false,
                }),
                ..Goal::new("Finish routing checks", None, Some(3))
            }),
            ..AutonomyState::default()
        };
        sessions
            .publish(NewEvent {
                id: "evt_rt_stall".into(),
                aggregate_id: "ses_route_root".into(),
                created: now + 2,
                type_: "session.autonomy.updated.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_route_root")
                    .field("revision", &1.0)
                    .field("state", &stalled.encode())
                    .field("effectiveChanged", &true)
                    .finish(),
            })
            .await
            .unwrap();

        let child_launched = session_orchestration::Change::Launched {
            parent_id: session::Id::new("ses_route_root").unwrap(),
            source: tool_invocation::Source::External(tool_invocation::ExternalSource {
                invocation_id: "inv_rt_child".into(),
            }),
            invocation_id: "inv_rt_child".into(),
            input_id: session_message::Id::decode(&JsonValue::String("msg_rt_child_1".into()))
                .unwrap(),
            description: "Run verification".into(),
            agent: agent::Id::decode(&JsonValue::String("general".into())).unwrap(),
            model: Box::new(model::Ref {
                provider_id: provider::Id("openai".into()),
                id: "gpt-5".into(),
                variant: None,
                profile: None,
            }),
            prompt_digest: "e".repeat(64).into(),
            background: true,
            delivery: session_delivery::Delivery::Queue,
            usage_anchor: Box::new(None),
        };
        for (event_id, change) in [
            ("evt_rt_child_launch", child_launched),
            ("evt_rt_child_start", session_orchestration::Change::Started),
            (
                "evt_rt_child_q",
                session_orchestration::Change::QuestionAsked {
                    question: session_orchestration::Question {
                        id: session_orchestration::QuestionId("qst_route_child_1".into()),
                        text: "Proceed with staging?".into(),
                        data: None,
                        time: NonNegativeInt::new(now + 3).unwrap(),
                        deferred: None,
                    },
                },
            ),
            (
                "evt_rt_child_ans",
                session_orchestration::Change::QuestionAnswered {
                    answer: session_orchestration::Answer {
                        question_id: session_orchestration::QuestionId("qst_route_child_1".into()),
                        text: Some("yes".into()),
                        data: None,
                    },
                },
            ),
            (
                "evt_rt_child_done",
                session_orchestration::Change::Completed {
                    excerpt: Some("Verification passed".into()),
                },
            ),
        ] {
            sessions
                .publish(NewEvent {
                    id: event_id.into(),
                    aggregate_id: "ses_route_child".into(),
                    created: now + 3,
                    type_: "session.task.updated.1".into(),
                    data: ObjectEncoder::new()
                        .field("sessionID", "ses_route_child")
                        .field("change", &change)
                        .finish(),
                })
                .await
                .unwrap();
        }
        sessions
            .publish(NewEvent {
                id: "evt_rt_work_done".into(),
                aggregate_id: "ses_route_root".into(),
                created: now + 4,
                type_: "session.work.completed.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_route_root")
                    .field("inputID", "msg_rt_in_1")
                    .field("assistantMessageID", "msg_rt_out_1")
                    .finish(),
            })
            .await
            .unwrap();
        feed.publish(Ephemeral {
            id: "evt_rt_idle".into(),
            created: now + 5,
            session: Some(session::Id::new("ses_route_root").unwrap()),
            location: None,
            metadata: None,
            data: Data::SessionStatus(Box::new(session_status_event::StatusData {
                session_id: session::Id::new("ses_route_root").unwrap(),
                status: session_status_event::Info::Idle,
            })),
        });

        feed.publish(Ephemeral {
            id: "evt_rt_sub_q".into(),
            created: now + 6,
            session: Some(session::Id::new("ses_route_sub").unwrap()),
            location: None,
            metadata: None,
            data: Data::QuestionAsked(Box::new(
                question::Request::decode(
                    &parse_json(
                        r#"{"id":"que_sub_1","sessionID":"ses_route_sub","questions":[{"header":"H","question":"Continue sub?","options":[{"label":"Yes","description":"Go"}]}]}"#,
                    )
                    .unwrap(),
                )
                .unwrap(),
            )),
        });
        sessions
            .publish(NewEvent {
                id: "evt_rt_sub_work".into(),
                aggregate_id: "ses_route_sub".into(),
                created: now + 7,
                type_: "session.work.completed.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_route_sub")
                    .field("inputID", "msg_sub_in_1")
                    .field("assistantMessageID", "msg_sub_out_1")
                    .finish(),
            })
            .await
            .unwrap();
        feed.publish(Ephemeral {
            id: "evt_rt_sub_child_q".into(),
            created: now + 8,
            session: Some(session::Id::new("ses_route_sub_child").unwrap()),
            location: None,
            metadata: None,
            data: Data::QuestionAsked(Box::new(
                question::Request::decode(
                    &parse_json(
                        r#"{"id":"que_sub_child_ignored","sessionID":"ses_route_sub_child","questions":[{"header":"H","question":"Ignored?","options":[{"label":"No","description":"Skip"}]}]}"#,
                    )
                    .unwrap(),
                )
                .unwrap(),
            )),
        });
        sessions
            .publish(NewEvent {
                id: "evt_rt_sub_child_done".into(),
                aggregate_id: "ses_route_sub_child".into(),
                created: now + 9,
                type_: "session.execution.succeeded.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_route_sub_child")
                    .finish(),
            })
            .await
            .unwrap();

        let room_text = |body: &JsonValue| -> Option<String> {
            text(get(body, "content").and_then(|content| get(content, "text"))).map(str::to_owned)
        };
        let turn_text = |params: &JsonValue| -> Option<String> {
            let JsonValue::Array(items) = get(params, "input")? else {
                return None;
            };
            text(items.first().and_then(|item| get(item, "text"))).map(str::to_owned)
        };

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let room_texts = room_posts
                .lock()
                .unwrap()
                .iter()
                .filter_map(room_text)
                .collect::<Vec<_>>();
            let sub_turns = ws_requests
                .lock()
                .unwrap()
                .iter()
                .filter(|(method, params)| {
                    method == "turn/start" && text(get(params, "threadId")) == Some("thr_sub_1")
                })
                .count();
            let root_ready = room_texts.iter().any(|t| t.contains("que_route_1"))
                && room_texts.iter().any(|t| t.contains("frm_route_open_1"))
                && room_texts.iter().any(|t| t.contains("qst_route_child_1"))
                && room_texts.iter().any(|t| t.contains("per_route_1"))
                && room_texts.iter().any(|t| t.contains("grq_route_1"))
                && room_texts.iter().any(|t| t.contains(": retrying"))
                && room_texts.iter().any(|t| t.contains("goal is stalled"))
                && room_texts.iter().any(|t| t.contains(": completed"))
                && room_texts.iter().any(|t| t.contains("subagent completed"))
                && room_texts
                    .iter()
                    .any(|t| t.contains("idle (not a completion)"));
            if root_ready && sub_turns >= 2 {
                break;
            }
            if std::time::Instant::now() >= deadline {
                panic!(
                    "timed out waiting for routed wakes; room_texts={room_texts:#?}, sub_turns={sub_turns}"
                );
            }
            ycoding_core::exec::sleep(Duration::from_millis(20)).await;
        }
        ycoding_core::exec::sleep(Duration::from_millis(60)).await;

        let captured_room = room_posts.lock().unwrap().clone();
        let captured_ws = ws_requests.lock().unwrap().clone();
        let room_texts = captured_room
            .iter()
            .filter_map(room_text)
            .collect::<Vec<_>>();
        for body in &captured_room {
            assert!(get(body, "model").is_none());
            assert!(get(body, "effort").is_none());
            assert!(get(body, "reasoningEffort").is_none());
        }
        assert!(
            !captured_ws.iter().any(|(method, params)| {
                matches!(method.as_str(), "turn/start" | "turn/addUserMessage")
                    && text(get(params, "threadId")) == Some("thr_root_1")
            }),
            "root wakes must never use WebSocket turn/start or turn/addUserMessage: {captured_ws:#?}"
        );
        assert!(!room_texts.iter().any(|t| t.contains("ses_route_sub")));
        assert!(!room_texts.iter().any(|t| t.contains("que_sub_1")));
        assert!(
            !room_texts
                .iter()
                .any(|t| t.contains("que_sub_child_ignored"))
        );

        assert!(
            !captured_ws
                .iter()
                .any(|(method, _)| method == "turn/addUserMessage"),
            "subagent wakes must never use turn/addUserMessage: {captured_ws:#?}"
        );
        assert!(
            captured_ws.iter().any(|(method, params)| {
                method == "thread/resume" && text(get(params, "threadId")) == Some("thr_sub_1")
            }),
            "subagent wakes must resume thr_sub_1: {captured_ws:#?}"
        );
        let sub_turn_params = captured_ws
            .iter()
            .filter(|(method, params)| {
                method == "turn/start" && text(get(params, "threadId")) == Some("thr_sub_1")
            })
            .map(|(_, params)| params.clone())
            .collect::<Vec<_>>();
        assert_eq!(
            sub_turn_params.len(),
            2,
            "sub_turn_params: {sub_turn_params:#?}"
        );
        for params in &sub_turn_params {
            assert_eq!(text(get(params, "approvalPolicy")), Some("on-request"));
            assert_eq!(text(get(params, "approvalsReviewer")), Some("auto_review"));
            assert!(get(params, "permissions").is_none());
            assert!(get(params, "sandboxPolicy").is_none());
            assert!(get(params, "model").is_none());
            assert!(get(params, "effort").is_none());
            assert!(get(params, "reasoningEffort").is_none());
        }
        let sub_texts = sub_turn_params
            .iter()
            .filter_map(turn_text)
            .collect::<Vec<_>>();
        assert!(sub_texts.iter().any(|t| t.contains("que_sub_1")));
        assert!(sub_texts.iter().any(|t| t.contains(": completed")));
        assert!(!sub_texts.iter().any(|t| t.contains("ses_route_sub_child")));
        assert!(
            !sub_texts
                .iter()
                .any(|t| t.contains("que_sub_child_ignored"))
        );

        let room_before_dead = room_posts.lock().unwrap().len();
        let dead_sub = structured(
            router
                .call(
                    "events_subscribe",
                    &ObjectEncoder::new()
                        .field("requestID", "req-route-dead")
                        .field("profile", "verbose")
                        .field("sessionID", "ses_route_dead")
                        .field("target", "thr_sub_dead")
                        .finish(),
                    &empty_ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        let dead_sub_id = text(get(&dead_sub, "subscriptionID")).unwrap().to_owned();
        sessions
            .publish(NewEvent {
                id: "evt_rt_dead_done".into(),
                aggregate_id: "ses_route_dead".into(),
                created: now + 10,
                type_: "session.execution.succeeded.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_route_dead")
                    .finish(),
            })
            .await
            .unwrap();

        let dead_deadline = std::time::Instant::now() + Duration::from_secs(3);
        let dead_entry = loop {
            let subs = structured(
                router
                    .call(
                        "events_subscriptions",
                        &ObjectEncoder::new().finish(),
                        &empty_ctx,
                        None,
                        Cancellation::default(),
                    )
                    .await
                    .unwrap(),
            );
            let found = match get(&subs, "subscriptions") {
                Some(JsonValue::Array(items)) => items
                    .iter()
                    .find(|item| text(get(item, "subscriptionID")) == Some(dead_sub_id.as_str()))
                    .cloned(),
                _ => None,
            };
            if let Some(entry) = found
                && text(get(&entry, "lastError")).is_some()
            {
                break entry;
            }
            if std::time::Instant::now() >= dead_deadline {
                panic!("timed out waiting for dead thread rejection");
            }
            ycoding_core::exec::sleep(Duration::from_millis(10)).await;
        };
        ycoding_core::exec::sleep(Duration::from_millis(120)).await;
        let dead_turn_attempts = ws_requests
            .lock()
            .unwrap()
            .iter()
            .filter(|(method, params)| {
                method == "turn/start" && text(get(params, "threadId")) == Some("thr_sub_dead")
            })
            .count();
        assert_eq!(
            dead_turn_attempts, 1,
            "definitive rejection must not be retried"
        );
        assert_eq!(
            room_posts.lock().unwrap().len(),
            room_before_dead,
            "rejected subagent wake must never redirect to root room"
        );
        assert_eq!(
            get(&dead_entry, "hostReceivedCount"),
            Some(&JsonValue::Number(0.0))
        );
        assert!(
            text(get(&dead_entry, "lastError"))
                .unwrap_or_default()
                .contains("thread not found"),
            "unexpected dead thread lastError: {dead_entry:?}"
        );

        let uncertain_sub = structured(
            router
                .call(
                    "events_subscribe",
                    &ObjectEncoder::new()
                        .field("requestID", "req-route-uncertain")
                        .field("profile", "verbose")
                        .field("sessionID", "ses_route_uncertain")
                        .field("target", "thr_sub_uncertain")
                        .finish(),
                    &empty_ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        let uncertain_sub_id = text(get(&uncertain_sub, "subscriptionID"))
            .unwrap()
            .to_owned();
        sessions
            .publish(NewEvent {
                id: "evt_rt_uncertain_done".into(),
                aggregate_id: "ses_route_uncertain".into(),
                created: now + 11,
                type_: "session.execution.succeeded.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_route_uncertain")
                    .finish(),
            })
            .await
            .unwrap();

        let uncertain_deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            let subs = structured(
                router
                    .call(
                        "events_subscriptions",
                        &ObjectEncoder::new().finish(),
                        &empty_ctx,
                        None,
                        Cancellation::default(),
                    )
                    .await
                    .unwrap(),
            );
            let done = match get(&subs, "subscriptions") {
                Some(JsonValue::Array(items)) => items.iter().any(|item| {
                    text(get(item, "subscriptionID")) == Some(uncertain_sub_id.as_str())
                        && text(get(item, "lastError")).is_some()
                }),
                _ => false,
            };
            if done {
                break;
            }
            if std::time::Instant::now() >= uncertain_deadline {
                panic!("timed out waiting for uncertain delivery admission");
            }
            ycoding_core::exec::sleep(Duration::from_millis(10)).await;
        }

        ycoding_core::exec::timeout(Duration::from_secs(5), ws_connected.wait())
            .await
            .unwrap()
            .unwrap();
        ycoding_core::exec::sleep(Duration::from_millis(80)).await;
        assert!(ws_connects.load(Ordering::Relaxed) >= 2);
        let uncertain_turn_attempts = ws_requests
            .lock()
            .unwrap()
            .iter()
            .filter(|(method, params)| {
                method == "turn/start" && text(get(params, "threadId")) == Some("thr_sub_uncertain")
            })
            .count();
        assert_eq!(
            uncertain_turn_attempts, 1,
            "uncertain turn/start must never replay on reconnect"
        );
        let final_subs = structured(
            router
                .call(
                    "events_subscriptions",
                    &ObjectEncoder::new().finish(),
                    &empty_ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        let JsonValue::Array(final_items) = get(&final_subs, "subscriptions").unwrap() else {
            panic!("expected subscriptions array");
        };
        let uncertain_entry = final_items
            .iter()
            .find(|item| text(get(item, "subscriptionID")) == Some(uncertain_sub_id.as_str()))
            .unwrap();
        assert_eq!(
            get(uncertain_entry, "hostReceivedCount"),
            Some(&JsonValue::Number(0.0))
        );
        assert_eq!(
            text(get(uncertain_entry, "lastError")),
            Some("delivery admission unknown")
        );

        router.shutdown().await;
        attachment.release();
        conversation.close().await.unwrap();
    }

    #[compio::test]
    async fn subagent_unresolvable_thread_rejected_at_subscribe_and_active_turn_wakes_are_queued() {
        use compio_ws::tungstenite::Message as WsMessage;
        use std::sync::atomic::AtomicBool;
        use ycoding_core::dots::access::{
            ComputerAttach, ComputerDetach, ComputerRemove, ComputerStatus, Transport,
            TransportStatus,
        };
        use ycoding_core::dots::conversation;
        use ycoding_core::ycoding_schema::{parse_json, stringify_json};

        struct NoopTransport;
        impl Transport for NoopTransport {
            fn status(&self) -> ycoding_core::dots::access::StatusFuture<'_> {
                Box::pin(async {
                    Ok(TransportStatus {
                        state: "connected".into(),
                        hostname: Some("localhost".into()),
                        name: Some("test-host".into()),
                        problem: None,
                    })
                })
            }
            fn computer(&self) -> ycoding_core::dots::access::ComputerFuture<'_> {
                Box::pin(async {
                    Ok(ComputerStatus {
                        state: ycoding_core::dots::access::ComputerState::Attached,
                        name: Some("test-host".into()),
                        target: None,
                        problem: None,
                        readiness: None,
                        usable_for_tasks: None,
                        dot_environment: None,
                    })
                })
            }
            fn attach_computer(
                &self,
                _: ComputerAttach,
            ) -> ycoding_core::dots::access::ComputerFuture<'_> {
                self.computer()
            }
            fn detach_computer(
                &self,
                _: ComputerDetach,
            ) -> ycoding_core::dots::access::ComputerFuture<'_> {
                self.computer()
            }
            fn remove_computer(
                &self,
                _: ComputerRemove,
            ) -> ycoding_core::dots::access::ComputerFuture<'_> {
                self.computer()
            }
        }

        struct BusyAndUnresolvableSocket {
            incoming: async_channel::Receiver<WsMessage>,
            replies: async_channel::Sender<WsMessage>,
            connected: Arc<WaitQueue>,
            ws_requests: Arc<Mutex<Vec<(String, JsonValue)>>>,
            coord_busy: Arc<AtomicBool>,
            initialized: bool,
        }

        impl conversation::Socket for BusyAndUnresolvableSocket {
            fn ready(
                &mut self,
            ) -> conversation::SocketFuture<'_, Result<(), conversation::SocketError>> {
                Box::pin(async { Ok(()) })
            }

            fn start_send(&mut self, message: WsMessage) -> Result<(), conversation::SocketError> {
                let Ok(raw) = message.to_text() else {
                    return Ok(());
                };
                let Ok(value) = parse_json(raw) else {
                    return Ok(());
                };
                let Some(method) = text(get(&value, "method")) else {
                    return Ok(());
                };
                if method == "initialized" {
                    self.initialized = true;
                    return Ok(());
                }
                let Some(id) = get(&value, "id").cloned() else {
                    return Ok(());
                };
                let params = get(&value, "params").cloned().unwrap_or(JsonValue::Null);
                if matches!(
                    method,
                    "thread/resume" | "turn/start" | "turn/addUserMessage"
                ) {
                    self.ws_requests
                        .lock()
                        .unwrap()
                        .push((method.to_owned(), params.clone()));
                }
                match method {
                    "initialize" => {
                        let reply = ObjectEncoder::new()
                            .field("id", &id)
                            .field("result", &ObjectEncoder::new().finish())
                            .finish();
                        let _ = self
                            .replies
                            .try_send(WsMessage::Text(stringify_json(&reply).into()));
                    }
                    "thread/list" => {
                        let reply = ObjectEncoder::new()
                            .field("id", &id)
                            .field(
                                "result",
                                &ObjectEncoder::new()
                                    .field("data", &Vec::<JsonValue>::new())
                                    .field("nextCursor", &JsonValue::Null)
                                    .finish(),
                            )
                            .finish();
                        let _ = self
                            .replies
                            .try_send(WsMessage::Text(stringify_json(&reply).into()));
                    }
                    "thread/resume" => {
                        let thread_id = text(get(&params, "threadId")).unwrap_or_default();
                        let reply = if thread_id == "thr_sub_ephemeral" {
                            ObjectEncoder::new()
                                .field("id", &id)
                                .field(
                                    "error",
                                    &ObjectEncoder::new()
                                        .field("code", &-32600.0)
                                        .field("message", "thread not found")
                                        .finish(),
                                )
                                .finish()
                        } else {
                            ObjectEncoder::new()
                                .field("id", &id)
                                .field(
                                    "result",
                                    &ObjectEncoder::new()
                                        .field(
                                            "thread",
                                            &ObjectEncoder::new()
                                                .field("id", thread_id)
                                                .field("threadSource", "aeon_child")
                                                .finish(),
                                        )
                                        .finish(),
                                )
                                .finish()
                        };
                        let _ = self
                            .replies
                            .try_send(WsMessage::Text(stringify_json(&reply).into()));
                    }
                    "turn/start" => {
                        let thread_id = text(get(&params, "threadId")).unwrap_or_default();
                        if thread_id == "thr_work_coord" && self.coord_busy.load(Ordering::Acquire)
                        {
                            let reply = ObjectEncoder::new()
                                .field("id", &id)
                                .field(
                                    "error",
                                    &ObjectEncoder::new()
                                        .field("code", &-32600.0)
                                        .field("message", "turn already active for thread")
                                        .finish(),
                                )
                                .finish();
                            let _ = self
                                .replies
                                .try_send(WsMessage::Text(stringify_json(&reply).into()));
                        } else {
                            if thread_id == "thr_work_coord" {
                                self.coord_busy.store(true, Ordering::Release);
                            }
                            let reply = ObjectEncoder::new()
                                .field("id", &id)
                                .field(
                                    "result",
                                    &ObjectEncoder::new()
                                        .field(
                                            "turn",
                                            &ObjectEncoder::new()
                                                .field("id", "turn_coord_ok")
                                                .finish(),
                                        )
                                        .finish(),
                                )
                                .finish();
                            let _ = self
                                .replies
                                .try_send(WsMessage::Text(stringify_json(&reply).into()));
                        }
                    }
                    _ => {
                        let reply = ObjectEncoder::new()
                            .field("id", &id)
                            .field("result", &ObjectEncoder::new().finish())
                            .finish();
                        let _ = self
                            .replies
                            .try_send(WsMessage::Text(stringify_json(&reply).into()));
                    }
                }
                Ok(())
            }

            fn flush(
                &mut self,
            ) -> conversation::SocketFuture<'_, Result<(), conversation::SocketError>> {
                Box::pin(async { Ok(()) })
            }

            fn next(
                &mut self,
            ) -> conversation::SocketFuture<'_, Option<Result<WsMessage, conversation::SocketError>>>
            {
                if std::mem::take(&mut self.initialized) {
                    self.connected.wake();
                }
                Box::pin(async { self.incoming.recv().await.ok().map(Ok) })
            }
        }

        let production = crate::production::tests::fixture("{}", "{}");
        let client = production.client();
        let sessions = production.sessions();
        let locations = production.locations();
        let (root, _) = production.root_location(&locations);
        let feed = Feed::attach(&client);
        let host = HostFixture::new().await;
        let attachment = host
            .access
            .attach_transport(Arc::new(NoopTransport))
            .unwrap();

        let ws_connected = Arc::new(WaitQueue::new());
        let ws_requests = Arc::new(Mutex::new(Vec::<(String, JsonValue)>::new()));
        let coord_busy = Arc::new(AtomicBool::new(false));
        let (ws_push, ws_incoming) = async_channel::unbounded();
        let ws_incoming = Arc::new(Mutex::new(Some(ws_incoming)));

        let connect: conversation::Connect = {
            let ws_connected = ws_connected.clone();
            let ws_requests = ws_requests.clone();
            let coord_busy = coord_busy.clone();
            let ws_push = ws_push.clone();
            let ws_incoming = ws_incoming.clone();
            Arc::new(move |_| {
                let incoming = ws_incoming.lock().unwrap().take().unwrap();
                let socket = BusyAndUnresolvableSocket {
                    incoming,
                    replies: ws_push.clone(),
                    connected: ws_connected.clone(),
                    ws_requests: ws_requests.clone(),
                    coord_busy: coord_busy.clone(),
                    initialized: false,
                };
                Box::pin(async move { Ok(Box::new(socket) as Box<dyn conversation::Socket>) })
            })
        };

        let rest: conversation::RestDriver = Arc::new(|client, request| {
            Box::pin(async move {
                let (status, body) = match (request.method().as_str(), request.url().path()) {
                    ("GET", "/backend-api/tbo") => (
                        200,
                        r#"{"items":[{"id":"dot_1","status":"active"}],"cursor":null}"#,
                    ),
                    ("GET", "/backend-api/tbo/dot_1/root-thread") => {
                        (200, r#"{"root_thread_id":"thr_root_1"}"#)
                    }
                    ("GET", "/backend-api/tbo/dot_1/threads") => (
                        200,
                        r#"{"items":[{"thread_id":"thr_root_1"},{"thread_id":"thr_work_coord"}],"cursor":null}"#,
                    ),
                    ("GET", "/backend-api/tbo/dot_1/tasks") => {
                        (200, r#"{"data":[],"next_cursor":null}"#)
                    }
                    ("GET", "/v1/threads/thr_sub_ephemeral") => (
                        200,
                        r#"{"thread":{"id":"thr_sub_ephemeral","name":"Ephemeral Subagent","parentThreadId":"thr_work_coord","source":{"subAgent":{"thread_spawn":{"parent_thread_id":"thr_work_coord"}}},"status":{"type":"idle"}}}"#,
                    ),
                    ("GET", "/v2/threads/thr_sub_ephemeral/turns") => {
                        (200, r#"{"data":[],"nextCursor":null}"#)
                    }
                    (method, path) => panic!("unexpected REST request {method} {path}"),
                };
                synthetic_rest_response(client, status, body).await
            })
        });

        let conversation = conversation::Service::start(
            host.host.clone(),
            &attachment,
            connect,
            rest,
            watch::channel(None).1,
        )
        .unwrap();
        ycoding_core::exec::timeout(Duration::from_secs(5), ws_connected.wait())
            .await
            .unwrap()
            .unwrap();

        let router = DotEventRouter::with_messenger_and_retries(
            feed.clone(),
            sessions.clone(),
            Some(Arc::new(ConversationMessenger(conversation.clone()))),
            Some(host.host.clone()),
            vec![Duration::from_millis(20), Duration::from_millis(20)],
        );
        create_session(
            &sessions,
            &root.project_id,
            &root.location,
            "ses_coord_1",
            None,
        )
        .await;

        let empty_ctx = StdioContext::default();
        let (rejected, _) = router
            .call(
                "events_subscribe",
                &ObjectEncoder::new()
                    .field("requestID", "req-ephemeral-sub")
                    .field("sessionID", "ses_coord_1")
                    .field("target", "thr_sub_ephemeral")
                    .finish(),
                &empty_ctx,
                None,
                Cancellation::default(),
            )
            .await
            .unwrap();
        assert_eq!(
            get(&rejected, "isError"),
            Some(&JsonValue::Bool(true)),
            "explicit target whose durable thread/resume returns thread not found must fail at subscribe time: {rejected:?}"
        );

        let sub_pushed = Arc::new(Mutex::new(Vec::<JsonValue>::new()));
        let sub_open = Arc::new(AtomicBool::new(true));
        let sub_push = {
            let sub_pushed = sub_pushed.clone();
            let sub_open = sub_open.clone();
            let sub_open_check = sub_open.clone();
            StdioPush::new(
                "sess-1:proc-sub-ephemeral",
                Arc::new(move |line| {
                    if !sub_open.load(Ordering::Acquire) {
                        return false;
                    }
                    sub_pushed.lock().unwrap().push(parse_json(line).unwrap());
                    true
                }),
                Arc::new(move || sub_open_check.load(Ordering::Acquire)),
            )
        };
        let sub_stdio_ctx = StdioContext {
            thread_id: Some("thr_sub_ephemeral".into()),
            cwd: Some("/tmp".into()),
            push: Some(sub_push),
        };
        let sub_mcp_sub = structured(
            router
                .call(
                    "events_subscribe",
                    &ObjectEncoder::new()
                        .field("requestID", "req-ephemeral-sub-mcp")
                        .field("sessionID", "ses_coord_1")
                        .field("target", "current")
                        .finish(),
                    &sub_stdio_ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        assert_eq!(text(get(&sub_mcp_sub, "deliveryMode")), Some("mcp"));
        assert_eq!(
            text(get(&sub_mcp_sub, "mcpConnectionID")),
            Some("sess-1:proc-sub-ephemeral")
        );
        assert!(
            text(get(&sub_mcp_sub, "dotPushUnavailableReason"))
                .unwrap_or_default()
                .contains("thread not found"),
            "fallback reason must preserve thread not found: {sub_mcp_sub:?}"
        );

        let coord_pushed = Arc::new(Mutex::new(Vec::<JsonValue>::new()));
        let coord_push = {
            let coord_pushed = coord_pushed.clone();
            StdioPush::new(
                "sess-1:proc-coord",
                Arc::new(move |line| {
                    coord_pushed.lock().unwrap().push(parse_json(line).unwrap());
                    true
                }),
                Arc::new(|| true),
            )
        };
        let coord_ctx = StdioContext {
            thread_id: Some("thr_work_coord".into()),
            cwd: Some("/tmp".into()),
            push: Some(coord_push),
        };
        let coord_sub = structured(
            router
                .call(
                    "events_subscribe",
                    &ObjectEncoder::new()
                        .field("requestID", "req-work-coord")
                        .field("profile", "verbose")
                        .field("sessionID", "ses_coord_1")
                        .field("target", "current")
                        .finish(),
                    &coord_ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        let coord_sub_id = text(get(&coord_sub, "subscriptionID")).unwrap().to_owned();
        assert_eq!(text(get(&coord_sub, "deliveryMode")), Some("dot_thread"));
        assert_eq!(
            text(get(&coord_sub, "mcpConnectionID")),
            Some("sess-1:proc-coord")
        );

        let now = crate::ids::now_millis();
        sessions
            .publish(NewEvent {
                id: "evt_coord_1".into(),
                aggregate_id: "ses_coord_1".into(),
                created: now,
                type_: "session.work.completed.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_coord_1")
                    .field("inputID", "msg_c1")
                    .field("assistantMessageID", "msg_a1")
                    .finish(),
            })
            .await
            .unwrap();

        let wait_delivered = |target: f64| {
            let router = router.clone();
            let coord_sub_id = coord_sub_id.clone();
            let coord_ctx = coord_ctx.clone();
            async move {
                let deadline = std::time::Instant::now() + Duration::from_secs(3);
                loop {
                    let subs = structured(
                        router
                            .call(
                                "events_subscriptions",
                                &ObjectEncoder::new().finish(),
                                &coord_ctx,
                                None,
                                Cancellation::default(),
                            )
                            .await
                            .unwrap(),
                    );
                    if let Some(JsonValue::Array(items)) = get(&subs, "subscriptions")
                        && let Some(entry) = items.iter().find(|item| {
                            text(get(item, "subscriptionID")) == Some(coord_sub_id.as_str())
                        })
                        && get(entry, "hostReceivedCount") == Some(&JsonValue::Number(target))
                    {
                        return entry.clone();
                    }
                    if std::time::Instant::now() >= deadline {
                        panic!("timed out waiting for hostReceivedCount={target}; subs={subs:?}");
                    }
                    ycoding_core::exec::sleep(Duration::from_millis(10)).await;
                }
            }
        };

        let first = wait_delivered(1.0).await;
        assert_eq!(get(&first, "lastError"), None);
        assert_eq!(
            get(&first, "transportSentCount"),
            Some(&JsonValue::Number(1.0))
        );
        assert_eq!(
            get(&first, "recipientWakeCount"),
            Some(&JsonValue::Number(1.0))
        );
        assert_eq!(sub_pushed.lock().unwrap().len(), 1);
        assert_eq!(coord_pushed.lock().unwrap().len(), 1);
        let sub_frame = sub_pushed.lock().unwrap()[0].clone();
        assert_eq!(
            text(get(&sub_frame, "method")),
            Some("notifications/message")
        );
        let sub_data = get(get(&sub_frame, "params").unwrap(), "data").unwrap();
        assert_eq!(
            text(get(get(sub_data, "event").unwrap(), "name")),
            Some("session.completed")
        );
        assert_eq!(
            text(get(get(sub_data, "event").unwrap(), "sessionID")),
            Some("ses_coord_1")
        );
        assert_eq!(
            text(get(sub_data, "wakeText")),
            Some("Test Session: completed\nNext: read the reply with session_messages.")
        );
        let sub_listed = structured(
            router
                .call(
                    "events_subscriptions",
                    &ObjectEncoder::new().finish(),
                    &sub_stdio_ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        let sub_entry = match get(&sub_listed, "subscriptions") {
            Some(JsonValue::Array(items)) => items
                .iter()
                .find(|item| {
                    text(get(item, "subscriptionID")) == text(get(&sub_mcp_sub, "subscriptionID"))
                })
                .expect("subagent MCP subscription must be listed on its own connection"),
            other => panic!("missing subagent subscriptions: {other:?}"),
        };
        assert_eq!(
            get(sub_entry, "transportSentCount"),
            Some(&JsonValue::Number(1.0))
        );
        assert_eq!(
            get(sub_entry, "hostReceivedCount"),
            Some(&JsonValue::Number(0.0))
        );
        assert_eq!(
            get(sub_entry, "recipientWakeCount"),
            Some(&JsonValue::Number(0.0))
        );
        assert_eq!(
            text(get(get(sub_entry, "wake").unwrap(), "support")),
            Some("unsupported")
        );
        {
            let requests = ws_requests.lock().unwrap();
            let coord_turn = requests
                .iter()
                .find(|(method, params)| {
                    method == "turn/start"
                        && text(get(params, "threadId")) == Some("thr_work_coord")
                })
                .expect("coordinator thread must receive matching turn/start wake");
            let coord_text = get(&coord_turn.1, "input")
                .and_then(|input| match input {
                    JsonValue::Array(items) => items.first(),
                    _ => None,
                })
                .and_then(|item| text(get(item, "text")))
                .unwrap_or_default();
            assert!(
                coord_text.contains("Test Session: completed")
                    && coord_text.contains("Ref #1: session ses_coord_1."),
                "coordinator wake text must match concise format with session ref: {coord_text}"
            );
            assert!(
                !requests.iter().any(|(method, params)| {
                    matches!(method.as_str(), "turn/start" | "turn/addUserMessage")
                        && text(get(params, "threadId")) == Some("thr_sub_ephemeral")
                }),
                "unresolvable subagent bound to established MCP must never send WS turn/start"
            );
        }

        sub_open.store(false, Ordering::Release);

        sessions
            .publish(NewEvent {
                id: "evt_coord_2".into(),
                aggregate_id: "ses_coord_1".into(),
                created: now + 1,
                type_: "session.work.completed.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", "ses_coord_1")
                    .field("inputID", "msg_c2")
                    .field("assistantMessageID", "msg_a2")
                    .finish(),
            })
            .await
            .unwrap();
        ycoding_core::exec::sleep(Duration::from_millis(120)).await;

        coord_busy.store(false, Ordering::Release);
        let _ = ws_push.try_send(WsMessage::Text(
            stringify_json(
                &ObjectEncoder::new()
                    .field("method", "turn/completed")
                    .field(
                        "params",
                        &ObjectEncoder::new()
                            .field("threadId", "thr_work_coord")
                            .finish(),
                    )
                    .finish(),
            )
            .into(),
        ));

        let second = wait_delivered(2.0).await;
        assert_eq!(get(&second, "lastError"), None);
        assert_eq!(coord_pushed.lock().unwrap().len(), 2);

        let subs_after = structured(
            router
                .call(
                    "events_subscriptions",
                    &ObjectEncoder::new().finish(),
                    &coord_ctx,
                    None,
                    Cancellation::default(),
                )
                .await
                .unwrap(),
        );
        let sub_sub_id = text(get(&sub_mcp_sub, "subscriptionID"))
            .unwrap()
            .to_owned();
        let Some(JsonValue::Array(remaining)) = get(&subs_after, "subscriptions") else {
            panic!("missing subscriptions");
        };
        assert!(
            !remaining
                .iter()
                .any(|item| text(get(item, "subscriptionID")) == Some(sub_sub_id.as_str())),
            "a closed MCP connection must retire its subscription: {remaining:?}"
        );

        router.shutdown().await;
        attachment.release();
        conversation.close().await.unwrap();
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
