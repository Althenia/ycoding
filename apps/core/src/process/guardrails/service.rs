use super::{CustomLayer, Evaluation, INVALID_CONFIGURATION};
use crate::coordination::decisions::{
    Appended, Claim, EscalateRequest, Escalated, Reconsider, Reconsidered,
    Snapshot as RequestSnapshot, append, coordination_decline_feedback, deferred_review,
    denied_feedback, id_text,
};
use crate::coordination::{
    Error as CoordError,
    runtime::{Decision, DecisionOutcome},
};
use crate::session::activity::{self, Tracked};
use crate::{
    model_incident::record::{self as incidents, GuardrailInput},
    session::{
        autonomy::ExecutionMode,
        review::{self, FingerprintInput, GrantKind, OpenInput},
    },
    tools::policy::{
        Authority, Effect, Publisher, Reviews, SessionAuthority, Wait, shell_prefix, state,
    },
};
use futures_channel::oneshot;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    ops::Bound,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonObject, JsonPath, JsonValue, LosslessString, ObjectDecoder,
    ObjectEncoder, guardrail, model_incident, schema::NonNegativeInt, session_id::SessionId,
    session_review, stringify_json,
};
use ycoding_store::{
    IndexOrder, IndexQuery, KeyPart, Receipt, TableSpec,
    session::{Event, EventTable, NewEvent},
    tuple_key,
};

const APPROVED: &str = "session.guardrail.approved.2";
const HISTORY_CACHE_LIMIT: usize = 256;

#[derive(Clone, Debug)]
pub struct Input {
    pub session_id: SessionId,
    pub action: String,
    pub resources: Vec<LosslessString>,
    pub metadata: Option<JsonObject>,
    pub skip_review: bool,
    pub holder: Option<LosslessString>,
    pub source: Option<guardrail::Source>,
}
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub shells: u64,
    pub subagents: u64,
    pub reviews: u64,
    pub shell_wait: Duration,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            shells: 8,
            subagents: 8,
            reviews: 16,
            shell_wait: Duration::from_secs(60),
        }
    }
}
pub type CustomLayers = Arc<dyn Fn() -> Vec<CustomLayer> + Send + Sync>;

#[derive(Clone)]
pub struct Settings {
    pub workdir: LosslessString,
    pub custom: CustomLayers,
    pub enabled: bool,
    pub limits: Limits,
}

#[derive(Debug)]
pub enum Error {
    Authority(state::Error),
    Permission(crate::tools::policy::permissions::Error),
    Store(ycoding_store::Error),
    Publish(String),
    Blocked(Evaluation),
    Declined,
    Corrected(LosslessString),
    NotFound,
    Deferred {
        request_id: guardrail::RequestId,
        item_id: session_review::Id,
        rule_ids: Vec<LosslessString>,
    },
    ReviewFull {
        limit: usize,
    },
    Review(review::Error),
    ReviewUnavailable,
    DeferredReview(Box<DeferredReview>),
    CapExceeded {
        root_session_id: SessionId,
        counter: &'static str,
        current: u64,
        limit: u64,
        holders: Vec<LosslessString>,
        waited_ms: u64,
    },
}

#[derive(Debug)]
pub struct DeferredReview {
    pub request_id: guardrail::RequestId,
    pub session_id: SessionId,
    pub outcome: review::DeferOutcome,
    pub action: LosslessString,
    pub resources: Vec<LosslessString>,
    pub rule_ids: Vec<LosslessString>,
}
impl From<state::Error> for Error {
    fn from(value: state::Error) -> Self {
        Self::Authority(value)
    }
}
impl Error {
    pub fn review_message(&self) -> Option<String> {
        match self {
            Self::Corrected(feedback) => Some(String::from_utf16_lossy(
                &feedback.code_units().collect::<Vec<_>>(),
            )),
            _ => None,
        }
    }

    pub fn capacity_message(&self) -> Option<String> {
        let Self::CapExceeded {
            counter,
            current,
            limit,
            holders,
            waited_ms,
            ..
        } = self
        else {
            return None;
        };
        let (subject, state, item, setting) = match *counter {
            "shells" => ("Shell", "running", "shell", "max_concurrent_shells"),
            "subagents" => (
                "Subagent",
                "running",
                "subagent",
                "max_concurrent_subagents",
            ),
            _ => ("Pending review", "pending", "review", "max_pending_reviews"),
        };
        let holders = if holders.is_empty() {
            String::new()
        } else {
            format!(
                " ({})",
                holders
                    .iter()
                    .map(|holder| String::from_utf16_lossy(
                        &holder.code_units().collect::<Vec<_>>()
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let waited = if *waited_ms == 0 {
            String::new()
        } else {
            format!("; waited {}s", (*waited_ms as f64 / 1000.0).round() as u64)
        };
        Some(format!(
            "{subject} limit reached: {current}/{limit} {counter} {state} in this session family{holders}{waited}. Wait for or stop a {state} {item}, or raise guardrails.{setting}."
        ))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Kind {
    Shell,
    Subagent,
    Review,
}
impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Shell => "shells",
            Self::Subagent => "subagents",
            Self::Review => "reviews",
        }
    }
    fn limit(self, limits: Limits) -> u64 {
        match self {
            Self::Shell => limits.shells,
            Self::Subagent => limits.subagents,
            Self::Review => limits.reviews,
        }
    }
}

type Sender = oneshot::Sender<Result<Reservation, Error>>;

struct Pending {
    order: u64,
    request: guardrail::Request,
    sender: Sender,
    review: Reservation,
    holder: Option<LosslessString>,
    source: Option<guardrail::Source>,
    fingerprint: session_review::Fingerprint,
    reviewed: bool,
}
struct Waiter {
    id: u64,
    holder: Option<LosslessString>,
    request: Option<guardrail::RequestId>,
    sender: Sender,
}
#[derive(Default)]
struct Pool {
    slots: Vec<(u64, Option<LosslessString>)>,
    waiters: VecDeque<Waiter>,
}
#[derive(Default)]
struct State {
    pending: BTreeMap<guardrail::RequestId, Pending>,
    approvals: BTreeMap<SessionId, u64>,
    blocked: BTreeMap<SessionId, u64>,
    sequences: BTreeMap<SessionId, u64>,
    pools: BTreeMap<(SessionId, Kind), Pool>,
    next_slot: u64,
}
#[derive(Clone, Default)]
struct RootHistory {
    members: BTreeSet<LosslessString>,
    seen_events: BTreeSet<LosslessString>,
    dismissals: Vec<guardrail::Dismissal>,
    decisions: Vec<guardrail::StatusDecision>,
}

#[derive(Default)]
struct HistoryCache {
    epoch: u64,
    tick: u64,
    roots: BTreeMap<LosslessString, (u64, Arc<RootHistory>)>,
    member_to_root: BTreeMap<LosslessString, LosslessString>,
}

impl HistoryCache {
    fn clear(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.roots.clear();
        self.member_to_root.clear();
    }

    fn remove_root(&mut self, root: &LosslessString) {
        if let Some((_, old)) = self.roots.remove(root) {
            for member in &old.members {
                self.member_to_root.remove(member);
            }
        }
    }

    fn insert_root(&mut self, root: LosslessString, history: Arc<RootHistory>) {
        self.remove_root(&root);
        for member in &history.members {
            self.member_to_root.insert(member.clone(), root.clone());
        }
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        self.roots.insert(root, (tick, history));
        if self.roots.len() > HISTORY_CACHE_LIMIT
            && let Some(oldest) = self
                .roots
                .iter()
                .min_by_key(|(_, (used, _))| *used)
                .map(|(root, _)| root.clone())
        {
            self.remove_root(&oldest);
        }
    }
}

enum HistoryItem {
    Dismissal(guardrail::Dismissal),
    Decision(guardrail::StatusDecision),
}

fn parse_history_event(event: &Event) -> Result<Option<HistoryItem>, ycoding_schema::DecodeError> {
    let type_ = event.type_.as_str();
    if !matches!(
        type_,
        Some("session.guardrail.dismissed.1" | "session.guardrail.decided.1")
    ) {
        return Ok(None);
    }
    let path = JsonPath::default();
    let object = ObjectDecoder::new(&event.data, &path)?;
    let session_id = object
        .optional("reviewSessionID")?
        .unwrap_or(SessionId::decode(&JsonValue::String(
            event.aggregate_id.clone(),
        ))?);
    let created = NonNegativeInt::decode(&JsonValue::Number(event.created as f64))?;
    if type_ == Some("session.guardrail.dismissed.1") {
        let confidence: guardrail::Confidence = object.field("confidence")?;
        Ok(Some(HistoryItem::Dismissal(guardrail::Dismissal {
            session_id,
            created,
            event_id: event.id.clone(),
            rule_id: object.field("ruleID")?,
            confidence: confidence.get(),
            source: object.optional("source")?,
        })))
    } else {
        let decided_by = match object.optional::<guardrail::DecidedBy>("decidedBy")? {
            Some(decided_by) => Some(decided_by),
            None => match object
                .optional::<LosslessString>("actor")?
                .as_ref()
                .and_then(LosslessString::as_str)
            {
                Some("coordinator") => Some(guardrail::DecidedBy::Coordinator),
                _ => None,
            },
        };
        Ok(Some(HistoryItem::Decision(guardrail::StatusDecision {
            session_id,
            created,
            request_id: object.field("requestID")?,
            reply: object.field("reply")?,
            decided_by,
            authority: object.optional("authority")?,
            choice: object.optional("choice")?,
            confidence: object.optional("confidence")?,
            grades: object.optional("grades")?,
            rule_ids: object.optional("ruleIDs")?,
            source: object.optional("source")?,
            reason: object.optional("reason")?,
        })))
    }
}

struct Inner {
    authority: Authority,
    settings: Settings,
    publish: Publisher,
    state: Tracked<State>,
    history: Mutex<HistoryCache>,
    _observation: OnceLock<ycoding_store::ProjectionObservation>,
    reconsidering: Arc<Mutex<BTreeSet<guardrail::RequestId>>>,
    context: OnceLock<Arc<crate::coordination::decision_context::Service>>,
    reviews: OnceLock<Reviews>,
    reviewer: OnceLock<crate::tools::policy::reviewer::Reviewer>,
}
#[derive(Clone)]
pub struct Guardrails(Arc<Inner>);
pub struct Admission {
    pub effect: Effect,
    pub request: Option<guardrail::Request>,
    pub reservation: Option<Reservation>,
    pub wait: Option<Wait<Result<Reservation, Error>>>,
}

struct Reserved {
    service: Weak<Inner>,
    root: SessionId,
    kind: Option<Kind>,
    slot: u64,
    released: AtomicBool,
}
#[derive(Clone)]
pub struct Reservation(Arc<Reserved>);
impl Reservation {
    pub fn release(&self) {
        self.0.release();
    }
    fn release_unlocked(&self, state: &mut State) {
        if self.0.released.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Some(kind) = self.0.kind {
            release_slot(state, &self.0.service, &self.0.root, kind, self.0.slot);
        }
    }
}
impl Reserved {
    fn release(&self) {
        if self.released.swap(true, Ordering::AcqRel) {
            return;
        }
        let (Some(service), Some(kind)) = (self.service.upgrade(), self.kind) else {
            return;
        };
        let mut state = service
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        release_slot(&mut state, &self.service, &self.root, kind, self.slot);
    }
}
impl Drop for Reserved {
    fn drop(&mut self) {
        self.release();
    }
}

fn advance(state: &mut State, root: &SessionId) {
    *state.sequences.entry(root.clone()).or_default() += 1;
}
fn release_slot(state: &mut State, service: &Weak<Inner>, root: &SessionId, kind: Kind, slot: u64) {
    let key = (root.clone(), kind);
    if let Some(pool) = state.pools.get_mut(&key) {
        pool.slots.retain(|(id, _)| *id != slot);
        while let Some(waiter) = pool.waiters.pop_front() {
            pool.slots.push((waiter.id, waiter.holder));
            let granted = Reservation(Arc::new(Reserved {
                service: service.clone(),
                root: root.clone(),
                kind: Some(kind),
                slot: waiter.id,
                released: AtomicBool::new(false),
            }));
            let Err(returned) = waiter.sender.send(Ok(granted)) else {
                break;
            };
            if let Ok(abandoned) = returned {
                abandoned.0.released.store(true, Ordering::Release);
            }
            pool.slots.retain(|(id, _)| *id != waiter.id);
        }
        if pool.slots.is_empty() && pool.waiters.is_empty() {
            state.pools.remove(&key);
        }
    }
    advance(state, root);
}
fn exceeded(state: &State, root: &SessionId, kind: Kind, limit: u64, waited_ms: u64) -> Error {
    let slots = state
        .pools
        .get(&(root.clone(), kind))
        .map_or(&[][..], |pool| pool.slots.as_slice());
    Error::CapExceeded {
        root_session_id: root.clone(),
        counter: kind.label(),
        current: slots.len() as u64,
        limit,
        holders: slots
            .iter()
            .filter_map(|(_, holder)| holder.clone())
            .collect(),
        waited_ms,
    }
}

impl Guardrails {
    pub(crate) fn native_identity(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }
    pub(crate) fn reply_native(
        &self,
        session: &SessionId,
        id: &guardrail::RequestId,
        fingerprint: &str,
        allow: bool,
        gate: &crate::dots::authority::Gate,
    ) -> Result<(), Error> {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let item = state
            .pending
            .get(id)
            .filter(|item| {
                &item.request.session_id == session
                    && crate::dots::authority::fingerprint(&item.request) == fingerprint
            })
            .ok_or(Error::NotFound)?;
        let service = self.clone();
        let expected = item.request.clone();
        gate.receipt_checked(
            &self.0.authority.store,
            session,
            ObjectEncoder::new()
                .field("kind", "guardrail")
                .field("requestID", id)
                .field("fingerprint", fingerprint)
                .finish(),
            Some(if allow { "once" } else { "reject" }),
            move || {
                if !allow {
                    return Ok(true);
                }
                let current = service
                    .evaluate(&Input {
                        session_id: expected.session_id.clone(),
                        action: expected
                            .action
                            .to_utf8()
                            .map_err(|_| "Guardrail action is invalid".to_owned())?,
                        resources: expected.resources.clone(),
                        metadata: expected.metadata.clone(),
                        skip_review: false,
                        holder: None,
                        source: None,
                    })
                    .map_err(|_| "Guardrail authority is unavailable".to_owned())?;
                let mut expected_rules = expected.rule_ids.clone();
                expected_rules.sort();
                let mut current_rules = current.rule_ids;
                current_rules.sort();
                Ok(current.effect != Effect::Deny
                    && (current.effect == Effect::Allow || current_rules == expected_rules))
            },
        )
        .map_err(Error::Store)?;
        let item = remove_pending(&mut state, id).expect("pending guardrail held by lock");
        let root = item.request.root_session_id.clone();
        let published = state::emit::<guardrail::Replied>(
            &self.0.publish,
            &guardrail::RepliedData {
                root_session_id: root.clone(),
                session_id: session.clone(),
                request_id: id.clone(),
                reply: if allow {
                    guardrail::Reply::Once
                } else {
                    guardrail::Reply::Reject
                },
                decided_by: None,
                authority: None,
                choice: None,
                confidence: None,
                grades: None,
            },
        );
        if !allow {
            let recorded = self.reject_incident(&item);
            let _ = item.sender.send(Err(Error::Declined));
            published.map_err(Error::Publish)?;
            return recorded;
        }
        *state.approvals.entry(root.clone()).or_default() += 1;
        advance(&mut state, &root);
        let kind = match item.request.action.as_str() {
            Some("shell") => Some(Kind::Shell),
            Some("subagent") => Some(Kind::Subagent),
            _ => None,
        };
        if kind == Some(Kind::Shell) && self.full(&state, &root, Kind::Shell) {
            self.queue_shell(
                &mut state,
                &root,
                item.holder,
                Some(id.clone()),
                item.sender,
            );
        } else {
            let reservation = self.reserve(&mut state, &root, kind, item.holder);
            if let Err(Ok(reservation)) = item.sender.send(reservation) {
                reservation.release_unlocked(&mut state);
            }
        }
        published.map_err(Error::Publish)
    }
    pub fn new(authority: Authority, settings: Settings, publish: Publisher) -> Self {
        let inner = Arc::new(Inner {
            authority,
            settings,
            publish,
            state: Tracked::default(),
            history: Mutex::new(HistoryCache::default()),
            _observation: OnceLock::new(),
            reconsidering: Arc::new(Mutex::new(BTreeSet::new())),
            context: OnceLock::new(),
            reviews: OnceLock::new(),
            reviewer: OnceLock::new(),
        });
        let weak = Arc::downgrade(&inner);
        let observation =
            inner
                .authority
                .store
                .observe_projections(move |tables, _keys, events, _position| {
                    let Some(inner) = weak.upgrade() else {
                        return false;
                    };
                    if !tables.contains(&EventTable::NAME) && events.is_empty() {
                        return true;
                    }
                    if tables.contains(&EventTable::NAME) && events.is_empty() {
                        let mut cache = inner
                            .history
                            .lock()
                            .unwrap_or_else(|error| error.into_inner());
                        cache.clear();
                        return true;
                    }
                    let mut relevant = false;
                    let mut invalidate = false;
                    for event in events {
                        match event.type_.as_str() {
                            Some(
                                "session.guardrail.dismissed.1" | "session.guardrail.decided.1",
                            ) => {
                                relevant = true;
                            }
                            Some("session.deleted.1") => {
                                invalidate = true;
                            }
                            _ => {}
                        }
                    }
                    if !relevant && !invalidate {
                        return true;
                    }
                    let mut cache = inner
                        .history
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    if invalidate {
                        cache.clear();
                        return true;
                    }
                    for event in events {
                        if !matches!(
                            event.type_.as_str(),
                            Some("session.guardrail.dismissed.1" | "session.guardrail.decided.1")
                        ) {
                            continue;
                        }
                        let Some(root) = cache.member_to_root.get(&event.aggregate_id).cloned()
                        else {
                            cache.clear();
                            return true;
                        };
                        let Ok(Some(item)) = parse_history_event(event) else {
                            cache.clear();
                            return true;
                        };
                        cache.epoch = cache.epoch.wrapping_add(1);
                        if let Some((_, entry)) = cache.roots.get_mut(&root) {
                            if entry.seen_events.contains(&event.id) {
                                continue;
                            }
                            let mut next = (**entry).clone();
                            next.seen_events.insert(event.id.clone());
                            match item {
                                HistoryItem::Dismissal(dismissal) => {
                                    next.dismissals.push(dismissal);
                                    next.dismissals.sort_by(|left, right| {
                                        (left.created.get(), &left.event_id)
                                            .cmp(&(right.created.get(), &right.event_id))
                                    });
                                }
                                HistoryItem::Decision(decision) => {
                                    next.decisions.push(decision);
                                    next.decisions.sort_by(|left, right| {
                                        (left.created.get(), &left.request_id)
                                            .cmp(&(right.created.get(), &right.request_id))
                                    });
                                }
                            }
                            *entry = Arc::new(next);
                        }
                    }
                    true
                });
        let _ = inner._observation.set(observation);
        Self(inner)
    }

    pub fn set_reviewer(&self, reviewer: Arc<crate::resources::decision::Service>) {
        let _ = self
            .0
            .reviewer
            .set(crate::tools::policy::reviewer::Reviewer::new(reviewer));
    }

    async fn off_reactor<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Self) -> T + Send + 'static,
    ) -> Result<T, ycoding_store::Error> {
        let service = self.clone();
        crate::exec::spawn_blocking(move || work(&service))
            .await
            .map_err(|_| ycoding_store::Error::Closed)
    }

    fn autonomy_fence(&self, session: &SessionId) -> Option<crate::session::autonomy::Snapshot> {
        self.0
            .authority
            .store
            .snapshot()
            .ok()
            .and_then(|snapshot| crate::session::autonomy::inherited_in(&snapshot, session).ok())
    }

    pub fn with_context(
        self,
        context: Arc<crate::coordination::decision_context::Service>,
    ) -> Self {
        let _ = self.0.context.set(context);
        self
    }

    pub fn with_reviews(self, reviews: Reviews) -> Self {
        let _ = self.0.reviews.set(reviews);
        self
    }

    pub fn enabled(&self) -> bool {
        self.0.settings.enabled
    }

    fn workdir(&self, input: &Input) -> LosslessString {
        input
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.get(&"workdir".into()))
            .and_then(|value| match value {
                JsonValue::String(value) => Some(value.clone()),
                _ => None,
            })
            .unwrap_or_else(|| self.0.settings.workdir.clone())
    }

    fn classify(&self, action: &str, resources: &[LosslessString]) -> Evaluation {
        if !self.0.settings.enabled {
            return Evaluation::allow();
        }
        let layers = (self.0.settings.custom)();
        let mut result = super::classify(action, resources, &layers);
        if action != "shell" || result.effect == Effect::Deny || layers.is_empty() {
            return result;
        }
        for resource in resources {
            let Some(line) = resource.as_str() else {
                continue;
            };
            for segment in shell_prefix::shell_targets(line).0 {
                let canonical = segment
                    .as_str()
                    .and_then(shell_prefix::canonical_segment)
                    .map(LosslessString::from);
                for view in std::iter::once(segment).chain(canonical) {
                    if &view == resource {
                        continue;
                    }
                    let check = super::classify(action, &[view], &layers);
                    match check.effect {
                        Effect::Deny => return check,
                        Effect::Allow => continue,
                        Effect::Ask if result.effect == Effect::Allow => result = check,
                        Effect::Ask => {
                            for id in check.rule_ids {
                                if !result.rule_ids.contains(&id) {
                                    result.rule_ids.push(id);
                                }
                            }
                        }
                    }
                }
            }
        }
        result
    }

    pub fn evaluate(&self, input: &Input) -> Result<Evaluation, Error> {
        let result = self.classify(&input.action, &input.resources);
        if result.effect != Effect::Ask {
            return Ok(result);
        }
        let authority = self.0.authority.session(&input.session_id, None)?;
        let approved = self.approved_rules(
            &authority.root_session_id,
            authority.root_autonomy.execution,
            Some((&input.action, &input.resources)),
        )?;
        if result.rule_ids.iter().all(|rule| approved.contains(rule)) {
            return Ok(Evaluation {
                effect: Effect::Allow,
                ..result
            });
        }
        Ok(result)
    }

    fn approved_rules(
        &self,
        root: &SessionId,
        current_mode: ExecutionMode,
        request: Option<(&str, &[LosslessString])>,
    ) -> Result<BTreeSet<LosslessString>, Error> {
        let scope =
            request.and_then(|(action, resources)| shell_prefix::command_scope(action, resources));
        let snapshot = self.0.authority.store.snapshot().map_err(Error::Store)?;
        let mut rules = BTreeSet::new();
        for kind in ["session.guardrail.approved.1", APPROVED] {
            let prefix = tuple_key(&[
                KeyPart::String(root.as_lossless()),
                KeyPart::String(&kind.into()),
            ]);
            let mut after = None;
            loop {
                let rows = snapshot
                    .index_range::<EventTable>(
                        "event_aggregate_type_seq_idx",
                        IndexQuery {
                            lower: Bound::Unbounded,
                            upper: Bound::Unbounded,
                            prefix: Some(&prefix),
                            order: IndexOrder::Ascending,
                            after: after.as_ref(),
                            limit: 128,
                        },
                    )
                    .map_err(Error::Store)?;
                if rows.is_empty() {
                    break;
                }
                after = rows.last().map(|row| row.cursor.clone());
                for row in rows {
                    let path = JsonPath::default();
                    let Ok(object) = ObjectDecoder::new(&row.record.data, &path) else {
                        continue;
                    };
                    let granted_in = match object.optional::<LosslessString>("execution") {
                        Ok(Some(mode)) => mode.as_str().and_then(ExecutionMode::parse),
                        Ok(None) if kind != APPROVED => Some(ExecutionMode::Sandboxed),
                        _ => None,
                    };
                    if !granted_in.is_some_and(|mode| current_mode.accepts_grant(mode)) {
                        continue;
                    }
                    if request.is_some()
                        && kind == APPROVED
                        && !matches!(object.optional::<LosslessString>("commandScope"), Ok(grant) if grant == scope)
                    {
                        continue;
                    }
                    if let Ok(Some(approved)) = object.optional::<Vec<LosslessString>>("ruleIDs") {
                        rules.extend(approved);
                    }
                }
            }
        }
        Ok(rules)
    }

    fn reserve(
        &self,
        state: &mut State,
        root: &SessionId,
        kind: Option<Kind>,
        holder: Option<LosslessString>,
    ) -> Result<Reservation, Error> {
        let slot = state.next_slot;
        if let Some(kind) = kind {
            let limit = kind.limit(self.0.settings.limits);
            if self.full(state, root, kind) {
                return Err(exceeded(state, root, kind, limit, 0));
            }
            state.next_slot += 1;
            state
                .pools
                .entry((root.clone(), kind))
                .or_default()
                .slots
                .push((slot, holder));
            advance(state, root);
        }
        Ok(Reservation(Arc::new(Reserved {
            service: Arc::downgrade(&self.0),
            root: root.clone(),
            kind,
            slot,
            released: AtomicBool::new(false),
        })))
    }

    fn full(&self, state: &State, root: &SessionId, kind: Kind) -> bool {
        state
            .pools
            .get(&(root.clone(), kind))
            .map_or(0, |pool| pool.slots.len() as u64)
            >= kind.limit(self.0.settings.limits)
    }

    fn queue_shell(
        &self,
        state: &mut State,
        root: &SessionId,
        holder: Option<LosslessString>,
        request: Option<guardrail::RequestId>,
        sender: Sender,
    ) -> u64 {
        let id = state.next_slot;
        state.next_slot += 1;
        state
            .pools
            .entry((root.clone(), Kind::Shell))
            .or_default()
            .waiters
            .push_back(Waiter {
                id,
                holder,
                request,
                sender,
            });
        let service = Arc::downgrade(&self.0);
        let timeout_root = root.clone();
        let wait = self.0.settings.limits.shell_wait;
        let task = async move {
            crate::exec::sleep(wait).await;
            let Some(service) = service.upgrade() else {
                return;
            };
            let mut state = service
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let Some(waiter) = take_waiter(&mut state, &timeout_root, |waiter| waiter.id == id)
            else {
                return;
            };
            let error = exceeded(
                &state,
                &timeout_root,
                Kind::Shell,
                service.settings.limits.shells,
                wait.as_millis() as u64,
            );
            let _ = waiter.sender.send(Err(error));
        };
        match crate::exec::try_spawn(task) {
            Ok(handle) => handle.detach(),
            Err(error) => {
                tracing::warn!(
                    session_id = root.as_lossless().to_utf8().unwrap_or_default(),
                    error = %error,
                    "shell queue timeout dispatch rejected; failing waiter"
                );
                if let Some(waiter) = take_waiter(state, root, |waiter| waiter.id == id) {
                    let error = exceeded(
                        state,
                        root,
                        Kind::Shell,
                        self.0.settings.limits.shells,
                        wait.as_millis() as u64,
                    );
                    let _ = waiter.sender.send(Err(error));
                }
            }
        }
        id
    }

    fn abandon(&self, root: &SessionId, id: u64) {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        take_waiter(&mut state, root, |waiter| waiter.id == id);
    }

    pub fn assert(&self, input: Input) -> Result<Admission, Error> {
        self.assert_inner(input, false)
    }

    pub fn assert_deferred(&self, input: Input) -> Result<Admission, Error> {
        self.assert_inner(input, true)
    }

    fn assert_inner(&self, input: Input, deferred: bool) -> Result<Admission, Error> {
        let result = self.evaluate(&input)?;
        self.admit(input, result, deferred)
    }

    fn provenance(&self, session: &SessionId, type_: &str, data: JsonValue) -> Result<(), Error> {
        self.provenance_receipt(session, type_, data)?
            .wait()
            .map_err(Error::Store)
    }

    async fn record_provenance(
        &self,
        session: &SessionId,
        type_: &str,
        data: JsonValue,
    ) -> Result<(), Error> {
        self.provenance_receipt(session, type_, data)?
            .await
            .map_err(Error::Store)
    }

    fn provenance_receipt(
        &self,
        session: &SessionId,
        type_: &str,
        data: JsonValue,
    ) -> Result<Receipt<()>, Error> {
        let event = NewEvent {
            id: crate::session::projector::random_event_id()
                .map_err(Error::Store)?
                .as_lossless()
                .clone(),
            aggregate_id: session.as_lossless().clone(),
            created: now(),
            type_: type_.into(),
            data,
        };
        self.0
            .authority
            .store
            .submit(move |tx| crate::session::projector::append(tx, &event).map(|_| ()))
            .map_err(Error::Store)
    }

    fn admit(&self, input: Input, result: Evaluation, deferred: bool) -> Result<Admission, Error> {
        let authority = self.0.authority.session(&input.session_id, None)?;
        let root = authority.root_session_id.clone();
        let action_kind = match input.action.as_str() {
            "shell" => Some(Kind::Shell),
            "subagent" => Some(Kind::Subagent),
            _ => None,
        };
        let automatic = result.effect == Effect::Allow
            || input.skip_review
            || (result.effect == Effect::Ask
                && !unreadable_rules(&result.rule_ids)
                && authority.root_autonomy.can_auto_guardrail());
        let fingerprint = self.fingerprint(&input, &result, deferred);
        let granted =
            result.effect == Effect::Ask && !automatic && self.consume(&input, &fingerprint)?;
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if result.effect == Effect::Deny {
            *state.blocked.entry(root.clone()).or_default() += 1;
            advance(&mut state, &root);
            state::emit::<guardrail::Decided>(
                &self.0.publish,
                &guardrail::DecidedData {
                    root_session_id: root,
                    session_id: input.session_id,
                    action: input.action.into(),
                    rule_ids: result.rule_ids.clone(),
                    decision: guardrail::Decision::Deny,
                },
            )
            .map_err(Error::Publish)?;
            return Err(Error::Blocked(result));
        }
        if automatic || granted {
            let decided = guardrail::DecidedData {
                root_session_id: root.clone(),
                session_id: input.session_id,
                action: input.action.into(),
                rule_ids: result.rule_ids,
                decision: guardrail::Decision::Allow,
            };
            if action_kind == Some(Kind::Shell) && self.full(&state, &root, Kind::Shell) {
                state::emit::<guardrail::Decided>(&self.0.publish, &decided)
                    .map_err(Error::Publish)?;
                let (sender, receiver) = oneshot::channel();
                let id = self.queue_shell(&mut state, &root, input.holder, None, sender);
                let service = self.clone();
                return Ok(Admission {
                    effect: Effect::Allow,
                    request: None,
                    reservation: None,
                    wait: Some(Wait::new(receiver, move || service.abandon(&root, id))),
                });
            }
            let reservation = self.reserve(&mut state, &root, action_kind, input.holder)?;
            if let Err(error) = state::emit::<guardrail::Decided>(&self.0.publish, &decided) {
                reservation.release_unlocked(&mut state);
                return Err(Error::Publish(error));
            }
            return Ok(Admission {
                effect: Effect::Allow,
                request: None,
                reservation: Some(reservation),
                wait: None,
            });
        }
        let mut request = guardrail::Request {
            id: state::decode_id("grq_", 0),
            created: Some(NonNegativeInt::new(now()).expect("non-negative timestamp")),
            root_session_id: root.clone(),
            session_id: input.session_id,
            action: input.action.into(),
            resources: input.resources,
            rule_ids: result.rule_ids,
            reason: result
                .reason
                .unwrap_or_else(|| "Session guardrail review required".into()),
            risk: None,
            escalation: None,
            coordination_escalation: None,
            metadata: input.metadata,
            source: input.source.clone(),
        };
        if deferred {
            let reviews = self.0.reviews.get().ok_or(Error::ReviewUnavailable)?;
            let review = self.reserve(&mut state, &root, Some(Kind::Review), None)?;
            drop(state);
            let reason = session_review::Reason::Disabled;
            let outcome = defer_explicit(
                &self.0,
                reviews,
                Deferring {
                    request: &request,
                    source: input.source.as_ref(),
                    fingerprint,
                    reason,
                    conversion: false,
                },
            );
            review.release();
            return Err(outcome);
        }
        let mut reviewed = false;
        if !unreadable_rules(&request.rule_ids) && authority.root_autonomy.can_review_guardrail() {
            if let Some(reviewer) = self.0.reviewer.get().cloned() {
                let initial_fence = self.autonomy_fence(&request.session_id);
                drop(state);
                let (sender, receiver) = oneshot::channel();
                let cancellation = crate::tools::code_mode::Cancellation::default();
                let cancel_task = cancellation.clone();
                let service = self.clone();
                let req = request.clone();
                let holder = input.holder;
                let source = input.source;
                crate::exec::spawn(async move {
                    let invocation_key =
                        format!("gr:{}", id_text(&req.id).to_utf8().unwrap_or_default());
                    let outcome = crate::tools::policy::reviewer::review_guardrail(
                        &reviewer,
                        &req.session_id,
                        &req,
                        &cancel_task,
                        &invocation_key,
                    )
                    .await;
                    if cancel_task.is_cancelled() || sender.is_canceled() {
                        return;
                    }
                    let recheck_input = Input {
                        session_id: req.session_id.clone(),
                        action: req.action.to_utf8().unwrap_or_default(),
                        resources: req.resources.clone(),
                        metadata: req.metadata.clone(),
                        skip_review: false,
                        holder: holder.clone(),
                        source: source.clone(),
                    };
                    let fresh = service.off_reactor(move |service| {
                        service.review_state(&recheck_input, initial_fence)
                    }).await;
                    let (recheck, fresh_authority, unchanged) = match fresh {
                        Ok(Ok(fresh)) => fresh,
                        Ok(Err(error)) => { let _ = sender.send(Err(error)); return; }
                        Err(error) => { let _ = sender.send(Err(Error::Store(error))); return; }
                    };
                    if recheck.effect == Effect::Deny {
                        let mut state = service
                            .0
                            .state
                            .lock()
                            .unwrap_or_else(|error| error.into_inner());
                        *state.blocked.entry(root.clone()).or_default() += 1;
                        advance(&mut state, &root);
                        let _ = state::emit::<guardrail::Decided>(
                            &service.0.publish,
                            &guardrail::DecidedData {
                                root_session_id: root.clone(),
                                session_id: req.session_id.clone(),
                                action: req.action.clone(),
                                rule_ids: recheck.rule_ids.clone(),
                                decision: guardrail::Decision::Deny,
                            },
                        );
                        let _ = sender.send(Err(Error::Blocked(recheck)));
                        return;
                    }
                    match outcome {
                        crate::tools::policy::reviewer::ApprovalOutcome::Approve {
                            confidence,
                            grades,
                        } if unchanged => {
                            if let Err(error) = service
                                .record_provenance(
                                    &root,
                                    "session.guardrail.decided.1",
                                    ObjectEncoder::new()
                                        .field("sessionID", &root)
                                        .field("reviewSessionID", &req.session_id)
                                        .field("requestID", &req.id)
                                        .field("reply", &guardrail::Reply::Once)
                                        .field("decidedBy", &guardrail::DecidedBy::DecisionModel)
                                        .field("choice", &guardrail::DecisionChoice::Approve)
                                        .field("confidence", &confidence)
                                        .field("grades", &grades)
                                        .field("ruleIDs", &req.rule_ids)
                                        .optional("source", &source)
                                        .finish(),
                                )
                                .await
                            {
                                let _ = sender.send(Err(error));
                                return;
                            }
                            let mut state = service
                                .0
                                .state
                                .lock()
                                .unwrap_or_else(|error| error.into_inner());
                            *state.approvals.entry(root.clone()).or_default() += 1;
                            advance(&mut state, &root);
                            let decided = guardrail::DecidedData {
                                root_session_id: root.clone(),
                                session_id: req.session_id.clone(),
                                action: req.action.clone(),
                                rule_ids: req.rule_ids.clone(),
                                decision: guardrail::Decision::Allow,
                            };
                            if action_kind == Some(Kind::Shell)
                                && service.full(&state, &root, Kind::Shell)
                            {
                                if let Err(error) =
                                    state::emit::<guardrail::Decided>(&service.0.publish, &decided)
                                {
                                    let _ = sender.send(Err(Error::Publish(error)));
                                    return;
                                }
                                service.queue_shell(
                                    &mut state,
                                    &root,
                                    holder,
                                    Some(req.id.clone()),
                                    sender,
                                );
                                return;
                            }
                            let reservation =
                                match service.reserve(&mut state, &root, action_kind, holder) {
                                    Ok(reservation) => reservation,
                                    Err(error) => {
                                        let _ = sender.send(Err(error));
                                        return;
                                    }
                                };
                            if let Err(error) =
                                state::emit::<guardrail::Decided>(&service.0.publish, &decided)
                            {
                                reservation.release_unlocked(&mut state);
                                let _ = sender.send(Err(Error::Publish(error)));
                                return;
                            }
                            if let Err(Ok(reservation)) = sender.send(Ok(reservation)) {
                                reservation.release_unlocked(&mut state);
                            }
                        }
                        other => {
                            let (reason, escalation) = match other {
                                crate::tools::policy::reviewer::ApprovalOutcome::Escalate {
                                    reason,
                                    escalation,
                                } => (reason, escalation),
                                crate::tools::policy::reviewer::ApprovalOutcome::Approve {
                                    ..
                                } => {
                                    let crate::tools::policy::reviewer::ApprovalOutcome::Escalate {
                                        reason,
                                        escalation,
                                    } = crate::tools::policy::reviewer::ApprovalOutcome::unavailable()
                                    else {
                                        unreachable!()
                                    };
                                    (reason, escalation)
                                }
                            };
                            let mut escalated_req = req;
                            escalated_req.escalation = Some(escalation);
                            if (fresh_authority.root_autonomy.deferred
                                || fresh_authority.autonomy.deferred)
                                && let Some(reviews) = service.0.reviews.get().cloned()
                            {
                                let outcome = open_review(
                                    &service.0,
                                    &reviews,
                                    Deferring {
                                        request: &escalated_req,
                                        source: source.as_ref(),
                                        fingerprint,
                                        reason,
                                        conversion: false,
                                    },
                                )
                                .await;
                                let _ = sender.send(outcome);
                                return;
                            }
                            let mut state = service
                                .0
                                .state
                                .lock()
                                .unwrap_or_else(|error| error.into_inner());
                            if cancel_task.is_cancelled() || sender.is_canceled() {
                                return;
                            }
                            let review = match service.reserve(
                                &mut state,
                                &root,
                                Some(Kind::Review),
                                None,
                            ) {
                                Ok(review) => review,
                                Err(error) => {
                                    let _ = sender.send(Err(error));
                                    return;
                                }
                            };
                            let req_id = escalated_req.id.clone();
                            state.pending.insert(
                                req_id.clone(),
                                Pending {
                                    order: state::next_order(),
                                    request: escalated_req.clone(),
                                    sender,
                                    review,
                                    holder,
                                    source,
                                    fingerprint,
                                    reviewed: true,
                                },
                            );
                            advance(&mut state, &root);
                            match state::emit::<guardrail::Asked>(
                                &service.0.publish,
                                &escalated_req,
                            ) {
                                Ok(()) => service.record_escalation(&escalated_req),
                                Err(error) => {
                                    if let Some(item) = remove_pending(&mut state, &req_id) {
                                        let _ = item.sender.send(Err(Error::Publish(error)));
                                    }
                                }
                            }
                        }
                    }
                })
                .detach();
                let service = self.clone();
                let id = request.id.clone();
                return Ok(Admission {
                    effect: Effect::Ask,
                    request: Some(request),
                    reservation: None,
                    wait: Some(Wait::new(receiver, move || {
                        cancellation.cancel();
                        service.cancel(&id);
                    })),
                });
            }
            let crate::tools::policy::reviewer::ApprovalOutcome::Escalate { escalation, .. } =
                crate::tools::policy::reviewer::ApprovalOutcome::unavailable()
            else {
                unreachable!()
            };
            request.escalation = Some(escalation);
            reviewed = true;
        }
        if (authority.root_autonomy.deferred || authority.autonomy.deferred)
            && let Some(reviews) = self.0.reviews.get().cloned()
        {
            drop(state);
            let (sender, receiver) = oneshot::channel();
            let service = self.clone();
            let deferred = request.clone();
            let reason = if reviewed {
                session_review::Reason::Unavailable
            } else {
                session_review::Reason::Disabled
            };
            crate::exec::spawn(async move {
                let outcome = open_review(
                    &service.0,
                    &reviews,
                    Deferring {
                        request: &deferred,
                        source: input.source.as_ref(),
                        fingerprint,
                        reason,
                        conversion: false,
                    },
                )
                .await;
                if matches!(outcome, Err(Error::Deferred { .. })) {
                    service.record_escalation(&deferred);
                }
                let _ = sender.send(outcome);
            })
            .detach();
            return Ok(Admission {
                effect: Effect::Ask,
                request: Some(request),
                reservation: None,
                wait: Some(Wait::new(receiver, || {})),
            });
        }
        let review = self.reserve(&mut state, &root, Some(Kind::Review), None)?;
        let (sender, receiver) = oneshot::channel();
        let id = request.id.clone();
        state.pending.insert(
            id.clone(),
            Pending {
                order: state::next_order(),
                request: request.clone(),
                sender,
                review,
                holder: input.holder,
                source: input.source,
                fingerprint,
                reviewed,
            },
        );
        advance(&mut state, &root);
        if let Err(error) = state::emit::<guardrail::Asked>(&self.0.publish, &request) {
            remove_pending(&mut state, &id);
            return Err(Error::Publish(error));
        }
        self.record_escalation(&request);
        let service = self.clone();
        Ok(Admission {
            effect: Effect::Ask,
            request: Some(request),
            reservation: None,
            wait: Some(Wait::new(receiver, move || {
                service.cancel(&id);
            })),
        })
    }

    pub async fn defer_pending(&self, session: &SessionId) -> Result<usize, Error> {
        let owner = session.clone();
        let effective = self
            .off_reactor(move |service| {
                let effective = service.0.authority.session(&owner, None)?.root_autonomy;
                if effective.can_auto_guardrail() {
                    service.reconcile_auto(&owner)?;
                }
                Ok::<_, Error>(effective)
            })
            .await
            .map_err(Error::Store)??;
        self.reconcile_review(session, effective);
        let Some(reviews) = self.0.reviews.get().cloned() else {
            return Ok(0);
        };
        let items = {
            let mut state = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let ids = state
                .pending
                .iter()
                .filter(|(_, item)| &item.request.session_id == session)
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>();
            ids.iter()
                .filter_map(|id| remove_pending(&mut state, id))
                .collect::<Vec<_>>()
        };
        let mut deferred = 0;
        for item in items {
            let outcome = open_review(
                &self.0,
                &reviews,
                Deferring {
                    request: &item.request,
                    source: item.source.as_ref(),
                    fingerprint: item.fingerprint.clone(),
                    reason: session_review::Reason::DeferEntry,
                    conversion: true,
                },
            )
            .await;
            if matches!(outcome, Err(Error::Deferred { .. })) {
                deferred += 1;
            }
            let _ = item.sender.send(outcome);
        }
        Ok(deferred)
    }

    fn fingerprint(
        &self,
        input: &Input,
        result: &Evaluation,
        deferred: bool,
    ) -> session_review::Fingerprint {
        let fingerprint = if deferred {
            review::deferred_fingerprint
        } else {
            review::fingerprint
        };
        fingerprint(&FingerprintInput {
            action: input.action.as_str().into(),
            resources: input.resources.clone(),
            workdir: self.workdir(input),
            rule_ids: result.rule_ids.clone(),
            metadata: input.metadata.clone(),
        })
    }

    fn consume(
        &self,
        input: &Input,
        fingerprint: &session_review::Fingerprint,
    ) -> Result<bool, Error> {
        let Some(reviews) = self.0.reviews.get() else {
            return Ok(false);
        };
        reviews
            .service
            .consume_now(&input.session_id, GrantKind::Guardrail, fingerprint, now())
            .map_err(Error::Review)
    }

    async fn record_incident(
        &self,
        request: &guardrail::Request,
        source: Option<&guardrail::Source>,
        decided_by: &str,
    ) -> Result<(), Error> {
        self.incident_receipt(request, source, decided_by)?
            .await
            .map_err(Error::Store)
    }

    fn record_escalation(&self, request: &guardrail::Request) {
        let session = request.session_id.clone();
        let request_id = request.id.clone();
        let failed = move |error: &ycoding_store::Error| {
            tracing::warn!(
                session_id = session.as_lossless().to_utf8().unwrap_or_default(),
                request_id = id_text(&request_id).to_utf8().unwrap_or_default(),
                error = %error,
                "guardrail escalation was not recorded"
            );
        };
        let (id, input) = guardrail_incident(request, request.source.as_ref());
        let refused = failed.clone();
        if let Err(error) = self.0.authority.store.submit_owned(
            move |tx| incidents::escalation(tx, &id, &input).map(|_| ()),
            move |result| {
                if let Err(error) = result {
                    failed(error);
                }
            },
        ) {
            refused(&error);
        }
    }

    fn reject_incident(&self, item: &Pending) -> Result<(), Error> {
        self.incident(&item.request, item.source.as_ref(), "client")
    }

    fn incident(
        &self,
        request: &guardrail::Request,
        source: Option<&guardrail::Source>,
        decided_by: &str,
    ) -> Result<(), Error> {
        self.incident_receipt(request, source, decided_by)?
            .wait()
            .map_err(Error::Store)
    }

    fn incident_receipt(
        &self,
        request: &guardrail::Request,
        source: Option<&guardrail::Source>,
        decided_by: &str,
    ) -> Result<Receipt<()>, Error> {
        let (id, input) = guardrail_incident(request, source);
        let decided_by = model_incident::DecidedBy::decode(&JsonValue::String(decided_by.into()))
            .expect("guardrail decider");
        self.0
            .authority
            .store
            .submit(move |tx| incidents::rejection(tx, &id, &input, &decided_by).map(|_| ()))
            .map_err(Error::Store)
    }

    fn review_state(
        &self,
        input: &Input,
        initial_fence: Option<crate::session::autonomy::Snapshot>,
    ) -> Result<(Evaluation, SessionAuthority, bool), Error> {
        let evaluation = self.evaluate(input)?;
        let authority = self.0.authority.session(&input.session_id, None)?;
        let unchanged = initial_fence.is_some()
            && self.autonomy_fence(&input.session_id) == initial_fence
            && authority.root_autonomy.can_review_guardrail();
        Ok((evaluation, authority, unchanged))
    }

    pub fn reconcile_autonomy(&self, session: &SessionId) -> Result<usize, Error> {
        let authority = self.0.authority.session(session, None)?;
        if authority.root_autonomy.can_auto_guardrail() {
            self.reconcile_auto(session)
        } else {
            self.reconcile_review(session, authority.root_autonomy);
            Ok(0)
        }
    }

    fn reconcile_review(
        &self,
        session: &SessionId,
        effective: crate::session::autonomy::Effective,
    ) {
        if effective.can_review_guardrail() {
            let Some(reviewer) = self.0.reviewer.get().cloned() else {
                return;
            };
            if compio::runtime::Runtime::try_current().is_none()
                && crate::exec::CorePool::global().is_none()
            {
                return;
            }
            let candidates = {
                let mut state = self
                    .0
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                state
                    .pending
                    .iter_mut()
                    .filter(|(_, item)| {
                        &item.request.session_id == session
                            && !item.reviewed
                            && !unreadable_rules(&item.request.rule_ids)
                    })
                    .map(|(id, item)| {
                        item.reviewed = true;
                        (id.clone(), item.request.clone())
                    })
                    .collect::<Vec<_>>()
            };
            for (id, request) in candidates {
                let service = self.clone();
                let reviewer = reviewer.clone();
                let session = session.clone();
                let rollback_id = id.clone();
                let rollback_session = session.clone();
                let task = async move {
                    let Some(_claim) = Claim::acquire(&service.0.reconsidering, id.clone()) else {
                        return;
                    };
                    let owner = session.clone();
                    let initial_fence = service
                        .off_reactor(move |service| service.autonomy_fence(&owner))
                        .await
                        .ok()
                        .flatten();
                    let invocation_key = format!(
                        "gr-reconcile:{}",
                        id_text(&id).to_utf8().unwrap_or_default()
                    );
                    let cancellation = crate::tools::code_mode::Cancellation::default();
                    let outcome = crate::tools::policy::reviewer::review_guardrail(
                        &reviewer,
                        &session,
                        &request,
                        &cancellation,
                        &invocation_key,
                    )
                    .await;
                    let recheck_input = Input {
                        session_id: request.session_id.clone(),
                        action: request.action.to_utf8().unwrap_or_default(),
                        resources: request.resources.clone(),
                        metadata: request.metadata.clone(),
                        skip_review: false,
                        holder: None,
                        source: request.source.clone(),
                    };
                    let Ok(Ok((recheck, fresh_authority, unchanged))) = service
                        .off_reactor(move |service| {
                            service.review_state(&recheck_input, initial_fence)
                        })
                        .await
                    else {
                        return;
                    };
                    let root = fresh_authority.root_session_id.clone();
                    if recheck.effect == Effect::Deny {
                        let mut state = service
                            .0
                            .state
                            .lock()
                            .unwrap_or_else(|error| error.into_inner());
                        let Some(item) = remove_pending(&mut state, &id) else {
                            return;
                        };
                        *state.blocked.entry(root.clone()).or_default() += 1;
                        advance(&mut state, &root);
                        let _ = state::emit::<guardrail::Decided>(
                            &service.0.publish,
                            &guardrail::DecidedData {
                                root_session_id: root,
                                session_id: item.request.session_id,
                                action: item.request.action,
                                rule_ids: recheck.rule_ids.clone(),
                                decision: guardrail::Decision::Deny,
                            },
                        );
                        let _ = item.sender.send(Err(Error::Blocked(recheck)));
                        return;
                    }
                    let crate::tools::policy::reviewer::ApprovalOutcome::Approve {
                        confidence,
                        grades,
                    } = outcome
                    else {
                        return;
                    };
                    if !unchanged {
                        return;
                    }
                    let removed = {
                        let mut state = service
                            .0
                            .state
                            .lock()
                            .unwrap_or_else(|error| error.into_inner());
                        remove_pending(&mut state, &id)
                    };
                    let Some(item) = removed else {
                        return;
                    };
                    let source = item.source.clone();
                    if service
                        .record_provenance(
                            &root,
                            "session.guardrail.decided.1",
                            ObjectEncoder::new()
                                .field("sessionID", &root)
                                .field("reviewSessionID", &item.request.session_id)
                                .field("requestID", &item.request.id)
                                .field("reply", &guardrail::Reply::Once)
                                .field("decidedBy", &guardrail::DecidedBy::DecisionModel)
                                .field("choice", &guardrail::DecisionChoice::Approve)
                                .field("confidence", &confidence)
                                .field("grades", &grades)
                                .field("ruleIDs", &item.request.rule_ids)
                                .optional("source", &source)
                                .finish(),
                        )
                        .await
                        .is_err()
                    {
                        let _ = item.sender.send(Err(Error::Declined));
                        return;
                    }
                    let mut state = service
                        .0
                        .state
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    let _ = state::emit::<guardrail::Replied>(
                        &service.0.publish,
                        &guardrail::RepliedData {
                            root_session_id: root.clone(),
                            session_id: item.request.session_id.clone(),
                            request_id: id.clone(),
                            reply: guardrail::Reply::Once,
                            decided_by: Some(guardrail::DecidedBy::DecisionModel),
                            authority: None,
                            choice: Some(guardrail::DecisionChoice::Approve),
                            confidence: Some(confidence),
                            grades: Some(grades),
                        },
                    );
                    *state.approvals.entry(root.clone()).or_default() += 1;
                    advance(&mut state, &root);
                    let _ = state::emit::<guardrail::Decided>(
                        &service.0.publish,
                        &guardrail::DecidedData {
                            root_session_id: root.clone(),
                            session_id: item.request.session_id.clone(),
                            action: item.request.action.clone(),
                            rule_ids: item.request.rule_ids.clone(),
                            decision: guardrail::Decision::Allow,
                        },
                    );
                    let kind = match item.request.action.as_str() {
                        Some("shell") => Some(Kind::Shell),
                        Some("subagent") => Some(Kind::Subagent),
                        _ => None,
                    };
                    if kind == Some(Kind::Shell) && service.full(&state, &root, Kind::Shell) {
                        service.queue_shell(&mut state, &root, item.holder, Some(id), item.sender);
                    } else {
                        let reservation = service.reserve(&mut state, &root, kind, item.holder);
                        if let Err(Ok(reservation)) = item.sender.send(reservation) {
                            reservation.release_unlocked(&mut state);
                        }
                    }
                };
                match crate::exec::try_spawn(task) {
                    Ok(handle) => handle.detach(),
                    Err(error) => {
                        let mut state = self
                            .0
                            .state
                            .lock()
                            .unwrap_or_else(|error| error.into_inner());
                        if let Some(item) = state.pending.get_mut(&rollback_id) {
                            item.reviewed = false;
                        }
                        tracing::warn!(
                            session_id = rollback_session.as_lossless().to_utf8().unwrap_or_default(),
                            request_id = id_text(&rollback_id).to_utf8().unwrap_or_default(),
                            error = %error,
                            "guardrail autonomy review dispatch rejected; reverted reviewed flag"
                        );
                    }
                }
            }
        }
    }

    fn reconcile_auto(&self, session: &SessionId) -> Result<usize, Error> {
        let candidates = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .pending
            .iter()
            .filter(|(_, item)| {
                &item.request.session_id == session && !unreadable_rules(&item.request.rule_ids)
            })
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        let mut settled = 0;
        for id in candidates {
            match self.reply_as(session, &id, guardrail::Reply::Once, true) {
                Ok(()) => settled += 1,
                Err(Error::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(settled)
    }

    pub fn reply(
        &self,
        session: &SessionId,
        id: &guardrail::RequestId,
        reply: guardrail::Reply,
    ) -> Result<(), Error> {
        self.reply_as(session, id, reply, false)
    }

    fn reply_as(
        &self,
        session: &SessionId,
        id: &guardrail::RequestId,
        reply: guardrail::Reply,
        automatic: bool,
    ) -> Result<(), Error> {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let current = self.0.authority.session(session, None)?;
        let root = current.root_session_id;
        let item = state.pending.get(id).ok_or(Error::NotFound)?;
        if item.request.root_session_id != root {
            return Err(Error::NotFound);
        }
        if automatic
            && (item.request.session_id != *session || !current.root_autonomy.can_auto_guardrail())
        {
            return Err(Error::NotFound);
        }
        let item = remove_pending(&mut state, id).expect("pending request held by lock");
        if reply != guardrail::Reply::Reject {
            let fresh = self.classify(
                item.request.action.as_str().unwrap_or_default(),
                &item.request.resources,
            );
            if fresh.effect == Effect::Deny {
                *state.blocked.entry(root.clone()).or_default() += 1;
                let _ = item.sender.send(Err(Error::Blocked(fresh.clone())));
                state::emit::<guardrail::Decided>(
                    &self.0.publish,
                    &guardrail::DecidedData {
                        root_session_id: root,
                        session_id: item.request.session_id,
                        action: item.request.action,
                        rule_ids: fresh.rule_ids.clone(),
                        decision: guardrail::Decision::Deny,
                    },
                )
                .map_err(Error::Publish)?;
                return Err(Error::Blocked(fresh));
            }
            if fresh.effect == Effect::Ask && fresh.rule_ids != item.request.rule_ids {
                let _ = item.sender.send(Err(Error::Declined));
                return Err(Error::Declined);
            }
        }
        if automatic
            && let Err(error) = state::emit::<guardrail::Decided>(
                &self.0.publish,
                &guardrail::DecidedData {
                    root_session_id: root.clone(),
                    session_id: item.request.session_id.clone(),
                    action: item.request.action.clone(),
                    rule_ids: vec![],
                    decision: guardrail::Decision::Allow,
                },
            )
        {
            let _ = item.sender.send(Err(Error::Declined));
            return Err(Error::Publish(error));
        }
        let grant_always =
            !automatic && reply == guardrail::Reply::Always && !item.request.rule_ids.is_empty();
        let scope = shell_prefix::command_scope(
            item.request.action.as_str().unwrap_or_default(),
            &item.request.resources,
        );
        if let Err(error) = state::emit::<guardrail::Replied>(
            &self.0.publish,
            &guardrail::RepliedData {
                root_session_id: root.clone(),
                session_id: item.request.session_id.clone(),
                request_id: id.clone(),
                reply,
                decided_by: (!automatic).then_some(guardrail::DecidedBy::Manual),
                authority: None,
                choice: None,
                confidence: None,
                grades: None,
            },
        ) {
            let _ = item.sender.send(Err(Error::Declined));
            return Err(Error::Publish(error));
        }
        if !automatic {
            let result = (|| -> Result<(), Error> {
                let decided_event = NewEvent {
                    id: crate::session::projector::random_event_id()
                        .map_err(Error::Store)?
                        .as_lossless()
                        .clone(),
                    aggregate_id: root.as_lossless().clone(),
                    created: now(),
                    type_: "session.guardrail.decided.1".into(),
                    data: ObjectEncoder::new()
                        .field("sessionID", &root)
                        .field("reviewSessionID", &item.request.session_id)
                        .field("requestID", &item.request.id)
                        .field("reply", &reply)
                        .field("decidedBy", &guardrail::DecidedBy::Manual)
                        .field("ruleIDs", &item.request.rule_ids)
                        .optional("source", &item.source)
                        .finish(),
                };
                let approved_event = if grant_always {
                    Some(NewEvent {
                        id: crate::session::projector::random_event_id()
                            .map_err(Error::Store)?
                            .as_lossless()
                            .clone(),
                        aggregate_id: root.as_lossless().clone(),
                        created: now(),
                        type_: APPROVED.into(),
                        data: ObjectEncoder::new()
                            .field("sessionID", &root)
                            .field("ruleIDs", &item.request.rule_ids)
                            .field("execution", current.root_autonomy.execution.as_str())
                            .optional("commandScope", &scope)
                            .finish(),
                    })
                } else {
                    None
                };
                self.0
                    .authority
                    .store
                    .submit(move |tx| {
                        if let Some(approved) = &approved_event {
                            crate::session::projector::append(tx, approved)?;
                        }
                        crate::session::projector::append(tx, &decided_event).map(|_| ())
                    })
                    .map_err(Error::Store)?
                    .wait()
                    .map_err(Error::Store)
            })();
            if let Err(error) = result {
                let _ = item.sender.send(Err(Error::Declined));
                return Err(error);
            }
        }
        if reply == guardrail::Reply::Reject {
            let recorded = self.reject_incident(&item);
            let _ = item.sender.send(Err(Error::Declined));
            return recorded;
        }
        let mut covered = Vec::new();
        if grant_always && scope.is_some() {
            for (id, pending) in &state.pending {
                let request = &pending.request;
                if request.root_session_id == root
                    && request.action == item.request.action
                    && request.rule_ids == item.request.rule_ids
                    && shell_prefix::command_scope("shell", &request.resources) == scope
                {
                    let fresh = self.classify("shell", &request.resources);
                    if fresh.effect == Effect::Ask && fresh.rule_ids == request.rule_ids {
                        covered.push((pending.order, id.clone()));
                    }
                }
            }
            covered.sort_by_key(|(order, _)| *order);
        }
        self.grant_pending(&mut state, &root, item)?;
        for (_, id) in covered {
            let pending = state
                .pending
                .get(&id)
                .expect("covered request held by lock");
            state::emit::<guardrail::Replied>(
                &self.0.publish,
                &guardrail::RepliedData {
                    root_session_id: root.clone(),
                    session_id: pending.request.session_id.clone(),
                    request_id: id.clone(),
                    reply: guardrail::Reply::Always,
                    decided_by: None,
                    authority: None,
                    choice: None,
                    confidence: None,
                    grades: None,
                },
            )
            .map_err(Error::Publish)?;
            let pending = remove_pending(&mut state, &id).expect("covered request held by lock");
            self.grant_pending(&mut state, &root, pending)?;
        }
        Ok(())
    }

    fn grant_pending(
        &self,
        state: &mut State,
        root: &SessionId,
        item: Pending,
    ) -> Result<(), Error> {
        *state.approvals.entry(root.clone()).or_default() += 1;
        advance(state, root);
        let kind = match item.request.action.as_str() {
            Some("shell") => Some(Kind::Shell),
            Some("subagent") => Some(Kind::Subagent),
            _ => None,
        };
        if kind == Some(Kind::Shell) && self.full(state, root, Kind::Shell) {
            self.queue_shell(state, root, item.holder, Some(item.request.id), item.sender);
            return Ok(());
        }
        let reservation = self.reserve(state, root, kind, item.holder);
        if let Err(Ok(reservation)) = item.sender.send(reservation) {
            reservation.release_unlocked(state);
        }
        Ok(())
    }

    pub fn cancel(&self, id: &guardrail::RequestId) {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(item) = remove_pending(&mut state, id) {
            let _ = item.sender.send(Err(Error::Declined));
            return;
        }
        let queued = state.pools.iter().find_map(|((root, _), pool)| {
            pool.waiters
                .iter()
                .any(|waiter| waiter.request.as_ref() == Some(id))
                .then(|| root.clone())
        });
        if let Some(root) = queued {
            take_waiter(&mut state, &root, |waiter| {
                waiter.request.as_ref() == Some(id)
            });
        }
    }
    pub fn cancel_request(
        &self,
        session: &SessionId,
        id: &guardrail::RequestId,
    ) -> Result<(), Error> {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let item = state.pending.get(id).ok_or(Error::NotFound)?;
        let root = self.0.authority.session(session, None)?.root_session_id;
        if item.request.root_session_id != root {
            return Err(Error::NotFound);
        }
        self.close_pending(&mut state, id)
    }
    pub fn retry_request(
        &self,
        session: &SessionId,
        id: &guardrail::RequestId,
    ) -> Result<guardrail::Request, Error> {
        let state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let item = state.pending.get(id).ok_or(Error::NotFound)?;
        let root = self.0.authority.session(session, None)?.root_session_id;
        if item.request.root_session_id != root {
            return Err(Error::NotFound);
        }
        state::emit::<guardrail::Asked>(&self.0.publish, &item.request).map_err(Error::Publish)?;
        Ok(item.request.clone())
    }
    fn close_pending(&self, state: &mut State, id: &guardrail::RequestId) -> Result<(), Error> {
        let reason = guardrail::ClosedReason::Cancelled;
        let item = remove_pending(state, id).ok_or(Error::NotFound)?;
        let request = &item.request;
        let result = self
            .provenance(
                &request.root_session_id,
                "session.guardrail.decided.1",
                ObjectEncoder::new()
                    .field("sessionID", &request.root_session_id)
                    .field("reviewSessionID", &request.session_id)
                    .field("requestID", &request.id)
                    .field("reply", &guardrail::Reply::Reject)
                    .field("reason", &reason)
                    .field("ruleIDs", &request.rule_ids)
                    .optional("source", &item.source)
                    .finish(),
            )
            .and_then(|()| {
                state::emit::<guardrail::Cancelled>(
                    &self.0.publish,
                    &guardrail::CancelledData {
                        root_session_id: request.root_session_id.clone(),
                        session_id: request.session_id.clone(),
                        request_id: request.id.clone(),
                        reason: Some(reason),
                    },
                )
                .map_err(Error::Publish)
            });
        let _ = item.sender.send(Err(Error::Corrected(
            "Guardrail review was cancelled. This action did not run.".into(),
        )));
        result
    }
    pub fn request_snapshot(
        &self,
        session: &SessionId,
        id: &guardrail::RequestId,
    ) -> Result<Option<RequestSnapshot<guardrail::Request>>, CoordError> {
        self.request_snapshot_in(session, id, std::slice::from_ref(session))
    }
    pub fn request_snapshot_in(
        &self,
        session: &SessionId,
        id: &guardrail::RequestId,
        family: &[SessionId],
    ) -> Result<Option<RequestSnapshot<guardrail::Request>>, CoordError> {
        let root = match self.0.authority.session(session, None) {
            Ok(authority) => authority.root_session_id,
            Err(state::Error::NotFound(_)) => return Ok(None),
            Err(error) => return Err(coordination_error(error.into())),
        };
        Ok(self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .pending
            .get(id)
            .filter(|item| {
                item.request.root_session_id == root && family.contains(&item.request.session_id)
            })
            .map(|item| RequestSnapshot {
                order: item.order,
                fingerprint: item.fingerprint.as_lossless().clone(),
                request: item.request.clone(),
            }))
    }
    pub fn request_snapshots(
        &self,
        session: &SessionId,
        limit: usize,
    ) -> Result<Vec<RequestSnapshot<guardrail::Request>>, CoordError> {
        self.request_snapshots_in(session, std::slice::from_ref(session), limit)
    }
    pub fn request_snapshots_in(
        &self,
        session: &SessionId,
        family: &[SessionId],
        limit: usize,
    ) -> Result<Vec<RequestSnapshot<guardrail::Request>>, CoordError> {
        let root = match self.0.authority.session(session, None) {
            Ok(authority) => authority.root_session_id,
            Err(state::Error::NotFound(_)) => return Ok(vec![]),
            Err(error) => return Err(coordination_error(error.into())),
        };
        let mut snapshots = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .pending
            .values()
            .filter(|item| {
                item.request.root_session_id == root && family.contains(&item.request.session_id)
            })
            .map(|item| RequestSnapshot {
                order: item.order,
                fingerprint: item.fingerprint.as_lossless().clone(),
                request: item.request.clone(),
            })
            .collect::<Vec<_>>();
        snapshots.sort_by_key(|snapshot| snapshot.order);
        snapshots.truncate(limit);
        Ok(snapshots)
    }
    fn evaluation_input(request: &guardrail::Request) -> Result<Input, CoordError> {
        Ok(Input {
            session_id: request.session_id.clone(),
            action: request
                .action
                .to_utf8()
                .map_err(|_| CoordError::refused("Guardrail action is invalid"))?,
            resources: request.resources.clone(),
            metadata: request.metadata.clone(),
            skip_review: false,
            holder: None,
            source: request.source.clone(),
        })
    }
    pub async fn reconsider(
        &self,
        session: &SessionId,
        id: &guardrail::RequestId,
        input: Reconsider<guardrail::Request>,
    ) -> Result<Reconsidered, CoordError> {
        let fingerprint = &input.fingerprint;
        let (owner, request_id) = (session.clone(), id.clone());
        let Some(snapshot) = self
            .off_reactor(move |service| service.request_snapshot(&owner, &request_id))
            .await??
            .filter(|snapshot| &snapshot.fingerprint == fingerprint)
        else {
            return Ok(Reconsidered::stale(fingerprint));
        };
        let (request, order) = (snapshot.request, snapshot.order);
        let Some(_claim) = Claim::acquire(&self.0.reconsidering, id.clone()) else {
            return Ok(Reconsidered::escalated(
                fingerprint,
                "native-assessment-in-progress",
            ));
        };
        if input.decision != Some(Decision::Decline) && invalid_configuration(&request) {
            return Ok(Reconsidered::escalated(
                fingerprint,
                "configuration-invalid",
            ));
        }
        if !(input.gate.validate)(request.clone()).await {
            return Ok(Reconsidered::escalated(fingerprint, "delegation-invalid"));
        }
        if input.decision == Some(Decision::Decline) {
            return self
                .settle(session, id, order, &input, |_, _, _| {
                    Ok(Verdict::Settle {
                        outcome: DecisionOutcome::Denied,
                        via: "coordination",
                        reply: guardrail::Reply::Reject,
                        decided: None,
                        blocked: false,
                        provenance: None,
                    })
                })
                .await;
        }
        let evaluation_input = Self::evaluation_input(&request)?;
        let evaluation = self
            .off_reactor(move |service| service.evaluate(&evaluation_input))
            .await?
            .map_err(coordination_error)?;
        if evaluation.effect != Effect::Ask {
            return self
                .settle(session, id, order, &input, |_, evaluation, _| {
                    Ok(match evaluation.effect {
                        Effect::Allow => Verdict::Settle {
                            outcome: DecisionOutcome::Allowed,
                            via: "guardrail-rules",
                            reply: guardrail::Reply::Once,
                            decided: Some(guardrail::Decision::Allow),
                            blocked: false,
                            provenance: None,
                        },
                        Effect::Deny => Verdict::Settle {
                            outcome: DecisionOutcome::Denied,
                            via: "guardrail-rules",
                            reply: guardrail::Reply::Reject,
                            decided: Some(guardrail::Decision::Deny),
                            blocked: true,
                            provenance: None,
                        },
                        Effect::Ask => Verdict::Escalate("guardrail-ask"),
                    })
                })
                .await;
        }
        if evaluation.rule_ids != request.rule_ids {
            return Ok(Reconsidered::stale(fingerprint));
        }
        if input.decision == Some(Decision::Approve) {
            return self
                .settle(session, id, order, &input, |request, evaluation, _| {
                    Ok(match evaluation.effect {
                        Effect::Allow => Verdict::Settle {
                            outcome: DecisionOutcome::Allowed,
                            via: "guardrail-rules",
                            reply: guardrail::Reply::Once,
                            decided: Some(guardrail::Decision::Allow),
                            blocked: false,
                            provenance: None,
                        },
                        Effect::Deny => Verdict::Settle {
                            outcome: DecisionOutcome::Denied,
                            via: "guardrail-rules",
                            reply: guardrail::Reply::Reject,
                            decided: Some(guardrail::Decision::Deny),
                            blocked: true,
                            provenance: None,
                        },
                        Effect::Ask if evaluation.rule_ids != request.rule_ids => Verdict::Stale,
                        Effect::Ask => Verdict::Settle {
                            outcome: DecisionOutcome::Allowed,
                            via: "coordination",
                            reply: guardrail::Reply::Once,
                            decided: Some(guardrail::Decision::Allow),
                            blocked: false,
                            provenance: None,
                        },
                    })
                })
                .await;
        }
        let owner = session.clone();
        let authority = self
            .off_reactor(move |service| service.0.authority.session(&owner, None))
            .await?
            .map_err(|error| coordination_error(error.into()))?;
        if !authority.root_autonomy.can_auto_guardrail() {
            return Ok(Reconsidered::escalated(
                fingerprint,
                "native-assessment-unavailable",
            ));
        }
        self.settle(session, id, order, &input, move |request, evaluation, _| {
            let mut current = evaluation.rule_ids.clone();
            let mut expected = request.rule_ids.clone();
            current.sort();
            expected.sort();
            if evaluation.effect != Effect::Ask || current != expected {
                return Ok(Verdict::Stale);
            }
            Ok(Verdict::Settle {
                outcome: DecisionOutcome::Allowed,
                via: "auto-guardrail",
                reply: guardrail::Reply::Once,
                decided: Some(guardrail::Decision::Allow),
                blocked: false,
                provenance: None,
            })
        })
        .await
    }

    async fn settle(
        &self,
        session: &SessionId,
        id: &guardrail::RequestId,
        order: u64,
        input: &Reconsider<guardrail::Request>,
        decide: impl FnOnce(
            &guardrail::Request,
            &Evaluation,
            &SessionAuthority,
        ) -> Result<Verdict, CoordError>
        + Send
        + 'static,
    ) -> Result<Reconsidered, CoordError> {
        let fingerprint = &input.fingerprint;
        let (owner, request_id) = (session.clone(), id.clone());
        let candidate = self
            .off_reactor(move |service| service.request_snapshot(&owner, &request_id))
            .await??
            .filter(|snapshot| snapshot.order == order && &snapshot.fingerprint == fingerprint);
        let Some(candidate) = candidate else {
            return Ok(Reconsidered::stale(fingerprint));
        };
        if !(input.gate.validate)(candidate.request).await {
            return Ok(Reconsidered::escalated(fingerprint, "delegation-invalid"));
        }
        let (owner, request_id, context) = (session.clone(), id.clone(), input.clone());
        let settled = self
            .off_reactor(move |service| {
                let (session, id, input) = (&owner, &request_id, &context);
                let fingerprint = &input.fingerprint;
                let mut state = service
                    .0
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                let Some(request) = state
                    .pending
                    .get(id)
                    .filter(|item| {
                        item.order == order
                            && item.fingerprint.as_lossless() == fingerprint
                            && &item.request.session_id == session
                    })
                    .map(|item| item.request.clone())
                else {
                    return Ok::<_, CoordError>(Err(Reconsidered::stale(fingerprint)));
                };
                if !(input.gate.current)() {
                    return Ok(Err(Reconsidered::escalated(
                        fingerprint,
                        "delegation-invalid",
                    )));
                }
                let evaluation = service
                    .evaluate(&Self::evaluation_input(&request)?)
                    .map_err(coordination_error)?;
                let authority = service
                    .0
                    .authority
                    .session(session, None)
                    .map_err(|error| coordination_error(error.into()))?;
                let (outcome, via, reply, decided, blocked, provenance) =
                    match decide(&request, &evaluation, &authority)? {
                        Verdict::Escalate(reason) => {
                            return Ok(Err(Reconsidered::escalated(fingerprint, reason)));
                        }
                        Verdict::Stale => return Ok(Err(Reconsidered::stale(fingerprint))),
                        Verdict::Settle {
                            outcome,
                            via,
                            reply,
                            decided,
                            blocked,
                            provenance,
                        } => (outcome, via, reply, decided, blocked, provenance),
                    };
                let root = request.root_session_id.clone();
                service
                    .provenance(
                        &root,
                        "session.guardrail.decided.1",
                        ObjectEncoder::new()
                            .field("sessionID", &root)
                            .field("reviewSessionID", &request.session_id)
                            .field("requestID", &request.id)
                            .field("reply", &reply)
                            .field("decidedBy", &guardrail::DecidedBy::Coordinator)
                            .optional(
                                "authority",
                                &provenance.as_ref().and_then(|item| item.authority),
                            )
                            .optional("choice", &provenance.as_ref().and_then(|item| item.choice))
                            .optional(
                                "confidence",
                                &provenance.as_ref().and_then(|item| item.confidence),
                            )
                            .optional(
                                "grades",
                                &provenance.as_ref().and_then(|item| item.grades.clone()),
                            )
                            .field("ruleIDs", &request.rule_ids)
                            .optional("source", &request.source)
                            .field("actor", "coordinator")
                            .field("coordinatorSessionID", &input.source.coordinator_session_id)
                            .optional("groupID", &input.source.group_id)
                            .field("rationale", &input.source.rationale)
                            .finish(),
                    )
                    .map_err(coordination_error)?;
                state::emit::<guardrail::Replied>(
                    &service.0.publish,
                    &guardrail::RepliedData {
                        root_session_id: root.clone(),
                        session_id: request.session_id.clone(),
                        request_id: id.clone(),
                        reply,
                        decided_by: Some(guardrail::DecidedBy::Coordinator),
                        authority: provenance.as_ref().and_then(|item| item.authority),
                        choice: provenance.as_ref().and_then(|item| item.choice),
                        confidence: provenance.as_ref().and_then(|item| item.confidence),
                        grades: provenance.as_ref().and_then(|item| item.grades.clone()),
                    },
                )
                .map_err(CoordError::refused)?;
                if let Some(decision) = decided {
                    state::emit::<guardrail::Decided>(
                        &service.0.publish,
                        &guardrail::DecidedData {
                            root_session_id: root.clone(),
                            session_id: request.session_id.clone(),
                            action: request.action.clone(),
                            rule_ids: evaluation.rule_ids.clone(),
                            decision,
                        },
                    )
                    .map_err(CoordError::refused)?;
                }
                let item = remove_pending(&mut state, id).expect("pending guardrail held by lock");
                if blocked {
                    *state.blocked.entry(root.clone()).or_default() += 1;
                    advance(&mut state, &root);
                }
                if reply == guardrail::Reply::Reject {
                    Ok(Ok((outcome, via, Some((item, provenance)))))
                } else {
                    service.grant(&mut state, &root, id, item);
                    Ok(Ok((outcome, via, None)))
                }
            })
            .await??;
        let (outcome, via, rejected) = match settled {
            Ok(settled) => settled,
            Err(result) => return Ok(result),
        };
        if let Some((item, provenance)) = rejected {
            let recorded = match provenance {
                Some(_) => {
                    self.record_incident(&item.request, item.source.as_ref(), "decision-model")
                        .await
                }
                None => Ok(()),
            };
            let error = match (&provenance, via) {
                (Some(provenance), _) => Error::Corrected(denied_feedback(true, provenance)),
                (None, "coordination") => {
                    Error::Corrected(coordination_decline_feedback(true, &input.source.rationale))
                }
                _ => Error::Declined,
            };
            let _ = item.sender.send(Err(error));
            recorded.map_err(coordination_error)?;
        }
        Ok(Reconsidered::settled(fingerprint, outcome, via))
    }
    fn grant(&self, state: &mut State, root: &SessionId, id: &guardrail::RequestId, item: Pending) {
        *state.approvals.entry(root.clone()).or_default() += 1;
        advance(state, root);
        let kind = match item.request.action.as_str() {
            Some("shell") => Some(Kind::Shell),
            Some("subagent") => Some(Kind::Subagent),
            _ => None,
        };
        if kind == Some(Kind::Shell) && self.full(state, root, Kind::Shell) {
            let _ = self.queue_shell(state, root, item.holder, Some(id.clone()), item.sender);
            return;
        }
        let reservation = self.reserve(state, root, kind, item.holder);
        if let Err(Ok(reservation)) = item.sender.send(reservation) {
            reservation.release_unlocked(state);
        }
    }
    pub fn escalate(
        &self,
        id: &guardrail::RequestId,
        input: EscalateRequest,
    ) -> Result<Escalated, CoordError> {
        let root = match self.0.authority.session(&input.session_id, None) {
            Ok(authority) => authority.root_session_id,
            Err(state::Error::NotFound(_)) => return Ok(Escalated::stale()),
            Err(error) => return Err(coordination_error(error.into())),
        };
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Some(item) = state.pending.get_mut(id) else {
            drop(state);
            return Ok(self
                .0
                .reviews
                .get()
                .and_then(|reviews| {
                    deferred_review(reviews, &input.session_id, |payload| match payload {
                        session_review::Payload::Guardrail(payload)
                            if &payload.request_id == id
                                && payload.fingerprint.as_lossless() == &input.fingerprint =>
                        {
                            Some(payload.coordination_escalation.clone())
                        }
                        _ => None,
                    })
                })
                .unwrap_or_else(Escalated::stale));
        };
        if item.request.root_session_id != root
            || item.request.session_id != input.session_id
            || item.fingerprint.as_lossless() != &input.fingerprint
            || !(input.current)()
        {
            return Ok(Escalated::stale());
        }
        let appended = append(item.request.coordination_escalation.as_ref(), &input.source);
        let Appended::Added(value) = &appended else {
            return Ok(Escalated::appended(appended));
        };
        item.request.coordination_escalation = Some(value.clone());
        state::emit::<ycoding_schema::coordination::event::RequestEscalated>(
            &self.0.publish,
            &ycoding_schema::coordination::RequestEscalatedData {
                session_id: input.session_id.clone(),
                root_session_id: Some(root),
                kind: ycoding_schema::coordination::RequestKind::Review,
                request_id: id_text(id),
                coordination_escalation: value.clone(),
            },
        )
        .map_err(CoordError::refused)?;
        Ok(Escalated::appended(appended))
    }
    /// Publishes the Sessions with a pending guardrail request whenever the
    /// set changes.
    pub fn bind_live(&self, source: activity::Source) {
        self.0.state.bind(move |state| {
            source.publish(
                state
                    .pending
                    .values()
                    .map(|item| item.request.session_id.as_lossless().clone())
                    .collect(),
            )
        });
    }

    pub fn list_ordered(&self) -> Vec<(u64, guardrail::Request)> {
        let mut pending = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .pending
            .values()
            .map(|item| (item.order, item.request.clone()))
            .collect::<Vec<_>>();
        pending.sort_by_key(|(order, _)| *order);
        pending
    }
    pub fn for_session(&self, session: &SessionId) -> Result<Vec<guardrail::Request>, Error> {
        {
            let state = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if state.pending.is_empty() {
                return Ok(Vec::new());
            }
        }
        let root = self.0.authority.session(session, None)?.root_session_id;
        Ok(self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .pending
            .values()
            .filter(|item| item.request.root_session_id == root)
            .map(|item| item.request.clone())
            .collect())
    }
    pub fn cancel_session(&self, session: &SessionId) {
        let ids = {
            let state = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            state
                .pending
                .iter()
                .filter(|(_, item)| &item.request.session_id == session)
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>()
        };
        for id in ids {
            self.cancel(&id);
        }
    }
    pub fn status(&self, session: &SessionId) -> Result<guardrail::Status, Error> {
        let root = self.0.authority.session(session, None)?.root_session_id;
        let mut status = self.status_unlocked(
            &self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
            &root,
        );
        self.history_status(&mut status)?;
        Ok(status)
    }

    fn history_status(&self, status: &mut guardrail::Status) -> Result<(), Error> {
        let root = status.root_session_id.as_lossless();
        let start_epoch = {
            let mut cache = self
                .0
                .history
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            cache.tick = cache.tick.wrapping_add(1);
            let tick = cache.tick;
            if let Some((used, history)) = cache.roots.get_mut(root) {
                *used = tick;
                let history = Arc::clone(history);
                drop(cache);
                status.dismissals =
                    (!history.dismissals.is_empty()).then(|| history.dismissals.clone());
                status.decisions = Some(history.decisions.clone());
                return Ok(());
            }
            cache.epoch
        };
        let snapshot = self.0.authority.store.snapshot().map_err(Error::Store)?;
        let members = crate::session::family::members(
            &mut crate::session::family::Reader::Snapshot(&snapshot),
            root,
        )
        .map_err(Error::Store)?;
        let mut dismissals = vec![];
        let mut decisions = vec![];
        let mut member_set = BTreeSet::new();
        let mut seen_events = BTreeSet::new();
        for member in members {
            member_set.insert(member.clone());
            for type_ in [
                "session.guardrail.dismissed.1",
                "session.guardrail.decided.1",
            ] {
                let prefix = tuple_key(&[KeyPart::String(&member), KeyPart::String(&type_.into())]);
                let mut after = None;
                loop {
                    let rows = snapshot
                        .index_range::<EventTable>(
                            "event_aggregate_type_seq_idx",
                            IndexQuery {
                                lower: Bound::Unbounded,
                                upper: Bound::Unbounded,
                                prefix: Some(&prefix),
                                order: IndexOrder::Ascending,
                                after: after.as_ref(),
                                limit: 128,
                            },
                        )
                        .map_err(Error::Store)?;
                    if rows.is_empty() {
                        break;
                    }
                    after = rows.last().map(|row| row.cursor.clone());
                    for row in rows {
                        let parsed = parse_history_event(&row.record).map_err(|error| {
                            Error::Store(ycoding_store::Error::Record(Box::new(error)))
                        })?;
                        match parsed {
                            Some(HistoryItem::Dismissal(dismissal)) => {
                                seen_events.insert(row.record.id.clone());
                                dismissals.push(dismissal);
                            }
                            Some(HistoryItem::Decision(decision)) => {
                                seen_events.insert(row.record.id.clone());
                                decisions.push(decision);
                            }
                            None => {}
                        }
                    }
                }
            }
        }
        dismissals.sort_by(|left, right| {
            (left.created.get(), &left.event_id).cmp(&(right.created.get(), &right.event_id))
        });
        decisions.sort_by(|left, right| {
            (left.created.get(), &left.request_id).cmp(&(right.created.get(), &right.request_id))
        });
        let history = Arc::new(RootHistory {
            members: member_set,
            seen_events,
            dismissals,
            decisions,
        });
        {
            let mut cache = self
                .0
                .history
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if cache.epoch == start_epoch {
                cache.insert_root(root.clone(), Arc::clone(&history));
            }
        }
        status.dismissals = (!history.dismissals.is_empty()).then(|| history.dismissals.clone());
        status.decisions = Some(history.decisions.clone());
        Ok(())
    }
    fn status_unlocked(&self, state: &State, root: &SessionId) -> guardrail::Status {
        let custom = (self.0.settings.custom)();
        let number =
            |value: u64| NonNegativeInt::new(value as i64).expect("bounded guardrail count");
        guardrail::Status {
            root_session_id: root.clone(),
            custom_rules: number(custom.iter().map(|layer| layer.rules.len() as u64).sum()),
            approvals: number(state.approvals.get(root).copied().unwrap_or_default()),
            blocked: number(state.blocked.get(root).copied().unwrap_or_default()),
            counters: [Kind::Shell, Kind::Subagent, Kind::Review]
                .iter()
                .map(|kind| guardrail::Counter {
                    id: kind.label().into(),
                    current: number(
                        state
                            .pools
                            .get(&(root.clone(), *kind))
                            .map_or(0, |pool| pool.slots.len() as u64),
                    ),
                    limit: number(kind.limit(self.0.settings.limits)),
                    scope: guardrail::CounterScope::Family,
                })
                .collect(),
            invalid_files: custom
                .iter()
                .flat_map(|layer| layer.invalid_files.clone())
                .collect(),
            dismissals: None,
            decisions: None,
        }
    }
    /// The state counter of one Session family, or nothing while the state is in use.
    pub fn sequence(&self, root: &SessionId) -> Option<u64> {
        self.0
            .state
            .try_read(|state| state.sequences.get(root).copied().unwrap_or_default())
    }
    pub fn snapshot(&self, session: &SessionId) -> Result<Snapshot, Error> {
        self.with_snapshot(session, |snapshot| snapshot)
    }
    pub fn with_snapshot<T>(
        &self,
        session: &SessionId,
        use_snapshot: impl FnOnce(Snapshot) -> T,
    ) -> Result<T, Error> {
        let authority = self.0.authority.session(session, None)?;
        let root = authority.root_session_id;
        let approved = self
            .approved_rules(&root, authority.root_autonomy.execution, None)?
            .into_iter()
            .collect::<Vec<_>>();
        let state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut status = self.status_unlocked(&state, &root);
        self.history_status(&mut status)?;
        status
            .counters
            .sort_by(|left, right| left.id.cmp(&right.id));
        status.invalid_files.sort();
        let pending = state
            .pending
            .values()
            .filter(|item| item.request.root_session_id == root)
            .map(|item| {
                ObjectEncoder::new()
                    .field("id", &item.request.id)
                    .field("rootSessionID", &item.request.root_session_id)
                    .field("sessionID", &item.request.session_id)
                    .field("action", &item.request.action)
                    .field("resources", &item.request.resources)
                    .field("ruleIDs", &item.request.rule_ids)
                    .field("reason", &item.request.reason)
                    .optional("escalation", &item.request.escalation)
                    .field(
                        "risk",
                        &item
                            .request
                            .risk
                            .as_ref()
                            .map_or(JsonValue::Null, DomainEncode::encode),
                    )
                    .field(
                        "metadata",
                        &item
                            .request
                            .metadata
                            .as_ref()
                            .map_or(JsonValue::Null, DomainEncode::encode),
                    )
                    .finish()
            })
            .collect::<Vec<_>>();
        let content = ObjectEncoder::new()
            .field("status", &status)
            .field("pending", &pending)
            .field("approvedRules", &approved)
            .finish();
        let digest = ring::digest::digest(&ring::digest::SHA256, canonical(&content).as_bytes())
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Ok(use_snapshot(Snapshot {
            sequence: state.sequences.get(&root).copied().unwrap_or_default(),
            digest,
        }))
    }
    pub fn shutdown(&self) {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let ids = state.pending.keys().cloned().collect::<Vec<_>>();
        for id in ids {
            if let Some(item) = remove_pending(&mut state, &id) {
                let _ = item.sender.send(Err(Error::Declined));
            }
        }
        for waiter in state
            .pools
            .values_mut()
            .flat_map(|pool| std::mem::take(&mut pool.waiters))
            .collect::<Vec<_>>()
        {
            let _ = waiter.sender.send(Err(Error::Declined));
        }
        state.pools.retain(|_, pool| !pool.slots.is_empty());
    }
}

enum Verdict {
    Escalate(&'static str),
    Stale,
    Settle {
        outcome: DecisionOutcome,
        via: &'static str,
        reply: guardrail::Reply,
        decided: Option<guardrail::Decision>,
        blocked: bool,
        provenance: Option<guardrail::Escalation>,
    },
}

fn coordination_error(error: Error) -> CoordError {
    match error {
        Error::Store(error) => CoordError::Store(error),
        other => CoordError::refused(format!("{other:?}")),
    }
}

fn take_waiter(
    state: &mut State,
    root: &SessionId,
    matches: impl Fn(&Waiter) -> bool,
) -> Option<Waiter> {
    let key = (root.clone(), Kind::Shell);
    let pool = state.pools.get_mut(&key)?;
    let waiter = pool.waiters.remove(pool.waiters.iter().position(matches)?);
    if pool.slots.is_empty() && pool.waiters.is_empty() {
        state.pools.remove(&key);
    }
    waiter
}

fn remove_pending(state: &mut State, id: &guardrail::RequestId) -> Option<Pending> {
    let item = state.pending.remove(id)?;
    advance(state, &item.request.root_session_id);
    item.review.release_unlocked(state);
    Some(item)
}
fn canonical(value: &JsonValue) -> String {
    match value {
        JsonValue::Object(object) => {
            let mut keys = object.iter().map(|(key, _)| key).collect::<Vec<_>>();
            keys.sort();
            format!(
                "{{{}}}",
                keys.into_iter()
                    .map(|key| format!(
                        "{}:{}",
                        stringify_json(&key.encode()),
                        canonical(object.get(key).expect("collected key"))
                    ))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
        JsonValue::Array(array) => format!(
            "[{}]",
            array.iter().map(canonical).collect::<Vec<_>>().join(",")
        ),
        _ => stringify_json(value),
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Snapshot {
    pub sequence: u64,
    pub digest: String,
}

fn guardrail_incident(
    request: &guardrail::Request,
    source: Option<&guardrail::Source>,
) -> (model_incident::Id, GuardrailInput) {
    let input = GuardrailInput {
        session_id: request.session_id.clone(),
        request_id: request.id.clone(),
        message_id: source.and_then(|source| source.message_id().cloned()),
        rule_ids: request.rule_ids.clone(),
        time: now(),
    };
    (state::decode_id("inc_", 0), input)
}

struct Deferring<'a> {
    request: &'a guardrail::Request,
    source: Option<&'a guardrail::Source>,
    fingerprint: session_review::Fingerprint,
    reason: session_review::Reason,
    conversion: bool,
}

async fn open_review(
    inner: &Inner,
    reviews: &Reviews,
    deferring: Deferring<'_>,
) -> Result<Reservation, Error> {
    let request = deferring.request;
    let opened = reviews
        .service
        .open(review_input(reviews, deferring, false)?)
        .await;
    let item = match opened {
        Ok(item) => item,
        Err(review::Error::Full { limit, .. }) => return Err(Error::ReviewFull { limit }),
        Err(error) => return Err(Error::Review(error)),
    };
    state::emit::<guardrail::Deferred>(
        &inner.publish,
        &guardrail::DeferredData {
            root_session_id: request.root_session_id.clone(),
            session_id: request.session_id.clone(),
            request_id: request.id.clone(),
            item_id: item.deferral.item_id.clone(),
        },
    )
    .map_err(Error::Publish)?;
    Err(Error::Deferred {
        request_id: request.id.clone(),
        item_id: item.deferral.item_id,
        rule_ids: request.rule_ids.clone(),
    })
}

fn defer_explicit(inner: &Inner, reviews: &Reviews, deferring: Deferring<'_>) -> Error {
    let request = deferring.request;
    let input = match review_input(reviews, deferring, true) {
        Ok(input) => input,
        Err(error) => return error,
    };
    let outcome = match reviews.service.defer_open_now(input) {
        Ok(outcome) => outcome,
        Err(error) => return Error::Review(error),
    };
    if let review::DeferOutcome::Open {
        item_id,
        opened: true,
    } = &outcome
        && let Err(error) = state::emit::<guardrail::Deferred>(
            &inner.publish,
            &guardrail::DeferredData {
                root_session_id: request.root_session_id.clone(),
                session_id: request.session_id.clone(),
                request_id: request.id.clone(),
                item_id: item_id.clone(),
            },
        )
    {
        return Error::Publish(error);
    }
    Error::DeferredReview(Box::new(DeferredReview {
        request_id: request.id.clone(),
        session_id: request.session_id.clone(),
        outcome,
        action: request.action.clone(),
        resources: request.resources.iter().map(redact).collect(),
        rule_ids: request.rule_ids.clone(),
    }))
}

fn review_input(
    reviews: &Reviews,
    deferring: Deferring<'_>,
    executor: bool,
) -> Result<OpenInput, Error> {
    let request = deferring.request;
    let origin = match deferring.source {
        Some(source) if !executor && source.assistant().is_some() => {
            let source = source.assistant().expect("checked assistant source");
            session_review::Origin::Tool {
                message_id: source.message_id.clone(),
                call_id: source.call_id.clone(),
            }
        }
        _ => session_review::Origin::Request {
            request_id: match request.id.encode() {
                JsonValue::String(id) => id,
                _ => {
                    return Err(Error::Store(ycoding_store::Error::Rejected(
                        "guardrail request ID",
                    )));
                }
            },
            executor,
        },
    };
    Ok(OpenInput {
        session_id: request.session_id.clone(),
        kind: session_review::Kind::Guardrail,
        reason: deferring.reason,
        choice: request
            .escalation
            .as_ref()
            .and_then(|value| value.choice)
            .map(|choice| match choice.encode() {
                JsonValue::String(value) => value,
                _ => unreachable!("choice is text"),
            }),
        confidence: request
            .escalation
            .as_ref()
            .and_then(|value| value.confidence),
        grades: request
            .escalation
            .as_ref()
            .and_then(|value| value.grades.clone()),
        origin,
        payload: session_review::Payload::Guardrail(session_review::GuardrailPayload {
            action: redact(&request.action),
            resources: request.resources.iter().map(redact).collect(),
            rule_ids: request.rule_ids.clone(),
            reason: request.reason.clone(),
            hard_review: false,
            directories: vec![],
            fingerprint: deferring.fingerprint,
            request_id: request.id.clone(),
            coordination_escalation: redacted_escalation(request.coordination_escalation.as_ref()),
        }),
        limit: reviews.limit,
        conversion: deferring.conversion,
        created: now(),
    })
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch")
        .as_millis() as i64
}

const REDACTED: &str = "[redacted]";

pub(crate) fn redacted_escalation(
    escalation: Option<&ycoding_schema::coordination::Escalation>,
) -> Option<ycoding_schema::coordination::Escalation> {
    escalation.map(|escalation| ycoding_schema::coordination::Escalation {
        reasons: escalation
            .reasons
            .iter()
            .map(|item| ycoding_schema::coordination::EscalationReason {
                session_id: item.session_id.clone(),
                reason: LosslessString::from_utf16(
                    redact(&item.reason).code_units().take(500).collect(),
                ),
            })
            .collect(),
    })
}

pub(crate) fn redact_value(value: &JsonValue) -> JsonValue {
    match value {
        JsonValue::String(value) => JsonValue::String(redact(value)),
        JsonValue::Array(values) => JsonValue::Array(values.iter().map(redact_value).collect()),
        JsonValue::Object(values) => JsonValue::Object(values.iter().fold(
            JsonObject::new(),
            |mut object, (key, value)| {
                object.insert(
                    key.clone(),
                    if sensitive(
                        &String::from_utf16_lossy(&key.code_units().collect::<Vec<_>>()),
                        &SENSITIVE,
                    ) {
                        JsonValue::String(REDACTED.into())
                    } else {
                        redact_value(value)
                    },
                );
                object
            },
        )),
        value => value.clone(),
    }
}
const SENSITIVE: [&str; 7] = [
    "password",
    "secret",
    "token",
    "credential",
    "authorization",
    "apikey",
    "privatekey",
];
const ASSIGNED: [&str; 6] = [
    "password",
    "secret",
    "token",
    "apikey",
    "authorization",
    "credential",
];

fn redact(value: &LosslessString) -> LosslessString {
    let mut text = String::from_utf16_lossy(&value.code_units().collect::<Vec<_>>());
    for (_, secret) in std::env::vars()
        .filter(|(key, secret)| secret.chars().count() >= 4 && sensitive(key, &SENSITIVE))
    {
        text = text.replace(&secret, REDACTED);
    }
    text = redact_private_keys(&text);
    text = redact_assignments(&text);
    text = redact_bearer(&text);
    redact_url_credentials(&text).into()
}

fn sensitive(name: &str, words: &[&str]) -> bool {
    let folded = name
        .chars()
        .filter(|character| !matches!(character, '-' | '_'))
        .collect::<String>()
        .to_ascii_lowercase();
    words.iter().any(|word| folded.contains(word))
}

fn redact_private_keys(text: &str) -> String {
    let mut output = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("-----BEGIN ") {
        let Some(header) = rest[start..].find("PRIVATE KEY-----") else {
            break;
        };
        let after_header = start + header + "PRIVATE KEY-----".len();
        let Some(end) = rest[after_header..].find("-----END ") else {
            break;
        };
        let footer_start = after_header + end;
        let Some(footer) = rest[footer_start..].find("PRIVATE KEY-----") else {
            break;
        };
        output.push_str(&rest[..start]);
        output.push_str(REDACTED);
        rest = &rest[footer_start + footer + "PRIVATE KEY-----".len()..];
    }
    output.push_str(rest);
    output
}

fn word(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '_' | '-')
}

fn redact_assignments(text: &str) -> String {
    let characters = text.char_indices().collect::<Vec<_>>();
    let mut output = String::new();
    let mut copied = 0;
    let mut index = 0;
    while index < characters.len() {
        let (start, character) = characters[index];
        if !word(character) || (index > 0 && word(characters[index - 1].1)) {
            index += 1;
            continue;
        }
        let mut end = index;
        while end < characters.len() && word(characters[end].1) {
            end += 1;
        }
        let name = &text[start..characters.get(end).map_or(text.len(), |entry| entry.0)];
        if !sensitive(name, &ASSIGNED) {
            index = end;
            continue;
        }
        let mut cursor = end;
        if cursor < characters.len() && matches!(characters[cursor].1, '"' | '\'') {
            cursor += 1;
        }
        let spaced =
            |position: usize| position < characters.len() && characters[position].1.is_whitespace();
        let before = cursor;
        while spaced(cursor) {
            cursor += 1;
        }
        if cursor < characters.len() && matches!(characters[cursor].1, '=' | ':') {
            cursor += 1;
        } else if cursor == before {
            index = end;
            continue;
        }
        while spaced(cursor) {
            cursor += 1;
        }
        if cursor >= characters.len() {
            index = end;
            continue;
        }
        let value_start = characters[cursor].0;
        let quote = characters[cursor].1;
        let value_end = if matches!(quote, '"' | '\'') {
            let mut closing = cursor + 1;
            while closing < characters.len()
                && characters[closing].1 != quote
                && characters[closing].1 != '\n'
            {
                closing += 1;
            }
            if closing < characters.len() && characters[closing].1 == quote {
                closing + 1
            } else {
                index = end;
                continue;
            }
        } else {
            let mut closing = cursor;
            while closing < characters.len()
                && !characters[closing].1.is_whitespace()
                && characters[closing].1 != ';'
            {
                closing += 1;
            }
            closing
        };
        if value_end == cursor {
            index = end;
            continue;
        }
        output.push_str(&text[copied..value_start]);
        output.push_str(REDACTED);
        copied = characters
            .get(value_end)
            .map_or(text.len(), |entry| entry.0);
        index = value_end;
    }
    output.push_str(&text[copied..]);
    output
}

fn redact_bearer(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut output = String::new();
    let mut copied = 0;
    let mut search = 0;
    while let Some(found) = lower[search..].find("bearer") {
        let start = search + found;
        let boundary = start == 0 || !word(text[..start].chars().next_back().unwrap_or(' '));
        let after = start + "bearer".len();
        let spaces = text[after..]
            .chars()
            .take_while(|character| character.is_whitespace())
            .map(char::len_utf8)
            .sum::<usize>();
        let token = text[after + spaces..]
            .chars()
            .take_while(|character| !character.is_whitespace() && !matches!(character, '"' | '\''))
            .map(char::len_utf8)
            .sum::<usize>();
        if !boundary || spaces == 0 || token == 0 {
            search = after;
            continue;
        }
        output.push_str(&text[copied..after]);
        output.push(' ');
        output.push_str(REDACTED);
        copied = after + spaces + token;
        search = copied;
    }
    output.push_str(&text[copied..]);
    output
}

fn redact_url_credentials(text: &str) -> String {
    let mut output = String::new();
    let mut rest = text;
    while let Some(scheme) = ["http://", "https://"]
        .iter()
        .filter_map(|scheme| {
            rest.to_ascii_lowercase()
                .find(scheme)
                .map(|index| (index, scheme.len()))
        })
        .min()
    {
        let authority = scheme.0 + scheme.1;
        let span = rest[authority..]
            .find(|character: char| character.is_whitespace() || character == '/')
            .unwrap_or(rest.len() - authority);
        let host = &rest[authority..authority + span];
        output.push_str(&rest[..authority]);
        match host.rfind('@') {
            Some(at) if at > 0 => {
                output.push_str(REDACTED);
                output.push_str(&host[at..]);
            }
            _ => output.push_str(host),
        }
        rest = &rest[authority + span..];
    }
    output.push_str(rest);
    output
}

fn invalid_configuration(request: &guardrail::Request) -> bool {
    unreadable_rules(&request.rule_ids)
}

fn unreadable_rules(rule_ids: &[LosslessString]) -> bool {
    rule_ids
        .iter()
        .any(|rule| rule.as_str() == Some(INVALID_CONFIGURATION))
}
