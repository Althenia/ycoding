use super::{
    Budgets, Ledger, RequestPriority, RequestTurns, ReservationBudget, SharedReservation,
    event_reservation_bytes, events, request_priority,
};
use crate::{limits, v5};
use prost::{Message, Name};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::{cell::RefCell, rc::Rc};

mod boundary;
pub use boundary::{Direction, Incoming, Prepared};

const TINY_PONG_HEADROOM: usize = 0;
const TINY_PING_HEADROOM: usize = 1;
const TINY_DATA_HEADROOM: usize = 2;
const DATA_TURNS: [u8; 14] = [1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtocolError {
    Malformed,
    Incompatible,
    Revision(u32),
    UnsupportedVariant,
    Limit,
    Timeout,
    Direction,
    Epoch,
    Closed,
    Clock,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Close {
    pub code: u16,
    pub category: ProtocolError,
}

impl Close {
    pub fn reason(&self) -> Cow<'static, str> {
        match self.category {
            ProtocolError::Malformed => "malformed",
            ProtocolError::Incompatible => "incompatible",
            ProtocolError::Revision(peer) => {
                return format!(
                    "Contract version mismatch: local v{}, peer v{peer}",
                    limits::REVISION
                )
                .into();
            }
            ProtocolError::UnsupportedVariant => "unsupported variant",
            ProtocolError::Limit => "limit",
            ProtocolError::Timeout => "timeout",
            ProtocolError::Direction => "direction",
            ProtocolError::Epoch => "epoch",
            ProtocolError::Closed => "closed",
            ProtocolError::Clock => "clock",
            ProtocolError::Unknown => "unknown",
        }
        .into()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Stats {
    pub dropped_transfers: u64,
    pub oversized_invalidations: u64,
    pub retained_bytes: u64,
    pub admitted_bytes: u64,
    pub prepared_bytes: u64,
    pub queued_bytes: [u64; 4],
    pub handed_bytes: [u64; 4],
    pub received_bytes: [u64; 4],
    pub hydration_bytes: u64,
    pub reassembly_reserved_bytes: u64,
    pub reassembly_received_bytes: u64,
    pub pending_requests: usize,
    pub subscriptions: usize,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PingTimeoutBacklog {
    pub queued_bytes: u64,
    pub unacknowledged_bytes: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Unsent,
    Unknown,
    Success {
        settlement: v5::Settlement,
        payload: v5::TypedPayload,
    },
    Rejected(v5::TypedPayload),
    BulkSuccess {
        settlement: v5::Settlement,
        start: v5::BulkStart,
        bytes: Rc<Vec<u8>>,
    },
    AssetSuccess {
        settlement: v5::Settlement,
        metadata: Rc<v5::AssetMetadataResult>,
        start: v5::BulkStart,
        bytes: Rc<Vec<u8>>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Send(v5::Frame),
    Established,
    AssetMetadata {
        request_id: String,
        metadata: Rc<v5::AssetMetadataResult>,
    },
    EventBatchReleased {
        ticket: u64,
        consumed: bool,
    },
    Request(v5::Request),
    Settled {
        request_id: String,
        outcome: Outcome,
    },
    CancelWork {
        target: v5::cancel::Target,
        mutation: bool,
    },
    Events(v5::EventBatch),
    Control(v5::Control),
    Forward(v5::Frame),
    Resync(v5::ResyncRequired),
    StreamComplete(String),
    TrackStalled {
        track_id: String,
    },
    Closed(Close),
}

#[derive(Debug, Clone)]
pub struct Config {
    pub local_role: v5::PeerRole,
    pub peer_role: v5::PeerRole,
    pub source_epoch: String,
    pub connection_epoch: String,
    pub budgets: Budgets,
    pub authorized_sessions: BTreeSet<String>,
    pub authorized_workspaces: BTreeSet<String>,
    pub reservation: Option<SharedReservation>,
    pub event_types: BTreeSet<String>,
    pub tracks: bool,
}

#[derive(Debug, Clone)]
pub struct EventMetadata {
    pub subscription_id: String,
    pub scope: v5::Scope,
    pub source_epoch: String,
    pub message_id: Option<String>,
    pub priority: v5::PriorityMode,
}
#[derive(Debug, PartialEq)]
pub struct RelayInterestDelta {
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

pub struct Connection {
    event_capacity: Option<std::sync::Arc<dyn super::EventCapacity + Send + Sync>>,
    config: Config,
    reservation: SharedReservation,
    descriptors: Vec<v5::OperationDescriptor>,
    owner: Rc<()>,
    owned_charge: u64,
    authority_version: u64,
    next_token: u64,
    admissions: BTreeMap<u64, (u64, u64)>,
    prepared: Option<boundary::PreparedState>,
    notifications: Vec<Decision>,
    hello_handed: bool,
    ready_handed: bool,
    now: u64,
    phase: Phase,
    close_cause: Option<&'static str>,
    deadline: u64,
    epoch: String,
    source_epoch: String,
    send: [Ledger; 4],
    receive: [ReceiveLedger; 4],
    track_send: BTreeMap<String, TrackSend>,
    track_receive: BTreeMap<String, TrackReceive>,
    queues: [VecDeque<Queued>; 4],
    queued_bytes: [u64; 4],
    requests: BTreeMap<String, Pending>,
    incoming: BTreeMap<String, Pending>,
    next_request: u64,
    pending_cancels: usize,
    deferred_cancels: VecDeque<String>,
    read_streak: u8,
    request_turns: RequestTurns,
    subscriptions: BTreeMap<String, Subscription>,
    awaiting_subscription: BTreeMap<String, Pending>,
    abandoned: VecDeque<Abandoned>,
    sending_subscriptions: BTreeMap<String, Subscription>,
    relay_clients: BTreeMap<String, (v5::SubscriptionSnapshot, u64)>,
    relay_identities: BTreeMap<String, (String, u64)>,
    forwarded_tickets: BTreeSet<u64>,
    resync_fences: BTreeMap<u64, v5::Scope>,
    event_ticket: u64,
    queue_order: u64,
    handed_events: BTreeMap<u64, (u64, String)>,
    oversized_invalidations: u64,
    dropped_transfers: u64,
    transfers: BTreeMap<String, Transfer>,
    outgoing_transfers: BTreeMap<String, Transfer>,
    ping: Option<u64>,
    pong_timeout_ms: u64,
    next_ping: u64,
    last_ping: Option<u64>,
    last_inbound: Option<u64>,
    ping_timeout_backlog: Option<PingTimeoutBacklog>,
    peer_ping: Option<u64>,
    pending_pong: Option<u64>,
    tiny_rates: [VecDeque<(u64, u64)>; 2],
    normal_rates: [VecDeque<(u64, u64)>; 2],
    event_rotation: Option<String>,
    bulk_rotation: Option<String>,
    event_weight: u8,
    track_rotations: [Option<String>; 4],
    data_turn: usize,
    transfer_abort_enabled: bool,
    transfer_abort: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Initial,
    Hello,
    Confirm,
    Established,
    Closed,
}

#[derive(Default)]
struct ReceiveLedger {
    last: u64,
    consumed: u64,
    bytes: BTreeMap<u64, Received>,
    pending_bytes: u64,
    pending_since: Option<u64>,
}

#[derive(Default)]
struct TrackSend {
    ledgers: [Option<Ledger>; 3],
    handed_events: BTreeMap<u64, (u64, String)>,
    stalled: bool,
}

#[derive(Default)]
struct TrackReceive {
    ledgers: [Option<ReceiveLedger>; 3],
}

struct Received {
    bytes: u64,
    consumed: bool,
    charge: u64,
}

struct Queued {
    frame: v5::Frame,
    order: u64,
    bytes: u64,
    ready_at: u64,
    ticket: Option<u64>,
    event_fence: Option<u64>,
    event_key: Option<String>,
    track_id: Option<String>,
    priority: u8,
}

#[derive(Clone, Default)]
struct Pending {
    operation_id: u32,
    scope: v5::Scope,
    sent: bool,
    asset_count: Option<u64>,
    asset_metadata: Option<Rc<v5::AssetMetadataResult>>,
    asset_charge: u64,
}

/// A successful EVENTS Result the receiver declined; the producer still ends it with one StreamEnd.
struct Abandoned {
    subscription_id: String,
    scope: v5::Scope,
    is_log: bool,
}

struct Subscription {
    event_types: Vec<String>,
    scope: v5::Scope,
    source_epoch: Option<String>,
    hydration: Option<VecDeque<(v5::EventBatch, u64)>>,
    bytes: u64,
    events: usize,
    invalidated: bool,
    ending: bool,
    resync_required: bool,
    is_log: bool,
}

struct Transfer {
    start: v5::BulkStart,
    index: u32,
    received: u64,
    bytes: Rc<Vec<u8>>,
    complete: bool,
    started: bool,
    handed_pieces: u32,
    asset_metadata: Option<Rc<v5::AssetMetadataResult>>,
    asset_charge: u64,
}

enum SubscriptionRegistration {
    Active {
        direction: Direction,
        canonical_source_epoch: Option<String>,
    },
    Ending,
}

pub fn mutation_lane(scope: &v5::Scope) -> Option<&str> {
    match &scope.target {
        Some(v5::scope::Target::Session(id) | v5::scope::Target::Form(id)) => Some(id),
        Some(v5::scope::Target::GlobalForm(_)) => Some("global-form"),
        _ => None,
    }
}

impl Connection {
    pub fn is_closed(&self) -> bool {
        self.phase == Phase::Closed
    }

    pub fn close_cause(&self) -> Option<&'static str> {
        self.close_cause
    }

    pub fn can_fit_normal_result(&self, result: &v5::Result, bytes: u64) -> bool {
        let payload = match result.outcome.as_ref() {
            Some(v5::result::Outcome::Success(payload) | v5::result::Outcome::Error(payload)) => {
                payload.payload.len()
            }
            Some(v5::result::Outcome::AssetMetadata(metadata)) => metadata.metadata.payload.len(),
            None => 0,
        };
        self.can_fit_normal(payload, bytes)
    }

    pub fn has_normal_headroom(&self, bytes: u64, reserve: u64) -> bool {
        let capacity = self.config.budgets.normal_queue_bytes;
        self.queued_bytes[0] == 0
            || capacity <= reserve
            || capacity.saturating_sub(self.queued_bytes[0]) >= bytes.saturating_add(reserve)
    }

    pub fn can_fit_normal(&self, payload: usize, bytes: u64) -> bool {
        bytes > 0
            && bytes <= self.reservation.borrow().limit()
            && bytes <= self.frame_cap(self.config.local_role)
            && bytes <= self.send[0].available() + self.send[0].outstanding_bytes()
            && bytes <= self.config.budgets.normal_queue_bytes
            && payload as u64 <= limits::INLINE_BODY_BYTES
    }

    pub fn reservation(&self) -> SharedReservation {
        self.reservation.clone()
    }
    /// A remote client offers, and a relay acknowledges, early terminal settlement of a started relay transfer.
    pub fn enable_transfer_abort(&mut self) -> Result<(), ProtocolError> {
        if self.phase != Phase::Initial {
            return Err(ProtocolError::Direction);
        }
        self.transfer_abort_enabled = true;
        Ok(())
    }
    pub fn transfer_abort(&self) -> bool {
        self.transfer_abort
    }
    pub fn outgoing_transfer_bytes(&self, transfer_id: &str) -> Option<u64> {
        self.outgoing_transfers
            .get(transfer_id)
            .filter(|transfer| !transfer.complete)
            .map(|transfer| transfer.received)
    }
    fn offers_transfer_abort(&self) -> bool {
        self.transfer_abort_enabled
            && self.config.local_role == v5::PeerRole::RemoteClient
            && self.config.peer_role == v5::PeerRole::Relay
    }
    fn acknowledges_transfer_abort(&self) -> bool {
        self.transfer_abort_enabled
            && self.config.local_role == v5::PeerRole::Relay
            && self.config.peer_role == v5::PeerRole::RemoteClient
    }
    fn abort_terminal(&self, error: &v5::TypedPayload) -> bool {
        self.transfer_abort
            && error.type_name == v5::ConnectorError::full_name()
            && crate::decode_compatible::<v5::ConnectorError>(&error.payload).is_ok_and(|error| {
                [
                    v5::ConnectorErrorCode::AgentUnavailable,
                    v5::ConnectorErrorCode::OutcomeUnknown,
                ]
                .iter()
                .any(|code| error.code == *code as i32)
            })
    }
    pub fn relay_subscription_id(&self, session_id: &str) -> Option<&str> {
        self.relay_identities
            .get(session_id)
            .map(|(id, _)| id.as_str())
    }
    pub fn relay_interest_retained_bytes(&self) -> u64 {
        self.relay_clients
            .values()
            .map(|(_, bytes)| *bytes)
            .chain(self.relay_identities.values().map(|(_, bytes)| *bytes))
            .sum()
    }
    pub fn update_relay_interests(
        &mut self,
        snapshot: v5::SubscriptionSnapshot,
        now_ms: u64,
    ) -> Result<RelayInterestDelta, ProtocolError> {
        self.time(now_ms)?;
        if self.phase != Phase::Established
            || self.config.local_role != v5::PeerRole::Agent
            || self.config.peer_role != v5::PeerRole::Relay
        {
            return Err(ProtocolError::Direction);
        }
        if snapshot.client_id.is_empty()
            || snapshot.session_ids.iter().any(String::is_empty)
            || snapshot.session_ids.iter().collect::<BTreeSet<_>>().len()
                != snapshot.session_ids.len()
        {
            return Err(ProtocolError::Malformed);
        }
        let before = self
            .relay_clients
            .values()
            .flat_map(|(entry, _)| entry.session_ids.iter().map(String::as_str))
            .collect::<BTreeSet<_>>();
        let after = self
            .relay_clients
            .iter()
            .filter(|(id, _)| *id != &snapshot.client_id)
            .flat_map(|(_, (entry, _))| entry.session_ids.iter().map(String::as_str))
            .chain(snapshot.session_ids.iter().map(String::as_str))
            .collect::<BTreeSet<_>>();
        if snapshot.session_ids.len() > limits::SUBSCRIPTIONS as usize
            || after.len() > limits::SUBSCRIPTIONS as usize
            || (!snapshot.session_ids.is_empty()
                && !self.relay_clients.contains_key(&snapshot.client_id)
                && self.relay_clients.len() >= limits::RELAY_PEERS as usize)
            || snapshot.encoded_len() as u64 > limits::SERVER_FRAME_BYTES
        {
            return Err(ProtocolError::Limit);
        }
        let delta = RelayInterestDelta {
            added: after
                .difference(&before)
                .map(|id| (*id).to_string())
                .collect(),
            removed: before
                .difference(&after)
                .map(|id| (*id).to_string())
                .collect(),
        };
        let bytes = snapshot.encoded_len() as u64;
        if !snapshot.session_ids.is_empty() && !self.reserve(bytes) {
            return Err(ProtocolError::Limit);
        }
        let previous = if snapshot.session_ids.is_empty() {
            self.relay_clients.remove(&snapshot.client_id)
        } else {
            self.relay_clients
                .insert(snapshot.client_id.clone(), (snapshot, bytes))
        };
        if let Some((_, bytes)) = previous {
            self.release(bytes)?;
        }
        for session in &delta.removed {
            if let Some((id, bytes)) = self.relay_identities.remove(session) {
                self.release(bytes)?;
                self.release_subscription(&id, Direction::Send)?;
            }
        }
        Ok(delta)
    }
    pub fn release_relay_client(
        &mut self,
        client_id: &str,
        now_ms: u64,
    ) -> Result<RelayInterestDelta, ProtocolError> {
        self.update_relay_interests(
            v5::SubscriptionSnapshot {
                client_id: client_id.into(),
                session_ids: Vec::new(),
            },
            now_ms,
        )
    }
    pub fn register_relay_interest(
        &mut self,
        session_id: String,
        subscription_id: String,
        source_epoch: String,
        now_ms: u64,
    ) -> Result<(), ProtocolError> {
        self.time(now_ms)?;
        if self.phase != Phase::Established
            || self.config.local_role != v5::PeerRole::Agent
            || self.config.peer_role != v5::PeerRole::Relay
            || subscription_id.is_empty()
            || source_epoch.is_empty()
            || !self
                .relay_clients
                .values()
                .any(|(entry, _)| entry.session_ids.contains(&session_id))
            || self.relay_identities.contains_key(&session_id)
            || self.sending_subscriptions.contains_key(&subscription_id)
        {
            return Err(ProtocolError::Malformed);
        }
        if self.sending_subscriptions.len() >= limits::SUBSCRIPTIONS as usize {
            return Err(ProtocolError::Limit);
        }
        let bytes = (session_id.len() + subscription_id.len() + source_epoch.len()) as u64;
        if bytes > limits::SERVER_FRAME_BYTES || !self.reserve(bytes) {
            return Err(ProtocolError::Limit);
        }
        let Some(descriptor) = self
            .descriptors
            .iter()
            .find(|descriptor| descriptor.diagnostic_name == "event.subscribe")
        else {
            self.release(bytes)?;
            return Err(ProtocolError::Unknown);
        };
        self.sending_subscriptions.insert(
            subscription_id.clone(),
            Subscription {
                event_types: descriptor.event_types.clone(),
                scope: v5::Scope {
                    target: Some(v5::scope::Target::Session(session_id.clone())),
                },
                source_epoch: Some(source_epoch),
                hydration: None,
                bytes: 0,
                events: 0,
                invalidated: false,
                ending: false,
                resync_required: false,
                is_log: false,
            },
        );
        self.relay_identities
            .insert(session_id, (subscription_id, bytes));
        Ok(())
    }
    pub fn stats(&self) -> Stats {
        Stats {
            dropped_transfers: self.dropped_transfers,
            oversized_invalidations: self.oversized_invalidations,
            retained_bytes: self.owned_charge,
            admitted_bytes: self.admissions.values().map(|value| value.0).sum(),
            prepared_bytes: self.prepared.as_ref().map_or(0, |value| value.bytes),
            queued_bytes: self.queued_bytes,
            handed_bytes: std::array::from_fn(|index| self.total_handed_bytes(index)),
            received_bytes: std::array::from_fn(|index| self.total_received_charge(index)),
            hydration_bytes: self
                .subscriptions
                .values()
                .map(|subscription| subscription.bytes)
                .sum(),
            reassembly_reserved_bytes: if self.config.local_role == v5::PeerRole::Relay {
                0
            } else {
                self.transfers
                    .values()
                    .map(|transfer| transfer.start.byte_count)
                    .sum()
            },
            reassembly_received_bytes: self
                .transfers
                .values()
                .map(|transfer| transfer.bytes.len() as u64)
                .sum(),
            pending_requests: self.requests.len()
                + self.incoming.len()
                + self.awaiting_subscription.len(),
            subscriptions: self.subscriptions.len(),
        }
    }

    pub fn revoke(&mut self, code: u16) -> Result<Vec<Decision>, ProtocolError> {
        if code != 4401 && code != 4403 {
            return Err(ProtocolError::Malformed);
        }
        let mut decisions = self.close(ProtocolError::Direction);
        if let Some(Decision::Closed(close)) = decisions.last_mut() {
            close.code = code;
        }
        Ok(decisions)
    }

    pub fn replace_authority(
        &mut self,
        sessions: BTreeSet<String>,
        workspaces: BTreeSet<String>,
    ) -> Vec<Decision> {
        self.config.authorized_sessions = sessions;
        self.config.authorized_workspaces = workspaces;
        if self.config.local_role != v5::PeerRole::RemoteClient
            && self.config.peer_role != v5::PeerRole::RemoteClient
        {
            return Vec::new();
        }
        let invalid = self
            .requests
            .iter()
            .filter(|(_, pending)| !self.authorized(&pending.scope))
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        let mut decisions = Vec::new();
        for id in invalid {
            if let Some(pending) = self.requests.remove(&id) {
                if self.release(pending.asset_charge).is_err() {
                    return self.close(ProtocolError::Limit);
                }
                if self.remove_output(&id, None).is_err() {
                    return self.close(ProtocolError::Limit);
                }
                let transfers = self
                    .transfers
                    .iter()
                    .filter(|(_, transfer)| transfer.start.request_id == id)
                    .map(|(id, _)| id.clone())
                    .collect::<Vec<_>>();
                for transfer_id in transfers {
                    if let Some(transfer) = self.transfers.remove(&transfer_id)
                        && self.config.local_role != v5::PeerRole::Relay
                        && self
                            .release(transfer.start.byte_count + transfer.asset_charge)
                            .is_err()
                    {
                        return self.close(ProtocolError::Limit);
                    }
                }
                decisions.push(Decision::Settled {
                    request_id: id,
                    outcome: if pending.sent {
                        Outcome::Unknown
                    } else {
                        Outcome::Unsent
                    },
                });
            }
        }
        let invalid = self
            .incoming
            .iter()
            .filter(|(_, pending)| !self.authorized(&pending.scope))
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in invalid {
            let cancel = v5::Cancel {
                target: Some(v5::cancel::Target::RequestId(id)),
            };
            match self.cancel_incoming(&cancel) {
                Ok(cancelled) => decisions.extend(cancelled),
                Err(error) => return self.close(error),
            }
        }
        let invalid = self
            .subscriptions
            .iter()
            .filter(|(_, subscription)| !self.authorized(&subscription.scope))
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in invalid {
            if self.clear_hydration(&id).is_err() {
                return self.close(ProtocolError::Limit);
            }
            if let Some(subscription) = self.subscriptions.remove(&id) {
                decisions.push(Decision::Resync(v5::ResyncRequired {
                    scope: subscription.scope,
                    source_epoch: subscription.source_epoch.unwrap_or_default(),
                    message_id: None,
                }));
            }
        }
        self.awaiting_subscription
            .retain(|_, pending| match &pending.scope.target {
                Some(v5::scope::Target::Session(session)) => {
                    self.config.authorized_sessions.contains(session)
                }
                Some(v5::scope::Target::Workspace(workspace)) => {
                    self.config.authorized_workspaces.contains(workspace)
                }
                Some(v5::scope::Target::Machine(_)) => true,
                _ => false,
            });
        decisions
    }
    pub fn request(
        &mut self,
        operation_id: u32,
        scope: v5::Scope,
        payload: Vec<u8>,
        reserve_bytes: u64,
        now_ms: u64,
    ) -> Result<String, ProtocolError> {
        self.time(now_ms)?;
        let descriptor = self.descriptor(operation_id)?;
        self.request_contract(descriptor, &scope, &payload, self.config.local_role)?;
        if self.requests.len() + self.awaiting_subscription.len() + self.pending_cancels
            >= limits::PENDING_REQUESTS as usize
        {
            return Err(ProtocolError::Limit);
        }
        let next = self
            .next_request
            .checked_add(1)
            .ok_or(ProtocolError::Limit)?;
        let request_id = self.next_request.to_string();
        self.queue_reserved(
            v5::frame::Body::Request(v5::Request {
                request_id: request_id.clone(),
                operation_id,
                scope: scope.clone(),
                payload,
            }),
            reserve_bytes,
            self.now,
        )?;
        self.requests.insert(
            request_id.clone(),
            Pending {
                operation_id,
                scope,
                sent: false,
                ..Default::default()
            },
        );
        self.next_request = next;
        Ok(request_id)
    }

    pub fn cancel_request(
        &mut self,
        request_id: &str,
        now_ms: u64,
    ) -> Result<Vec<Decision>, ProtocolError> {
        self.time(now_ms)?;
        let Some(pending) = self.requests.get(request_id) else {
            return Ok(Vec::new());
        };
        let sent = pending.sent;
        if sent {
            self.enqueue_control(v5::control::Kind::Cancel(v5::Cancel {
                target: Some(v5::cancel::Target::RequestId(request_id.into())),
            }))?;
            self.pending_cancels += 1;
        }
        if let Some(pending) = self.requests.remove(request_id) {
            self.release(pending.asset_charge)?;
        }
        self.remove_output(request_id, None)?;
        let ids = self
            .transfers
            .iter()
            .filter(|(_, transfer)| transfer.start.request_id == request_id)
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in ids {
            if let Some(transfer) = self.transfers.remove(&id)
                && self.config.local_role != v5::PeerRole::Relay
            {
                self.release(transfer.start.byte_count + transfer.asset_charge)?;
            }
        }
        Ok(vec![Decision::Settled {
            request_id: request_id.into(),
            outcome: if sent {
                Outcome::Unknown
            } else {
                Outcome::Unsent
            },
        }])
    }

    pub fn respond(
        &mut self,
        result: v5::Result,
        reserve_bytes: u64,
        now_ms: u64,
    ) -> Result<(), ProtocolError> {
        self.time(now_ms)?;
        let pending = self
            .incoming
            .get(&result.request_id)
            .ok_or(ProtocolError::Unknown)?;
        self.result_contract(&result, pending.operation_id)?;
        if matches!(result.outcome, Some(v5::result::Outcome::AssetMetadata(_)))
            && pending.asset_count.is_some()
        {
            return Err(ProtocolError::Malformed);
        }
        if self.queues[0].iter().any(|queued| matches!(&queued.frame.body, Some(v5::frame::Body::Result(existing)) if existing.request_id == result.request_id)) || self.outgoing_transfers.values().any(|transfer| transfer.start.request_id == result.request_id) { return Err(ProtocolError::Malformed); }
        let request_id = result.request_id.clone();
        let count = match &result.outcome {
            Some(v5::result::Outcome::AssetMetadata(metadata)) => Some(metadata.byte_count),
            _ => None,
        };
        self.queue_reserved(v5::frame::Body::Result(result), reserve_bytes, self.now)?;
        if let Some(count) = count {
            self.incoming
                .get_mut(&request_id)
                .ok_or(ProtocolError::Unknown)?
                .asset_count = Some(count);
        }
        Ok(())
    }

    pub fn enqueue(
        &mut self,
        body: v5::frame::Body,
        reserve_bytes: u64,
        now_ms: u64,
    ) -> Result<(), ProtocolError> {
        self.time(now_ms)?;
        let class = classify(&body);
        match &body {
            v5::frame::Body::StreamEnd(end) => {
                let error = if !boundary::allowed(&body, self.config.local_role)? {
                    Some(ProtocolError::Direction)
                } else if self
                    .sending_subscriptions
                    .get(&end.subscription_id)
                    .is_none_or(|subscription| subscription.ending)
                {
                    Some(ProtocolError::Malformed)
                } else {
                    None
                };
                if let Some(error) = error {
                    let decisions = self.close(error);
                    self.notifications.extend(decisions);
                    return Err(error);
                }
            }
            v5::frame::Body::BulkStart(start) => self.bulk_contract(start, false)?,
            v5::frame::Body::BulkPiece(piece) => self.piece_contract(piece, false)?,
            v5::frame::Body::BulkEnd(end) => self.end_contract(end, false)?,
            v5::frame::Body::Result(result) => {
                return self.respond(result.clone(), reserve_bytes, now_ms);
            }
            v5::frame::Body::EventBatch(_) => {
                let decisions = self.close(ProtocolError::Malformed);
                self.notifications.extend(decisions);
                return Err(ProtocolError::Malformed);
            }
            v5::frame::Body::Control(control)
                if control.kind.as_ref().is_some_and(|kind| {
                    !matches!(
                        kind,
                        v5::control::Kind::Ping(_)
                            | v5::control::Kind::Pong(_)
                            | v5::control::Kind::Credit(_)
                            | v5::control::Kind::Cancel(_)
                    )
                }) => {}
            _ => return Err(ProtocolError::Direction),
        }
        self.queue_reserved(body, reserve_bytes, self.now)?;
        if let Some(v5::frame::Body::StreamEnd(end)) = self.queues[class]
            .back()
            .and_then(|record| record.frame.body.as_ref())
        {
            let id = end.subscription_id.clone();
            self.sending_subscriptions
                .get_mut(&id)
                .ok_or(ProtocolError::Malformed)?
                .ending = true;
            self.queues[1].iter_mut().filter(|record| matches!(&record.frame.body, Some(v5::frame::Body::EventBatch(batch)) if batch.subscription_id == id)).for_each(|record| record.ready_at = self.now);
        }
        match self.queues[class]
            .back()
            .and_then(|queued| queued.frame.body.as_ref())
        {
            Some(v5::frame::Body::BulkStart(start)) => {
                self.outgoing_transfers.insert(
                    start.transfer_id.clone(),
                    Transfer {
                        start: start.clone(),
                        index: 0,
                        received: 0,
                        bytes: Rc::new(Vec::new()),
                        complete: false,
                        started: false,
                        handed_pieces: 0,
                        asset_metadata: None,
                        asset_charge: 0,
                    },
                );
            }
            Some(v5::frame::Body::BulkPiece(piece)) => {
                let transfer = self
                    .outgoing_transfers
                    .get_mut(&piece.transfer_id)
                    .ok_or(ProtocolError::Unknown)?;
                transfer.index += 1;
                transfer.received += piece.data.len() as u64;
            }
            _ => (),
        }
        Ok(())
    }

    pub fn accept_subscription(
        &mut self,
        request_id: &str,
        subscription_id: String,
        scope: v5::Scope,
        now_ms: u64,
        direction: Direction,
        canonical_source_epoch: Option<String>,
    ) -> Result<(), ProtocolError> {
        let result = self.register_subscription(
            request_id,
            subscription_id,
            scope,
            now_ms,
            SubscriptionRegistration::Active {
                direction,
                canonical_source_epoch,
            },
        );
        if let Err(error) = result {
            if matches!(error, ProtocolError::Unknown | ProtocolError::Limit) {
                return Err(error);
            }
            let decisions = self.close(error);
            self.notifications.extend(decisions);
            return Err(error);
        }
        result
    }

    pub fn accept_subscription_for_end(
        &mut self,
        request_id: &str,
        subscription_id: String,
        scope: v5::Scope,
        now_ms: u64,
    ) -> Result<(), ProtocolError> {
        self.register_subscription(
            request_id,
            subscription_id,
            scope,
            now_ms,
            SubscriptionRegistration::Ending,
        )
    }

    fn register_subscription(
        &mut self,
        request_id: &str,
        subscription_id: String,
        scope: v5::Scope,
        now_ms: u64,
        registration: SubscriptionRegistration,
    ) -> Result<(), ProtocolError> {
        self.time(now_ms)?;
        if self.phase != Phase::Established {
            return Err(ProtocolError::Closed);
        }
        let (direction, canonical_source_epoch, ending_only) = match registration {
            SubscriptionRegistration::Active {
                direction,
                canonical_source_epoch,
            } => (direction, canonical_source_epoch, false),
            SubscriptionRegistration::Ending => (Direction::Send, None, true),
        };
        let key = if direction == Direction::Receive {
            request_id.to_owned()
        } else {
            format!("sent:{request_id}")
        };
        let pending = self
            .awaiting_subscription
            .get(&key)
            .ok_or(ProtocolError::Unknown)?;
        let subscriptions = if direction == Direction::Receive {
            &self.subscriptions
        } else {
            &self.sending_subscriptions
        };
        if subscription_id.is_empty()
            || !matches!(
                scope.target,
                Some(
                    v5::scope::Target::Machine(_)
                        | v5::scope::Target::Session(_)
                        | v5::scope::Target::Global(_)
                )
            )
            || (matches!(
                pending.scope.target,
                Some(v5::scope::Target::Session(_) | v5::scope::Target::Machine(_))
            ) || matches!(scope.target, Some(v5::scope::Target::Machine(_))))
                && scope != pending.scope
        {
            return Err(ProtocolError::Malformed);
        }
        if (self.config.local_role == v5::PeerRole::RemoteClient
            || self.config.peer_role == v5::PeerRole::RemoteClient)
            && !matches!(
                scope.target,
                Some(v5::scope::Target::Session(_) | v5::scope::Target::Machine(_))
            )
        {
            return Err(ProtocolError::Direction);
        }
        if self.config.local_role == v5::PeerRole::Relay
            && canonical_source_epoch.as_ref().is_none_or(String::is_empty)
        {
            return Err(ProtocolError::Direction);
        }
        let descriptor = self.descriptor(pending.operation_id)?;
        let event_types = descriptor.event_types.clone();
        let is_log = descriptor.diagnostic_name == "session.log";
        if let Some(existing) = subscriptions.get(&subscription_id) {
            if canonical_source_epoch.as_ref().is_none_or(String::is_empty)
                || !(self.config.local_role == v5::PeerRole::Relay
                    || self.config.local_role == v5::PeerRole::Agent
                        && direction == Direction::Send)
                || existing.scope != scope
                || existing.source_epoch != canonical_source_epoch
                || existing.is_log != is_log
                || existing.event_types.len() != event_types.len()
                || !existing
                    .event_types
                    .iter()
                    .all(|kind| event_types.contains(kind))
            {
                return Err(ProtocolError::Malformed);
            }
            self.awaiting_subscription.remove(&key);
            return Ok(());
        }
        if !ending_only && subscriptions.len() >= limits::SUBSCRIPTIONS as usize {
            return Err(ProtocolError::Limit);
        }
        self.awaiting_subscription.remove(&key);
        let source_epoch =
            Some(canonical_source_epoch.unwrap_or_else(|| self.source_epoch.clone()));
        let subscriptions = if direction == Direction::Receive {
            &mut self.subscriptions
        } else {
            &mut self.sending_subscriptions
        };
        subscriptions.insert(
            subscription_id,
            Subscription {
                event_types,
                scope,
                source_epoch,
                hydration: None,
                bytes: 0,
                events: 0,
                invalidated: false,
                ending: false,
                resync_required: false,
                is_log,
            },
        );
        Ok(())
    }

    pub fn begin_hydration(&mut self, subscription_id: &str) -> Result<(), ProtocolError> {
        self.clear_hydration(subscription_id)?;
        let subscription = self
            .subscriptions
            .get_mut(subscription_id)
            .ok_or(ProtocolError::Unknown)?;
        subscription.hydration = Some(VecDeque::new());
        subscription.invalidated = false;
        Ok(())
    }

    pub fn complete_hydration(
        &mut self,
        subscription_id: &str,
        canonical_source_epoch: String,
        now_ms: u64,
    ) -> Result<Vec<Decision>, ProtocolError> {
        self.time(now_ms)?;
        if canonical_source_epoch.is_empty() {
            return Err(ProtocolError::Epoch);
        }
        let subscription = self
            .subscriptions
            .get_mut(subscription_id)
            .ok_or(ProtocolError::Unknown)?;
        let batches = subscription
            .hydration
            .take()
            .ok_or(ProtocolError::Malformed)?;
        subscription.bytes = 0;
        subscription.events = 0;
        subscription.source_epoch = Some(canonical_source_epoch.clone());
        let scope = subscription.scope.clone();
        let released = batches.iter().map(|record| record.1).sum();
        let decisions = batches
            .into_iter()
            .map(|(batch, _)| {
                if batch.source_epoch == canonical_source_epoch {
                    return Decision::Events(batch);
                }
                Decision::Resync(v5::ResyncRequired {
                    scope: scope.clone(),
                    source_epoch: batch.source_epoch,
                    message_id: None,
                })
            })
            .collect::<Vec<_>>();
        let decisions = if subscription.invalidated {
            vec![Decision::Resync(v5::ResyncRequired {
                scope,
                source_epoch: canonical_source_epoch,
                message_id: None,
            })]
        } else {
            decisions
        };
        subscription.resync_required = decisions
            .iter()
            .any(|decision| matches!(decision, Decision::Resync(_)));
        self.release(released)?;
        Ok(decisions)
    }

    /// Releases a successful EVENTS Result this receiver will not register. The producer still owns
    /// `subscription_id`, so its later batches are dropped and its one StreamEnd retires the identity
    /// instead of failing the connection.
    pub fn abandon_subscription(&mut self, request_id: &str, subscription_id: Option<&str>) {
        let Some(pending) = self.awaiting_subscription.remove(request_id) else {
            return;
        };
        let Some(subscription_id) =
            subscription_id.filter(|id| !self.subscriptions.contains_key(*id))
        else {
            return;
        };
        let is_log = self
            .descriptor(pending.operation_id)
            .is_ok_and(|descriptor| descriptor.diagnostic_name == "session.log");
        self.abandoned.push_back(Abandoned {
            subscription_id: subscription_id.to_owned(),
            scope: pending.scope,
            is_log,
        });
        if self.abandoned.len() > limits::SUBSCRIPTIONS as usize {
            self.abandoned.pop_front();
        }
    }

    fn abandoned(&self, subscription_id: &str) -> Option<&Abandoned> {
        self.abandoned
            .iter()
            .find(|entry| entry.subscription_id == subscription_id)
    }

    pub fn release_subscription(
        &mut self,
        subscription_id: &str,
        direction: Direction,
    ) -> Result<bool, ProtocolError> {
        if direction == Direction::Receive {
            if !self.subscriptions.contains_key(subscription_id) {
                return Ok(false);
            }
            self.clear_hydration(subscription_id)?;
            return Ok(self.subscriptions.remove(subscription_id).is_some());
        }
        let existed = self.sending_subscriptions.remove(subscription_id).is_some();
        let identities = self
            .relay_identities
            .iter()
            .filter(|(_, (id, _))| id == subscription_id)
            .map(|(session, _)| session.clone())
            .collect::<Vec<_>>();
        for session in identities {
            if let Some((_, bytes)) = self.relay_identities.remove(&session) {
                self.release(bytes)?;
            }
        }
        let tickets = self.queues[1].iter().filter(|record| matches!(&record.frame.body, Some(v5::frame::Body::EventBatch(batch)) if batch.subscription_id == subscription_id)).filter_map(|record| record.ticket).chain(self.prepared.as_ref().filter(|record| record.subscription_id.as_deref() == Some(subscription_id)).and_then(|record| record.ticket)).collect::<Vec<_>>();
        for ticket in tickets {
            if self.forwarded_tickets.remove(&ticket) {
                self.notifications.push(Decision::EventBatchReleased {
                    ticket,
                    consumed: false,
                });
            }
        }
        let mut released = self.queues[1]
            .iter()
            .filter(|record| match &record.frame.body {
                Some(v5::frame::Body::EventBatch(batch)) => {
                    batch.subscription_id == subscription_id
                }
                Some(v5::frame::Body::StreamEnd(end)) => end.subscription_id == subscription_id,
                _ => false,
            })
            .map(|record| record.bytes)
            .sum::<u64>();
        self.queues[1].retain(|record| match &record.frame.body {
            Some(v5::frame::Body::EventBatch(batch)) => batch.subscription_id != subscription_id,
            Some(v5::frame::Body::StreamEnd(end)) => end.subscription_id != subscription_id,
            _ => true,
        });
        if self
            .prepared
            .as_ref()
            .is_some_and(|record| record.subscription_id.as_deref() == Some(subscription_id))
        {
            released += self.prepared.take().ok_or(ProtocolError::Unknown)?.bytes;
        }
        self.queued_bytes[1] -= released;
        self.release(released)?;
        Ok(existed)
    }
    pub fn cancel_transfer(
        &mut self,
        transfer_id: &str,
        now_ms: u64,
    ) -> Result<Vec<Decision>, ProtocolError> {
        self.time(now_ms)?;
        if let Some(transfer) = self.transfers.get(transfer_id) {
            if transfer.complete {
                self.release_bulk(transfer_id)?;
                return Ok(Vec::new());
            }
            let request_id = transfer.start.request_id.clone();
            let transfer = self
                .transfers
                .remove(transfer_id)
                .ok_or(ProtocolError::Unknown)?;
            if self.config.local_role != v5::PeerRole::Relay {
                self.release(transfer.start.byte_count + transfer.asset_charge)?;
            }
            self.requests.remove(&request_id);
            self.pending_cancels += 1;
            self.deferred_cancels.push_back(transfer_id.to_owned());
            let mut decisions = Vec::new();
            if let Err(error) = self.flush_transfer_cancels() {
                decisions.extend(self.close(error));
            }
            decisions.push(Decision::Settled {
                request_id,
                outcome: Outcome::Unknown,
            });
            return Ok(decisions);
        }
        if self.outgoing_transfers.contains_key(transfer_id) {
            return self.cancel_incoming(&v5::Cancel {
                target: Some(v5::cancel::Target::TransferId(transfer_id.into())),
            });
        }
        Ok(Vec::new())
    }
    pub fn forward_event_batch(
        &mut self,
        batch: v5::EventBatch,
        now_ms: u64,
    ) -> Result<u64, ProtocolError> {
        self.time(now_ms)?;
        if self.phase != Phase::Established
            || self.config.local_role != v5::PeerRole::Relay
            || self.config.peer_role != v5::PeerRole::RemoteClient
        {
            return Err(ProtocolError::Direction);
        }
        let subscription = self
            .sending_subscriptions
            .get(&batch.subscription_id)
            .ok_or(ProtocolError::Malformed)?;
        if subscription.scope != batch.scope
            || subscription.source_epoch.as_deref() != Some(batch.source_epoch.as_str())
            || !self.authorized(&batch.scope)
        {
            return Err(ProtocolError::Direction);
        }
        self.valid_events(&batch, Direction::Send)?;
        let bytes = event_reservation_bytes(&batch, &self.epoch)?;
        self.queue_reserved(v5::frame::Body::EventBatch(batch), bytes, self.now)?;
        let ticket = self.queues[1]
            .back()
            .and_then(|record| record.ticket)
            .ok_or(ProtocolError::Unknown)?;
        self.forwarded_tickets.insert(ticket);
        Ok(ticket)
    }
    pub fn enqueue_event(
        &mut self,
        event: v5::EventRecord,
        metadata: EventMetadata,
        now_ms: u64,
    ) -> Result<(), ProtocolError> {
        self.time(now_ms)?;
        let subscription = self
            .sending_subscriptions
            .get(&metadata.subscription_id)
            .ok_or(ProtocolError::Direction)?;
        if subscription.ending
            || subscription.scope != metadata.scope
            || metadata.source_epoch.is_empty()
        {
            return Err(ProtocolError::Direction);
        }
        let is_log = subscription.is_log;
        self.queues[1].iter_mut().filter(|record| matches!(&record.frame.body, Some(v5::frame::Body::EventBatch(previous)) if previous.scope == metadata.scope && previous.subscription_id != metadata.subscription_id)).for_each(|record| record.ready_at = self.now);
        let mut batch = v5::EventBatch {
            subscription_id: metadata.subscription_id.clone(),
            scope: metadata.scope.clone(),
            source_epoch: metadata.source_epoch.clone(),
            events: vec![event],
        };
        let reserve_bytes = event_reservation_bytes(&batch, &self.epoch)?;
        let cap = limits::EVENT_BATCH_BYTES.min(if self.config.tracks {
            self.track_window_cap(1)
        } else {
            self.config.budgets.event_window_bytes
        });
        if reserve_bytes <= cap && reserve_bytes > self.config.budgets.event_queue_bytes {
            return Err(ProtocolError::UnsupportedVariant);
        }
        let ready_at = self.now.saturating_add(match metadata.priority {
            v5::PriorityMode::Interactive => self.config.budgets.interactive_coalesce_ms,
            v5::PriorityMode::Background => self.config.budgets.background_coalesce_ms,
        });
        let batch_priority = if self.config.tracks {
            event_batch_priority(&batch, is_log)
        } else {
            0
        };
        if reserve_bytes <= cap {
            self.valid_events(&batch, Direction::Send)?;
            let open = self.queues[1].iter().position(|record| {
                record.ready_at > self.now
                    && (!self.config.tracks || record.priority == batch_priority)
                    && matches!(
                        &record.frame.body,
                        Some(v5::frame::Body::EventBatch(previous))
                            if previous.subscription_id == batch.subscription_id
                                && previous.scope == batch.scope
                                && previous.events.len() < limits::EVENT_BATCH_COUNT as usize
                    )
            });
            if let Some(position) = open {
                let previous = match &self.queues[1][position].frame.body {
                    Some(v5::frame::Body::EventBatch(previous)) => previous,
                    _ => return Err(ProtocolError::Malformed),
                };
                let bytes =
                    events::merged_reservation_bytes(previous, &batch.events[0], &self.epoch)?;
                if previous.source_epoch == batch.source_epoch && bytes <= cap {
                    let extra = bytes - self.queues[1][position].bytes;
                    if self.queued_bytes[1] + extra > self.config.budgets.event_queue_bytes
                        || self.queued_event_count() + 1 > self.config.budgets.event_queue_count
                        || self.config.peer_role == v5::PeerRole::RemoteClient
                            && self.relay_delivery_bytes() + extra
                                > self.config.budgets.relay_peer_bytes
                    {
                        return Err(ProtocolError::Limit);
                    }
                    let ticket = self
                        .event_ticket
                        .checked_add(1)
                        .ok_or(ProtocolError::Limit)?;
                    if !self.reserve(extra) {
                        return Err(ProtocolError::Limit);
                    }
                    self.event_ticket = ticket;
                    let record = &mut self.queues[1][position];
                    if let Some(v5::frame::Body::EventBatch(previous)) = &mut record.frame.body {
                        previous.events.push(batch.events.remove(0));
                        record.ready_at = if previous.events.len()
                            == limits::EVENT_BATCH_COUNT as usize
                            || bytes == cap
                        {
                            self.now
                        } else {
                            record.ready_at.min(ready_at)
                        };
                    }
                    record.bytes = bytes;
                    record.ticket = Some(ticket);
                    self.queued_bytes[1] += extra;
                    return Ok(());
                }
                self.queues[1][position].ready_at = self.now;
            }
            self.sending_subscriptions
                .get_mut(&metadata.subscription_id)
                .ok_or(ProtocolError::Unknown)?
                .source_epoch = Some(metadata.source_epoch);
            self.queue_reserved(
                v5::frame::Body::EventBatch(batch),
                reserve_bytes,
                if reserve_bytes == cap {
                    self.now
                } else {
                    ready_at
                },
            )?;
            return Ok(());
        }
        if is_log {
            return Err(ProtocolError::UnsupportedVariant);
        }
        let resync_reserve_bytes = events::resync_reservation_bytes(
            &metadata.scope,
            &metadata.source_epoch,
            metadata.message_id.as_deref(),
            &self.epoch,
        )?;
        let key = match &metadata.scope.target {
            Some(v5::scope::Target::Session(session)) => session.clone(),
            _ => metadata.subscription_id,
        };
        for record in &mut self.queues[1] {
            if record.event_key.as_deref() == Some(key.as_str()) {
                record.ready_at = self.now;
            }
        }
        let result = self.queue_reserved(
            v5::frame::Body::Control(v5::Control {
                kind: Some(v5::control::Kind::ResyncRequired(v5::ResyncRequired {
                    scope: metadata.scope,
                    source_epoch: metadata.source_epoch,
                    message_id: metadata.message_id,
                })),
            }),
            resync_reserve_bytes,
            self.now,
        );
        if let Err(error) = result {
            let decisions = self.close(error);
            self.notifications.extend(decisions);
            return Err(error);
        }
        let marker = self.queues[0].back_mut().ok_or(ProtocolError::Unknown)?;
        marker.event_fence = Some(self.event_ticket);
        marker.event_key = Some(key);
        self.oversized_invalidations = self.oversized_invalidations.saturating_add(1);
        Ok(())
    }
    pub fn new(
        config: Config,
        descriptors: Vec<v5::OperationDescriptor>,
        now_ms: u64,
    ) -> Result<Self, ProtocolError> {
        let mut ids = BTreeSet::new();
        for descriptor in &descriptors {
            if descriptor.operation_id == 0 || !ids.insert(descriptor.operation_id) {
                return Err(ProtocolError::Malformed);
            }
        }
        let (client, server) = if matches!(
            config.local_role,
            v5::PeerRole::LocalClient | v5::PeerRole::RemoteClient | v5::PeerRole::Agent
        ) {
            (config.local_role, config.peer_role)
        } else {
            (config.peer_role, config.local_role)
        };
        if !(client == v5::PeerRole::LocalClient && server == v5::PeerRole::Server
            || matches!(client, v5::PeerRole::RemoteClient | v5::PeerRole::Agent)
                && server == v5::PeerRole::Relay)
        {
            return Err(ProtocolError::Direction);
        }
        let windows = [
            config.budgets.normal_window_bytes,
            config.budgets.event_window_bytes,
            config.budgets.bulk_window_bytes,
            config.budgets.tiny_queue_bytes,
        ];
        let reservation = match &config.reservation {
            Some(reservation) => reservation.clone(),
            None => {
                let total = [
                    config.budgets.normal_window_bytes,
                    config.budgets.normal_queue_bytes,
                    config.budgets.event_window_bytes,
                    config.budgets.event_queue_bytes,
                    config.budgets.bulk_window_bytes,
                    config.budgets.bulk_window_bytes,
                    config.budgets.tiny_queue_bytes,
                    config.budgets.tiny_queue_bytes,
                    limits::HANDSHAKE_RETAINED_BYTES,
                    limits::BULK_MESSAGE_BYTES,
                ]
                .into_iter()
                .try_fold(0u64, u64::checked_add)
                .ok_or(ProtocolError::Limit)?;
                Rc::new(RefCell::new(ReservationBudget::new(total)?))
            }
        };
        Ok(Self {
            deadline: now_ms.saturating_add(limits::HANDSHAKE_TIMEOUT_MS),
            pong_timeout_ms: config.budgets.delivery_timeout_ms,
            config,
            reservation,
            descriptors,
            owner: Rc::new(()),
            owned_charge: 0,
            authority_version: 0,
            next_token: 1,
            admissions: BTreeMap::new(),
            prepared: None,
            notifications: Vec::new(),
            hello_handed: false,
            ready_handed: false,
            now: now_ms,
            phase: Phase::Initial,
            close_cause: None,
            epoch: String::new(),
            source_epoch: String::new(),
            send: windows.map(Ledger::new),
            receive: std::array::from_fn(|_| ReceiveLedger::default()),
            track_send: BTreeMap::new(),
            event_capacity: None,
            track_receive: BTreeMap::new(),
            queues: std::array::from_fn(|_| VecDeque::new()),
            queued_bytes: [0; 4],
            requests: BTreeMap::new(),
            incoming: BTreeMap::new(),
            next_request: 1,
            pending_cancels: 0,
            deferred_cancels: VecDeque::new(),
            read_streak: 0,
            request_turns: RequestTurns::default(),
            subscriptions: BTreeMap::new(),
            awaiting_subscription: BTreeMap::new(),
            abandoned: VecDeque::new(),
            sending_subscriptions: BTreeMap::new(),
            relay_clients: BTreeMap::new(),
            relay_identities: BTreeMap::new(),
            forwarded_tickets: BTreeSet::new(),
            resync_fences: BTreeMap::new(),
            event_ticket: 0,
            queue_order: 0,
            handed_events: BTreeMap::new(),
            oversized_invalidations: 0,
            dropped_transfers: 0,
            transfers: BTreeMap::new(),
            outgoing_transfers: BTreeMap::new(),
            ping: None,
            next_ping: 1,
            last_ping: None,
            last_inbound: None,
            ping_timeout_backlog: None,
            peer_ping: None,
            pending_pong: None,
            tiny_rates: std::array::from_fn(|_| VecDeque::new()),
            normal_rates: std::array::from_fn(|_| VecDeque::new()),
            event_rotation: None,
            bulk_rotation: None,
            event_weight: 0,
            track_rotations: [None, None, None, None],
            data_turn: 0,
            transfer_abort_enabled: false,
            transfer_abort: false,
        })
    }

    pub fn start(&mut self, now_ms: u64) -> Result<Vec<Decision>, ProtocolError> {
        self.time(now_ms)?;
        if self.phase != Phase::Initial || !self.initiator() {
            return Err(ProtocolError::Direction);
        }
        let frame = handshake(
            v5::frame::Body::Hello(v5::Hello {
                revision: 5,
                contract_digest: digest(),
                role: self.config.local_role as i32,
                receive_windows: self.windows(),
                capabilities: self
                    .offers_transfer_abort()
                    .then_some(v5::PeerCapabilities {
                        transfer_abort: Some(true),
                    }),
            }),
            None,
        );
        self.queue_handshake(frame)?;
        self.phase = Phase::Hello;
        self.deadline = self.now.saturating_add(limits::HANDSHAKE_TIMEOUT_MS);
        Ok(Vec::new())
    }

    fn receive_reserved(
        &mut self,
        frame: v5::Frame,
        encoded_bytes: u64,
        now_ms: u64,
    ) -> Vec<Decision> {
        if self.phase == Phase::Closed {
            return Vec::new();
        }
        match self.receive_inner(frame, encoded_bytes, now_ms) {
            Ok(decisions) => {
                self.last_inbound = Some(self.now);
                decisions
            }
            Err(error) => self.close(error),
        }
    }

    fn receive_inner(
        &mut self,
        frame: v5::Frame,
        encoded_bytes: u64,
        now_ms: u64,
    ) -> Result<Vec<Decision>, ProtocolError> {
        self.time(now_ms)?;
        self.check_size(&frame, encoded_bytes, self.config.peer_role)?;
        self.envelope(&frame, self.config.peer_role)?;
        if self.phase != Phase::Established && self.phase != Phase::Confirm {
            match frame.body {
                Some(v5::frame::Body::Hello(hello))
                    if !self.initiator() && self.phase == Phase::Initial =>
                {
                    if frame.connection_epoch.is_some() {
                        return Err(ProtocolError::Epoch);
                    }
                    self.negotiate(&hello.receive_windows)?;
                    self.transfer_abort = self.acknowledges_transfer_abort()
                        && hello
                            .capabilities
                            .as_ref()
                            .and_then(|capabilities| capabilities.transfer_abort)
                            == Some(true);
                    let ready = handshake(
                        v5::frame::Body::Ready(v5::Ready {
                            revision: 5,
                            contract_digest: digest(),
                            role: self.config.local_role as i32,
                            receive_windows: self.windows(),
                            source_epoch: self.config.source_epoch.clone(),
                            connection_epoch: self.config.connection_epoch.clone(),
                            capabilities: self.transfer_abort.then_some(v5::PeerCapabilities {
                                transfer_abort: Some(true),
                            }),
                        }),
                        Some(self.config.connection_epoch.clone()),
                    );
                    self.queue_handshake(ready)?;
                    self.epoch = self.config.connection_epoch.clone();
                    self.source_epoch = self.config.source_epoch.clone();
                    self.phase = Phase::Confirm;
                    self.last_ping = Some(self.now);
                    self.deadline = self.now.saturating_add(limits::HANDSHAKE_TIMEOUT_MS);
                    return Ok(Vec::new());
                }
                Some(v5::frame::Body::Ready(ready))
                    if self.initiator() && self.phase == Phase::Hello =>
                {
                    if !self.hello_handed
                        || ready.source_epoch.is_empty()
                        || ready.connection_epoch.is_empty()
                        || frame.connection_epoch.as_deref()
                            != Some(ready.connection_epoch.as_str())
                    {
                        return Err(ProtocolError::Epoch);
                    }
                    if ready.receive_windows.normal_bytes > self.config.budgets.normal_window_bytes
                        || ready.receive_windows.event_bytes
                            > self.config.budgets.event_window_bytes
                        || ready.receive_windows.bulk_bytes > self.config.budgets.bulk_window_bytes
                    {
                        return Err(ProtocolError::Limit);
                    }
                    let acknowledged = ready
                        .capabilities
                        .as_ref()
                        .and_then(|capabilities| capabilities.transfer_abort)
                        == Some(true);
                    if acknowledged && !self.offers_transfer_abort() {
                        return Err(ProtocolError::Malformed);
                    }
                    self.transfer_abort = acknowledged;
                    self.epoch = ready.connection_epoch;
                    self.source_epoch = ready.source_epoch;
                    self.send[0] = Ledger::new(ready.receive_windows.normal_bytes);
                    self.send[1] = Ledger::new(ready.receive_windows.event_bytes);
                    self.send[2] = Ledger::new(ready.receive_windows.bulk_bytes);
                    self.config.budgets.normal_window_bytes = ready.receive_windows.normal_bytes;
                    self.config.budgets.event_window_bytes = ready.receive_windows.event_bytes;
                    self.config.budgets.bulk_window_bytes = ready.receive_windows.bulk_bytes;
                    self.phase = Phase::Established;
                    self.deadline = self.now.saturating_add(limits::HANDSHAKE_TIMEOUT_MS);
                    self.queue_ping()?;
                    return Ok(vec![Decision::Established]);
                }
                _ => return Err(ProtocolError::Incompatible),
            }
        }
        if matches!(
            frame.body,
            Some(v5::frame::Body::Hello(_) | v5::frame::Body::Ready(_))
        ) {
            return Err(ProtocolError::Incompatible);
        }
        if self.phase == Phase::Confirm
            && (!self.ready_handed
                || !matches!(
                    frame.body,
                    Some(
                        v5::frame::Body::Request(_)
                            | v5::frame::Body::Control(v5::Control {
                                kind: Some(v5::control::Kind::Ping(_))
                            })
                    )
                ))
        {
            return Err(ProtocolError::Epoch);
        }
        let body = frame.body.as_ref().ok_or(ProtocolError::Malformed)?;
        let class = classify(body);
        let track_id = self.incoming_track_id(body);
        let ordinal = frame.delivery_ordinal.ok_or(ProtocolError::Malformed)?;
        self.admit_received_for(
            track_id.as_deref(),
            class,
            ordinal,
            encoded_bytes,
            encoded_bytes,
        )?;
        if let Some(receipt) = frame.tiny_consumed_through
            && (!self.config.tracks || receipt >= self.send[3].consumed_through())
        {
            let released = self.send[3]
                .receipt(receipt)
                .map_err(|_| ProtocolError::Malformed)?;
            self.release(released)?;
        }
        let confirmed = self.phase == Phase::Confirm;
        self.phase = Phase::Established;
        let bounded_transfer = self.config.local_role != v5::PeerRole::Relay
            && matches!(
                frame.body,
                Some(
                    v5::frame::Body::BulkStart(_)
                        | v5::frame::Body::BulkPiece(_)
                        | v5::frame::Body::BulkEnd(_)
                )
            );
        let relay_stream_end = self.config.local_role == v5::PeerRole::Relay
            && matches!(frame.body, Some(v5::frame::Body::StreamEnd(_)));
        let mut decisions = self.apply(frame, encoded_bytes, track_id.as_deref())?;
        if (bounded_transfer
            || class == 1
                && !relay_stream_end
                && !decisions
                    .iter()
                    .any(|decision| matches!(decision, Decision::Events(_) | Decision::Forward(_))))
            && self.receive_unconsumed(track_id.as_deref(), class, ordinal)
        {
            self.consume_for(
                track_id.as_deref(),
                v5::LedgerClass::try_from((class + 1) as i32)
                    .map_err(|_| ProtocolError::Malformed)?,
                ordinal,
                self.now,
            )?;
        }
        if class == 3 {
            self.consume(v5::LedgerClass::Tiny, self.receive[3].last, self.now)?;
        }
        decisions.extend(self.collect_stalled_tracks());
        if confirmed {
            decisions.insert(0, Decision::Established);
        }
        Ok(decisions)
    }

    pub fn next_deadline(&self) -> Option<u64> {
        if self.phase == Phase::Closed {
            return None;
        }
        let mut deadline = (self.phase != Phase::Established).then_some(self.deadline);
        let mut include = |value: u64| {
            deadline = Some(deadline.map_or(value, |current| current.min(value)));
        };
        for ledger in &self.send[..3] {
            if let Some(handed) = ledger.oldest_handoff()
                && let Some(due) = handed.checked_add(self.config.budgets.delivery_timeout_ms)
            {
                include(due.max(self.now));
            }
        }
        for track in self.track_send.values() {
            if track.stalled {
                continue;
            }
            for ledger in track.ledgers.iter().flatten() {
                if let Some(handed) = ledger.oldest_handoff()
                    && let Some(due) = handed.checked_add(self.config.budgets.delivery_timeout_ms)
                {
                    include(due.max(self.now));
                }
            }
        }
        if matches!(self.phase, Phase::Established | Phase::Confirm) {
            if !self.queues[0].is_empty() {
                let mut normal_release: Option<u64> = None;
                let has_ordinary = (0..self.queues[0].len())
                    .any(|position| self.queued_priority(0, position) == RequestPriority::Ordinary);
                let has_priority = (0..self.queues[0].len())
                    .any(|position| self.queued_priority(0, position) != RequestPriority::Ordinary);
                if has_ordinary && let Some(release) = self.send_rate_release(0, 0, true) {
                    normal_release = Some(release);
                }
                if has_priority && let Some(release) = self.send_rate_release(0, 0, false) {
                    normal_release =
                        Some(normal_release.map_or(release, |current| current.min(release)));
                }
                if let Some(release) = normal_release {
                    include(release.max(self.now));
                }
            }
            if !self.queues[3].is_empty()
                && let Some(release) = self.send_rate_release(3, 0, false)
            {
                include(release.max(self.now));
            }
        }
        if matches!(self.phase, Phase::Established | Phase::Confirm) {
            if self.pending_pong.is_some()
                && self.tiny_room(TINY_PONG_HEADROOM, limits::TINY_FRAME_BYTES)
            {
                include(self.now);
            }
            if let Some(due) = self.pong_deadline().or_else(|| self.ping_due()) {
                include(due.max(self.now));
            }
        }
        if matches!(self.phase, Phase::Established | Phase::Confirm)
            && self.tiny_room(TINY_DATA_HEADROOM, limits::TINY_FRAME_BYTES)
        {
            if !self.deferred_cancels.is_empty() {
                include(self.now);
            }
            let (deferred, paced) = self.credit_deferred();
            let mut consider_credit = |receive: &ReceiveLedger, threshold: u64| {
                if receive.pending_bytes > 0 {
                    if receive.pending_bytes >= threshold {
                        if let Some(at) = paced {
                            include(at.max(self.now));
                        } else if !deferred {
                            include(self.now);
                        }
                    } else if let Some(since) = receive.pending_since
                        && let Some(due) = since.checked_add(self.config.budgets.credit_delay_ms)
                    {
                        if let Some(at) = paced {
                            include(due.max(at).max(self.now));
                        } else if !deferred {
                            include(due.max(self.now));
                        }
                    }
                }
            };
            for (index, receive) in self.receive[..3].iter().enumerate() {
                consider_credit(receive, self.credit_threshold(index, false));
            }
            let thresholds = self.track_credit_thresholds();
            for track in self.track_receive.values() {
                for (index, receive) in track.ledgers.iter().enumerate() {
                    if let Some(receive) = receive.as_ref() {
                        consider_credit(receive, thresholds[index]);
                    }
                }
            }
        }
        for queued in &self.queues[1] {
            if queued.ready_at > self.now {
                include(queued.ready_at);
            }
        }
        deadline
    }

    pub fn advance(&mut self, now_ms: u64) -> Vec<Decision> {
        if self.phase == Phase::Closed {
            return Vec::new();
        }
        match self.time(now_ms).and_then(|()| self.advance_inner()) {
            Ok(decisions) => decisions,
            Err(error) => self.close(error),
        }
    }

    fn flush_transfer_cancels(&mut self) -> Result<(), ProtocolError> {
        while !self.deferred_cancels.is_empty()
            && self.tiny_room(TINY_DATA_HEADROOM, limits::TINY_FRAME_BYTES)
        {
            let id = self
                .deferred_cancels
                .pop_front()
                .ok_or(ProtocolError::Unknown)?;
            self.enqueue_control(v5::control::Kind::Cancel(v5::Cancel {
                target: Some(v5::cancel::Target::TransferId(id)),
            }))?;
        }
        Ok(())
    }

    fn advance_inner(&mut self) -> Result<Vec<Decision>, ProtocolError> {
        if !matches!(self.phase, Phase::Established | Phase::Confirm) {
            return Ok(Vec::new());
        }
        if self.pong_deadline().is_some_and(|due| self.now >= due) {
            self.ping_timeout_backlog = Some(PingTimeoutBacklog {
                queued_bytes: self.queued_bytes.iter().sum(),
                unacknowledged_bytes: (0..4).map(|index| self.total_handed_bytes(index)).sum(),
            });
            self.close_cause = Some("ping_timeout");
            return Err(ProtocolError::Timeout);
        }
        let decisions = self.collect_stalled_tracks();
        if let Some(id) = self.pending_pong
            && self.tiny_room(TINY_PONG_HEADROOM, limits::TINY_FRAME_BYTES)
        {
            self.enqueue_control(v5::control::Kind::Pong(v5::Pong { id }))?;
            self.pending_pong = None;
        }
        self.flush_transfer_cancels()?;
        for index in 0..3 {
            let threshold = self.credit_threshold(index, false);
            let receive = &self.receive[index];
            if receive.pending_bytes > 0
                && (receive.pending_bytes >= threshold
                    || receive.pending_since.is_some_and(|since| {
                        self.now.saturating_sub(since) >= self.config.budgets.credit_delay_ms
                    }))
            {
                let consumed = receive.consumed;
                if self.tiny_room(TINY_DATA_HEADROOM, limits::TINY_FRAME_BYTES)
                    && !self.credit_deferred().0
                {
                    self.enqueue_control(v5::control::Kind::Credit(v5::Credit {
                        ledger: (index + 1) as i32,
                        consumed_through: consumed,
                        transfer_id: None,
                        track_id: None,
                    }))?;
                    self.receive[index].pending_bytes = 0;
                    self.receive[index].pending_since = None;
                }
            }
        }
        if self.config.tracks {
            let thresholds = self.track_credit_thresholds();
            let credit_delay_ms = self.config.budgets.credit_delay_ms;
            let now = self.now;
            let ready_tracks = self
                .track_receive
                .iter()
                .flat_map(|(track_id, track)| {
                    track
                        .ledgers
                        .iter()
                        .enumerate()
                        .filter_map(move |(index, ledger)| {
                            let receive = ledger.as_ref()?;
                            let due = receive.pending_bytes > 0
                                && (receive.pending_bytes >= thresholds[index]
                                    || receive.pending_since.is_some_and(|since| {
                                        now.saturating_sub(since) >= credit_delay_ms
                                    }));
                            due.then(|| (track_id.clone(), index, receive.consumed))
                        })
                })
                .collect::<Vec<_>>();
            for (track_id, index, consumed) in ready_tracks {
                if !self.tiny_room(TINY_DATA_HEADROOM, limits::TINY_FRAME_BYTES)
                    || self.credit_deferred().0
                {
                    break;
                }
                self.enqueue_control(v5::control::Kind::Credit(v5::Credit {
                    ledger: (index + 1) as i32,
                    consumed_through: consumed,
                    transfer_id: None,
                    track_id: Some(track_id.clone()),
                }))?;
                if let Some(receive) = self
                    .track_receive
                    .get_mut(&track_id)
                    .and_then(|track| track.ledgers[index].as_mut())
                {
                    receive.pending_bytes = 0;
                    receive.pending_since = None;
                }
            }
        }
        if self.ping_due().is_some_and(|due| self.now >= due) {
            self.queue_ping()?;
        }
        Ok(decisions)
    }

    fn mark_handed(
        &mut self,
        frame: &v5::Frame,
        track_id: Option<&str>,
        priority: u8,
    ) -> Result<(), ProtocolError> {
        if self.config.tracks
            && let Some(tid) = track_id
            && (1..=3).contains(&priority)
        {
            self.track_rotations[priority as usize] = Some(tid.to_owned());
            self.data_turn = (self.data_turn + 1) % DATA_TURNS.len();
        }
        if let Some(v5::frame::Body::StreamEnd(end)) = &frame.body
            && let Some(subscription) = self.sending_subscriptions.remove(&end.subscription_id)
        {
            if let Some(v5::scope::Target::Session(session)) = &subscription.scope.target
                && self
                    .relay_identities
                    .get(session)
                    .is_some_and(|(id, _)| *id == end.subscription_id)
                && let Some((_, bytes)) = self.relay_identities.remove(session)
            {
                self.release(bytes)?;
            }
            self.event_rotation = Some(match subscription.scope.target {
                Some(v5::scope::Target::Session(session)) => session,
                _ => end.subscription_id.clone(),
            });
            self.event_weight = self.event_weight.saturating_add(1).min(2);
        }
        if let Some(v5::frame::Body::Control(v5::Control {
            kind: Some(v5::control::Kind::ResyncRequired(resync)),
        })) = &frame.body
        {
            self.resync_fences.insert(
                frame.delivery_ordinal.ok_or(ProtocolError::Malformed)?,
                resync.scope.clone(),
            );
        }
        if let Some(v5::frame::Body::EventBatch(batch)) = &frame.body {
            self.event_weight = self.event_weight.saturating_add(1).min(2);
            self.event_rotation = Some(match &batch.scope.target {
                Some(v5::scope::Target::Session(session)) => session.clone(),
                _ => batch.subscription_id.clone(),
            });
        }
        if let Some(v5::frame::Body::BulkPiece(piece)) = &frame.body {
            self.event_weight = 0;
            self.bulk_rotation = Some(piece.transfer_id.clone());
        }
        if let Some(v5::frame::Body::Hello(_)) = &frame.body {
            self.hello_handed = true;
            self.deadline = self.now.saturating_add(limits::HANDSHAKE_TIMEOUT_MS);
        }
        if let Some(v5::frame::Body::Ready(_)) = &frame.body {
            self.ready_handed = true;
            self.deadline = self.now.saturating_add(limits::HANDSHAKE_TIMEOUT_MS);
        }
        if let Some(receipt) = frame.tiny_consumed_through {
            self.receive[3]
                .bytes
                .retain(|ordinal, _| *ordinal > receipt);
        }
        if let Some(v5::frame::Body::Control(v5::Control {
            kind: Some(v5::control::Kind::Credit(credit)),
        })) = &frame.body
            && credit.transfer_id.is_none()
        {
            let class = class_index(credit.ledger)?;
            if let Some(tid) = &credit.track_id {
                if let Some(receive) = self
                    .track_receive
                    .get_mut(tid)
                    .and_then(|track| track.ledgers.get_mut(class))
                    .and_then(Option::as_mut)
                {
                    receive
                        .bytes
                        .retain(|ordinal, _| *ordinal > credit.consumed_through);
                }
            } else {
                self.receive[class]
                    .bytes
                    .retain(|ordinal, _| *ordinal > credit.consumed_through);
            }
        }
        let operation = match &frame.body {
            Some(v5::frame::Body::Request(request)) => Some(request.operation_id),
            Some(v5::frame::Body::Result(result)) => Some(result.operation_id),
            Some(v5::frame::Body::Control(v5::Control {
                kind: Some(v5::control::Kind::Cancel(_)),
            })) => {
                self.pending_cancels -= 1;
                None
            }
            _ => None,
        };
        if let Some(operation) = operation
            && let Ok(descriptor) = self.descriptor(operation)
        {
            let priority = request_priority(&descriptor.diagnostic_name);
            let read = descriptor.mutation == v5::MutationClass::Read as i32;
            self.request_turns.record(priority);
            if priority == RequestPriority::Ordinary {
                self.read_streak = if read {
                    self.read_streak.saturating_add(1)
                } else {
                    0
                };
            }
        }
        if let Some(v5::frame::Body::Request(request)) = &frame.body
            && let Some(pending) = self.requests.get_mut(&request.request_id)
        {
            pending.sent = true;
        }
        if let Some(v5::frame::Body::Result(result)) = &frame.body
            && !matches!(result.outcome, Some(v5::result::Outcome::AssetMetadata(_)))
            && let Some(pending) = self.incoming.remove(&result.request_id)
            && self.descriptor(pending.operation_id)?.streaming == v5::Streaming::Events as i32
            && matches!(result.outcome, Some(v5::result::Outcome::Success(_)))
        {
            self.awaiting_subscription
                .insert(format!("sent:{}", result.request_id), pending);
        }
        if let Some(v5::frame::Body::BulkEnd(end)) = &frame.body
            && let Some(transfer) = self.outgoing_transfers.remove(&end.transfer_id)
        {
            self.incoming.remove(&transfer.start.request_id);
        }
        if let Some(v5::frame::Body::BulkStart(start)) = &frame.body
            && let Some(transfer) = self.outgoing_transfers.get_mut(&start.transfer_id)
        {
            transfer.started = true;
        }
        if let Some(v5::frame::Body::BulkPiece(piece)) = &frame.body
            && let Some(transfer) = self.outgoing_transfers.get_mut(&piece.transfer_id)
        {
            transfer.handed_pieces += 1;
        }
        if let Some(v5::frame::Body::Control(v5::Control {
            kind: Some(v5::control::Kind::Ping(ping)),
        })) = &frame.body
        {
            self.ping = Some(ping.id);
            self.last_ping = Some(self.now);
        }
        Ok(())
    }

    fn apply(
        &mut self,
        mut frame: v5::Frame,
        encoded_bytes: u64,
        track_id: Option<&str>,
    ) -> Result<Vec<Decision>, ProtocolError> {
        let forwarded = self.config.local_role == v5::PeerRole::Relay;
        match frame.body.take().ok_or(ProtocolError::Malformed)? {
            v5::frame::Body::StreamEnd(end) => {
                let Some(subscription) = self.subscriptions.get(&end.subscription_id) else {
                    let index = self
                        .abandoned
                        .iter()
                        .position(|entry| entry.subscription_id == end.subscription_id)
                        .ok_or(ProtocolError::Malformed)?;
                    self.abandoned.remove(index);
                    self.consume_for(
                        track_id,
                        v5::LedgerClass::Event,
                        frame.delivery_ordinal.ok_or(ProtocolError::Malformed)?,
                        self.now,
                    )?;
                    return Ok(Vec::new());
                };
                if subscription.hydration.is_some()
                    || subscription.invalidated
                    || subscription.resync_required
                {
                    return Err(ProtocolError::Malformed);
                }
                if !forwarded {
                    self.consume_for(
                        track_id,
                        v5::LedgerClass::Event,
                        frame.delivery_ordinal.ok_or(ProtocolError::Malformed)?,
                        self.now,
                    )?;
                }
                self.release_subscription(&end.subscription_id, Direction::Receive)?;
                Ok(vec![Decision::StreamComplete(end.subscription_id)])
            }
            v5::frame::Body::Request(request) => {
                if request.request_id.is_empty()
                    || request.operation_id == 0
                    || self.incoming.contains_key(&request.request_id)
                {
                    return Err(ProtocolError::Malformed);
                }
                if request.payload.len() as u64 > limits::INLINE_BODY_BYTES {
                    return Err(ProtocolError::Limit);
                }
                if self.incoming.len() >= limits::PENDING_REQUESTS as usize {
                    return Err(ProtocolError::Limit);
                }
                let descriptor = self.descriptor(request.operation_id);
                let contract = descriptor.and_then(|descriptor| {
                    self.request_contract(
                        descriptor,
                        &request.scope,
                        &request.payload,
                        self.config.peer_role,
                    )
                });
                if self.remote()
                    && (descriptor.is_err()
                        || request.scope.target.is_none()
                        || contract == Err(ProtocolError::UnsupportedVariant))
                {
                    let ordinal = frame.delivery_ordinal.ok_or(ProtocolError::Malformed)?;
                    self.reject_unsupported(request, ordinal)?;
                    return Ok(Vec::new());
                }
                contract?;
                self.incoming.insert(
                    request.request_id.clone(),
                    Pending {
                        operation_id: request.operation_id,
                        scope: request.scope.clone(),
                        sent: true,
                        ..Default::default()
                    },
                );
                if forwarded {
                    frame.body = Some(v5::frame::Body::Request(request));
                    return Ok(vec![Decision::Forward(frame)]);
                }
                Ok(vec![Decision::Request(request)])
            }
            v5::frame::Body::Result(result) => {
                let Some(pending) = self.requests.get(&result.request_id) else {
                    self.late_id(&result.request_id)?;
                    return Ok(Vec::new());
                };
                if !pending.sent
                    || self
                        .transfers
                        .values()
                        .any(|transfer| transfer.start.request_id == result.request_id)
                {
                    return Err(ProtocolError::Malformed);
                }
                self.result_contract(&result, pending.operation_id)?;
                let descriptor = self.descriptor(pending.operation_id)?;
                let settlement = v5::Settlement::try_from(descriptor.settlement)
                    .map_err(|_| ProtocolError::Malformed)?;
                if let Some(v5::result::Outcome::AssetMetadata(metadata)) = &result.outcome {
                    if pending.asset_count.is_some() {
                        return Err(ProtocolError::Malformed);
                    }
                    let count = metadata.byte_count;
                    if forwarded {
                        self.requests
                            .get_mut(&result.request_id)
                            .ok_or(ProtocolError::Unknown)?
                            .asset_count = Some(count);
                        frame.body = Some(v5::frame::Body::Result(result));
                        return Ok(vec![Decision::Forward(frame)]);
                    }
                    if !self.reserve(encoded_bytes) {
                        return Err(ProtocolError::Limit);
                    }
                    let Some(v5::result::Outcome::AssetMetadata(metadata)) = result.outcome else {
                        return Err(ProtocolError::Malformed);
                    };
                    let metadata = Rc::new(metadata);
                    let pending = self
                        .requests
                        .get_mut(&result.request_id)
                        .ok_or(ProtocolError::Unknown)?;
                    pending.asset_count = Some(count);
                    pending.asset_charge = encoded_bytes;
                    pending.asset_metadata = Some(metadata.clone());
                    self.consume(
                        v5::LedgerClass::Normal,
                        frame.delivery_ordinal.ok_or(ProtocolError::Malformed)?,
                        self.now,
                    )?;
                    return Ok(vec![Decision::AssetMetadata {
                        request_id: result.request_id,
                        metadata,
                    }]);
                }
                if descriptor.streaming == v5::Streaming::Events as i32
                    && matches!(&result.outcome, Some(v5::result::Outcome::Success(_)))
                {
                    self.awaiting_subscription
                        .insert(result.request_id.clone(), pending.clone());
                }
                if let Some(pending) = self.requests.remove(&result.request_id) {
                    self.release(pending.asset_charge)?;
                }
                if forwarded {
                    frame.body = Some(v5::frame::Body::Result(result));
                    return Ok(vec![Decision::Forward(frame)]);
                }
                let outcome = match result.outcome.ok_or(ProtocolError::Malformed)? {
                    v5::result::Outcome::Success(payload) => Outcome::Success {
                        settlement,
                        payload,
                    },
                    v5::result::Outcome::Error(payload) => Outcome::Rejected(payload),
                    v5::result::Outcome::AssetMetadata(_) => return Err(ProtocolError::Malformed),
                };
                Ok(vec![Decision::Settled {
                    request_id: result.request_id,
                    outcome,
                }])
            }
            v5::frame::Body::EventBatch(batch) => {
                self.valid_events(&batch, Direction::Receive)?;
                let Some(subscription) = self.subscriptions.get(&batch.subscription_id) else {
                    if self.abandoned(&batch.subscription_id).is_none() {
                        return Err(ProtocolError::Malformed);
                    }
                    self.consume_for(
                        track_id,
                        v5::LedgerClass::Event,
                        frame.delivery_ordinal.ok_or(ProtocolError::Malformed)?,
                        self.now,
                    )?;
                    return Ok(Vec::new());
                };
                if subscription.scope != batch.scope {
                    return Err(ProtocolError::Direction);
                }
                if subscription.hydration.is_none()
                    && (subscription.source_epoch.as_deref() != Some(batch.source_epoch.as_str())
                        || subscription.invalidated)
                {
                    let scope = subscription.scope.clone();
                    self.clear_hydration(&batch.subscription_id)?;
                    let subscription = self
                        .subscriptions
                        .get_mut(&batch.subscription_id)
                        .ok_or(ProtocolError::Unknown)?;
                    subscription.resync_required = true;
                    subscription.hydration = None;
                    subscription.bytes = 0;
                    subscription.events = 0;
                    return Ok(vec![Decision::Resync(v5::ResyncRequired {
                        scope,
                        source_epoch: batch.source_epoch,
                        message_id: None,
                    })]);
                }
                if subscription.hydration.is_none() {
                    if forwarded {
                        frame.body = Some(v5::frame::Body::EventBatch(batch));
                        return Ok(vec![Decision::Forward(frame)]);
                    }
                    return Ok(vec![Decision::Events(batch)]);
                }
                let bytes = self
                    .subscriptions
                    .values()
                    .map(|subscription| subscription.bytes)
                    .sum::<u64>();
                let events = self
                    .subscriptions
                    .values()
                    .map(|subscription| subscription.events)
                    .sum::<usize>();
                if bytes + encoded_bytes > self.config.budgets.event_queue_bytes
                    || events + batch.events.len() > self.config.budgets.event_queue_count
                    || !self.reserve(encoded_bytes)
                {
                    self.clear_hydration(&batch.subscription_id)?;
                    let subscription = self
                        .subscriptions
                        .get_mut(&batch.subscription_id)
                        .ok_or(ProtocolError::Unknown)?;
                    subscription.hydration = None;
                    subscription.bytes = 0;
                    subscription.events = 0;
                    subscription.invalidated = true;
                    subscription.resync_required = true;
                    return Ok(vec![Decision::Resync(v5::ResyncRequired {
                        scope: batch.scope,
                        source_epoch: batch.source_epoch,
                        message_id: None,
                    })]);
                }
                let subscription = self
                    .subscriptions
                    .get_mut(&batch.subscription_id)
                    .ok_or(ProtocolError::Unknown)?;
                subscription.bytes += encoded_bytes;
                subscription.events += batch.events.len();
                if let Some(hydration) = &mut subscription.hydration {
                    hydration.push_back((batch, encoded_bytes));
                }
                Ok(Vec::new())
            }
            v5::frame::Body::BulkStart(start) => {
                if !self.requests.contains_key(&start.request_id) {
                    self.late_id(&start.request_id)?;
                    self.consume_for(
                        track_id,
                        v5::LedgerClass::Normal,
                        frame.delivery_ordinal.ok_or(ProtocolError::Malformed)?,
                        self.now,
                    )?;
                    self.dropped_transfers = self.dropped_transfers.saturating_add(1);
                    return Ok(Vec::new());
                }
                self.bulk_contract(&start, true)?;
                let mut bytes = Vec::new();
                if !forwarded {
                    if !self.reserve(start.byte_count) {
                        return Err(ProtocolError::Limit);
                    }
                    bytes
                        .try_reserve_exact(start.byte_count as usize)
                        .map_err(|_| ProtocolError::Limit)?;
                }
                self.transfers.insert(
                    start.transfer_id.clone(),
                    Transfer {
                        start: start.clone(),
                        index: 0,
                        received: 0,
                        bytes: Rc::new(bytes),
                        complete: false,
                        started: true,
                        handed_pieces: 0,
                        asset_metadata: self
                            .requests
                            .get(&start.request_id)
                            .and_then(|pending| pending.asset_metadata.clone()),
                        asset_charge: self
                            .requests
                            .get(&start.request_id)
                            .map_or(0, |pending| pending.asset_charge),
                    },
                );
                self.requests
                    .get_mut(&start.request_id)
                    .ok_or(ProtocolError::Unknown)?
                    .asset_charge = 0;
                if forwarded {
                    frame.body = Some(v5::frame::Body::BulkStart(start));
                    return Ok(vec![Decision::Forward(frame)]);
                }
                Ok(Vec::new())
            }
            v5::frame::Body::BulkPiece(piece) => {
                if !self.transfers.contains_key(&piece.transfer_id) {
                    self.consume_for(
                        track_id,
                        v5::LedgerClass::Bulk,
                        frame.delivery_ordinal.ok_or(ProtocolError::Malformed)?,
                        self.now,
                    )?;
                    self.dropped_transfers = self.dropped_transfers.saturating_add(1);
                    return Ok(Vec::new());
                }
                self.piece_contract(&piece, true)?;
                let transfer = self
                    .transfers
                    .get_mut(&piece.transfer_id)
                    .ok_or(ProtocolError::Unknown)?;
                transfer.index += 1;
                transfer.received += piece.data.len() as u64;
                if !forwarded {
                    Rc::get_mut(&mut transfer.bytes)
                        .ok_or(ProtocolError::Malformed)?
                        .extend_from_slice(&piece.data);
                }
                if forwarded {
                    frame.body = Some(v5::frame::Body::BulkPiece(piece));
                    return Ok(vec![Decision::Forward(frame)]);
                }
                Ok(Vec::new())
            }
            v5::frame::Body::BulkEnd(end) => {
                if !self.transfers.contains_key(&end.transfer_id) {
                    self.consume_for(
                        track_id,
                        v5::LedgerClass::Normal,
                        frame.delivery_ordinal.ok_or(ProtocolError::Malformed)?,
                        self.now,
                    )?;
                    self.dropped_transfers = self.dropped_transfers.saturating_add(1);
                    return Ok(Vec::new());
                }
                self.end_contract(&end, true)?;
                let transfer = self
                    .transfers
                    .get(&end.transfer_id)
                    .ok_or(ProtocolError::Unknown)?;
                let descriptor = self.descriptor(transfer.start.operation_id)?;
                let settlement = v5::Settlement::try_from(descriptor.settlement)
                    .map_err(|_| ProtocolError::Malformed)?;
                if forwarded {
                    let request_id = transfer.start.request_id.clone();
                    self.requests.remove(&request_id);
                    self.transfers.remove(&end.transfer_id);
                    frame.body = Some(v5::frame::Body::BulkEnd(end));
                    return Ok(vec![Decision::Forward(frame)]);
                }
                let request_id = transfer.start.request_id.clone();
                let outcome = match end.outcome.ok_or(ProtocolError::Malformed)? {
                    v5::bulk_end::Outcome::Error(error) => Outcome::Rejected(error),
                    v5::bulk_end::Outcome::Success(_) => {
                        if !forwarded
                            && transfer.start.content_kind == v5::ContentKind::TypedMessage as i32
                        {
                            crate::validate_binary(&transfer.start.type_name, &transfer.bytes)
                                .map_err(wire_error)?;
                        }
                        if transfer.start.content_kind == v5::ContentKind::Asset as i32 {
                            Outcome::AssetSuccess {
                                settlement,
                                metadata: transfer
                                    .asset_metadata
                                    .clone()
                                    .ok_or(ProtocolError::Malformed)?,
                                start: transfer.start.clone(),
                                bytes: transfer.bytes.clone(),
                            }
                        } else {
                            Outcome::BulkSuccess {
                                settlement,
                                start: transfer.start.clone(),
                                bytes: transfer.bytes.clone(),
                            }
                        }
                    }
                };
                if matches!(outcome, Outcome::Rejected(_)) {
                    let transfer = self
                        .transfers
                        .remove(&end.transfer_id)
                        .ok_or(ProtocolError::Unknown)?;
                    self.release(transfer.start.byte_count + transfer.asset_charge)?;
                } else {
                    self.transfers
                        .get_mut(&end.transfer_id)
                        .ok_or(ProtocolError::Unknown)?
                        .complete = true;
                }
                self.requests.remove(&request_id);
                Ok(vec![Decision::Settled {
                    request_id,
                    outcome,
                }])
            }
            v5::frame::Body::Control(control) => {
                match control.kind.as_ref().ok_or(ProtocolError::Malformed)? {
                    v5::control::Kind::Credit(credit) => {
                        if credit.transfer_id.is_some() {
                            return Err(ProtocolError::Malformed);
                        }
                        let class = class_index(credit.ledger)?;
                        if class == 3 {
                            return Err(ProtocolError::Malformed);
                        }
                        if let Some(tid) = &credit.track_id {
                            if tid.is_empty() || credit.consumed_through == 0 || !self.config.tracks
                            {
                                return Err(ProtocolError::Malformed);
                            }
                            let Some(track) = self.track_send.get_mut(tid) else {
                                return Ok(Vec::new());
                            };
                            let Some(ledger) = track.ledgers[class].as_mut() else {
                                return Ok(Vec::new());
                            };
                            let released = ledger
                                .credit(credit.consumed_through)
                                .map_err(|_| ProtocolError::Malformed)?;
                            if class == 1 {
                                if let Some(pool) = &self.event_capacity {
                                    pool.release(released);
                                }
                                let tickets = track
                                    .handed_events
                                    .range(..=credit.consumed_through)
                                    .map(|(_, (ticket, _))| *ticket)
                                    .filter(|ticket| self.forwarded_tickets.contains(ticket))
                                    .collect::<Vec<_>>();
                                for ticket in tickets {
                                    self.forwarded_tickets.remove(&ticket);
                                    self.notifications.push(Decision::EventBatchReleased {
                                        ticket,
                                        consumed: true,
                                    });
                                }
                                track
                                    .handed_events
                                    .retain(|ordinal, _| *ordinal > credit.consumed_through);
                            }
                            self.release(released)?;
                            return Ok(Vec::new());
                        }
                        let released = self.send[class]
                            .credit(credit.consumed_through)
                            .map_err(|_| ProtocolError::Malformed)?;
                        if class == 1
                            && let Some(pool) = &self.event_capacity
                        {
                            pool.release(released);
                        }
                        self.release(released)?;
                        if class == 0 {
                            self.resync_fences
                                .retain(|ordinal, _| *ordinal > credit.consumed_through);
                        }
                        if class == 1 {
                            let tickets = self
                                .handed_events
                                .range(..=credit.consumed_through)
                                .map(|(_, (ticket, _))| *ticket)
                                .filter(|ticket| self.forwarded_tickets.contains(ticket))
                                .collect::<Vec<_>>();
                            for ticket in tickets {
                                self.forwarded_tickets.remove(&ticket);
                                self.notifications.push(Decision::EventBatchReleased {
                                    ticket,
                                    consumed: true,
                                });
                            }
                            self.handed_events
                                .retain(|ordinal, _| *ordinal > credit.consumed_through);
                        }
                        Ok(Vec::new())
                    }
                    v5::control::Kind::Ping(ping) => {
                        if self.peer_ping.is_some_and(|last| ping.id <= last) {
                            return Ok(Vec::new());
                        }
                        self.peer_ping = Some(ping.id);
                        if self.tiny_room(TINY_PONG_HEADROOM, limits::TINY_FRAME_BYTES) {
                            self.pending_pong = None;
                            self.enqueue_control(v5::control::Kind::Pong(v5::Pong {
                                id: ping.id,
                            }))?;
                        } else {
                            self.pending_pong = Some(ping.id);
                        }
                        Ok(Vec::new())
                    }
                    v5::control::Kind::Pong(pong) => {
                        if self.ping == Some(pong.id) {
                            self.ping = None;
                        }
                        Ok(Vec::new())
                    }
                    v5::control::Kind::Cancel(cancel) => self.cancel_incoming(cancel),
                    v5::control::Kind::Failure(failure) => Err(
                        match v5::FailureCategory::try_from(failure.category)
                            .map_err(|_| ProtocolError::Malformed)?
                        {
                            v5::FailureCategory::Malformed => ProtocolError::Malformed,
                            v5::FailureCategory::Incompatible => ProtocolError::Incompatible,
                            v5::FailureCategory::Limit => ProtocolError::Limit,
                            v5::FailureCategory::Direction => ProtocolError::Direction,
                            v5::FailureCategory::Epoch => ProtocolError::Epoch,
                        },
                    ),
                    v5::control::Kind::ResyncRequired(resync) => {
                        let ids = self
                            .subscriptions
                            .iter()
                            .filter(|(_, subscription)| subscription.scope == resync.scope)
                            .map(|(id, _)| id.clone())
                            .collect::<Vec<_>>();
                        for id in ids {
                            self.clear_hydration(&id)?;
                            let subscription = self
                                .subscriptions
                                .get_mut(&id)
                                .ok_or(ProtocolError::Unknown)?;
                            subscription.invalidated = true;
                            subscription.resync_required = true;
                            subscription.bytes = 0;
                            subscription.events = 0;
                        }
                        self.consume(
                            v5::LedgerClass::Normal,
                            frame.delivery_ordinal.ok_or(ProtocolError::Malformed)?,
                            self.now,
                        )?;
                        Ok(vec![Decision::Resync(resync.clone())])
                    }
                    _ => Ok(vec![Decision::Control(control)]),
                }
            }
            _ => Err(ProtocolError::Incompatible),
        }
    }

    pub fn consume(
        &mut self,
        class: v5::LedgerClass,
        ordinal: u64,
        now_ms: u64,
    ) -> Result<u64, ProtocolError> {
        self.time(now_ms)?;
        let receive = &mut self.receive[class as usize - 1];
        let record = receive
            .bytes
            .get_mut(&ordinal)
            .ok_or(ProtocolError::Malformed)?;
        if record.consumed {
            return Err(ProtocolError::Malformed);
        }
        record.consumed = true;
        let released = std::mem::take(&mut record.charge);
        let previous = receive.consumed;
        while let Some(next) = receive.consumed.checked_add(1) {
            if !receive
                .bytes
                .get(&next)
                .is_some_and(|record| record.consumed)
            {
                break;
            }
            receive.consumed = next;
        }
        let freed = receive
            .bytes
            .range((
                std::ops::Bound::Excluded(previous),
                std::ops::Bound::Included(receive.consumed),
            ))
            .map(|(_, record)| record.bytes)
            .sum::<u64>();
        if class != v5::LedgerClass::Tiny && freed > 0 {
            receive.pending_bytes = receive
                .pending_bytes
                .checked_add(freed)
                .ok_or(ProtocolError::Limit)?;
            receive.pending_since.get_or_insert(self.now);
        }
        self.release(released)?;
        Ok(freed)
    }

    pub fn admit_dynamic_event(
        &mut self,
        track_id: &str,
        ordinal: u64,
        bytes: u64,
    ) -> Result<(), ProtocolError> {
        if self.phase != Phase::Established
            || !self.config.tracks
            || !track_id.starts_with("delivery:")
            || bytes == 0
        {
            return Err(ProtocolError::Malformed);
        }
        if bytes > limits::EVENT_BATCH_BYTES {
            return Err(ProtocolError::Limit);
        }
        self.admit_received_for(Some(track_id), 1, ordinal, bytes, 0)
    }

    pub fn consume_dynamic_events(
        &mut self,
        track_id: &str,
        through: u64,
        bytes: u64,
        now: u64,
    ) -> Result<(), ProtocolError> {
        self.time(now)?;
        if !self.config.tracks || track_id.is_empty() || through == 0 || bytes == 0 {
            return Err(ProtocolError::Malformed);
        }
        if track_id.starts_with("delivery:") {
            let ledger = self
                .track_receive
                .get(track_id)
                .and_then(|track| track.ledgers[1].as_ref());
            let consumed = ledger.map_or(0, |ledger| ledger.consumed);
            if through <= consumed {
                return Ok(());
            }
            let first = consumed + 1;
            if let Some(ledger) = ledger.filter(|ledger| ledger.last > consumed) {
                if through > ledger.last
                    || ledger
                        .bytes
                        .range(first..=through)
                        .map(|(_, item)| item.bytes)
                        .sum::<u64>()
                        != bytes
                {
                    return Err(ProtocolError::Malformed);
                }
            } else {
                self.admit_dynamic_event(track_id, through, bytes)?;
            }
            for ordinal in first..=through {
                self.consume_track_inner(track_id, v5::LedgerClass::Event, ordinal)?;
            }
            return Ok(());
        }
        let ledger = self
            .track_receive
            .entry(track_id.to_owned())
            .or_default()
            .ledgers[1]
            .get_or_insert_with(ReceiveLedger::default);
        if ledger.last == 0 && through > ledger.consumed {
            ledger.consumed = through;
            ledger.pending_bytes = ledger.pending_bytes.saturating_add(bytes);
            ledger.pending_since.get_or_insert(now);
        }
        Ok(())
    }

    pub fn retire_dynamic_events(&mut self, track_id: &str) -> Result<(), ProtocolError> {
        if !self.track_receive.get(track_id).is_some_and(|track| {
            track.ledgers[1]
                .as_ref()
                .is_some_and(|ledger| ledger.last == 0 || track_id.starts_with("delivery:"))
        }) {
            return Ok(());
        }
        self.track_receive.remove(track_id);
        let mut released = 0;
        if self
            .prepared
            .as_ref()
            .is_some_and(|state| state.event_credit.as_deref() == Some(track_id))
            && let Some(state) = self.prepared.take()
        {
            released += state.bytes;
        }
        self.queues[3].retain(|queued| {
            if matches!(&queued.frame.body, Some(v5::frame::Body::Control(v5::Control { kind: Some(v5::control::Kind::Credit(credit)) })) if credit.track_id.as_deref() == Some(track_id) && credit.ledger == v5::LedgerClass::Event as i32) {
                released += queued.bytes;
                return false;
            }
            true
        });
        self.queued_bytes[3] -= released;
        self.release(released)
    }

    pub fn consume_track(
        &mut self,
        track_id: &str,
        class: v5::LedgerClass,
        ordinal: u64,
        now: u64,
    ) -> Result<Vec<Decision>, ProtocolError> {
        self.time(now)?;
        self.consume_track_inner(track_id, class, ordinal)?;
        Ok(self.collect_stalled_tracks())
    }

    pub fn reset_track(&mut self, track_id: &str, now: u64) -> Vec<Decision> {
        if self.phase == Phase::Closed {
            return Vec::new();
        }
        if now < self.now {
            return self.close(ProtocolError::Clock);
        }
        self.now = now;
        if track_id.starts_with("delivery:")
            && let Err(error) = self.retire_dynamic_events(track_id)
        {
            return self.close(error);
        }
        let mut decisions = Vec::new();
        let mut released = 0u64;
        for (class, queue) in self.queues.iter_mut().enumerate() {
            let mut removed = 0u64;
            queue.retain(|record| {
                if record.track_id.as_deref() != Some(track_id) {
                    return true;
                }
                removed += record.bytes;
                if let Some(ticket) = record.ticket
                    && self.forwarded_tickets.remove(&ticket)
                {
                    decisions.push(Decision::EventBatchReleased {
                        ticket,
                        consumed: false,
                    });
                }
                false
            });
            self.queued_bytes[class] -= removed;
            released += removed;
        }
        if self
            .prepared
            .as_ref()
            .is_some_and(|state| state.track_id.as_deref() == Some(track_id))
            && let Some(state) = self.prepared.take()
        {
            self.queued_bytes[state.class] -= state.bytes;
            released += state.bytes;
            if let Some(ticket) = state.ticket
                && self.forwarded_tickets.remove(&ticket)
            {
                decisions.push(Decision::EventBatchReleased {
                    ticket,
                    consumed: false,
                });
            }
        }
        if let Some(id) = track_id.strip_prefix("bulk/") {
            if let Some(transfer) = self.outgoing_transfers.remove(id) {
                self.incoming.remove(&transfer.start.request_id);
            }
            if self
                .transfers
                .get(id)
                .is_some_and(|transfer| !transfer.complete)
                && let Some(transfer) = self.transfers.remove(id)
            {
                if self.config.local_role != v5::PeerRole::Relay {
                    released += transfer.start.byte_count + transfer.asset_charge;
                }
                let request_id = transfer.start.request_id;
                if let Some(request) = self.requests.remove(&request_id) {
                    released += request.asset_charge;
                    self.pending_cancels += 1;
                    self.deferred_cancels.push_back(id.to_owned());
                    decisions.push(Decision::Settled {
                        request_id,
                        outcome: Outcome::Unknown,
                    });
                }
            }
        }
        if let Some(track) = self.track_send.remove(track_id) {
            if let (Some(pool), Some(ledger)) = (&self.event_capacity, &track.ledgers[1]) {
                pool.release(ledger.outstanding_bytes());
            }
            for ledger in track.ledgers.into_iter().flatten() {
                released += ledger.outstanding_bytes();
            }
            for (_, (ticket, _)) in track.handed_events {
                if self.forwarded_tickets.remove(&ticket) {
                    decisions.push(Decision::EventBatchReleased {
                        ticket,
                        consumed: false,
                    });
                }
            }
        }
        if let Some(track) = self.track_receive.remove(track_id) {
            for receive in track.ledgers.into_iter().flatten() {
                released += receive
                    .bytes
                    .values()
                    .map(|record| record.charge)
                    .sum::<u64>();
            }
        }
        if self.release(released).is_err() {
            return self.close(ProtocolError::Limit);
        }
        decisions
    }

    fn consume_for(
        &mut self,
        track_id: Option<&str>,
        class: v5::LedgerClass,
        ordinal: u64,
        now_ms: u64,
    ) -> Result<(), ProtocolError> {
        if let Some(tid) = track_id {
            self.consume_track_inner(tid, class, ordinal)?;
            return Ok(());
        }
        self.consume(class, ordinal, now_ms)?;
        Ok(())
    }

    fn consume_track_inner(
        &mut self,
        track_id: &str,
        class: v5::LedgerClass,
        ordinal: u64,
    ) -> Result<(), ProtocolError> {
        if track_id.is_empty() || class == v5::LedgerClass::Tiny {
            return Err(ProtocolError::Malformed);
        }
        let index = class as usize - 1;
        let receive = self
            .track_receive
            .get_mut(track_id)
            .and_then(|track| track.ledgers[index].as_mut())
            .ok_or(ProtocolError::Malformed)?;
        let record = receive
            .bytes
            .get_mut(&ordinal)
            .ok_or(ProtocolError::Malformed)?;
        if record.consumed {
            return Err(ProtocolError::Malformed);
        }
        record.consumed = true;
        let released = std::mem::take(&mut record.charge);
        let previous = receive.consumed;
        while let Some(next) = receive.consumed.checked_add(1) {
            if !receive
                .bytes
                .get(&next)
                .is_some_and(|record| record.consumed)
            {
                break;
            }
            receive.consumed = next;
        }
        let freed = receive
            .bytes
            .range((
                std::ops::Bound::Excluded(previous),
                std::ops::Bound::Included(receive.consumed),
            ))
            .map(|(_, record)| record.bytes)
            .sum::<u64>();
        if freed > 0 {
            receive.pending_bytes = receive
                .pending_bytes
                .checked_add(freed)
                .ok_or(ProtocolError::Limit)?;
            receive.pending_since.get_or_insert(self.now);
        }
        self.release(released)
    }

    fn collect_stalled_tracks(&mut self) -> Vec<Decision> {
        if !self.config.tracks {
            return Vec::new();
        }
        let mut decisions = Vec::new();
        let timeout = self.config.budgets.delivery_timeout_ms;
        for (track_id, track) in &mut self.track_send {
            if !track.stalled
                && track
                    .ledgers
                    .iter()
                    .flatten()
                    .any(|ledger| ledger.expired(self.now, timeout))
            {
                track.stalled = true;
                decisions.push(Decision::TrackStalled {
                    track_id: track_id.clone(),
                });
            }
        }
        decisions
    }

    fn receive_unconsumed(&self, track_id: Option<&str>, class: usize, ordinal: u64) -> bool {
        if let Some(tid) = track_id
            && class < 3
        {
            return self
                .track_receive
                .get(tid)
                .and_then(|track| track.ledgers[class].as_ref())
                .and_then(|receive| receive.bytes.get(&ordinal))
                .is_some_and(|record| !record.consumed);
        }
        self.receive[class]
            .bytes
            .get(&ordinal)
            .is_some_and(|record| !record.consumed)
    }

    pub fn bind_event_capacity(
        &mut self,
        pool: std::sync::Arc<dyn super::EventCapacity + Send + Sync>,
    ) {
        assert!(self.phase == Phase::Initial && self.event_capacity.is_none());
        self.event_capacity = Some(pool);
    }

    pub fn is_established(&self) -> bool {
        self.phase == Phase::Established
    }

    pub fn has_event_sender(&self, name: &str) -> bool {
        self.track_send
            .get(name)
            .is_some_and(|track| track.ledgers[1].is_some())
    }

    pub fn event_delivery_limits(&self) -> (u64, u64, u64) {
        (
            self.class_window_cap(1),
            self.track_window_cap(1),
            self.config.budgets.delivery_timeout_ms,
        )
    }

    fn class_window_cap(&self, class: usize) -> u64 {
        [
            self.config.budgets.normal_window_bytes,
            self.config.budgets.event_window_bytes,
            self.config.budgets.bulk_window_bytes,
            self.config.budgets.tiny_queue_bytes,
        ][class]
    }

    fn track_window_cap(&self, class: usize) -> u64 {
        match class {
            0 => self.config.budgets.normal_window_bytes,
            1 => {
                let configured = self.config.budgets.track_event_window_bytes;
                if configured == 0 {
                    self.config.budgets.event_window_bytes
                } else {
                    configured.min(self.config.budgets.event_window_bytes)
                }
            }
            2 => {
                let configured = self.config.budgets.track_bulk_window_bytes;
                if configured == 0 {
                    self.config.budgets.bulk_window_bytes
                } else {
                    configured.min(self.config.budgets.bulk_window_bytes)
                }
            }
            _ => 0,
        }
    }

    fn track_credit_thresholds(&self) -> [u64; 3] {
        let remaining = self
            .class_window_cap(1)
            .saturating_sub(self.total_received_bytes(1));
        let base = self.config.budgets.credit_bytes;
        [
            base,
            base.min((remaining / 2).max(1)),
            self.credit_threshold(2, true),
        ]
    }

    fn credit_threshold(&self, class: usize, track: bool) -> u64 {
        let base = self.config.budgets.credit_bytes;
        if class != 2 {
            return base;
        }
        let window = if track {
            self.track_window_cap(2)
        } else {
            self.class_window_cap(2)
        };
        let piece_cap = limits::BULK_PIECE_BYTES + 256;
        let max_pieces = window / piece_cap;
        let target_pieces = if max_pieces >= 4 {
            (max_pieces / 2 + 1).max(3)
        } else {
            max_pieces
        };
        base.max(target_pieces.saturating_mul(limits::BULK_PIECE_BYTES))
    }

    fn total_handed_bytes(&self, class: usize) -> u64 {
        let mut total = self.send[class].outstanding_bytes();
        if class < 3 {
            for track in self.track_send.values() {
                if let Some(ledger) = &track.ledgers[class] {
                    total = total.saturating_add(ledger.outstanding_bytes());
                }
            }
        }
        total
    }

    fn total_received_bytes(&self, class: usize) -> u64 {
        let mut total = self.receive[class]
            .bytes
            .values()
            .map(|record| record.bytes)
            .sum::<u64>();
        if class < 3 {
            for track in self.track_receive.values() {
                if let Some(receive) = &track.ledgers[class] {
                    total = total.saturating_add(
                        receive
                            .bytes
                            .values()
                            .map(|record| record.bytes)
                            .sum::<u64>(),
                    );
                }
            }
        }
        total
    }

    fn total_received_charge(&self, class: usize) -> u64 {
        let mut total = self.receive[class]
            .bytes
            .values()
            .map(|record| record.charge)
            .sum::<u64>();
        if class < 3 {
            for track in self.track_receive.values() {
                if let Some(receive) = &track.ledgers[class] {
                    total = total.saturating_add(
                        receive
                            .bytes
                            .values()
                            .map(|record| record.charge)
                            .sum::<u64>(),
                    );
                }
            }
        }
        total
    }

    pub(super) fn next_send_ordinal(&self, track_id: Option<&str>, class: usize) -> u64 {
        if let Some(tid) = track_id
            && class < 3
        {
            return self
                .track_send
                .get(tid)
                .and_then(|track| track.ledgers[class].as_ref())
                .map_or(1, Ledger::next_ordinal);
        }
        self.send[class].next_ordinal()
    }

    pub(super) fn hand_send(
        &mut self,
        track_id: Option<&str>,
        class: usize,
        bytes: u64,
        now_ms: u64,
    ) -> Result<u64, super::LedgerError> {
        if let Some(tid) = track_id
            && class < 3
        {
            let cap = self.class_window_cap(class);
            if bytes > cap.saturating_sub(self.total_handed_bytes(class)) {
                return Err(super::LedgerError::Exhausted);
            }
            let window = self.track_window_cap(class);
            let ledger = self.track_send.entry(tid.to_owned()).or_default().ledgers[class]
                .get_or_insert_with(|| Ledger::new(window));
            return ledger.hand(bytes, now_ms);
        }
        if self.config.tracks && class < 3 {
            let cap = self.class_window_cap(class);
            if bytes > cap.saturating_sub(self.total_handed_bytes(class)) {
                return Err(super::LedgerError::Exhausted);
            }
        }
        self.send[class].hand(bytes, now_ms)
    }

    fn frame_track_and_priority(&self, body: &v5::frame::Body) -> (Option<String>, u8) {
        if !self.config.tracks {
            return (None, 0);
        }
        match body {
            v5::frame::Body::BulkStart(start) => (Some(format!("bulk/{}", start.transfer_id)), 3),
            v5::frame::Body::BulkPiece(piece) => (Some(format!("bulk/{}", piece.transfer_id)), 3),
            v5::frame::Body::BulkEnd(end) => (Some(format!("bulk/{}", end.transfer_id)), 3),
            v5::frame::Body::EventBatch(batch) => {
                let is_log = self
                    .sending_subscriptions
                    .get(&batch.subscription_id)
                    .is_some_and(|subscription| subscription.is_log);
                let track = subscription_track_id(&batch.scope, &batch.subscription_id, is_log);
                let priority = event_batch_priority(batch, is_log);
                (Some(track), priority)
            }
            v5::frame::Body::StreamEnd(end) => self
                .sending_subscriptions
                .get(&end.subscription_id)
                .map(|subscription| {
                    (
                        Some(subscription_track_id(
                            &subscription.scope,
                            &end.subscription_id,
                            subscription.is_log,
                        )),
                        1,
                    )
                })
                .unwrap_or((None, 1)),
            _ => (None, 0),
        }
    }

    fn incoming_track_id(&self, body: &v5::frame::Body) -> Option<String> {
        if !self.config.tracks {
            return None;
        }
        match body {
            v5::frame::Body::BulkStart(start) => Some(format!("bulk/{}", start.transfer_id)),
            v5::frame::Body::BulkPiece(piece) => Some(format!("bulk/{}", piece.transfer_id)),
            v5::frame::Body::BulkEnd(end) => Some(format!("bulk/{}", end.transfer_id)),
            v5::frame::Body::EventBatch(batch) => {
                let is_log = match self.subscriptions.get(&batch.subscription_id) {
                    Some(subscription) => subscription.is_log,
                    None => self
                        .abandoned(&batch.subscription_id)
                        .is_some_and(|entry| entry.is_log),
                };
                Some(subscription_track_id(
                    &batch.scope,
                    &batch.subscription_id,
                    is_log,
                ))
            }
            v5::frame::Body::StreamEnd(end) => match self.subscriptions.get(&end.subscription_id) {
                Some(subscription) => Some(subscription_track_id(
                    &subscription.scope,
                    &end.subscription_id,
                    subscription.is_log,
                )),
                None => self.abandoned(&end.subscription_id).map(|entry| {
                    subscription_track_id(&entry.scope, &end.subscription_id, entry.is_log)
                }),
            },
            _ => None,
        }
    }

    pub fn release_bulk(&mut self, transfer_id: &str) -> Result<(), ProtocolError> {
        let transfer = self
            .transfers
            .get(transfer_id)
            .ok_or(ProtocolError::Unknown)?;
        if !transfer.complete {
            return Err(ProtocolError::Malformed);
        }
        let transfer = self
            .transfers
            .remove(transfer_id)
            .ok_or(ProtocolError::Unknown)?;
        self.release(transfer.start.byte_count + transfer.asset_charge)
    }

    fn clear_hydration(&mut self, subscription_id: &str) -> Result<(), ProtocolError> {
        let subscription = self
            .subscriptions
            .get_mut(subscription_id)
            .ok_or(ProtocolError::Unknown)?;
        let bytes = std::mem::take(&mut subscription.bytes);
        subscription.events = 0;
        if let Some(hydration) = &mut subscription.hydration {
            hydration.clear();
        }
        self.release(bytes)
    }

    fn valid_events(
        &self,
        batch: &v5::EventBatch,
        direction: Direction,
    ) -> Result<(), ProtocolError> {
        let subscription = if direction == Direction::Receive {
            &self.subscriptions
        } else {
            &self.sending_subscriptions
        }
        .get(&batch.subscription_id);
        for event in &batch.events {
            if event.event_id.is_empty()
                || !self.config.event_types.contains(&event.event.type_name)
                || subscription.is_some_and(|subscription| {
                    !subscription.event_types.contains(&event.event.type_name)
                })
            {
                return Err(ProtocolError::Malformed);
            }
            if self.config.local_role != v5::PeerRole::Relay {
                crate::validate_binary(&event.event.type_name, &event.event.payload)
                    .map_err(wire_error)?;
            }
        }
        Ok(())
    }

    fn time(&mut self, now_ms: u64) -> Result<(), ProtocolError> {
        if self.phase == Phase::Closed {
            return Err(ProtocolError::Closed);
        }
        if now_ms < self.now {
            return Err(ProtocolError::Clock);
        }
        self.now = now_ms;
        if self.phase != Phase::Established && self.now >= self.deadline {
            return Err(ProtocolError::Incompatible);
        }
        if self.send[..3]
            .iter()
            .any(|ledger| ledger.expired(self.now, self.config.budgets.delivery_timeout_ms))
        {
            self.close_cause = Some("delivery_timeout");
            return Err(ProtocolError::Limit);
        }
        Ok(())
    }

    fn initiator(&self) -> bool {
        matches!(
            self.config.local_role,
            v5::PeerRole::LocalClient | v5::PeerRole::RemoteClient | v5::PeerRole::Agent
        )
    }

    fn windows(&self) -> v5::ReceiveWindows {
        v5::ReceiveWindows {
            normal_bytes: self.config.budgets.normal_window_bytes,
            event_bytes: self.config.budgets.event_window_bytes,
            bulk_bytes: self.config.budgets.bulk_window_bytes,
        }
    }

    fn negotiate(&mut self, windows: &v5::ReceiveWindows) -> Result<(), ProtocolError> {
        self.config.budgets.normal_window_bytes = self
            .config
            .budgets
            .normal_window_bytes
            .min(windows.normal_bytes);
        self.config.budgets.event_window_bytes = self
            .config
            .budgets
            .event_window_bytes
            .min(windows.event_bytes);
        self.config.budgets.bulk_window_bytes = self
            .config
            .budgets
            .bulk_window_bytes
            .min(windows.bulk_bytes);
        self.send[0] = Ledger::new(self.config.budgets.normal_window_bytes);
        self.send[1] = Ledger::new(self.config.budgets.event_window_bytes);
        self.send[2] = Ledger::new(self.config.budgets.bulk_window_bytes);
        Ok(())
    }

    fn check_size(
        &self,
        frame: &v5::Frame,
        bytes: u64,
        sender: v5::PeerRole,
    ) -> Result<(), ProtocolError> {
        let cap = if sender == v5::PeerRole::Agent
            || matches!(
                if sender == self.config.local_role {
                    self.config.peer_role
                } else {
                    self.config.local_role
                },
                v5::PeerRole::LocalClient | v5::PeerRole::RemoteClient
            ) {
            limits::SERVER_FRAME_BYTES
        } else {
            limits::CLIENT_FRAME_BYTES
        };
        if bytes > cap {
            return Err(ProtocolError::Limit);
        }
        match frame.body.as_ref().ok_or(ProtocolError::Malformed)? {
            v5::frame::Body::Request(request)
                if request.payload.len() as u64 > limits::INLINE_BODY_BYTES =>
            {
                Err(ProtocolError::Limit)
            }
            v5::frame::Body::Result(result)
                if result
                    .outcome
                    .as_ref()
                    .is_some_and(|outcome| match outcome {
                        v5::result::Outcome::Success(payload)
                        | v5::result::Outcome::Error(payload) => {
                            payload.payload.len() as u64 > limits::INLINE_BODY_BYTES
                        }
                        v5::result::Outcome::AssetMetadata(metadata) => {
                            metadata.metadata.payload.len() as u64 > limits::INLINE_BODY_BYTES
                        }
                    }) =>
            {
                Err(ProtocolError::Limit)
            }
            v5::frame::Body::EventBatch(batch)
                if bytes > limits::EVENT_BATCH_BYTES
                    || batch.events.len() as u64 > limits::EVENT_BATCH_COUNT =>
            {
                Err(ProtocolError::Limit)
            }
            body if classify(body) == 3 && bytes > limits::TINY_FRAME_BYTES => {
                Err(ProtocolError::Limit)
            }
            _ => Ok(()),
        }
    }

    fn admit_received_for(
        &mut self,
        track_id: Option<&str>,
        class: usize,
        ordinal: u64,
        bytes: u64,
        charge: u64,
    ) -> Result<(), ProtocolError> {
        self.rate(class, bytes, true)?;
        let cap = self.class_window_cap(class);
        if let Some(tid) = track_id
            && class < 3
        {
            let track_cap = self.track_window_cap(class);
            if self
                .total_received_bytes(class)
                .checked_add(bytes)
                .is_none_or(|total| total > cap)
            {
                return Err(ProtocolError::Limit);
            }
            let receive = self
                .track_receive
                .entry(tid.to_owned())
                .or_default()
                .ledgers[class]
                .get_or_insert_with(ReceiveLedger::default);
            if receive.last.checked_add(1) != Some(ordinal) {
                return Err(ProtocolError::Malformed);
            }
            if receive
                .bytes
                .values()
                .map(|record| record.bytes)
                .sum::<u64>()
                .checked_add(bytes)
                .is_none_or(|total| total > track_cap)
            {
                return Err(ProtocolError::Limit);
            }
            receive.last = ordinal;
            receive.bytes.insert(
                ordinal,
                Received {
                    bytes,
                    consumed: false,
                    charge,
                },
            );
            return Ok(());
        }
        let aggregate = if self.config.tracks && class < 3 {
            self.total_received_bytes(class)
        } else {
            self.receive[class]
                .bytes
                .values()
                .map(|record| record.bytes)
                .sum::<u64>()
        };
        let receive = &mut self.receive[class];
        if receive.last.checked_add(1) != Some(ordinal) {
            return Err(ProtocolError::Malformed);
        }
        if aggregate.checked_add(bytes).is_none_or(|total| total > cap) {
            return Err(ProtocolError::Limit);
        }
        if class == 3 && receive.bytes.len() >= self.config.budgets.tiny_queue_count {
            return Err(ProtocolError::Limit);
        }
        receive.last = ordinal;
        receive.bytes.insert(
            ordinal,
            Received {
                bytes,
                consumed: false,
                charge,
            },
        );
        Ok(())
    }

    fn rate(&mut self, class: usize, bytes: u64, incoming: bool) -> Result<(), ProtocolError> {
        if class != 0 && class != 3 {
            return Ok(());
        }
        let direction = usize::from(incoming);
        let window = if incoming {
            self.config.budgets.rate_window_ms
        } else {
            self.send_rate_window()
        };
        let cap = self.rate_cap(class, incoming);
        let rate = if class == 3 {
            &mut self.tiny_rates[direction]
        } else {
            &mut self.normal_rates[direction]
        };
        while rate
            .front()
            .is_some_and(|(time, _)| self.now.saturating_sub(*time) >= window)
        {
            rate.pop_front();
        }
        if rate.len() >= cap
            || class == 3
                && rate
                    .iter()
                    .map(|entry| entry.1)
                    .sum::<u64>()
                    .checked_add(bytes)
                    .is_none_or(|total| total > self.config.budgets.tiny_rate_bytes)
        {
            return Err(ProtocolError::Limit);
        }
        rate.push_back((self.now, bytes));
        Ok(())
    }

    fn rate_cap(&self, class: usize, incoming: bool) -> usize {
        let sender = if incoming {
            self.config.peer_role
        } else {
            self.config.local_role
        };
        if class == 3 {
            self.config.budgets.tiny_rate
        } else if matches!(
            sender,
            v5::PeerRole::LocalClient | v5::PeerRole::RemoteClient
        ) {
            self.config.budgets.client_rate
        } else {
            self.config.budgets.agent_rate
        }
    }

    fn send_rate_window(&self) -> u64 {
        let window = self.config.budgets.rate_window_ms;
        window.saturating_add(window / 4)
    }

    fn send_rate_release(&self, class: usize, reserved: usize, smooth: bool) -> Option<u64> {
        let window = self.send_rate_window();
        let rate = if class == 3 {
            &self.tiny_rates[0]
        } else {
            &self.normal_rates[0]
        };
        let live = rate
            .iter()
            .filter(|(time, _)| self.now.saturating_sub(*time) < window)
            .collect::<Vec<_>>();
        let cap = self.rate_cap(class, false).saturating_sub(reserved);
        if cap == 0 {
            return None;
        }
        if live.len() >= cap {
            return live
                .get(live.len() - cap)
                .map(|entry| entry.0.saturating_add(window));
        }
        let burst = limits::PENDING_REQUESTS as usize;
        if class == 0
            && smooth
            && self.config.local_role == v5::PeerRole::LocalClient
            && live.len() >= burst
        {
            let last = live[live.len() - 1].0;
            let gap = live
                .iter()
                .take(live.len() - burst + 1)
                .enumerate()
                .map(|(index, start)| {
                    let sent = live.len() - index;
                    let remaining = window - (last - start.0);
                    remaining.div_ceil((cap - sent + 1) as u64)
                })
                .max()?;
            let release = last.saturating_add(gap);
            return (release > self.now).then_some(release);
        }
        if class == 3
            && live
                .iter()
                .map(|entry| entry.1)
                .sum::<u64>()
                .saturating_add(limits::TINY_FRAME_BYTES)
                > self.config.budgets.tiny_rate_bytes
        {
            return live.first().map(|entry| entry.0.saturating_add(window));
        }
        None
    }

    fn credit_deferred(&self) -> (bool, Option<u64>) {
        let queued = self.queues[3].len()
            + usize::from(
                self.prepared
                    .as_ref()
                    .is_some_and(|record| record.class == 3),
            );
        let reserved = queued
            + self
                .config
                .budgets
                .tiny_queue_count
                .min(self.config.budgets.tiny_rate / 4);
        if reserved >= self.rate_cap(3, false) {
            return (true, self.send_rate_release(3, 0, false));
        }
        match self.send_rate_release(3, reserved, false) {
            Some(at) => (true, Some(at)),
            None => (false, None),
        }
    }

    fn tiny_room(&self, headroom: usize, bytes: u64) -> bool {
        let count_limit = self.config.budgets.tiny_queue_count;
        let byte_limit = self.config.budgets.tiny_queue_bytes;
        let reserved = (headroom as u64)
            .min((byte_limit / limits::TINY_FRAME_BYTES).saturating_sub(1))
            * limits::TINY_FRAME_BYTES;
        self.queues[3].len()
            + usize::from(
                self.prepared
                    .as_ref()
                    .is_some_and(|record| record.class == 3),
            )
            + self.send[3].outstanding_count()
            < count_limit - headroom.min(count_limit.saturating_sub(1))
            && self.queued_bytes[3] + self.send[3].outstanding_bytes() + bytes
                <= byte_limit - reserved
    }

    fn queued_event_count(&self) -> usize {
        self.queues[1]
            .iter()
            .filter_map(|queued| {
                if let Some(v5::frame::Body::EventBatch(batch)) = &queued.frame.body {
                    Some(batch.events.len())
                } else {
                    None
                }
            })
            .sum::<usize>()
            + self
                .prepared
                .as_ref()
                .map_or(0, |record| record.event_count)
    }

    fn relay_delivery_bytes(&self) -> u64 {
        self.queued_bytes[1]
            + self.queued_bytes[2]
            + self.total_handed_bytes(1)
            + self.total_handed_bytes(2)
    }

    fn ping_pending(&self) -> bool {
        self.ping.is_some()
            || self.prepared.as_ref().is_some_and(|record| record.ping)
            || self.queues[3].iter().any(|queued| {
                matches!(
                    &queued.frame.body,
                    Some(v5::frame::Body::Control(v5::Control {
                        kind: Some(v5::control::Kind::Ping(_))
                    }))
                )
            })
    }

    pub fn set_pacing(&mut self, ping_interval_ms: u64, interactive_coalesce_ms: u64) {
        self.config.budgets.ping_interval_ms = ping_interval_ms;
        self.config.budgets.interactive_coalesce_ms = interactive_coalesce_ms;
    }

    pub fn has_relay_interest(&self) -> bool {
        !self.relay_clients.is_empty()
    }

    pub fn set_pong_timeout_ms(&mut self, timeout: u64) {
        self.pong_timeout_ms = timeout.max(1).min(self.config.budgets.delivery_timeout_ms);
    }

    pub fn probe(&mut self) -> Result<(), ProtocolError> {
        if self.phase == Phase::Established
            && self.tiny_room(TINY_PING_HEADROOM, limits::TINY_FRAME_BYTES)
        {
            self.queue_ping()?;
        }
        Ok(())
    }

    pub fn ping_timeout_backlog(&self) -> Option<PingTimeoutBacklog> {
        self.ping_timeout_backlog
    }

    pub fn silent_ms(&self, now_ms: u64) -> Option<u64> {
        Some(now_ms.saturating_sub(self.last_inbound?))
    }

    fn pong_deadline(&self) -> Option<u64> {
        self.ping?;
        Some(
            self.last_ping?
                .max(self.last_inbound.unwrap_or_default())
                .saturating_add(self.pong_timeout_ms),
        )
    }

    pub fn pong_overdue(&self, now_ms: u64) -> bool {
        self.pong_deadline().is_some_and(|due| now_ms >= due)
    }

    fn ping_due(&self) -> Option<u64> {
        if self.phase != Phase::Established
            || self.ping_pending()
            || !self.tiny_room(TINY_PING_HEADROOM, limits::TINY_FRAME_BYTES)
        {
            return None;
        }
        let count = self.send[3].outstanding_count();
        let threshold = (self.config.budgets.tiny_queue_count / 2).max(2);
        if self.queues[3].is_empty()
            && self
                .prepared
                .as_ref()
                .is_none_or(|record| record.class != 3)
            && (self.receive[3].bytes.len() >= threshold
                || count >= threshold
                || count >= 2
                    && self.send[3].outstanding_bytes() >= self.config.budgets.tiny_queue_bytes / 2)
        {
            return Some(self.now);
        }
        self.last_ping
            .map(|last| last.saturating_add(self.config.budgets.ping_interval_ms))
    }

    fn queue_ping(&mut self) -> Result<(), ProtocolError> {
        if self.ping_pending() {
            return Ok(());
        }
        let id = self.next_ping;
        self.next_ping = id.checked_add(1).ok_or(ProtocolError::Limit)?;
        self.enqueue_control(v5::control::Kind::Ping(v5::Ping { id }))
    }

    fn enqueue_control(&mut self, kind: v5::control::Kind) -> Result<(), ProtocolError> {
        self.queue_reserved(
            v5::frame::Body::Control(v5::Control { kind: Some(kind) }),
            limits::TINY_FRAME_BYTES,
            self.now,
        )
    }

    fn queue_reserved(
        &mut self,
        body: v5::frame::Body,
        bytes: u64,
        ready_at: u64,
    ) -> Result<(), ProtocolError> {
        if !matches!(self.phase, Phase::Established | Phase::Confirm) {
            return Err(ProtocolError::Incompatible);
        }
        let class = classify(&body);
        if !boundary::allowed(&body, self.config.local_role)? {
            return Err(ProtocolError::Direction);
        }
        boundary::bounded(&body)?;
        let (track_id, priority) = self.frame_track_and_priority(&body);
        let frame = v5::Frame {
            revision: 5,
            connection_epoch: Some(self.epoch.clone()),
            ledger: Some((class + 1) as i32),
            delivery_ordinal: None,
            tiny_consumed_through: None,
            body: Some(body),
        };
        self.check_size(&frame, bytes, self.config.local_role)?;
        let single_cap = if track_id.is_some() && class < 3 {
            self.track_window_cap(class)
        } else {
            self.send[class].available() + self.send[class].outstanding_bytes()
        };
        if bytes == 0 || bytes > single_cap {
            return Err(ProtocolError::Limit);
        }
        let queue_cap = [
            self.config.budgets.normal_queue_bytes,
            self.config.budgets.event_queue_bytes,
            self.config.budgets.bulk_window_bytes,
            self.config.budgets.tiny_queue_bytes,
        ][class];
        if self.queued_bytes[class]
            .checked_add(bytes)
            .is_none_or(|total| total > queue_cap)
        {
            return Err(ProtocolError::Limit);
        }
        if class == 3 {
            let headroom = match &frame.body {
                Some(v5::frame::Body::Control(v5::Control {
                    kind: Some(v5::control::Kind::Pong(_)),
                })) => TINY_PONG_HEADROOM,
                Some(v5::frame::Body::Control(v5::Control {
                    kind: Some(v5::control::Kind::Ping(_)),
                })) => TINY_PING_HEADROOM,
                _ => TINY_DATA_HEADROOM,
            };
            if !self.tiny_room(headroom, bytes) {
                return Err(ProtocolError::Limit);
            }
        }
        if class == 1
            && self.queued_event_count()
                + match &frame.body {
                    Some(v5::frame::Body::EventBatch(batch)) => batch.events.len(),
                    _ => 0,
                }
                > self.config.budgets.event_queue_count
        {
            return Err(ProtocolError::Limit);
        }
        if self.config.peer_role == v5::PeerRole::RemoteClient
            && self.relay_delivery_bytes() + if class == 1 || class == 2 { bytes } else { 0 }
                > self.config.budgets.relay_peer_bytes
        {
            return Err(ProtocolError::Limit);
        }
        let order = self
            .queue_order
            .checked_add(1)
            .ok_or(ProtocolError::Limit)?;
        if !self.reserve(bytes) {
            return Err(ProtocolError::Limit);
        }
        let ticket = if matches!(
            frame.body,
            Some(v5::frame::Body::EventBatch(_) | v5::frame::Body::StreamEnd(_))
        ) {
            self.event_ticket = self
                .event_ticket
                .checked_add(1)
                .ok_or(ProtocolError::Limit)?;
            Some(self.event_ticket)
        } else {
            None
        };
        let event_key = match &frame.body {
            Some(v5::frame::Body::EventBatch(batch)) => Some(match &batch.scope.target {
                Some(v5::scope::Target::Session(session)) => session.clone(),
                _ => batch.subscription_id.clone(),
            }),
            Some(v5::frame::Body::StreamEnd(end)) => self
                .sending_subscriptions
                .get(&end.subscription_id)
                .map(|subscription| match &subscription.scope.target {
                    Some(v5::scope::Target::Session(session)) => session.clone(),
                    _ => end.subscription_id.clone(),
                }),
            _ => None,
        };
        self.queue_order = order;
        if !self.config.tracks && self.queued_bytes[class] == 0 {
            match class {
                1 => self.event_rotation = None,
                2 => self.bulk_rotation = None,
                _ => {}
            }
        }
        self.queued_bytes[class] += bytes;
        self.queues[class].push_back(Queued {
            frame,
            order,
            bytes,
            ready_at,
            ticket,
            event_fence: None,
            event_key,
            track_id,
            priority,
        });
        Ok(())
    }

    fn select(&mut self) -> Option<(usize, usize)> {
        if self.eligible(3, 0) {
            return Some((3, 0));
        }
        let mut best = None;
        let mut ordinary_fixed = false;
        for (position, item) in self.queues[0].iter().enumerate() {
            if item.priority != 0 || !self.eligible(0, position) {
                continue;
            }
            let operation = match &item.frame.body {
                Some(v5::frame::Body::Request(request)) => request.operation_id,
                Some(v5::frame::Body::Result(result)) => result.operation_id,
                _ => return Some((0, best.map_or(position, |(_, index)| index))),
            };
            let descriptor = self.descriptor(operation).ok();
            let priority = descriptor.map_or(RequestPriority::Ordinary, |descriptor| {
                request_priority(&descriptor.diagnostic_name)
            });
            let rank = self.request_turns.rank(priority);
            let ordinary = priority == RequestPriority::Ordinary;
            if ordinary && ordinary_fixed {
                continue;
            }
            let read = descriptor
                .is_some_and(|descriptor| descriptor.mutation == v5::MutationClass::Read as i32);
            let barrier = descriptor.is_none()
                || (!read
                    && matches!(&item.frame.body, Some(v5::frame::Body::Request(request)) if mutation_lane(&request.scope).is_none()));
            let preferred = ordinary && !barrier && read == (self.read_streak < 4);
            if best.is_none_or(|(current, _)| rank > current || (rank == current && preferred)) {
                best = Some((rank, position));
            }
            ordinary_fixed |= ordinary && (preferred || barrier);
        }
        if let Some((_, position)) = best {
            return Some((0, position));
        }
        if self.config.tracks {
            return self.select_tracks();
        }
        let event = self.rotated(1, self.event_rotation.as_deref());
        let bulk = self.rotated(2, self.bulk_rotation.as_deref());
        if let Some(position) = event.filter(|_| bulk.is_none() || self.event_weight < 2) {
            return Some((1, position));
        }
        if let Some(position) = bulk {
            return Some((2, position));
        }
        None
    }

    fn queued_mutation(&self, position: usize) -> Option<i32> {
        let operation_id = match self.queues[0].get(position)?.frame.body.as_ref()? {
            v5::frame::Body::Request(request) => request.operation_id,
            v5::frame::Body::Result(result) => result.operation_id,
            _ => return None,
        };
        self.descriptor(operation_id)
            .ok()
            .map(|descriptor| descriptor.mutation)
    }

    fn queued_priority(&self, class: usize, position: usize) -> RequestPriority {
        if class != 0 {
            return RequestPriority::Ordinary;
        }
        let Some(operation_id) =
            self.queues[0]
                .get(position)
                .and_then(|queued| match queued.frame.body.as_ref()? {
                    v5::frame::Body::Request(request) => Some(request.operation_id),
                    v5::frame::Body::Result(result) => Some(result.operation_id),
                    _ => None,
                })
        else {
            return RequestPriority::Ordinary;
        };
        self.descriptor(operation_id)
            .ok()
            .map_or(RequestPriority::Ordinary, |descriptor| {
                request_priority(&descriptor.diagnostic_name)
            })
    }

    fn select_tracks(&self) -> Option<(usize, usize)> {
        let preferred = DATA_TURNS[self.data_turn];
        for priority in std::iter::once(preferred).chain((1..=3).filter(|p| *p != preferred)) {
            let classes: &[usize] = if priority == 3 { &[0, 2] } else { &[1] };
            let mut heads: BTreeMap<&str, (u64, usize, usize)> = BTreeMap::new();
            for &class in classes {
                for (position, queued) in self.queues[class].iter().enumerate() {
                    if queued.priority != priority {
                        continue;
                    }
                    let Some(track_id) = queued.track_id.as_deref() else {
                        continue;
                    };
                    match heads.get(track_id) {
                        Some((best_order, _, _)) if *best_order <= queued.order => {}
                        _ => {
                            heads.insert(track_id, (queued.order, class, position));
                        }
                    }
                }
            }
            let eligible = heads
                .into_iter()
                .filter(|(_, (_, class, position))| self.eligible(*class, *position))
                .map(|(track_id, (_, class, position))| (track_id, (class, position)))
                .collect::<BTreeMap<_, _>>();
            if eligible.is_empty() {
                continue;
            }
            if let Some(previous) = self.track_rotations[priority as usize].as_deref()
                && let Some((_, chosen)) = eligible
                    .iter()
                    .find(|(track_id, _)| AsRef::<str>::as_ref(track_id) > previous)
            {
                return Some(*chosen);
            }
            if let Some((_, chosen)) = eligible.first_key_value() {
                return Some(*chosen);
            }
        }
        None
    }

    fn eligible(&self, class: usize, position: usize) -> bool {
        self.queues[class].get(position).is_some_and(|queued| {
            if let Some(fence) = queued.event_fence
                && (self.queues[1].iter().any(|record| {
                    record.event_key == queued.event_key
                        && record.ticket.is_some_and(|ticket| ticket <= fence)
                }) || self.handed_events.values().any(|(ticket, key)| {
                    *ticket <= fence && Some(key) == queued.event_key.as_ref()
                }) || self.track_send.values().any(|track| {
                    track.handed_events.values().any(|(ticket, key)| {
                        *ticket <= fence && Some(key) == queued.event_key.as_ref()
                    })
                }))
            {
                return false;
            }
            if matches!(
                queued.frame.body,
                Some(v5::frame::Body::Hello(_) | v5::frame::Body::Ready(_))
            ) {
                return queued.ready_at <= self.now;
            }
            if queued.ready_at > self.now {
                return false;
            }
            if class == 1 && self.event_capacity.as_ref().is_some_and(|pool| queued.bytes > pool.available(self.class_window_cap(1))) {
                return false;
            }
            if let Some(tid) = queued.track_id.as_deref()
                && class < 3
            {
                if self.track_send.get(tid).is_some_and(|track| track.stalled) {
                    return false;
                }
                let track_avail = self
                    .track_send
                    .get(tid)
                    .and_then(|track| track.ledgers[class].as_ref())
                    .map_or_else(|| self.track_window_cap(class), Ledger::available);
                let aggregate_avail = self
                    .class_window_cap(class)
                    .saturating_sub(self.total_handed_bytes(class));
                if queued.bytes > track_avail || queued.bytes > aggregate_avail {
                    return false;
                }
            } else {
                if queued.bytes > self.send[class].available() {
                    return false;
                }
                if self.config.tracks
                    && class < 3
                    && queued.bytes
                        > self
                            .class_window_cap(class)
                            .saturating_sub(self.total_handed_bytes(class))
                {
                    return false;
                }
            }
            let smooth =
                class == 0 && self.queued_priority(class, position) == RequestPriority::Ordinary;
            if (class == 0 || class == 3) && self.send_rate_release(class, 0, smooth).is_some() {
                return false;
            }
            match &queued.frame.body {
                Some(v5::frame::Body::Request(request)) if self.queued_mutation(position) == Some(v5::MutationClass::Mutation as i32) => {
                    let lane = self.request_mutation_lane(request);
                    !self.queues[0].iter().enumerate().any(|(index, earlier)| {
                        earlier.order < queued.order
                            && matches!(&earlier.frame.body, Some(v5::frame::Body::Request(other)) if self.request_mutation_lane(other) == lane)
                            && self.queued_mutation(index) == Some(v5::MutationClass::Mutation as i32)
                    })
                }
                Some(v5::frame::Body::StreamEnd(end)) => {
                    self.stream_end_ready(&end.subscription_id, queued.order)
                }
                Some(v5::frame::Body::Control(v5::Control {
                    kind: Some(v5::control::Kind::ResyncRequired(resync)),
                })) => queued.event_fence.is_none() || !self.queues[1].iter().any(|record| {
                    record.order < queued.order
                        && matches!(&record.frame.body, Some(v5::frame::Body::StreamEnd(end)) if self.sending_subscriptions.get(&end.subscription_id).is_some_and(|subscription| subscription.scope == resync.scope))
                }),
                Some(v5::frame::Body::BulkPiece(piece)) => self
                    .outgoing_transfers
                    .get(&piece.transfer_id)
                    .is_some_and(|transfer| transfer.started),
                Some(v5::frame::Body::BulkEnd(end)) => self
                    .outgoing_transfers
                    .get(&end.transfer_id)
                    .is_some_and(|transfer| {
                        transfer.started && transfer.handed_pieces == transfer.index
                    }),
                _ => true,
            }
        })
    }

    fn request_mutation_lane<'a>(&self, request: &'a v5::Request) -> (Option<&'a str>, bool) {
        let lane = mutation_lane(&request.scope);
        let decision = lane.is_some()
            && self
                .descriptor(request.operation_id)
                .ok()
                .is_some_and(|op| super::independent_session_decision(&op.diagnostic_name));
        (lane, decision)
    }

    fn stream_end_ready(&self, subscription_id: &str, order: u64) -> bool {
        let Some(subscription) = self.sending_subscriptions.get(subscription_id) else {
            return false;
        };
        !self.queues[1].iter().any(|record| {
            record.order < order
                && matches!(
                    &record.frame.body,
                    Some(v5::frame::Body::EventBatch(batch))
                        if batch.subscription_id == subscription_id
                )
        }) && !self.queues[0].iter().any(|record| (record.event_fence.is_none() || record.order < order) && matches!(&record.frame.body, Some(v5::frame::Body::Control(v5::Control { kind: Some(v5::control::Kind::ResyncRequired(resync)) })) if resync.scope == subscription.scope))
            && !self.resync_fences.values().any(|scope| *scope == subscription.scope)
    }

    fn owner(&self, class: usize, position: usize) -> Option<String> {
        match self.queues[class].get(position)?.frame.body.as_ref()? {
            v5::frame::Body::EventBatch(batch) => Some(match &batch.scope.target {
                Some(v5::scope::Target::Session(session)) => session.clone(),
                _ => batch.subscription_id.clone(),
            }),
            v5::frame::Body::StreamEnd(end) => Some(
                match &self
                    .sending_subscriptions
                    .get(&end.subscription_id)?
                    .scope
                    .target
                {
                    Some(v5::scope::Target::Session(session)) => session.clone(),
                    _ => end.subscription_id.clone(),
                },
            ),
            v5::frame::Body::BulkPiece(piece) => Some(piece.transfer_id.clone()),
            _ => None,
        }
    }

    fn rotated(&self, class: usize, previous: Option<&str>) -> Option<usize> {
        let mut heads = BTreeMap::new();
        for position in 0..self.queues[class].len() {
            if let Some(owner) = self.owner(class, position) {
                heads.entry(owner).or_insert(position);
            }
        }
        let ready = heads
            .into_iter()
            .filter(|(_, position)| self.eligible(class, *position));
        let Some(previous) = previous else {
            return ready.map(|(_, position)| position).min();
        };
        let mut first = None;
        for (owner, position) in ready {
            if owner.as_str() > previous {
                return Some(position);
            }
            first.get_or_insert(position);
        }
        first
    }

    fn descriptor(&self, operation_id: u32) -> Result<&v5::OperationDescriptor, ProtocolError> {
        self.descriptors
            .iter()
            .find(|descriptor| descriptor.operation_id == operation_id)
            .ok_or(ProtocolError::Malformed)
    }

    fn remote(&self) -> bool {
        self.config.local_role == v5::PeerRole::Relay
            || self.config.peer_role == v5::PeerRole::Relay
    }

    fn reject_unsupported(
        &mut self,
        request: v5::Request,
        ordinal: u64,
    ) -> Result<(), ProtocolError> {
        if self.prepared.as_ref().is_some_and(|state| state.request_id.as_ref() == Some(&request.request_id))
        || self.queues[0].iter().any(|queued| {
            matches!(&queued.frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == request.request_id)
        }) {
            return Err(ProtocolError::Malformed);
        }
        let body = v5::frame::Body::Result(v5::Result {
            request_id: request.request_id,
            operation_id: request.operation_id,
            settlement: v5::Settlement::Completed as i32,
            outcome: Some(v5::result::Outcome::Error(v5::TypedPayload {
                type_name: v5::ConnectorError::full_name(),
                payload: v5::ConnectorError {
                    code: v5::ConnectorErrorCode::UnknownOperation as i32,
                    message: crate::encode_lossless(
                        &"Unsupported operation or request variant"
                            .encode_utf16()
                            .collect::<Vec<_>>(),
                    ),
                }
                .encode_to_vec(),
            })),
        });
        let bytes = v5::Frame {
            revision: limits::REVISION as u32,
            connection_epoch: Some(self.epoch.clone()),
            ledger: Some(v5::LedgerClass::Normal as i32),
            delivery_ordinal: Some(u64::MAX),
            tiny_consumed_through: Some(u64::MAX),
            body: Some(body.clone()),
        }
        .encoded_len() as u64;
        self.consume(v5::LedgerClass::Normal, ordinal, self.now)?;
        self.queue_reserved(body, bytes, self.now)
    }

    fn request_contract(
        &self,
        descriptor: &v5::OperationDescriptor,
        scope: &v5::Scope,
        payload: &[u8],
        role: v5::PeerRole,
    ) -> Result<(), ProtocolError> {
        if !descriptor.roles.contains(&(role as i32)) {
            return Err(ProtocolError::Direction);
        }
        if payload.len() as u64 > limits::INLINE_BODY_BYTES {
            return Err(ProtocolError::Limit);
        }
        let kind = match scope.target.as_ref().ok_or(ProtocolError::Malformed)? {
            v5::scope::Target::Machine(_) => v5::ScopeKind::Machine,
            v5::scope::Target::Location(_) => v5::ScopeKind::Location,
            v5::scope::Target::Session(_) => v5::ScopeKind::Session,
            v5::scope::Target::Form(_) => v5::ScopeKind::Form,
            v5::scope::Target::Workspace(_) => v5::ScopeKind::Workspace,
            v5::scope::Target::Global(_) => v5::ScopeKind::Global,
            v5::scope::Target::GlobalForm(_) => v5::ScopeKind::GlobalForm,
        };
        let scopes = descriptor
            .role_scopes
            .iter()
            .find(|rule| rule.role == role as i32);
        if !scopes.map_or(kind as i32 == descriptor.scope, |rule| {
            rule.scopes.contains(&(kind as i32))
        }) {
            return Err(ProtocolError::Direction);
        }
        if role == v5::PeerRole::RemoteClient && !self.authorized(scope) {
            return Err(ProtocolError::Direction);
        }
        if self.config.local_role == v5::PeerRole::Relay {
            return Ok(());
        }
        if self.remote() {
            crate::validate_compatible(&descriptor.request_type, payload).map_err(wire_error)
        } else {
            crate::validate_binary(&descriptor.request_type, payload).map_err(wire_error)
        }
    }

    fn authorized(&self, scope: &v5::Scope) -> bool {
        match &scope.target {
            Some(v5::scope::Target::Session(session)) => {
                self.config.authorized_sessions.contains(session)
            }
            Some(v5::scope::Target::Workspace(workspace)) => {
                self.config.authorized_workspaces.contains(workspace)
            }
            Some(v5::scope::Target::Machine(_)) => true,
            _ => false,
        }
    }

    fn result_contract(&self, result: &v5::Result, operation_id: u32) -> Result<(), ProtocolError> {
        let descriptor = self.descriptor(operation_id)?;
        if result.operation_id != operation_id {
            return Err(ProtocolError::Malformed);
        }
        if self.remote()
            && result.settlement == v5::Settlement::Completed as i32
            && let Some(v5::result::Outcome::Error(payload)) = &result.outcome
            && payload.type_name == v5::ConnectorError::full_name()
            && crate::decode_compatible::<v5::ConnectorError>(&payload.payload).is_ok_and(|error| {
                [
                    v5::ConnectorErrorCode::UnknownOperation,
                    v5::ConnectorErrorCode::AgentUnavailable,
                    v5::ConnectorErrorCode::OutcomeUnknown,
                ]
                .iter()
                .any(|code| error.code == *code as i32)
            })
        {
            return Ok(());
        }
        if result.settlement != descriptor.settlement {
            return Err(ProtocolError::Malformed);
        }
        let payload = match result.outcome.as_ref().ok_or(ProtocolError::Malformed)? {
            v5::result::Outcome::Success(payload) => {
                if descriptor.streaming == v5::Streaming::AssetBulk as i32 {
                    return Err(ProtocolError::Malformed);
                }
                if payload.type_name != descriptor.result_type {
                    return Err(ProtocolError::Malformed);
                }
                payload
            }
            v5::result::Outcome::Error(payload) => {
                if !descriptor.error_types.contains(&payload.type_name) {
                    return Err(ProtocolError::Malformed);
                }
                payload
            }
            v5::result::Outcome::AssetMetadata(metadata) => {
                if descriptor.streaming != v5::Streaming::AssetBulk as i32 {
                    return Err(ProtocolError::Malformed);
                }
                return crate::asset::validate_metadata(
                    metadata,
                    &descriptor.result_type,
                    self.config.local_role == v5::PeerRole::Relay,
                )
                .map_err(wire_error);
            }
        };
        if payload.payload.len() as u64 > limits::INLINE_BODY_BYTES {
            return Err(ProtocolError::Limit);
        }
        if self.config.local_role == v5::PeerRole::Relay {
            return Ok(());
        }
        if self.remote() {
            crate::validate_compatible(&payload.type_name, &payload.payload).map_err(wire_error)
        } else {
            crate::validate_binary(&payload.type_name, &payload.payload).map_err(wire_error)
        }
    }

    fn late_id(&self, request_id: &str) -> Result<(), ProtocolError> {
        if request_id
            .parse::<u64>()
            .ok()
            .is_some_and(|id| id > 0 && id < self.next_request && id.to_string() == request_id)
        {
            return Ok(());
        }
        Err(ProtocolError::Malformed)
    }

    fn bulk_contract(&self, start: &v5::BulkStart, incoming: bool) -> Result<(), ProtocolError> {
        let pending = if incoming {
            &self.requests
        } else {
            &self.incoming
        }
        .get(&start.request_id)
        .ok_or(ProtocolError::Malformed)?;
        if !pending.sent || pending.operation_id != start.operation_id {
            return Err(ProtocolError::Malformed);
        }
        let descriptor = self.descriptor(start.operation_id)?;
        let kind = match v5::Streaming::try_from(descriptor.streaming)
            .map_err(|_| ProtocolError::Malformed)?
        {
            v5::Streaming::TypedBulk => v5::ContentKind::TypedMessage,
            v5::Streaming::AssetBulk => v5::ContentKind::Asset,
            _ => return Err(ProtocolError::Malformed),
        };
        if start.content_kind != kind as i32
            || start.type_name != descriptor.result_type
            || start.transfer_id.is_empty()
        {
            return Err(ProtocolError::Malformed);
        }
        if kind == v5::ContentKind::Asset
            && (pending.asset_count != Some(start.byte_count)
                || u64::from(start.chunk_count)
                    != start.byte_count.div_ceil(limits::BULK_PIECE_BYTES))
        {
            return Err(ProtocolError::Malformed);
        }
        let transfers = if incoming {
            &self.transfers
        } else {
            &self.outgoing_transfers
        };
        if transfers.len() >= limits::BULK_TRANSFERS as usize
            || transfers.contains_key(&start.transfer_id)
            || transfers
                .values()
                .any(|transfer| transfer.start.request_id == start.request_id)
        {
            return Err(ProtocolError::Limit);
        }
        if start.byte_count > limits::BULK_MESSAGE_BYTES
            || (start.chunk_count == 0
                && !(kind == v5::ContentKind::Asset && start.byte_count == 0))
            || u64::from(start.chunk_count) > limits::BULK_PIECES
            || start.byte_count > u64::from(start.chunk_count) * limits::BULK_PIECE_BYTES
        {
            return Err(ProtocolError::Limit);
        }
        if (!incoming || self.config.local_role != v5::PeerRole::Relay)
            && transfers
                .values()
                .map(|transfer| transfer.start.byte_count)
                .sum::<u64>()
                .checked_add(start.byte_count)
                .is_none_or(|total| total > limits::BULK_MESSAGE_BYTES)
        {
            return Err(ProtocolError::Limit);
        }
        Ok(())
    }

    fn piece_contract(&self, piece: &v5::BulkPiece, incoming: bool) -> Result<(), ProtocolError> {
        let transfer = if incoming {
            &self.transfers
        } else {
            &self.outgoing_transfers
        }
        .get(&piece.transfer_id)
        .ok_or(ProtocolError::Malformed)?;
        if piece.index != transfer.index
            || (transfer.start.content_kind == v5::ContentKind::Asset as i32
                && piece.data.len() as u64
                    != (transfer.start.byte_count - transfer.received)
                        .min(limits::BULK_PIECE_BYTES))
            || piece.offset != transfer.received
            || piece.index >= transfer.start.chunk_count
            || piece.data.len() as u64 > limits::BULK_PIECE_BYTES
            || transfer
                .received
                .checked_add(piece.data.len() as u64)
                .is_none_or(|total| total > transfer.start.byte_count)
        {
            return Err(ProtocolError::Malformed);
        }
        Ok(())
    }

    fn end_contract(&self, end: &v5::BulkEnd, incoming: bool) -> Result<(), ProtocolError> {
        let transfer = if incoming {
            &self.transfers
        } else {
            &self.outgoing_transfers
        }
        .get(&end.transfer_id)
        .ok_or(ProtocolError::Malformed)?;
        if end.byte_count != transfer.received {
            return Err(ProtocolError::Malformed);
        }
        match end.outcome.as_ref().ok_or(ProtocolError::Malformed)? {
            v5::bulk_end::Outcome::Success(_) => {
                if transfer.received != transfer.start.byte_count
                    || transfer.index != transfer.start.chunk_count
                {
                    return Err(ProtocolError::Malformed);
                }
            }
            v5::bulk_end::Outcome::Error(error) => {
                let terminal_role = if incoming {
                    v5::PeerRole::RemoteClient
                } else {
                    v5::PeerRole::Relay
                };
                if !self
                    .descriptor(transfer.start.operation_id)?
                    .error_types
                    .contains(&error.type_name)
                    && !(self.config.local_role == terminal_role && self.abort_terminal(error))
                {
                    return Err(ProtocolError::Malformed);
                }
                if self.config.local_role != v5::PeerRole::Relay {
                    crate::validate_binary(&error.type_name, &error.payload).map_err(wire_error)?;
                }
            }
        }
        Ok(())
    }

    fn cancel_incoming(&mut self, cancel: &v5::Cancel) -> Result<Vec<Decision>, ProtocolError> {
        let target = cancel.target.as_ref().ok_or(ProtocolError::Malformed)?;
        let request_id = match target {
            v5::cancel::Target::RequestId(id) => id.clone(),
            v5::cancel::Target::TransferId(id) => {
                let Some(transfer) = self.outgoing_transfers.get(id) else {
                    return Ok(Vec::new());
                };
                transfer.start.request_id.clone()
            }
        };
        let Some(pending) = self.incoming.get(&request_id) else {
            return Ok(Vec::new());
        };
        let mutation =
            self.descriptor(pending.operation_id)?.mutation == v5::MutationClass::Mutation as i32;
        self.incoming.remove(&request_id);
        self.remove_output(&request_id, None)?;
        Ok(vec![Decision::CancelWork {
            target: target.clone(),
            mutation,
        }])
    }

    fn remove_output(
        &mut self,
        request_id: &str,
        transfer_id: Option<&str>,
    ) -> Result<(), ProtocolError> {
        let ids = self
            .outgoing_transfers
            .iter()
            .filter(|(_, transfer)| transfer.start.request_id == request_id)
            .map(|(id, _)| id.clone())
            .collect::<BTreeSet<_>>();
        let mut released = 0;
        for (index, queue) in self.queues.iter_mut().enumerate() {
            let before = queue.iter().map(|record| record.bytes).sum::<u64>();
            queue.retain(|queued| match &queued.frame.body {
                Some(v5::frame::Body::Request(request)) => request.request_id != request_id,
                Some(v5::frame::Body::Result(result)) => result.request_id != request_id,
                Some(v5::frame::Body::BulkStart(start)) => start.request_id != request_id,
                Some(v5::frame::Body::BulkPiece(piece)) => {
                    !ids.contains(&piece.transfer_id)
                        && transfer_id != Some(piece.transfer_id.as_str())
                }
                Some(v5::frame::Body::BulkEnd(end)) => {
                    !ids.contains(&end.transfer_id) && transfer_id != Some(end.transfer_id.as_str())
                }
                _ => true,
            });
            let removed = before - queue.iter().map(|queued| queued.bytes).sum::<u64>();
            self.queued_bytes[index] -= removed;
            released += removed;
        }
        self.outgoing_transfers
            .retain(|_, transfer| transfer.start.request_id != request_id);
        if self.prepared.as_ref().is_some_and(|record| {
            record.request_id.as_deref() == Some(request_id)
                || record
                    .transfer_id
                    .as_ref()
                    .is_some_and(|id| ids.contains(id) || transfer_id == Some(id.as_str()))
        }) {
            let record = self.prepared.take().ok_or(ProtocolError::Unknown)?;
            self.queued_bytes[record.class] -= record.bytes;
            released += record.bytes;
        }
        self.release(released)
    }

    pub fn disconnect(&mut self, service_restart: bool) -> Vec<Decision> {
        let mut decisions = self.close(ProtocolError::Closed);
        if let Some(Decision::Closed(close)) = decisions.last_mut() {
            close.code = if service_restart { 1012 } else { 1000 };
        }
        decisions
    }

    pub fn close(&mut self, error: ProtocolError) -> Vec<Decision> {
        if self.phase == Phase::Closed {
            return Vec::new();
        }
        let code = if self.phase != Phase::Established {
            1008
        } else {
            1002
        };
        self.phase = Phase::Closed;
        let forwarded = std::mem::take(&mut self.forwarded_tickets)
            .into_iter()
            .map(|ticket| Decision::EventBatchReleased {
                ticket,
                consumed: false,
            })
            .collect::<Vec<_>>();
        let charge = std::mem::take(&mut self.owned_charge);
        let released = self.reservation.borrow_mut().release(charge);
        debug_assert!(released.is_ok());
        self.admissions.clear();
        self.prepared = None;
        let decisions =
            std::mem::take(&mut self.requests)
                .into_iter()
                .map(|(request_id, pending)| Decision::Settled {
                    request_id,
                    outcome: if pending.sent {
                        Outcome::Unknown
                    } else {
                        Outcome::Unsent
                    },
                });
        let mut decisions = decisions.collect::<Vec<_>>();
        decisions.extend(forwarded);
        decisions.extend(self.incoming.iter().map(|(id, pending)| {
            Decision::CancelWork {
                target: v5::cancel::Target::RequestId(id.clone()),
                mutation: self
                    .descriptors
                    .iter()
                    .find(|descriptor| descriptor.operation_id == pending.operation_id)
                    .is_some_and(|descriptor| {
                        descriptor.mutation == v5::MutationClass::Mutation as i32
                    }),
            }
        }));
        self.incoming.clear();
        self.transfers.clear();
        self.outgoing_transfers.clear();
        self.subscriptions.clear();
        self.sending_subscriptions.clear();
        self.relay_clients.clear();
        self.relay_identities.clear();
        self.resync_fences.clear();
        self.handed_events.clear();
        self.awaiting_subscription.clear();
        self.queues.iter_mut().for_each(VecDeque::clear);
        self.queued_bytes = [0; 4];
        self.pending_pong = None;
        self.pending_cancels = 0;
        self.deferred_cancels.clear();
        self.release_event_capacity();
        self.send = std::array::from_fn(|_| Ledger::new(0));
        self.receive = std::array::from_fn(|_| ReceiveLedger::default());
        self.track_send.clear();
        self.track_receive.clear();
        self.track_rotations = [None, None, None, None];
        self.data_turn = 0;
        decisions.push(Decision::Closed(Close {
            code,
            category: error,
        }));
        decisions
    }

    fn release_event_capacity(&mut self) {
        if let Some(pool) = self.event_capacity.take() {
            pool.release(self.total_handed_bytes(1));
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.release_event_capacity();
        let released = self.reservation.borrow_mut().release(self.owned_charge);
        debug_assert!(released.is_ok());
    }
}

fn handshake(body: v5::frame::Body, epoch: Option<String>) -> v5::Frame {
    v5::Frame {
        revision: 5,
        connection_epoch: epoch,
        ledger: None,
        delivery_ordinal: None,
        tiny_consumed_through: None,
        body: Some(body),
    }
}

fn digest() -> Vec<u8> {
    crate::CONTRACT_DIGEST
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let digit = |byte: u8| {
                if byte.is_ascii_digit() {
                    byte - b'0'
                } else {
                    byte - b'a' + 10
                }
            };
            digit(pair[0]) * 16 + digit(pair[1])
        })
        .collect()
}

fn subscription_track_id(scope: &v5::Scope, subscription_id: &str, is_log: bool) -> String {
    match &scope.target {
        Some(v5::scope::Target::Machine(_)) => "index".to_owned(),
        Some(v5::scope::Target::Session(session)) => {
            if is_log {
                format!("session/{session}/log/{subscription_id}")
            } else {
                format!("session/{session}/live")
            }
        }
        _ => format!("global/{subscription_id}"),
    }
}

fn event_batch_priority(batch: &v5::EventBatch, is_log: bool) -> u8 {
    if is_log || matches!(batch.scope.target, Some(v5::scope::Target::Machine(_))) {
        return 1;
    }
    if !batch.events.is_empty() && batch.events.iter().all(is_ephemeral_delta) {
        return 2;
    }
    1
}

fn is_ephemeral_delta(record: &v5::EventRecord) -> bool {
    if record.durable.is_some() {
        return false;
    }
    if record.event.type_name == "ycoding.v5.PublicEvent" {
        return first_wire_tag(&record.event.payload)
            .is_some_and(|tag| matches!(tag, 42 | 45 | 48 | 51 | 58));
    }
    true
}

fn first_wire_tag(bytes: &[u8]) -> Option<u32> {
    let mut value = 0u64;
    for (index, &byte) in bytes.iter().take(10).enumerate() {
        value |= u64::from(byte & 0x7f) << (index * 7);
        if byte & 0x80 == 0 {
            return Some((value >> 3) as u32);
        }
    }
    None
}

fn classify(body: &v5::frame::Body) -> usize {
    match body {
        v5::frame::Body::EventBatch(_) | v5::frame::Body::StreamEnd(_) => 1,
        v5::frame::Body::BulkPiece(_) => 2,
        v5::frame::Body::Control(v5::Control {
            kind:
                Some(
                    v5::control::Kind::Ping(_)
                    | v5::control::Kind::Pong(_)
                    | v5::control::Kind::Credit(_)
                    | v5::control::Kind::Cancel(_),
                ),
        }) => 3,
        _ => 0,
    }
}

fn class_index(class: i32) -> Result<usize, ProtocolError> {
    v5::LedgerClass::try_from(class)
        .map(|class| class as usize - 1)
        .map_err(|_| ProtocolError::Malformed)
}

fn wire_error(error: crate::WireError) -> ProtocolError {
    match error.0 {
        "unsupported variant" | "reserved field" => ProtocolError::UnsupportedVariant,
        "connection epoch" | "Ready epoch" | "Hello epoch" => ProtocolError::Epoch,
        "revision" | "handshake identity" | "handshake timeout" | "handshake order"
        | "Ready confirmation" => ProtocolError::Incompatible,
        "direction" | "authenticated peer role" | "peer roles" => ProtocolError::Direction,
        "frame byte limit"
        | "handshake byte limit"
        | "tiny byte limit"
        | "window limit"
        | "request bounds"
        | "result bounds"
        | "event batch bounds"
        | "bulk announcement bounds"
        | "bulk piece bounds"
        | "bulk end bounds" => ProtocolError::Limit,
        _ => ProtocolError::Malformed,
    }
}
