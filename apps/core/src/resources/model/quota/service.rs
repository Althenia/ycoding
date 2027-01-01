use super::{
    Cache, Error, empty, forecast::Publication, normalize_codex, normalize_openrouter,
    normalize_organization,
};
use crate::resources::catalog::{
    field,
    models_dev::{date_millis, text},
};
use crate::{event_feed::Data, resources::credential::Info, tools::builtin::antigravity};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicI64, Ordering},
    },
    time::{Duration, Instant},
};
use ycoding_schema::{
    DomainEncode, JsonValue, LosslessString, credential, location, model, provider,
    provider_usage::{self, Observation, Snapshot},
    schema::NonNegativeInt,
    usage_forecast,
};

#[derive(Clone, Default)]
pub struct Endpoints(pub BTreeMap<String, String>);
impl Endpoints {
    pub fn provider() -> Self {
        Self(BTreeMap::from([
            ("openrouter".into(), "https://openrouter.ai/api/v1".into()),
            ("anthropic".into(), "https://api.anthropic.com".into()),
            ("openai".into(), "https://api.openai.com/v1".into()),
            ("codex".into(), "https://chatgpt.com/backend-api".into()),
        ]))
    }
}
#[derive(Clone)]
pub struct Service {
    credentials: crate::resources::credential::Service,
    cache: Cache,
    refresh_interval_ms: Arc<AtomicI64>,
    client: crate::exec::HttpClient,
    endpoints: Endpoints,
    observations: Arc<Mutex<Observations>>,
    accepted: Arc<Mutex<AcceptedSnapshots>>,
    history: Arc<Mutex<super::forecast::History>>,
    persisted: Arc<Mutex<PersistedSnapshots>>,
    hydrated: Arc<AtomicBool>,
    user_agent: String,
    app_server: Option<super::AppServerCommand>,
    antigravity: Option<antigravity::CatalogSource>,
    store: Option<ycoding_store::Client>,
    auxiliary_errors: Arc<Mutex<BTreeMap<&'static str, Error>>>,
    preparation: crate::resources::auth::Preparation,
    claude: Option<crate::resources::auth::claude::Store>,
    events: Option<crate::event_feed::Feed>,
    alerts: Arc<super::alert_queue::Queue<AlertJob>>,
    publication: Arc<Mutex<PublicationState>>,
    clock: Clock,
    checks: Arc<Mutex<Checks>>,
}

pub type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

const DEFAULT_REFRESH_INTERVAL_MS: i64 = 300_000;
const MAX_BACKOFF: Duration = Duration::from_secs(3_600);
const PROVIDER_CHECK_SLOTS: usize = 4;
const MANUAL_CHECK_GAP: Duration = Duration::from_secs(10);
const CHECK_IN_FLIGHT_LIMIT: Duration = Duration::from_secs(60);
const RETRY_AFTER_LIMIT: Duration = Duration::from_secs(86_400);

type OwnerKey = (LosslessString, Option<LosslessString>);
type Target = (provider::Id, Option<LosslessString>);

#[derive(Clone, Copy, Debug)]
enum CheckOutcome {
    Ok,
    Failed { retry_after_ms: Option<u64> },
}

struct Slot {
    first: Instant,
    last_started: Instant,
    next: Instant,
    failures: u32,
    retry_after: Option<Instant>,
    force_refresh: bool,
    checking: Option<Instant>,
    manual: bool,
    owners: BTreeSet<OwnerKey>,
}

impl Slot {
    fn in_flight(&self, now: Instant) -> bool {
        self.checking
            .is_some_and(|since| now.saturating_duration_since(since) < CHECK_IN_FLIGHT_LIMIT)
    }
}

fn backoff_wait(interval: Duration, failures: u32) -> Duration {
    if failures <= 1 {
        return interval;
    }
    let multiplier = 1u32.checked_shl((failures - 1).min(16)).unwrap_or(u32::MAX);
    let cap = interval.max(MAX_BACKOFF);
    interval.saturating_mul(multiplier).min(cap)
}

fn parse_refresh_interval_ms(configuration: &crate::resources::config::Configuration) -> i64 {
    match configuration
        .values("provider_usage")
        .filter_map(|value| field(value, "refresh_interval_seconds"))
        .next_back()
    {
        Some(JsonValue::Number(seconds))
            if seconds.fract() == 0.0 && (1.0..=86_400.0).contains(seconds) =>
        {
            *seconds as i64 * 1_000
        }
        _ => DEFAULT_REFRESH_INTERVAL_MS,
    }
}

struct CheckRun {
    owner: OwnerKey,
    token: u64,
    generation: u64,
    forced: Forced,
}

#[derive(Clone, Copy, Default)]
struct Forced {
    app_server: bool,
    antigravity: bool,
}

struct Running {
    generation: u64,
    token: u64,
    task: crate::exec::TaskHandle<()>,
    progress: see::sync::Receiver<bool>,
}

#[derive(Default)]
struct Checks {
    next_token: u64,
    slots: BTreeMap<Target, Slot>,
    running: BTreeMap<OwnerKey, Running>,
    requested: BTreeSet<OwnerKey>,
    checked_at: BTreeMap<Target, Instant>,
    app_server_at: Option<Instant>,
    antigravity_at: Option<Instant>,
}

impl Checks {
    fn live(&self, owner: &OwnerKey, token: u64) -> bool {
        self.running
            .get(owner)
            .is_some_and(|running| running.token == token)
    }
}

fn retry_after_ms(value: &str, now: chrono::DateTime<chrono::Utc>) -> Option<u64> {
    let wait = match value.trim().parse::<f64>() {
        Ok(seconds) => (seconds.is_finite() && seconds >= 0.0).then_some((seconds * 1000.0) as u64),
        Err(_) => chrono::DateTime::parse_from_rfc2822(value.trim())
            .ok()
            .and_then(|until| u64::try_from((until.to_utc() - now).num_milliseconds()).ok()),
    };
    wait.map(|wait| wait.min(RETRY_AFTER_LIMIT.as_millis() as u64))
}

fn following_deadline(first: Instant, now: Instant, interval: Duration) -> Instant {
    let interval_ms = interval.as_millis().max(1);
    let elapsed = now.saturating_duration_since(first).as_millis();
    let periods = elapsed / interval_ms + 1;
    first + Duration::from_millis((periods * interval_ms).min(u64::MAX as u128) as u64)
}

type Observer = Arc<dyn Fn() -> bool + Send + Sync>;
type PublicationObserver = Arc<dyn Fn(&location::Ref, u64) + Send + Sync>;

#[derive(Clone, Copy)]
enum ObserverKind {
    Changes,
    Publications,
}

#[must_use = "dropping a quota observation unregisters the observer; call detach() to keep it until retirement"]
pub struct QuotaObservation {
    publication: Option<Weak<Mutex<PublicationState>>>,
    kind: ObserverKind,
    id: u64,
}

impl QuotaObservation {
    pub fn detach(mut self) {
        self.publication = None;
    }
}

impl Drop for QuotaObservation {
    fn drop(&mut self) {
        let Some(publication) = self.publication.take().and_then(|weak| weak.upgrade()) else {
            return;
        };
        let mut state = publication
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        match self.kind {
            ObserverKind::Changes => {
                let removed = state.observers.remove(&self.id);
                drop(state);
                drop(removed);
            }
            ObserverKind::Publications => {
                let removed = state.publication_observers.remove(&self.id);
                drop(state);
                drop(removed);
            }
        }
    }
}

type FlightKey = (LosslessString, Option<LosslessString>, u64, u64);

struct PublishFlight {
    publication: Arc<Mutex<PublicationState>>,
    entry: Option<FlightKey>,
}

impl Drop for PublishFlight {
    fn drop(&mut self) {
        let Some(entry) = self.entry.take() else {
            return;
        };
        let mut state = self
            .publication
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.in_flight.remove(&entry);
    }
}

#[derive(Default)]
struct PublicationState {
    next_observer: u64,
    observers: BTreeMap<u64, Observer>,
    publication_observers: BTreeMap<u64, PublicationObserver>,
    revision: u64,
    closed: bool,
    values: BTreeMap<(LosslessString, Option<LosslessString>), Published>,
    last_good: BTreeMap<(LosslessString, Option<LosslessString>), GoodPublication>,
    refresh: BTreeSet<(LosslessString, Option<LosslessString>, u64)>,
    next_flight: u64,
    in_flight: BTreeSet<FlightKey>,
    polled: BTreeMap<(LosslessString, Option<LosslessString>), Polled>,
    demands: BTreeMap<(LosslessString, Option<LosslessString>), Demand>,
}

#[derive(Clone)]
struct GoodPublication {
    generation: u64,
    epoch: Arc<Mutex<u64>>,
    expected_epoch: u64,
    credentials: Option<ycoding_store::Versions>,
    accounting: Accounting,
    quota_reset: Option<Instant>,
    publication: Arc<Publication>,
}

struct Demand {
    generation: u64,
    used: Instant,
    pending: bool,
}

struct Polled {
    generation: u64,
    auxiliary: Vec<(Snapshot, Option<LosslessString>)>,
}

#[derive(Clone)]
struct Published {
    generation: u64,
    observation: u64,
    epoch: Arc<Mutex<u64>>,
    expected_epoch: u64,
    credentials: Option<ycoding_store::Versions>,
    accounting: Accounting,
    value: Result<Arc<Publication>, Error>,
    expires: Instant,
}

#[derive(Clone)]
struct Accounting {
    privacy: Option<ycoding_store::AnalyticsPrivacyFence>,
    revision: Option<LosslessString>,
}

impl Accounting {
    fn capture(store: Option<&ycoding_store::Client>) -> Self {
        let snapshot = store.and_then(|store| store.snapshot().ok());
        Self {
            privacy: snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.analytics_privacy_fence()),
            revision: store.and_then(|store| {
                store
                    .analytics()
                    .ok()?
                    .prepared_revision_latest()
                    .ok()
                    .flatten()
            }),
        }
    }

    fn privacy_current(&self, store: Option<&ycoding_store::Client>) -> bool {
        match (&self.privacy, store) {
            (Some(fence), Some(store)) => store.analytics_privacy_current(fence),
            (None, Some(store)) => store.snapshot().is_err(),
            (None, None) => true,
            (Some(_), None) => false,
        }
    }

    fn current(&self, store: Option<&ycoding_store::Client>) -> bool {
        self.privacy_current(store)
            && self.revision
                == store.and_then(|store| {
                    store
                        .analytics()
                        .ok()?
                        .prepared_revision_latest()
                        .ok()
                        .flatten()
                })
    }

    fn last_good_coherent(&self, store: Option<&ycoding_store::Client>) -> bool {
        if !self.privacy_current(store) {
            return false;
        }
        match (&self.revision, store) {
            (Some(_), Some(store)) => store
                .analytics()
                .ok()
                .and_then(|analytics| analytics.prepared_revision_latest().ok().flatten())
                .is_some(),
            (Some(_), None) => false,
            (None, _) => true,
        }
    }
}

fn publication_key(location: &location::Ref) -> (LosslessString, Option<LosslessString>) {
    (
        location.directory.as_lossless().clone(),
        location
            .workspace_id
            .as_ref()
            .map(|id| id.as_lossless().clone()),
    )
}
fn snapshot_account(location: &location::Ref, account: &LosslessString) -> LosslessString {
    let identity = JsonValue::Array(vec![location.encode(), account.encode()]);
    ring::digest::digest(
        &ring::digest::SHA256,
        ycoding_schema::stringify_json(&identity).as_bytes(),
    )
    .as_ref()
    .iter()
    .map(|byte| format!("{byte:02x}"))
    .collect::<String>()
    .into()
}

fn snapshot_keys(provider: &provider::Id, account: &LosslessString) -> [Vec<u8>; 2] {
    use ycoding_store::{KeyPart, tuple_key};
    ["provider_api", "provider_internal_api"].map(|source| {
        tuple_key(&[
            KeyPart::String(&provider.0),
            KeyPart::String(account),
            KeyPart::String(&source.into()),
        ])
    })
}

pub fn stored(
    store: &ycoding_store::Client,
    location: &location::Ref,
    provider: &provider::Id,
    selected: &Info,
) -> Result<Option<Snapshot>, Error> {
    use ycoding_store::{
        KeyPart,
        resources::{CredentialTable, ProviderQuotaSnapshotTable},
        tuple_key,
    };
    let snapshot = store.snapshot().map_err(|_| Error::Storage)?;
    let read = snapshot.read_statement(3);
    let current = read
        .get::<CredentialTable>(&tuple_key(&[KeyPart::String(selected.id())]))
        .map_err(|_| Error::Storage)?;
    if !current.is_some_and(|row| {
        row.integration_id.as_ref() == Some(selected.integration_id())
            && row.label == *selected.label()
            && row.account_generation == selected.account_generation()
    }) {
        return Ok(None);
    }
    let account = snapshot_account(location, &super::super::account_identity(selected));
    let candidates =
        snapshot_keys(provider, &account).map(|key| read.get::<ProviderQuotaSnapshotTable>(&key));
    let [api, internal] = candidates;
    let Some(row) = [
        api.map_err(|_| Error::Storage)?,
        internal.map_err(|_| Error::Storage)?,
    ]
    .into_iter()
    .flatten()
    .max_by_key(|row| (row.updated_at, row.status.as_str() == Some("unauthorized"))) else {
        return Ok(None);
    };
    if row.profile != safe_profile(selected) {
        return Err(Error::InvalidResponse);
    }
    Ok(Some(Snapshot {
        provider_id: provider.clone(),
        label: row.label,
        profile: row.profile,
        source: row.source,
        stability: row.stability,
        status: row.status,
        updated_at: NonNegativeInt::new(row.updated_at).map_err(|_| Error::InvalidResponse)?,
        message: row.message,
        windows: row.windows.domain().map_err(|_| Error::InvalidResponse)?,
    }))
}

struct AlertJob {
    observation: super::pace_alerts::Observation,
    events: Option<crate::event_feed::Feed>,
}
#[derive(Clone, PartialEq)]
struct PersistedSnapshot {
    updated_at: i64,
    status: LosslessString,
    message: Option<LosslessString>,
    windows: Vec<provider_usage::Window>,
    window_sources: BTreeMap<LosslessString, Snapshot>,
}

struct ObservedSnapshot {
    snapshot: Snapshot,
    carried_at: BTreeMap<LosslessString, NonNegativeInt>,
}

struct PreparedQuota {
    snapshot: Snapshot,
    account: Option<LosslessString>,
    window_sources: BTreeMap<LosslessString, Snapshot>,
}

impl PreparedQuota {
    fn new(snapshot: Snapshot, account: Option<LosslessString>) -> Self {
        Self {
            snapshot,
            account,
            window_sources: BTreeMap::new(),
        }
    }

    fn with_observation(
        mut self,
        evidence: &ObservedSnapshot,
        windows: &[provider_usage::Window],
    ) -> Self {
        for window in windows {
            let updated_at = evidence
                .carried_at
                .get(&window.id)
                .copied()
                .unwrap_or(evidence.snapshot.updated_at);
            self.window_sources.insert(
                window.id.clone(),
                Snapshot {
                    provider_id: evidence.snapshot.provider_id.clone(),
                    label: evidence.snapshot.label.clone(),
                    profile: None,
                    status: evidence.snapshot.status.clone(),
                    source: evidence.snapshot.source.clone(),
                    stability: evidence.snapshot.stability.clone(),
                    updated_at,
                    windows: vec![],
                    message: None,
                },
            );
        }
        self
    }
}

type Observations = BTreeMap<(provider::Id, Option<LosslessString>), ObservedSnapshot>;
type AcceptedSnapshots =
    BTreeMap<(provider::Id, Option<LosslessString>, Option<LosslessString>), Snapshot>;
type PersistedSnapshots =
    BTreeMap<(provider::Id, LosslessString, LosslessString), PersistedSnapshot>;
impl Service {
    pub fn new(
        credentials: crate::resources::credential::Service,
        endpoints: Endpoints,
    ) -> Result<Self, Error> {
        let evaluator = super::pace_alerts::Evaluator::new();
        let alerts = super::alert_queue::Queue::spawn(super::alert_queue::CAPACITY, move |job| {
            deliver(&evaluator, job)
        })
        .map_err(|_| Error::Worker)?;
        Ok(Self {
            credentials,
            cache: Cache::new(),
            refresh_interval_ms: Arc::new(AtomicI64::new(DEFAULT_REFRESH_INTERVAL_MS)),
            client: crate::exec::HttpClient::new(|| {
                crate::exec::http_client_builder()
                    .use_rustls_default()
                    .no_proxy()
                    .redirect(cyper::redirect::Policy::none())
                    .build()
            }),
            endpoints,
            observations: Arc::new(Mutex::new(BTreeMap::new())),
            accepted: Arc::new(Mutex::new(BTreeMap::new())),
            history: Arc::new(Mutex::new(super::forecast::History::new(256, 256))),
            persisted: Arc::new(Mutex::new(BTreeMap::new())),
            hydrated: Arc::new(AtomicBool::new(false)),
            user_agent: "ycoding".into(),
            app_server: None,
            antigravity: None,
            store: None,
            auxiliary_errors: Arc::new(Mutex::new(BTreeMap::new())),
            preparation: Default::default(),
            claude: None,
            events: None,
            alerts: Arc::new(alerts),
            publication: Arc::default(),
            clock: Arc::new(Instant::now),
            checks: Arc::default(),
        })
    }

    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    fn refresh_interval_ms(&self) -> i64 {
        self.refresh_interval_ms.load(Ordering::Acquire)
    }

    pub fn refresh_interval(&self) -> Duration {
        Duration::from_millis(self.refresh_interval_ms() as u64)
    }

    pub fn reload_configuration(
        &self,
        configuration: &crate::resources::config::Configuration,
    ) -> bool {
        let next_ms = parse_refresh_interval_ms(configuration);
        let previous_ms = self.refresh_interval_ms.swap(next_ms, Ordering::AcqRel);
        if previous_ms == next_ms {
            return false;
        }
        let interval = Duration::from_millis(next_ms as u64);
        let now = (self.clock)();
        let mut checks = self
            .checks
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        for slot in checks.slots.values_mut() {
            let base = if slot.failures > 0 {
                slot.last_started + backoff_wait(interval, slot.failures)
            } else {
                following_deadline(slot.first, slot.last_started, interval)
            };
            slot.next = match slot.retry_after {
                Some(retry) if retry > base => retry,
                _ => base,
            };
            if slot.next <= now {
                slot.first = now;
                slot.next = now;
                slot.force_refresh = true;
            }
        }
        true
    }

    pub fn next_check(&self) -> Option<Instant> {
        self.checks
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .slots
            .values()
            .map(|slot| slot.next)
            .min()
    }

    fn check_due(&self) -> bool {
        let now = (self.clock)();
        self.checks
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .slots
            .values()
            .any(|slot| slot.next <= now)
    }

    pub fn observe_changes(
        &self,
        observer: impl Fn() -> bool + Send + Sync + 'static,
    ) -> QuotaObservation {
        let mut state = self
            .publication
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if state.closed {
            return QuotaObservation {
                publication: None,
                kind: ObserverKind::Changes,
                id: 0,
            };
        }
        state.next_observer = state.next_observer.wrapping_add(1);
        let id = state.next_observer;
        state.observers.insert(id, Arc::new(observer));
        QuotaObservation {
            publication: Some(Arc::downgrade(&self.publication)),
            kind: ObserverKind::Changes,
            id,
        }
    }

    fn notify_changes(&self) {
        let observers = self
            .publication
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .observers
            .iter()
            .map(|(id, observer)| (*id, Arc::clone(observer)))
            .collect::<Vec<_>>();
        let mut expired = Vec::new();
        for (id, observer) in observers {
            if !observer() {
                expired.push(id);
            }
        }
        if !expired.is_empty() {
            let removed = {
                let mut state = self
                    .publication
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                expired
                    .into_iter()
                    .filter_map(|id| state.observers.remove(&id))
                    .collect::<Vec<_>>()
            };
            drop(removed);
        }
    }

    pub fn observe_publications(
        &self,
        observer: impl Fn(&location::Ref, u64) + Send + Sync + 'static,
    ) -> QuotaObservation {
        let mut state = self
            .publication
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if state.closed {
            return QuotaObservation {
                publication: None,
                kind: ObserverKind::Publications,
                id: 0,
            };
        }
        state.next_observer = state.next_observer.wrapping_add(1);
        let id = state.next_observer;
        state.publication_observers.insert(id, Arc::new(observer));
        QuotaObservation {
            publication: Some(Arc::downgrade(&self.publication)),
            kind: ObserverKind::Publications,
            id,
        }
    }

    pub fn observer_counts(&self) -> (usize, usize) {
        let state = self
            .publication
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        (state.observers.len(), state.publication_observers.len())
    }

    fn accept(&self, snapshot: &Snapshot, account: Option<&LosslessString>) -> Result<(), Error> {
        let mut state = self.publication.lock().map_err(|_| Error::Worker)?;
        if state.closed {
            return Err(Error::Closed);
        }
        let mut accepted = self.accepted.lock().map_err(|_| Error::Worker)?;
        let key = (
            snapshot.provider_id.clone(),
            account.cloned(),
            if account.is_none() {
                snapshot.profile.clone()
            } else {
                None
            },
        );
        if accepted
            .get(&key)
            .is_some_and(|current| current.updated_at > snapshot.updated_at)
        {
            return Ok(());
        }
        let changed = accepted.get(&key) != Some(snapshot);
        if changed {
            accepted.insert(key, snapshot.clone());
            if accepted.len() > 256 {
                let oldest = accepted
                    .iter()
                    .min_by_key(|(_, value)| value.updated_at)
                    .map(|(key, _)| key.clone());
                if let Some(oldest) = oldest {
                    accepted.remove(&oldest);
                }
            }
            state.revision = state.revision.wrapping_add(1);
        }
        drop(accepted);
        drop(state);
        if changed {
            self.notify_changes();
        }
        Ok(())
    }

    fn quota_accounts(&self, provider: &provider::Id) -> Result<Vec<Info>, Error> {
        if provider.0.as_str() == Some(antigravity::PROVIDER_ID) {
            return Ok(Vec::new());
        }
        self.credentials
            .list(&provider.0)
            .map_err(|_| Error::Storage)
    }

    fn snapshots(&self, providers: &[provider::Id], now: i64) -> Result<Vec<PreparedQuota>, Error> {
        let mut providers = providers.to_vec();
        providers.sort();
        providers.dedup();
        let accepted = self.accepted.lock().map_err(|_| Error::Worker)?;
        let observations = self.observations.lock().map_err(|_| Error::Worker)?;
        let mut result = Vec::new();
        for provider in &providers {
            let saved = self.quota_accounts(provider)?;
            let selected = if saved.len() > 1 {
                let mut selected = saved.iter().collect::<Vec<_>>();
                selected.sort_by(|a, b| a.label().cmp(b.label()));
                selected
            } else {
                saved
                    .iter()
                    .rev()
                    .find(|account| account.active())
                    .or_else(|| saved.last())
                    .into_iter()
                    .collect()
            };
            let accounts = if selected.is_empty() {
                vec![None]
            } else {
                selected.into_iter().map(Some).collect()
            };
            for account in accounts {
                let identity = account.map(super::super::account_identity);
                let key = (provider.clone(), identity.clone());
                let unbound = (provider.clone(), None);
                let cached = if provider.0 == "anthropic".into() {
                    account
                        .map(|account| {
                            self.cache
                                .peek(&cache_key(provider, account), account.generation())
                        })
                        .transpose()?
                        .flatten()
                        .map(|snapshot| (snapshot, identity.clone()))
                        .or_else(|| {
                            accepted
                                .get(&(provider.clone(), identity.clone(), None))
                                .filter(|snapshot| snapshot.status != "available".into())
                                .map(|snapshot| (snapshot.clone(), identity.clone()))
                        })
                } else {
                    accepted
                        .get(&(provider.clone(), identity.clone(), None))
                        .map(|snapshot| (snapshot.clone(), identity.clone()))
                        .or_else(|| {
                            (saved.len() <= 1)
                                .then(|| {
                                    accepted
                                        .get(&(provider.clone(), None, None))
                                        .map(|snapshot| (snapshot.clone(), None))
                                })
                                .flatten()
                        })
                };
                let observed = observations
                    .get(&key)
                    .and_then(|evidence| {
                        current_observation(&evidence.snapshot, now)
                            .map(|snapshot| (snapshot, identity.clone(), evidence))
                    })
                    .or_else(|| {
                        (saved.len() <= 1)
                            .then(|| {
                                observations.get(&unbound).and_then(|evidence| {
                                    current_observation(&evidence.snapshot, now)
                                        .map(|snapshot| (snapshot, None, evidence))
                                })
                            })
                            .flatten()
                    });
                let mut prepared = match (observed, cached) {
                    (Some((observed, account, evidence)), Some((cached, _)))
                        if provider.0 == "anthropic".into()
                            && account.is_some()
                            && observed.source == "response_headers".into()
                            && cached.source == "provider_internal_api".into()
                            && matches!(cached.status.as_str(), Some("available" | "stale")) =>
                    {
                        let (merged, windows) = merge_claude_observation(
                            observed,
                            &cached,
                            now,
                            self.refresh_interval_ms(),
                        );
                        PreparedQuota::new(merged, account).with_observation(evidence, &windows)
                    }
                    (Some((mut observed, account, evidence)), Some((cached, _)))
                        if provider.0.as_str() == Some("anthropic")
                            && account.is_some()
                            && !matches!(cached.status.as_str(), Some("available" | "stale")) =>
                    {
                        observed.message = cached.message;
                        let windows = observed.windows.clone();
                        PreparedQuota::new(observed, account).with_observation(evidence, &windows)
                    }
                    (Some((observed, account, evidence)), cached)
                        if cached
                            .as_ref()
                            .is_none_or(|(cached, _)| observed.updated_at >= cached.updated_at) =>
                    {
                        let windows = observed.windows.clone();
                        PreparedQuota::new(observed, account).with_observation(evidence, &windows)
                    }
                    (_, Some((snapshot, account))) => PreparedQuota::new(snapshot, account),
                    (_, None) => PreparedQuota::new(
                        unavailable(
                            provider.clone(),
                            &label(provider),
                            now,
                            "unsupported",
                            "Provider usage has not been observed",
                        ),
                        identity,
                    ),
                };
                if prepared.account.is_some() {
                    prepared.snapshot.profile = account.and_then(safe_profile);
                }
                result.push(prepared);
            }
            if saved.len() > 1
                && let Some(evidence) = observations.get(&(provider.clone(), None))
                && let Some(snapshot) = current_observation(&evidence.snapshot, now)
            {
                result.push(PreparedQuota::new(snapshot, None));
            }
        }
        Ok(result)
    }

    pub fn retire_publications(&self) {
        let mut state = self
            .publication
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.closed = true;
        state.values.clear();
        state.last_good.clear();
        state.refresh.clear();
        state.in_flight.clear();
        state.polled.clear();
        state.demands.clear();
        state.revision = state.revision.wrapping_add(1);
        let changes = std::mem::take(&mut state.observers);
        let publications = std::mem::take(&mut state.publication_observers);
        drop(state);
        drop((changes, publications));
        self.retire_checks(|_, _| false);
    }

    fn retire_checks(&self, keep: impl Fn(&OwnerKey, u64) -> bool) {
        let retired = {
            let mut checks = self
                .checks
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let before = checks.running.len();
            let running = std::mem::take(&mut checks.running);
            let (kept, retired): (BTreeMap<_, _>, BTreeMap<_, _>) = running
                .into_iter()
                .partition(|(owner, run)| keep(owner, run.generation));
            for slot in checks.slots.values_mut() {
                slot.owners.retain(|owner| kept.contains_key(owner));
            }
            checks.slots.retain(|_, slot| !slot.owners.is_empty());
            checks.running = kept;
            let idle = checks.slots.is_empty();
            (retired, idle && before > 0)
        };
        let (retired, idle) = retired;
        drop(retired);
        if idle {
            self.cache.cancel_pending();
        }
    }

    pub fn retain_publications(&self, locations: &[(location::Ref, u64)]) {
        let mut state = self
            .publication
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.values.retain(|key, value| {
            locations.iter().any(|(location, generation)| {
                publication_key(location) == *key && *generation == value.generation
            })
        });
        state.last_good.retain(|key, value| {
            locations.iter().any(|(location, generation)| {
                publication_key(location) == *key && *generation == value.generation
            })
        });
        state.refresh.retain(|(directory, workspace, requested)| {
            locations.iter().any(|(location, generation)| {
                let key = publication_key(location);
                key.0 == *directory && key.1 == *workspace && generation == requested
            })
        });
        state
            .in_flight
            .retain(|(directory, workspace, generation, _)| {
                locations.iter().any(|(location, kept)| {
                    let key = publication_key(location);
                    key.0 == *directory && key.1 == *workspace && kept == generation
                })
            });
        state.polled.retain(|key, value| {
            locations.iter().any(|(location, generation)| {
                publication_key(location) == *key && *generation == value.generation
            })
        });
        state.demands.retain(|key, demand| {
            locations.iter().any(|(location, generation)| {
                publication_key(location) == *key && *generation == demand.generation
            })
        });
        drop(state);
        self.retire_checks(|owner, generation| {
            locations.iter().any(|(location, current)| {
                publication_key(location) == *owner && *current == generation
            })
        });
    }

    pub fn request_preparation(
        &self,
        location: &location::Ref,
        generation: u64,
    ) -> Result<(), Error> {
        self.request_publication(location, generation, false)
    }

    fn request_publication(
        &self,
        location: &location::Ref,
        generation: u64,
        refresh: bool,
    ) -> Result<(), Error> {
        let mut state = self.publication.lock().map_err(|_| Error::Worker)?;
        if state.closed {
            return Err(Error::Closed);
        }
        let key = publication_key(location);
        let demand = state.demands.get(&key);
        if demand.is_some_and(|owner| owner.generation > generation) {
            return Ok(());
        }
        let wake = demand.is_none_or(|owner| {
            owner.generation != generation || owner.used.elapsed() >= Duration::from_secs(300)
        });
        let pending = demand.is_some_and(|owner| owner.pending);
        let expired = state
            .values
            .get(&key)
            .is_some_and(|value| value.generation == generation && Instant::now() >= value.expires);
        if expired {
            state.values.remove(&key);
        }
        let refresh = refresh
            && state
                .refresh
                .insert((key.0.clone(), key.1.clone(), generation));
        state.demands.insert(
            key,
            Demand {
                generation,
                used: Instant::now(),
                pending: pending || wake || expired || refresh,
            },
        );
        drop(state);
        if wake || (!pending && expired) || refresh {
            self.notify_changes();
        }
        Ok(())
    }

    pub fn requested(&self, location: &location::Ref, generation: u64) -> bool {
        let mut state = self
            .publication
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let key = publication_key(location);
        if state
            .demands
            .get(&key)
            .is_some_and(|owner| owner.generation > generation)
        {
            return false;
        }
        if state.closed {
            return false;
        }
        let Some(owner) = state.demands.get(&key) else {
            return false;
        };
        if owner.generation != generation || owner.used.elapsed() >= Duration::from_secs(300) {
            state.values.remove(&key);
            state.last_good.remove(&key);
            state.polled.remove(&key);
            state.demands.remove(&key);
            return false;
        }
        true
    }

    pub fn ensure_loaded_demand(
        &self,
        location: &location::Ref,
        generation: u64,
    ) -> Result<(), Error> {
        let mut state = self.publication.lock().map_err(|_| Error::Worker)?;
        if state.closed {
            return Err(Error::Closed);
        }
        let key = publication_key(location);
        let demand = state.demands.get(&key);
        if demand.is_some_and(|owner| owner.generation > generation) {
            return Ok(());
        }
        let fresh = demand.is_none_or(|owner| {
            owner.generation != generation || owner.used.elapsed() >= Duration::from_secs(300)
        });
        let pending = demand.is_some_and(|owner| owner.pending);
        let expired = state
            .values
            .get(&key)
            .is_some_and(|value| value.generation == generation && Instant::now() >= value.expires);
        if expired {
            state.values.remove(&key);
        }
        state.demands.insert(
            key,
            Demand {
                generation,
                used: Instant::now(),
                pending: pending || fresh || expired,
            },
        );
        Ok(())
    }

    pub fn needs_publish(&self, location: &location::Ref, generation: u64) -> Result<bool, Error> {
        let key = publication_key(location);
        let candidate = {
            let state = self.publication.lock().map_err(|_| Error::Worker)?;
            if state.closed {
                return Err(Error::Closed);
            }
            if state
                .demands
                .get(&key)
                .is_some_and(|owner| owner.generation > generation)
            {
                return Ok(false);
            }
            let unpolled = state
                .polled
                .get(&key)
                .is_none_or(|polled| polled.generation != generation);
            let read_failed = state
                .values
                .get(&key)
                .is_some_and(|value| value.generation == generation && value.credentials.is_none());
            if self.check_due() || self.manual_check_waiting(&key) || (unpolled && !read_failed) {
                return Ok(true);
            }
            if state
                .refresh
                .contains(&(key.0.clone(), key.1.clone(), generation))
                || state
                    .demands
                    .get(&key)
                    .is_some_and(|owner| owner.generation == generation && owner.pending)
            {
                return Ok(true);
            }
            let Some(stored) = state.values.get(&key) else {
                return Ok(true);
            };
            if stored.generation != generation
                || stored.observation != state.revision
                || Instant::now() >= stored.expires
                || stored.accounting.revision.is_some()
                    && stored
                        .value
                        .as_ref()
                        .is_ok_and(|value| value.accounting_revision.is_none())
            {
                return Ok(true);
            }
            stored.clone()
        };
        let current = *candidate.epoch.lock().map_err(|_| Error::Worker)?
            == candidate.expected_epoch
            && candidate
                .credentials
                .as_ref()
                .is_none_or(|versions| self.credentials.versions_current(versions))
            && candidate.accounting.current(self.store.as_ref());
        Ok(!current)
    }

    fn good_coherent(&self, good: &GoodPublication) -> Result<bool, Error> {
        if good
            .quota_reset
            .is_some_and(|reset| Instant::now() >= reset)
        {
            return Ok(false);
        }
        Ok(
            *good.epoch.lock().map_err(|_| Error::Worker)? == good.expected_epoch
                && good
                    .credentials
                    .as_ref()
                    .is_none_or(|versions| self.credentials.versions_current(versions))
                && good.accounting.last_good_coherent(self.store.as_ref()),
        )
    }

    pub fn request_refresh(&self, location: &location::Ref, generation: u64) -> Result<(), Error> {
        self.checks
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .requested
            .insert(publication_key(location));
        self.request_publication(location, generation, true)
    }

    fn manual_check_waiting(&self, owner: &OwnerKey) -> bool {
        let checks = self
            .checks
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        checks.requested.contains(owner)
            && checks
                .running
                .get(owner)
                .is_none_or(|running| running.task.is_finished())
    }

    pub fn read_prepared(
        &self,
        location: &location::Ref,
        generation: u64,
    ) -> Result<Option<Arc<Publication>>, Error> {
        let key = publication_key(location);
        let (candidate, fallback, observation) = {
            let state = self.publication.lock().map_err(|_| Error::Worker)?;
            if state.closed {
                return Err(Error::Closed);
            }
            if state
                .demands
                .get(&key)
                .is_some_and(|owner| owner.generation > generation)
            {
                return Ok(None);
            }
            let value = state
                .values
                .get(&key)
                .filter(|value| {
                    value.generation == generation
                        && value.observation == state.revision
                        && Instant::now() < value.expires
                })
                .cloned();
            let fallback = state
                .last_good
                .get(&key)
                .filter(|value| value.generation == generation)
                .cloned();
            (value, fallback, state.revision)
        };
        if let Some(value) = candidate {
            let current = *value.epoch.lock().map_err(|_| Error::Worker)? == value.expected_epoch
                && value
                    .credentials
                    .as_ref()
                    .is_none_or(|versions| self.credentials.versions_current(versions))
                && value.accounting.current(self.store.as_ref());
            if current {
                let fallback_ready = if value.value.is_err() {
                    match &fallback {
                        Some(good) if self.good_coherent(good)? => Some(good.publication.clone()),
                        _ => None,
                    }
                } else {
                    None
                };
                let state = self.publication.lock().map_err(|_| Error::Worker)?;
                if state.closed {
                    return Err(Error::Closed);
                }
                if state.revision == observation
                    && Instant::now() < value.expires
                    && state.values.get(&key).is_some_and(|stored| {
                        stored.generation == generation
                            && stored.observation == value.observation
                            && stored.expected_epoch == value.expected_epoch
                            && stored.expires == value.expires
                    })
                {
                    return match &value.value {
                        Ok(published) => Ok(Some(published.clone())),
                        Err(error) => {
                            if let Some(publication) = fallback_ready
                                && state.last_good.get(&key).is_some_and(|stored| {
                                    stored.generation == generation
                                        && Arc::ptr_eq(&stored.publication, &publication)
                                })
                            {
                                Ok(Some(publication))
                            } else {
                                Err(*error)
                            }
                        }
                    };
                }
            }
        }
        if let Some(good) = fallback
            && self.good_coherent(&good)?
        {
            let state = self.publication.lock().map_err(|_| Error::Worker)?;
            if state.closed {
                return Err(Error::Closed);
            }
            if !state
                .demands
                .get(&key)
                .is_some_and(|owner| owner.generation > generation)
                && state.last_good.get(&key).is_some_and(|stored| {
                    stored.generation == generation
                        && Arc::ptr_eq(&stored.publication, &good.publication)
                })
            {
                return Ok(Some(good.publication));
            }
        }
        Ok(None)
    }

    pub fn prepared(
        &self,
        location: &location::Ref,
        generation: u64,
    ) -> Result<Option<Arc<Publication>>, Error> {
        self.request_preparation(location, generation)?;
        let key = publication_key(location);
        let candidate = {
            let state = self.publication.lock().map_err(|_| Error::Worker)?;
            if state.closed {
                return Err(Error::Closed);
            }
            if state
                .demands
                .get(&key)
                .is_none_or(|owner| owner.generation != generation)
            {
                return Ok(None);
            }
            state
                .values
                .get(&key)
                .filter(|value| {
                    value.generation == generation
                        && value.observation == state.revision
                        && Instant::now() < value.expires
                })
                .cloned()
        };
        let current = match &candidate {
            Some(value) => {
                *value.epoch.lock().map_err(|_| Error::Worker)? == value.expected_epoch
                    && value
                        .credentials
                        .as_ref()
                        .is_none_or(|versions| self.credentials.versions_current(versions))
                    && value.accounting.current(self.store.as_ref())
            }
            None => false,
        };
        let mut state = self.publication.lock().map_err(|_| Error::Worker)?;
        if state.closed {
            return Err(Error::Closed);
        }
        if state
            .demands
            .get(&key)
            .is_none_or(|owner| owner.generation != generation)
        {
            return Ok(None);
        }
        if current
            && let Some(value) = &candidate
            && state.revision == value.observation
            && Instant::now() < value.expires
            && state.values.get(&key).is_some_and(|stored| {
                stored.generation == generation
                    && stored.observation == value.observation
                    && stored.expected_epoch == value.expected_epoch
                    && stored.expires == value.expires
            })
        {
            return value.value.clone().map(Some);
        }
        let wake = state
            .demands
            .get_mut(&key)
            .is_some_and(|owner| !std::mem::replace(&mut owner.pending, true));
        drop(state);
        if wake {
            self.notify_changes();
        }
        Ok(None)
    }

    pub async fn publish(
        &self,
        views: &crate::usage_view::Service,
        location: &location::Ref,
        generation: u64,
        providers: &[provider::Id],
        now: NonNegativeInt,
    ) -> Result<bool, Error> {
        let active = providers
            .iter()
            .filter(|id| !retired(id))
            .cloned()
            .collect::<Vec<_>>();
        let providers = active.as_slice();
        self.hydrate_history(now.get()).await;
        let progress = match self.credentials.versions() {
            Ok(_) => self.schedule_check(location, generation, providers, now.get()),
            Err(_) => {
                self.skip_check(location);
                None
            }
        };
        let Some(mut progress) = progress else {
            return self
                .publish_current(views, location, generation, providers, now, true)
                .await;
        };
        loop {
            if progress.changed().await.is_err() && !*progress.borrow() {
                return Ok(false);
            }
            let done = *progress.borrow_and_update();
            let published = self
                .publish_current(views, location, generation, providers, now, done)
                .await?;
            if done {
                return Ok(published);
            }
        }
    }

    async fn publish_current(
        &self,
        views: &crate::usage_view::Service,
        location: &location::Ref,
        generation: u64,
        providers: &[provider::Id],
        now: NonNegativeInt,
        settled: bool,
    ) -> Result<bool, Error> {
        let started = Instant::now();
        let credentials = self.credentials.versions().map_err(|_| Error::Storage);
        let (flight_key, mut flight) = {
            let mut state = self.publication.lock().map_err(|_| Error::Worker)?;
            if state.closed {
                return Err(Error::Closed);
            }
            let key = publication_key(location);
            if state
                .demands
                .get(&key)
                .is_some_and(|owner| owner.generation > generation)
            {
                return Ok(false);
            }
            let flight_id = state.next_flight;
            state.next_flight = state.next_flight.wrapping_add(1);
            let flight_key = (key.0.clone(), key.1.clone(), generation, flight_id);
            state.in_flight.insert(flight_key.clone());
            let flight = PublishFlight {
                publication: self.publication.clone(),
                entry: Some(flight_key.clone()),
            };
            (flight_key, flight)
        };
        let epoch = views.epoch_handle();
        let expected_epoch = *epoch.lock().map_err(|_| Error::Worker)?;
        let accounting = Accounting::capture(self.store.as_ref());
        let prepared = views.read_prepared(&[]).ok().flatten();
        let (observation, mut snapshots) = {
            let state = self.publication.lock().map_err(|_| Error::Worker)?;
            if state.closed {
                return Err(Error::Closed);
            }
            let snapshots = credentials
                .as_ref()
                .map_err(|error| *error)
                .and_then(|_| self.snapshots(providers, now.get()))
                .map(|mut snapshots| {
                    if let Some(polled) = state.polled.get(&publication_key(location)) {
                        for auxiliary in &polled.auxiliary {
                            let current = snapshots.iter().position(|current| {
                                current.snapshot.provider_id == auxiliary.0.provider_id
                                    && current.snapshot.profile == auxiliary.0.profile
                                    && current.account.is_none()
                            });
                            match current {
                                None => snapshots.push(PreparedQuota::new(
                                    auxiliary.0.clone(),
                                    auxiliary.1.clone(),
                                )),
                                Some(index)
                                    if snapshots[index].snapshot.status == "unsupported".into() =>
                                {
                                    snapshots[index] = PreparedQuota::new(
                                        auxiliary.0.clone(),
                                        auxiliary.1.clone(),
                                    );
                                }
                                Some(_) => {}
                            }
                        }
                    }
                    snapshots
                });
            (state.revision, snapshots)
        };
        let quota_reset = snapshots
            .as_ref()
            .ok()
            .into_iter()
            .flatten()
            .flat_map(|quota| {
                quota.snapshot.windows.iter().filter(|window| {
                    quota.snapshot.provider_id.0.as_str() == Some("anthropic")
                        && quota
                            .window_sources
                            .get(&window.id)
                            .unwrap_or(&quota.snapshot)
                            .source
                            .as_str()
                            == Some("response_headers")
                })
            })
            .filter_map(|window| window.reset_at)
            .map(NonNegativeInt::get)
            .filter(|reset| *reset > now.get())
            .min()
            .and_then(|reset| {
                started.checked_add(Duration::from_millis((reset - now.get()) as u64))
            });
        let expires = quota_reset.map_or(started + Duration::from_secs(60), |reset| {
            reset.min(started + Duration::from_secs(60))
        });
        if let Ok(snapshots) = &mut snapshots {
            for quota in snapshots.iter_mut() {
                if quota.snapshot.status == "error".into()
                    && let Some(account) = &quota.account
                    && let Some(mut previous) = self
                        .last_success(
                            &quota.snapshot.provider_id,
                            &snapshot_account(location, account),
                            now.get(),
                        )
                        .await
                {
                    previous.profile = quota.snapshot.profile.take();
                    quota.snapshot = previous;
                }
            }
            self.persist_snapshots(location, snapshots).await;
        }
        let value = (|| {
            let snapshots = snapshots?;
            let local = self
                .store
                .as_ref()
                .filter(|_| {
                    prepared.as_ref().is_some_and(|prepared| {
                        accounting.revision.as_ref() == Some(&prepared.revision)
                    })
                })
                .map(|store| {
                    Ok::<_, Error>((
                        super::forecast::local_usage(store, None, now.get())?,
                        super::forecast::local_usage(store, Some(location), now.get())?,
                        super::local_spend_from_store(store, now.get())?,
                    ))
                })
                .transpose();
            let local = match local {
                Ok(local) => local,
                Err(Error::Storage) => None,
                Err(error) => return Err(error),
            };
            let accounting_revision = local.as_ref().and(accounting.revision.clone());
            let (backend_rates, location_rates, spend) = match local {
                Some((backend, location, spend)) => (Some(backend), Some(location), spend),
                None => (None, None, vec![]),
            };
            let backend = self.forecast_snapshot(&snapshots, false, now, backend_rates)?;
            let location = self.forecast_snapshot(&snapshots, true, now, location_rates)?;
            let mut primary = BTreeMap::new();
            for provider in providers {
                let saved = self.quota_accounts(provider)?;
                let selected = saved
                    .iter()
                    .rev()
                    .find(|account| account.active())
                    .or_else(|| saved.last());
                let account = selected.map(super::super::account_identity);
                let index = snapshots
                    .iter()
                    .position(|snapshot| {
                        &snapshot.snapshot.provider_id == provider && snapshot.account == account
                    })
                    .or_else(|| {
                        if saved.len() > 1 {
                            return None;
                        }
                        snapshots.iter().position(|snapshot| {
                            &snapshot.snapshot.provider_id == provider
                                && snapshot.account.is_none()
                                && snapshot.snapshot.profile.is_none()
                        })
                    });
                if let Some(index) = index {
                    primary.insert(provider.clone(), index);
                }
            }
            let mut snapshots = snapshots
                .into_iter()
                .map(|quota| self.with_next_check(quota, now))
                .collect::<Vec<_>>();
            snapshots.extend(
                spend
                    .into_iter()
                    .filter(|snapshot| providers.contains(&snapshot.provider_id)),
            );
            Ok(Arc::new(Publication {
                accounting_revision,
                providers: snapshots,
                primary,
                backend,
                location,
            }))
        })();
        let mut state = self.publication.lock().map_err(|_| Error::Worker)?;
        if state.closed {
            return Err(Error::Closed);
        }
        let key = publication_key(location);
        if !state.in_flight.contains(&flight_key)
            || state
                .demands
                .get(&key)
                .is_some_and(|owner| owner.generation > generation)
            || *epoch.lock().map_err(|_| Error::Worker)? != expected_epoch
            || credentials
                .as_ref()
                .is_ok_and(|versions| !self.credentials.versions_current(versions))
            || state.values.get(&key).is_some_and(|stored| {
                stored.generation == generation && stored.observation > observation
            })
        {
            return Ok(false);
        }
        let (accounting, value) = if accounting.current(self.store.as_ref()) {
            (accounting, value)
        } else {
            (
                Accounting {
                    revision: None,
                    ..accounting
                },
                value.map(|publication| Arc::new(publication.provider_only())),
            )
        };
        if settled {
            state
                .refresh
                .remove(&(key.0.clone(), key.1.clone(), generation));
        }
        state.in_flight.remove(&flight_key);
        flight.entry = None;
        let changed = state.values.get(&key).is_none_or(|stored| {
            stored.generation != generation
                || match (&stored.value, &value) {
                    (Ok(previous), Ok(current)) => {
                        previous.providers != current.providers
                            || previous.accounting_revision != current.accounting_revision
                    }
                    _ => true,
                }
        });
        let notify = Instant::now() < expires
            && state.demands.get_mut(&key).is_some_and(|owner| {
                let due = owner.generation == generation && (changed || (settled && owner.pending));
                if due {
                    owner.pending = false;
                }
                due
            });
        if let Ok(publication) = &value {
            state.last_good.insert(
                key.clone(),
                GoodPublication {
                    generation,
                    epoch: epoch.clone(),
                    expected_epoch,
                    credentials: credentials.as_ref().ok().cloned(),
                    accounting: accounting.clone(),
                    quota_reset,
                    publication: publication.clone(),
                },
            );
        }
        state.values.insert(
            key,
            Published {
                generation,
                observation,
                epoch,
                expected_epoch,
                credentials: credentials.ok(),
                accounting,
                value,
                expires,
            },
        );
        if notify {
            let observers = state
                .publication_observers
                .values()
                .cloned()
                .collect::<Vec<_>>();
            drop(state);
            for observer in observers {
                observer(location, generation);
            }
        }
        Ok(true)
    }
    pub fn with_version(mut self, version: &str) -> Self {
        self.user_agent = format!("ycoding/{version}");
        self
    }
    pub fn with_auth(
        mut self,
        preparation: crate::resources::auth::Preparation,
        claude: Option<crate::resources::auth::claude::Store>,
    ) -> Self {
        self.preparation = preparation;
        self.claude = claude;
        self
    }
    pub fn with_antigravity(mut self, source: antigravity::CatalogSource) -> Self {
        self.antigravity = Some(source);
        self
    }
    pub fn for_catalog(&self, catalog: &crate::resources::catalog::Catalog) -> Self {
        let mut scoped = self.clone();
        scoped.antigravity = scoped
            .antigravity
            .take()
            .filter(|source| source.permitted(catalog));
        scoped
    }
    pub fn with_store(mut self, store: ycoding_store::Client) -> Self {
        self.store = Some(store);
        self
    }
    async fn hydrate_history(&self, now: i64) {
        if self.hydrated.load(Ordering::Acquire) {
            return;
        }
        let Some(store) = self.store.clone() else {
            return;
        };
        if !supports_quota_staging(&store) {
            self.hydrated.store(true, Ordering::Release);
            return;
        }
        let history = self.history.clone();
        let loaded = crate::exec::spawn_blocking(move || -> Result<Vec<ycoding_store::resources::ProviderQuotaSample>, ycoding_store::Error> {
            use std::ops::Bound;
            use ycoding_store::{IndexOrder, IndexQuery, KeyPart, resources::ProviderQuotaSampleTable, tuple_key};
            let snapshot = store.snapshot()?;
            let lower = tuple_key(&[KeyPart::I64(now.saturating_sub(3_600_000))]);
            let upper = tuple_key(&[KeyPart::I64(now)]);
            let page = crate::skip::index_page::<ProviderQuotaSampleTable>(
                &snapshot,
                "provider_quota_sample_observed_at_idx",
                IndexQuery {
                    lower: Bound::Included(&lower),
                    upper: Bound::Included(&upper),
                    prefix: None,
                    order: IndexOrder::Descending,
                    after: None,
                    limit: 2048,
                },
                "quota history",
            )?;
            Ok(page.records)
        })
        .await;
        let Ok(Ok(mut rows)) = loaded else {
            return;
        };
        rows.reverse();
        if let Ok(mut history) = history.lock() {
            let hydrated_rows = rows.into_iter().filter_map(|row| {
                let observed_at = NonNegativeInt::new(row.observed_at).ok()?;
                let provider_id = provider::Id(row.provider_id);
                let window = provider_usage::Window {
                    group: row.group_name,
                    id: row.window_id,
                    label: row.label,
                    unit: row.unit,
                    used: row.used,
                    limit: row.limit,
                    remaining: row.remaining,
                    unlimited: row.unlimited.map(|value| value == 1),
                    reset_at: row
                        .reset_at
                        .and_then(|value| NonNegativeInt::new(value).ok()),
                    period_seconds: row
                        .period_seconds
                        .and_then(|value| NonNegativeInt::new(value).ok()),
                };
                let snapshot = Snapshot {
                    provider_id: provider_id.clone(),
                    label: window.label.clone(),
                    profile: None,
                    status: "available".into(),
                    source: row.source,
                    stability: row.stability,
                    updated_at: observed_at,
                    windows: vec![window.clone()],
                    message: None,
                };
                let semantics = super::forecast::semantics(&provider_id, &window);
                Some((row.account_key, snapshot, window, semantics))
            });
            history.hydrate(hydrated_rows);
        }
        self.hydrated.store(true, Ordering::Release);
    }
    async fn last_success(
        &self,
        provider: &provider::Id,
        account: &LosslessString,
        now: i64,
    ) -> Option<Snapshot> {
        use ycoding_store::resources::ProviderQuotaSnapshotTable;
        let store = self.store.clone()?;
        let provider = provider.clone();
        let account = account.clone();
        crate::exec::spawn_blocking(move || {
            let view = store.snapshot().ok()?;
            let row = snapshot_keys(&provider, &account)
                .into_iter()
                .filter_map(|key| view.get::<ProviderQuotaSnapshotTable>(&key).ok().flatten())
                .filter(|row| {
                    row.updated_at <= now
                        && matches!(row.status.as_str(), Some("available" | "stale"))
                })
                .max_by_key(|row| row.updated_at)?;
            Some(Snapshot {
                provider_id: provider,
                label: row.label,
                profile: None,
                source: row.source,
                stability: row.stability,
                status: "stale".into(),
                updated_at: NonNegativeInt::new(row.updated_at).ok()?,
                message: Some("Provider usage refresh failed".into()),
                windows: row.windows.domain().ok()?,
            })
        })
        .await
        .ok()
        .flatten()
    }

    async fn persist_snapshots(&self, location: &location::Ref, snapshots: &[PreparedQuota]) {
        use ycoding_store::{
            resources::{
                ProviderQuotaSample, ProviderQuotaSampleTable, ProviderQuotaSnapshot,
                ProviderQuotaSnapshotTable,
            },
            session::Document,
        };
        let Some(store) = self.store.clone() else {
            return;
        };
        if !supports_quota_staging(&store) {
            return;
        }
        let mut snapshot_rows = Vec::new();
        let mut sample_rows = Vec::new();
        let mut observations = Vec::new();
        let mut pending_keys = Vec::new();
        {
            let Ok(persisted) = self.persisted.lock() else {
                return;
            };
            for quota in snapshots {
                let snapshot = &quota.snapshot;
                let account = &quota.account;
                if snapshot.source == "local_spend".into()
                    || snapshot.status == "unsupported".into()
                {
                    continue;
                }
                let account_key = account.clone().unwrap_or_else(|| {
                    if snapshot.source == "local_client_rpc".into() {
                        snapshot
                            .profile
                            .as_ref()
                            .filter(|value| visible_nonempty(value) && !has_at(value))
                            .cloned()
                            .unwrap_or_else(|| "local".into())
                    } else {
                        "unbound".into()
                    }
                });
                if ![
                    &snapshot.provider_id.0,
                    &account_key,
                    &snapshot.source,
                    &snapshot.label,
                    &snapshot.status,
                    &snapshot.stability,
                ]
                .into_iter()
                .all(visible_nonempty)
                {
                    continue;
                }
                let updated_at = snapshot.updated_at.get();
                let snapshot_key = if account.is_some()
                    && matches!(
                        snapshot.source.as_str(),
                        Some("provider_api" | "provider_internal_api")
                    ) {
                    snapshot_account(location, &account_key)
                } else {
                    account_key.clone()
                };
                let key = (
                    snapshot.provider_id.clone(),
                    snapshot_key.clone(),
                    snapshot.source.clone(),
                );
                if persisted.get(&key).is_some_and(|recorded| {
                    recorded.updated_at > updated_at
                        || ((recorded.updated_at == updated_at
                            || snapshot.status != "available".into())
                            && recorded.status == snapshot.status
                            && recorded.message == snapshot.message
                            && recorded.windows == snapshot.windows
                            && recorded.window_sources == quota.window_sources)
                }) {
                    continue;
                }
                let Ok(windows) = Document::new(snapshot.windows.encode()) else {
                    continue;
                };
                let profile = snapshot
                    .profile
                    .as_ref()
                    .filter(|value| visible_nonempty(value) && !has_at(value))
                    .cloned();
                snapshot_rows.push(ProviderQuotaSnapshot {
                    provider_id: snapshot.provider_id.0.clone(),
                    account_key: snapshot_key,
                    source: snapshot.source.clone(),
                    profile,
                    label: snapshot.label.clone(),
                    status: snapshot.status.clone(),
                    stability: snapshot.stability.clone(),
                    updated_at,
                    message: snapshot.message.clone(),
                    windows,
                });
                for window in &snapshot.windows {
                    let evidence = quota.window_sources.get(&window.id).unwrap_or(snapshot);
                    if evidence.status != "available".into() {
                        continue;
                    }
                    if ![&window.id, &window.unit, &window.label]
                        .into_iter()
                        .all(visible_nonempty)
                    {
                        continue;
                    }
                    if [window.used, window.limit, window.remaining]
                        .into_iter()
                        .any(|value| {
                            value.is_some_and(|number| !number.is_finite() || number < 0.0)
                        })
                    {
                        continue;
                    }
                    sample_rows.push(ProviderQuotaSample {
                        account_key: account_key.clone(),
                        provider_id: snapshot.provider_id.0.clone(),
                        window_id: window.id.clone(),
                        source: evidence.source.clone(),
                        observed_at: evidence.updated_at.get(),
                        stability: evidence.stability.clone(),
                        unit: window.unit.clone(),
                        used: window.used,
                        limit: window.limit,
                        remaining: window.remaining,
                        unlimited: window.unlimited.map(i64::from),
                        reset_at: window.reset_at.map(NonNegativeInt::get),
                        period_seconds: window.period_seconds.map(NonNegativeInt::get),
                        group_name: window.group.clone(),
                        label: window.label.clone(),
                    });
                }
                if let Some(observation) = subscription_usage(snapshot, account.is_some()) {
                    observations.push(observation);
                }
                pending_keys.push((
                    key,
                    PersistedSnapshot {
                        updated_at,
                        status: snapshot.status.clone(),
                        message: snapshot.message.clone(),
                        windows: snapshot.windows.clone(),
                        window_sources: quota.window_sources.clone(),
                    },
                ));
            }
        }
        if snapshot_rows.is_empty() && sample_rows.is_empty() {
            return;
        }
        let write = store.submit(move |tx| {
            for row in &snapshot_rows {
                ProviderQuotaSnapshotTable::put(tx, row)?;
            }
            for row in &sample_rows {
                ProviderQuotaSampleTable::put(tx, row)?;
            }
            Ok(())
        });
        if let Ok(future) = write
            && future.await.is_ok()
            && let Ok(mut persisted) = self.persisted.lock()
        {
            for (route, used) in observations {
                use ycoding_store::analytics::operations::{Metric, Outcome, record_workload};
                record_workload(
                    Metric::ProviderQuotaUsedBps,
                    used,
                    Outcome::Ok,
                    route as u16,
                    0,
                );
            }
            for (key, next) in pending_keys {
                persisted
                    .entry(key)
                    .and_modify(|recorded| {
                        if next.updated_at >= recorded.updated_at {
                            *recorded = next.clone();
                        }
                    })
                    .or_insert(next);
            }
        }
    }
    pub fn with_events(mut self, events: crate::event_feed::Feed) -> Self {
        self.events = Some(events);
        self
    }
    pub fn with_configuration(
        mut self,
        configuration: &crate::resources::config::Configuration,
    ) -> Result<Self, Error> {
        self.refresh_interval_ms
            .store(parse_refresh_interval_ms(configuration), Ordering::Release);
        self.app_server = configuration
            .latest("provider_usage")
            .and_then(|value| field(value, "codex_app_server"))
            .map(|value| {
                let command = field(value, "command")
                    .and_then(text)
                    .ok_or(Error::InvalidResponse)?
                    .into();
                let args = match field(value, "args") {
                    None => vec![],
                    Some(JsonValue::Array(args)) => args
                        .iter()
                        .map(|value| text(value).map(str::to_owned).ok_or(Error::InvalidResponse))
                        .collect::<Result<_, _>>()?,
                    _ => return Err(Error::InvalidResponse),
                };
                let timeout_ms = match field(value, "timeout_ms") {
                    None => None,
                    Some(JsonValue::Number(value)) => Some(*value),
                    _ => return Err(Error::InvalidResponse),
                };
                let cwd = field(value, "cwd")
                    .map(|value| {
                        text(value)
                            .map(std::path::PathBuf::from)
                            .ok_or(Error::InvalidResponse)
                    })
                    .transpose()?;
                Ok(super::AppServerCommand {
                    command,
                    args,
                    timeout_ms,
                    cwd,
                })
            })
            .transpose()?;
        Ok(self)
    }
    pub fn auxiliary_errors(&self) -> Result<BTreeMap<&'static str, Error>, Error> {
        Ok(self
            .auxiliary_errors
            .lock()
            .map_err(|_| Error::Worker)?
            .clone())
    }
    pub async fn get(
        &self,
        provider: provider::Id,
        credential_id: Option<&LosslessString>,
        refresh: bool,
        now: i64,
    ) -> Snapshot {
        if retired(&provider) {
            let label = label(&provider);
            return unavailable(
                provider,
                &label,
                now,
                "unsupported",
                provider::RETIRED_DIAGNOSTIC,
            );
        }
        self.bound(provider, credential_id, refresh, now).await.0
    }
    async fn bound(
        &self,
        provider: provider::Id,
        credential_id: Option<&LosslessString>,
        refresh: bool,
        now: i64,
    ) -> (Snapshot, Option<LosslessString>) {
        let result = self.load_bound(provider, credential_id, refresh, now).await;
        if self.accept(&result.0, result.1.as_ref()).is_err() {
            return (
                unavailable(
                    result.0.provider_id.clone(),
                    &label(&result.0.provider_id),
                    now,
                    "error",
                    "Provider usage publication failed",
                ),
                None,
            );
        }
        result
    }
    async fn load_bound(
        &self,
        provider: provider::Id,
        credential_id: Option<&LosslessString>,
        refresh: bool,
        now: i64,
    ) -> (Snapshot, Option<LosslessString>) {
        let label = label(&provider);
        let saved = match self.quota_accounts(&provider) {
            Ok(saved) => saved,
            Err(_) => {
                return (
                    unavailable(
                        provider,
                        &label,
                        now,
                        "error",
                        "Provider usage refresh failed",
                    ),
                    None,
                );
            }
        };
        let selected = credential_id
            .and_then(|id| saved.iter().find(|c| c.id() == id))
            .or_else(|| {
                if credential_id.is_none() {
                    saved
                        .iter()
                        .rev()
                        .find(|c| c.active())
                        .or_else(|| saved.last())
                } else {
                    None
                }
            });
        let profile_source = selected.and_then(|selected| {
            let value = selected.secret().domain().ok()?;
            match value {
                credential::Value::OAuth(oauth)
                    if oauth.metadata.as_ref().is_some_and(|m| {
                        m.get(&"managed".into()) == Some(&JsonValue::Bool(true))
                            && m.get(&"source".into())
                                .is_some_and(|v| matches!(v, JsonValue::String(_)))
                    }) =>
                {
                    Some(super::super::account_identity(selected))
                }
                _ => None,
            }
        });
        let has_endpoint = self
            .endpoints
            .0
            .contains_key(provider.0.as_str().unwrap_or_default());
        if (!refresh || !has_endpoint)
            && (profile_source.is_some() || credential_id.is_none() && saved.len() <= 1)
            && let Ok(observations) = self.observations.lock()
            && let Some(observed) = observations
                .get(&(provider.clone(), profile_source.clone()))
                .and_then(|evidence| current_observation(&evidence.snapshot, now))
        {
            if profile_source.is_some()
                && let Some(selected) = selected
            {
                let current = self
                    .credentials
                    .get(selected.id())
                    .ok()
                    .flatten()
                    .filter(|c| c.account_generation() == selected.account_generation());
                let Some(current) = current else {
                    return (
                        unavailable(
                            provider,
                            &label,
                            now,
                            "unsupported",
                            "Provider usage account changed during refresh",
                        ),
                        None,
                    );
                };
                let claude_headers = provider.0 == "anthropic".into()
                    && observed.source == "response_headers".into()
                    && self.endpoints.0.contains_key("anthropic");
                if !claude_headers {
                    let mut observed = observed;
                    observed.profile = safe_profile(&current);
                    return (observed, profile_source.clone());
                }
            } else {
                return (observed, None);
            }
        }
        if !has_endpoint {
            return (
                unavailable(
                    provider,
                    &label,
                    now,
                    "unsupported",
                    "Provider usage is unsupported",
                ),
                None,
            );
        }
        let Some(selected) = selected else {
            if credential_id.is_none()
                && let Ok(observations) = self.observations.lock()
                && let Some(observed) = observations
                    .get(&(provider.clone(), None))
                    .and_then(|evidence| current_observation(&evidence.snapshot, now))
            {
                return (observed, None);
            }
            return (
                unavailable(
                    provider,
                    &label,
                    now,
                    "unsupported",
                    "No supported credential is configured",
                ),
                None,
            );
        };
        let key = cache_key(&provider, selected);
        let generation = selected.generation();
        let selected = selected.clone();
        let result = {
            let input = selected.clone();
            let service = self.clone();
            let provider_copy = provider.clone();
            let label_copy = label.clone();
            self.cache
                .get(
                    key,
                    generation,
                    now,
                    self.refresh_interval_ms(),
                    refresh,
                    move || async move {
                        record_refresh(service.load(provider_copy, &label_copy, input, now).await)
                    },
                )
                .await
        };
        let mut snapshot = match result {
            Ok(snapshot) => snapshot,
            Err(
                Error::Request(Some(401 | 403))
                | Error::RequestWithRetry {
                    status: 401 | 403, ..
                },
            ) => unavailable(
                provider.clone(),
                &label,
                now,
                "unauthorized",
                "Provider usage credentials are unauthorized",
            ),
            Err(Error::Request(Some(404)) | Error::RequestWithRetry { status: 404, .. }) => {
                unavailable(
                    provider.clone(),
                    &label,
                    now,
                    "unsupported",
                    "Provider usage refresh failed",
                )
            }
            Err(_) => unavailable(
                provider.clone(),
                &label,
                now,
                "error",
                "Provider usage refresh failed",
            ),
        };
        if provider.0 == "anthropic".into() || provider.0 == "openai".into() && selected.secret().domain().is_ok_and(|value| matches!(value,credential::Value::OAuth(oauth) if ["chatgpt-browser","chatgpt-headless"].iter().any(|method| oauth.method_id.as_lossless() == &(*method).into()))) { snapshot.source = "provider_internal_api".into(); snapshot.stability = "best_effort".into(); }
        let current = self.quota_accounts(&provider);
        let current = match current {
            Ok(current) => current,
            Err(_) => {
                return (
                    unavailable(
                        provider,
                        &label,
                        now,
                        "error",
                        "Provider usage refresh failed",
                    ),
                    None,
                );
            }
        };
        let Some(credential) = current.iter().find(|c| {
            c.id() == selected.id() && c.account_generation() == selected.account_generation()
        }) else {
            return (
                unavailable(
                    provider,
                    &label,
                    now,
                    "unsupported",
                    "Provider usage account changed during refresh",
                ),
                None,
            );
        };
        let account = super::super::account_identity(credential);
        snapshot.profile = safe_profile(credential);
        self.record(&snapshot, &account);
        let observed = if profile_source.is_some() || credential_id.is_none() && saved.len() <= 1 {
            self.observations.lock().ok().and_then(|observations| {
                observations
                    .get(&(provider.clone(), profile_source.clone()))
                    .and_then(|evidence| current_observation(&evidence.snapshot, now))
            })
        } else {
            None
        };
        self.alert(&snapshot, &account, now, observed.as_ref());
        if let Some(mut observed) = observed {
            let claude_headers = provider.0 == "anthropic".into()
                && profile_source.is_some()
                && observed.source == "response_headers".into();
            if claude_headers
                && matches!(snapshot.status.as_str(), Some("available" | "stale"))
                && observed
                    .windows
                    .iter()
                    .any(|window| exhausted_window(window, now))
            {
                let (mut merged, _) =
                    merge_claude_observation(observed, &snapshot, now, self.refresh_interval_ms());
                merged.profile = safe_profile(credential);
                return (merged, profile_source.clone());
            }
            if claude_headers
                && matches!(
                    snapshot.status.as_str(),
                    Some("error" | "unauthorized" | "unsupported")
                )
            {
                observed.message = snapshot.message.clone();
                observed.profile = safe_profile(credential);
                return (observed, profile_source.clone());
            }
            if observed.updated_at < snapshot.updated_at
                && !(snapshot.status == "unsupported".into() && snapshot.windows.is_empty())
            {
                return (snapshot, Some(account));
            }
            if profile_source.is_some() {
                let mut merged = if observed.provider_id.0 == "anthropic".into()
                    && observed.source == "response_headers".into()
                    && snapshot.source == "provider_internal_api".into()
                    && (snapshot.status == "available".into() || snapshot.status == "stale".into())
                {
                    merge_claude_observation(observed, &snapshot, now, self.refresh_interval_ms()).0
                } else {
                    observed
                };
                merged.profile = safe_profile(credential);
                return (merged, profile_source.clone());
            }
            return (observed, None);
        }
        (snapshot, Some(account))
    }
    pub async fn list(&self, providers: &[provider::Id], refresh: bool, now: i64) -> Vec<Snapshot> {
        self.bound_list(providers, refresh, now)
            .await
            .into_iter()
            .map(|(snapshot, _)| snapshot)
            .collect()
    }
    fn targets(&self, available: &BTreeSet<provider::Id>) -> Vec<Target> {
        let antigravity_id = provider::Id(antigravity::PROVIDER_ID.into());
        let mut targets = Vec::new();
        for provider in available.iter().cloned() {
            if self.antigravity.is_some() && provider == antigravity_id {
                continue;
            }
            let saved = match self.quota_accounts(&provider) {
                Ok(saved) => saved,
                Err(_) => {
                    targets.push((provider, None));
                    continue;
                }
            };
            if self
                .endpoints
                .0
                .contains_key(provider.0.as_str().unwrap_or(""))
                && saved.len() > 1
            {
                let mut saved = saved;
                saved.sort_by(|a, b| a.label().cmp(b.label()));
                targets.extend(
                    saved
                        .into_iter()
                        .map(|c| (provider.clone(), Some(c.id().clone()))),
                );
                continue;
            }
            targets.push((provider, None));
        }
        targets
    }

    async fn poll(
        &self,
        targets: &[(Target, bool)],
        started: Option<Instant>,
        now: i64,
        live: &(dyn Fn() -> bool + Sync),
        accepted: &(dyn Fn() + Sync),
    ) -> Vec<(Snapshot, Option<LosslessString>)> {
        let mut pending = targets.iter().cloned().enumerate();
        let mut workers = crate::exec::JoinSet::new();
        let spawn =
            |workers: &mut crate::exec::JoinSet<_>,
             (index, ((provider, credential), refresh)): (usize, (Target, bool))| {
                let service = self.clone();
                workers.spawn(async move {
                    let check_started = std::time::Instant::now();
                    let target = (provider.clone(), credential.clone());
                    let loaded = service
                        .load_bound(provider, credential.as_ref(), refresh, now)
                        .await;
                    (index, target, loaded, check_started.elapsed())
                });
            };
        for target in pending.by_ref().take(PROVIDER_CHECK_SLOTS) {
            spawn(&mut workers, target);
        }
        let mut results = Vec::new();
        while let Some(result) = workers.join_next().await {
            if let Some(target) = pending.next() {
                spawn(&mut workers, target);
            }
            let Ok((index, target, (snapshot, account), elapsed)) = result else {
                tracing::debug!(
                    stage = "provider_check",
                    outcome = "worker_failed",
                    "quota stage"
                );
                continue;
            };
            let outcome = snapshot.status.as_str().unwrap_or("unknown").to_owned();
            if !live() {
                tracing::debug!(
                    stage = "provider_check",
                    outcome,
                    elapsed_ms = elapsed.as_millis() as u64,
                    published = false,
                    stale_drop = true,
                    "quota stage"
                );
                continue;
            }
            if let Some(started) = started {
                let retry_after_ms = self.cache_retry_after(&target.0, target.1.as_ref(), now);
                let check_outcome = if retry_after_ms.is_some()
                    || matches!(snapshot.status.as_str(), Some("error" | "stale"))
                {
                    CheckOutcome::Failed { retry_after_ms }
                } else {
                    CheckOutcome::Ok
                };
                self.record_outcome(&target, started, check_outcome);
            }
            let accepted_result = self.accept(&snapshot, account.as_ref());
            tracing::debug!(
                stage = "provider_check",
                outcome,
                elapsed_ms = elapsed.as_millis() as u64,
                published = accepted_result.is_ok(),
                stale_drop = false,
                outstanding = workers.len(),
                "quota stage"
            );
            let snapshot = match accepted_result {
                Ok(()) => {
                    accepted();
                    (snapshot, account)
                }
                Err(_) => (
                    unavailable(
                        snapshot.provider_id.clone(),
                        &label(&snapshot.provider_id),
                        now,
                        "error",
                        "Provider usage publication failed",
                    ),
                    None,
                ),
            };
            results.push((index, snapshot));
        }
        for (index, ((provider, _), _)) in targets.iter().enumerate() {
            if live() && !results.iter().any(|(existing, _)| *existing == index) {
                results.push((
                    index,
                    (
                        unavailable(
                            provider.clone(),
                            &label(provider),
                            now,
                            "error",
                            "Provider usage worker failed",
                        ),
                        None,
                    ),
                ));
            }
        }
        results.sort_by_key(|(index, _)| *index);
        results.into_iter().map(|(_, snapshot)| snapshot).collect()
    }

    async fn auxiliary(
        &self,
        available: &BTreeSet<provider::Id>,
        forced: Forced,
        now: i64,
    ) -> Vec<(Snapshot, Option<LosslessString>)> {
        let antigravity_id = provider::Id(antigravity::PROVIDER_ID.into());
        let antigravity = self
            .antigravity
            .clone()
            .filter(|_| available.contains(&antigravity_id));
        let mut snapshots = Vec::new();
        if let Some(command) = &self.app_server
            && available.contains(&provider::Id("openai".into()))
        {
            let command = command.clone();
            let (checks, clock) = (self.checks.clone(), self.clock.clone());
            let result = self
                .cache
                .get(
                    "openai:codex-app-server".into(),
                    0,
                    now,
                    self.refresh_interval_ms(),
                    forced.app_server,
                    move || async move {
                        checks
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .app_server_at = Some(clock());
                        record_refresh(
                            super::load_app_server(
                                &command,
                                provider::Id("openai".into()),
                                "Codex",
                                now,
                            )
                            .await,
                        )
                    },
                )
                .await;
            match result {
                Ok(mut snapshot) => {
                    snapshot.profile = Some("Codex app-server".into());
                    snapshots.push((snapshot, None));
                    if let Ok(mut errors) = self.auxiliary_errors.lock() {
                        errors.remove("codex-app-server");
                    }
                }
                Err(error) => {
                    if let Ok(mut errors) = self.auxiliary_errors.lock() {
                        errors.insert("codex-app-server", error);
                    }
                }
            }
        }
        if let Some(source) = antigravity {
            let (checks, clock) = (self.checks.clone(), self.clock.clone());
            let result = self
                .cache
                .get(
                    "antigravity:cli-usage".into(),
                    0,
                    now,
                    self.refresh_interval_ms(),
                    forced.antigravity,
                    move || async move {
                        checks
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .antigravity_at = Some(clock());
                        record_refresh(super::load_antigravity(&source, now).await)
                    },
                )
                .await;
            let snapshot = match result {
                Ok(snapshot) => {
                    if let Ok(mut errors) = self.auxiliary_errors.lock() {
                        errors.remove("antigravity-cli");
                    }
                    snapshot
                }
                Err(error) => {
                    if let Ok(mut errors) = self.auxiliary_errors.lock() {
                        errors.insert("antigravity-cli", error);
                    }
                    let (status, message) = match error {
                        Error::ClientUnavailable => {
                            ("unsupported", "The Antigravity CLI is unavailable")
                        }
                        Error::ClientUnauthorized => (
                            "unauthorized",
                            "Sign in with the Antigravity CLI to read usage",
                        ),
                        _ => ("error", "Provider usage refresh failed"),
                    };
                    let mut snapshot =
                        unavailable(antigravity_id, "Antigravity", now, status, message);
                    snapshot.source = "local_client_rpc".into();
                    snapshot.stability = "client_contract".into();
                    snapshot
                }
            };
            snapshots.push((snapshot, None));
        }
        snapshots
    }

    fn cache_retry_after(
        &self,
        provider: &provider::Id,
        credential_id: Option<&LosslessString>,
        now: i64,
    ) -> Option<u64> {
        let saved = self.quota_accounts(provider).ok()?;
        let selected = credential_id
            .and_then(|id| saved.iter().find(|c| c.id() == id))
            .or_else(|| {
                if credential_id.is_none() {
                    saved
                        .iter()
                        .rev()
                        .find(|c| c.active())
                        .or_else(|| saved.last())
                } else {
                    None
                }
            })?;
        self.cache
            .retry_after(&cache_key(provider, selected), selected.generation(), now)
    }

    fn with_next_check(&self, quota: PreparedQuota, now: NonNegativeInt) -> Snapshot {
        let started = (self.clock)();
        let saved = self
            .quota_accounts(&quota.snapshot.provider_id)
            .unwrap_or_default();
        let wait = self
            .checks
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .slots
            .iter()
            .filter(|((provider, account), slot)| {
                *provider == quota.snapshot.provider_id
                    && account.as_ref().is_none_or(|id| {
                        saved
                            .iter()
                            .find(|credential| credential.id() == id)
                            .map(super::super::account_identity)
                            == quota.account
                    })
                    && slot.retry_after.is_some_and(|until| until > started)
            })
            .map(|(_, slot)| slot.next.saturating_duration_since(started))
            .max();
        let mut snapshot = quota.snapshot;
        let at = wait
            .and_then(|wait| i64::try_from(wait.as_millis()).ok())
            .and_then(|wait| {
                chrono::DateTime::from_timestamp_millis(now.get().saturating_add(wait))
            });
        if let Some(at) = at {
            let at = at.with_timezone(&chrono::Local);
            let today = chrono::DateTime::from_timestamp_millis(now.get())
                .map(|now| now.with_timezone(&chrono::Local).date_naive());
            let pattern = if today == Some(at.date_naive()) {
                "%H:%M (UTC%:z)"
            } else {
                "%a %-d %b %H:%M (UTC%:z)"
            };
            let previous = snapshot
                .message
                .as_ref()
                .and_then(|message| message.as_str())
                .map(|message| format!("{}. ", message.trim_end_matches('.')))
                .unwrap_or_default();
            snapshot.message =
                Some(format!("{previous}Next check at {}", at.format(pattern)).into());
        }
        snapshot
    }

    fn record_outcome(&self, target: &Target, started: Instant, outcome: CheckOutcome) {
        let interval = self.refresh_interval();
        let mut checks = self
            .checks
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Some(slot) = checks.slots.get_mut(target) else {
            return;
        };
        slot.checking = None;
        let manual = std::mem::take(&mut slot.manual);
        match outcome {
            CheckOutcome::Ok => {
                slot.failures = 0;
                slot.retry_after = None;
                slot.next = following_deadline(slot.first, started, interval);
            }
            CheckOutcome::Failed { retry_after_ms } if manual => {
                slot.retry_after = retry_after_ms.map(|ms| started + Duration::from_millis(ms));
                if let Some(until) = slot.retry_after {
                    slot.next = slot.next.max(until);
                }
            }
            CheckOutcome::Failed { retry_after_ms } => {
                slot.failures = slot.failures.saturating_add(1);
                let retry_at = retry_after_ms.map(|ms| started + Duration::from_millis(ms));
                slot.retry_after = retry_at;
                let backoff_at = started + backoff_wait(interval, slot.failures);
                slot.next = match retry_at {
                    Some(retry) if retry > backoff_at => retry,
                    _ => backoff_at,
                };
            }
        }
    }

    async fn bound_list(
        &self,
        providers: &[provider::Id],
        refresh: bool,
        now: i64,
    ) -> Vec<(Snapshot, Option<LosslessString>)> {
        let available = providers
            .iter()
            .filter(|id| !retired(id))
            .cloned()
            .collect::<BTreeSet<_>>();
        let mut snapshots = self
            .poll(
                &self
                    .targets(&available)
                    .into_iter()
                    .map(|target| (target, refresh))
                    .collect::<Vec<_>>(),
                None,
                now,
                &|| true,
                &|| {},
            )
            .await;
        if let Ok(observations) = self.observations.lock() {
            snapshots.extend(
                observations
                    .iter()
                    .filter(|((provider, source), _)| {
                        source.is_none()
                            && available.contains(provider)
                            && self
                                .quota_accounts(provider)
                                .is_ok_and(|saved| saved.len() > 1)
                    })
                    .filter_map(|(_, evidence)| {
                        current_observation(&evidence.snapshot, now)
                            .map(|snapshot| (snapshot, None))
                    }),
            );
        }
        let forced = Forced {
            app_server: refresh,
            antigravity: refresh,
        };
        snapshots.extend(self.auxiliary(&available, forced, now).await);
        if let Some(store) = &self.store {
            let store = store.clone();
            let local =
                crate::exec::spawn_blocking(move || super::local_spend_from_store(&store, now))
                    .await
                    .unwrap_or(Err(Error::Worker));
            match local {
                Ok(local) => {
                    snapshots.extend(
                        local
                            .into_iter()
                            .filter(|s| available.contains(&s.provider_id))
                            .map(|snapshot| (snapshot, None)),
                    );
                    if let Ok(mut errors) = self.auxiliary_errors.lock() {
                        errors.remove("local-spend");
                    }
                }
                Err(error) => {
                    if let Ok(mut errors) = self.auxiliary_errors.lock() {
                        errors.insert("local-spend", error);
                    }
                }
            }
        }
        snapshots
    }

    fn skip_check(&self, location: &location::Ref) {
        let owner = publication_key(location);
        let now = (self.clock)();
        let interval = self.refresh_interval();
        let mut checks = self
            .checks
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        checks.requested.remove(&owner);
        for slot in checks
            .slots
            .values_mut()
            .filter(|slot| slot.owners.contains(&owner) && slot.next <= now)
        {
            slot.next = following_deadline(slot.first, now, interval);
        }
    }

    fn schedule_check(
        &self,
        location: &location::Ref,
        generation: u64,
        providers: &[provider::Id],
        now: i64,
    ) -> Option<see::sync::Receiver<bool>> {
        let owner = publication_key(location);
        let first = self
            .publication
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .polled
            .get(&owner)
            .is_none_or(|polled| polled.generation != generation);
        let available = providers.iter().cloned().collect::<BTreeSet<_>>();
        let targets = self.targets(&available);
        let started = (self.clock)();
        let interval = self.refresh_interval();
        let mut checks = self
            .checks
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let replaced = checks
            .running
            .get(&owner)
            .is_some_and(|running| running.generation != generation);
        for (target, slot) in checks.slots.iter_mut() {
            if replaced || !targets.contains(target) {
                slot.owners.remove(&owner);
            }
        }
        checks.slots.retain(|_, slot| !slot.owners.is_empty());
        if let Some(running) = checks.running.get(&owner)
            && !replaced
            && !running.task.is_finished()
        {
            let progress = running.progress.clone();
            let joined = targets
                .iter()
                .filter(|target| {
                    checks
                        .slots
                        .get(*target)
                        .is_some_and(|slot| slot.in_flight(started))
                })
                .cloned()
                .collect::<Vec<_>>();
            if checks.requested.contains(&owner) {
                let all = joined.len() == targets.len();
                for target in joined {
                    checks.checked_at.insert(target, started);
                }
                if all {
                    checks.requested.remove(&owner);
                }
            }
            return Some(progress);
        }
        let requested = checks.requested.remove(&owner);
        let allowed = |checks: &Checks, target: &Target| {
            checks
                .checked_at
                .get(target)
                .is_none_or(|at| started.saturating_duration_since(*at) >= MANUAL_CHECK_GAP)
        };
        let forced = Forced {
            app_server: requested && available.contains(&provider::Id("openai".into())),
            antigravity: requested
                && available.contains(&provider::Id(antigravity::PROVIDER_ID.into())),
        };
        let forced = Forced {
            app_server: forced.app_server && self.app_server.is_some(),
            antigravity: forced.antigravity && self.antigravity.is_some(),
        };
        let recent = |at: Option<Instant>| {
            at.is_some_and(|at| started.saturating_duration_since(at) < MANUAL_CHECK_GAP)
        };
        let forced = Forced {
            app_server: forced.app_server && !recent(checks.app_server_at),
            antigravity: forced.antigravity && !recent(checks.antigravity_at),
        };
        let mut due = Vec::new();
        for target in targets {
            let permitted = allowed(&checks, &target);
            let slot = checks.slots.entry(target.clone()).or_insert_with(|| Slot {
                first: started,
                last_started: started,
                next: started,
                failures: 0,
                retry_after: None,
                force_refresh: false,
                checking: None,
                manual: false,
                owners: BTreeSet::new(),
            });
            slot.owners.insert(owner.clone());
            let automatic = slot.next <= started;
            if slot.in_flight(started) {
                if automatic {
                    slot.manual = false;
                    slot.last_started = started;
                    slot.next = following_deadline(slot.first, started, interval);
                }
                continue;
            }
            let manual =
                requested && permitted && slot.retry_after.is_none_or(|until| until <= started);
            if !automatic && !manual {
                continue;
            }
            let scheduled =
                manual || slot.next != slot.first || std::mem::take(&mut slot.force_refresh);
            tracing::debug!(
                stage = "check_start",
                scheduled,
                manual,
                start_lag_ms = started.saturating_duration_since(slot.next).as_millis() as u64,
                "quota stage"
            );
            slot.checking = Some(started);
            slot.manual = manual && !automatic;
            if automatic {
                slot.last_started = started;
                slot.next = following_deadline(slot.first, started, interval);
            }
            checks.checked_at.insert(target.clone(), started);
            due.push((target, scheduled));
        }
        if due.is_empty() && !first && !replaced && !forced.app_server && !forced.antigravity {
            return None;
        }
        checks.next_token = checks.next_token.wrapping_add(1);
        let token = checks.next_token;
        let (sender, progress) = see::sync::channel(false);
        let service = self.clone();
        let check_owner = owner.clone();
        let task = crate::exec::spawn(async move {
            service
                .run_check(
                    CheckRun {
                        owner: check_owner,
                        token,
                        generation,
                        forced,
                    },
                    due,
                    available,
                    started,
                    now,
                    sender,
                )
                .await
        });
        checks.running.insert(
            owner,
            Running {
                generation,
                token,
                task,
                progress: progress.clone(),
            },
        );
        Some(progress)
    }

    async fn run_check(
        self,
        CheckRun {
            owner,
            token,
            generation,
            forced,
        }: CheckRun,
        due: Vec<(Target, bool)>,
        available: BTreeSet<provider::Id>,
        started: Instant,
        now: i64,
        progress: see::sync::Sender<bool>,
    ) {
        let live = || {
            self.checks
                .lock()
                .is_ok_and(|checks| checks.live(&owner, token))
        };
        let accepted = || progress.send_modify(|_| {});
        self.poll(&due, Some(started), now, &live, &accepted).await;
        let auxiliary = self
            .auxiliary(&available, forced, now)
            .await
            .into_iter()
            .filter(|(snapshot, _)| snapshot.source == "local_client_rpc".into())
            .collect::<Vec<_>>();
        if !live() {
            tracing::debug!(stage = "check_publish", stale_drop = true, "quota stage");
            return;
        }
        let changed = {
            let mut state = self
                .publication
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if state.closed {
                return;
            }
            let previous = state
                .polled
                .insert(
                    owner,
                    Polled {
                        generation,
                        auxiliary: auxiliary.clone(),
                    },
                )
                .filter(|previous| previous.generation == generation)
                .map(|previous| previous.auxiliary)
                .unwrap_or_default();
            let changed = previous != auxiliary;
            if changed {
                state.revision = state.revision.wrapping_add(1);
            }
            changed
        };
        if changed {
            self.notify_changes();
        }
        tracing::debug!(
            stage = "check_publish",
            stale_drop = false,
            notified = changed,
            "quota stage"
        );
        progress.send_modify(|done| *done = true);
    }
    pub fn observe(
        &self,
        observation: Observation,
        profile_source: Option<LosslessString>,
    ) -> Result<(), Error> {
        if retired(&observation.provider_id) {
            return Err(Error::ProviderRetired);
        }
        let key = (observation.provider_id.clone(), profile_source.clone());
        let profile = if let Some(source) = &profile_source {
            let saved = self.quota_accounts(&observation.provider_id)?;
            let Some(account) = saved
                .iter()
                .find(|credential| super::super::account_identity(credential) == *source)
            else {
                return Err(Error::InvalidResponse);
            };
            safe_profile(account)
        } else {
            None
        };
        let snapshot = Snapshot {
            provider_id: observation.provider_id,
            label: observation.label,
            profile,
            status: "available".into(),
            source: observation.source,
            stability: observation.stability,
            updated_at: observation.observed_at,
            windows: observation.windows,
            message: None,
        };
        let mut state = self.publication.lock().map_err(|_| Error::Worker)?;
        if state.closed {
            return Err(Error::Closed);
        }
        {
            let mut observations = self.observations.lock().map_err(|_| Error::Worker)?;
            let mut merged = snapshot.clone();
            let mut carried_at = BTreeMap::new();
            if let Some(current) = observations.get(&key) {
                if current.snapshot.updated_at > snapshot.updated_at {
                    return Ok(());
                }
                if snapshot.provider_id.0.as_str() == Some("anthropic")
                    && snapshot.source.as_str() == Some("response_headers")
                    && current.snapshot.source == snapshot.source
                {
                    for window in current.snapshot.windows.iter().filter(|window| {
                        exhausted_window(window, snapshot.updated_at.get())
                            && !snapshot
                                .windows
                                .iter()
                                .any(|reported| reported.id == window.id)
                    }) {
                        carried_at.insert(
                            window.id.clone(),
                            current
                                .carried_at
                                .get(&window.id)
                                .copied()
                                .unwrap_or(current.snapshot.updated_at),
                        );
                        merged.windows.push(window.clone());
                    }
                }
                if current.snapshot == merged && current.carried_at == carried_at {
                    return Ok(());
                }
            }
            observations.insert(
                key,
                ObservedSnapshot {
                    snapshot: merged,
                    carried_at,
                },
            );
            if observations.len() > 256 {
                let now = snapshot.updated_at.get();
                observations.retain(|_, value| current_observation(&value.snapshot, now).is_some());
                while observations.len() > 256 {
                    let Some(oldest) = observations
                        .iter()
                        .min_by_key(|(_, value)| value.snapshot.updated_at)
                        .map(|(key, _)| key.clone())
                    else {
                        break;
                    };
                    observations.remove(&oldest);
                }
            }
        }
        if let Some(account) = &profile_source {
            self.record(&snapshot, account);
        }
        state.revision = state.revision.wrapping_add(1);
        drop(state);
        if let Some(account) = &profile_source {
            self.alert(&snapshot, account, snapshot.updated_at.get(), None);
        }
        self.notify_changes();
        Ok(())
    }
    fn forecast_snapshot(
        &self,
        snapshots: &[PreparedQuota],
        location: bool,
        now: NonNegativeInt,
        local_rates: Option<Vec<usage_forecast::LocalRate>>,
    ) -> Result<usage_forecast::Info, Error> {
        let as_of = now.get();
        let history = self.history.lock().map_err(|_| Error::Worker)?;
        let quotas = Some({
            snapshots
                .iter()
                .filter(|quota| quota.snapshot.source.as_str() != Some("local_session"))
                .flat_map(|quota| {
                    let history = &history;
                    quota.snapshot.windows.iter().map(move |window| {
                        let evidence = quota
                            .window_sources
                            .get(&window.id)
                            .unwrap_or(&quota.snapshot);
                        let semantics = super::forecast::semantics(&evidence.provider_id, window);
                        let estimate = history.quota(super::forecast::QuotaRequest {
                            account: quota.account.as_ref(),
                            snapshot: evidence,
                            window,
                            now: as_of,
                            semantics,
                            whole_window_mean: false,
                        });
                        let pace = (estimate.state != "exhausted"
                            && evidence.status.as_str() == Some("available")
                            && evidence.updated_at.get() <= as_of
                            && as_of - evidence.updated_at.get() <= super::forecast::FRESHNESS)
                            .then(|| super::pace::pace(window, semantics, as_of))
                            .flatten()
                            .map(|pace| usage_forecast::Pace {
                                verdict: usage_forecast::PaceVerdict(pace.verdict.as_str().into()),
                                projected_used_at_reset: pace.projected_used_at_reset,
                                exhaustion_at: pace
                                    .exhaustion_at
                                    .and_then(|at| NonNegativeInt::new(at).ok()),
                            });
                        usage_forecast::Quota {
                            provider_id: quota.snapshot.provider_id.clone(),
                            profile: quota.snapshot.profile.clone().map(model::ProfileName),
                            window_id: window.id.clone(),
                            unit: provider_usage::Unit(window.unit.clone()),
                            source: provider_usage::Source(estimate.source),
                            stability: provider_usage::Stability(estimate.stability),
                            updated_at: observed(estimate.updated_at),
                            state: usage_forecast::QuotaState(estimate.state.into()),
                            method: estimate
                                .method
                                .map(|method| usage_forecast::Method(method.into())),
                            evidence: usage_forecast::Evidence(estimate.evidence.into()),
                            reason: estimate.reason.map(Into::into),
                            observed_from: estimate.observed_from.map(observed),
                            observed_to: estimate.observed_to.map(observed),
                            rate_per_hour: estimate.rate_per_hour,
                            exhaustion_at: estimate
                                .exhaustion_at
                                .and_then(|at| NonNegativeInt::new(at).ok()),
                            projected_used_at_reset: estimate.projected_used_at_reset,
                            pace,
                        }
                    })
                })
                .collect()
        });
        Ok(usage_forecast::Info {
            as_of: now,
            local_scope: usage_forecast::LocalScope(
                if location { "location" } else { "backend" }.into(),
            ),
            local_rates,
            quotas,
        })
    }
    fn record(&self, snapshot: &Snapshot, account: &LosslessString) {
        if let Ok(mut history) = self.history.lock() {
            for window in &snapshot.windows {
                history.observe(
                    account,
                    snapshot,
                    window,
                    super::forecast::semantics(&snapshot.provider_id, window),
                );
            }
        }
    }
    fn alert(
        &self,
        snapshot: &Snapshot,
        account: &LosslessString,
        now: i64,
        observed: Option<&Snapshot>,
    ) {
        if snapshot.status.as_str() != Some("available") {
            return;
        }
        for window in &snapshot.windows {
            if observed.is_some_and(|observation| {
                observation.provider_id.0.as_str() == Some("anthropic")
                    && observation.source.as_str() == Some("response_headers")
                    && observation.windows.iter().any(|reported| {
                        reported.id == window.id
                            && (observation.updated_at >= snapshot.updated_at
                                || exhausted_window(reported, now))
                    })
            }) {
                continue;
            }
            self.alerts.offer(AlertJob {
                observation: super::pace_alerts::Observation {
                    account: account.clone(),
                    provider_id: snapshot.provider_id.clone(),
                    label: snapshot.label.clone(),
                    profile: snapshot.profile.clone(),
                    available: snapshot.status == "available".into(),
                    updated_at: snapshot.updated_at.get(),
                    window: window.clone(),
                    semantics: super::forecast::semantics(&snapshot.provider_id, window),
                    now,
                },
                events: self.events.clone(),
            });
        }
    }
    pub async fn flush_alerts(&self) {
        let alerts = self.alerts.clone();
        let _ = crate::exec::spawn_blocking(move || alerts.flush()).await;
    }
    pub async fn shutdown(&self) -> Result<(), Error> {
        self.retire_publications();
        self.flush_alerts().await;
        self.cache.shutdown().await
    }
    async fn load(
        &self,
        provider: provider::Id,
        label: &str,
        credential: Info,
        now: i64,
    ) -> Result<Snapshot, Error> {
        let prepared = self
            .preparation
            .prepare_value(
                &self.credentials,
                credential.clone(),
                now,
                self.claude.as_ref(),
            )
            .await
            .map_err(|_| Error::Request(Some(401)))?;
        let value = prepared.domain().map_err(|_| Error::InvalidResponse)?;
        let key = match &value {
            credential::Value::Key(key) => key.key.to_utf8().map_err(|_| Error::InvalidResponse)?,
            credential::Value::OAuth(oauth) => {
                oauth.access.to_utf8().map_err(|_| Error::InvalidResponse)?
            }
        };
        let base = self
            .endpoints
            .0
            .get(provider.0.as_str().ok_or(Error::InvalidResponse)?)
            .ok_or(Error::InvalidResponse)?;
        match provider.0.as_str() {
            Some("anthropic") => {
                let stored = credential
                    .secret()
                    .domain()
                    .map_err(|_| Error::InvalidResponse)?;
                let source = crate::resources::auth::claude::credential_source(&stored);
                let Some(source) = source else {
                    let mut snapshot = unavailable(
                        provider,
                        "Claude",
                        now,
                        "unsupported",
                        "Claude subscription usage requires a Claude Code OAuth account",
                    );
                    snapshot.source = "provider_internal_api".into();
                    snapshot.stability = "best_effort".into();
                    return Ok(snapshot);
                };
                let store = self.claude.as_ref().ok_or(Error::Request(Some(401)))?;
                let current = store
                    .resolve(source, now, false)
                    .await
                    .map_err(|_| Error::Request(Some(401)))?
                    .ok_or(Error::Request(Some(401)))?;
                let request = |access: &str| {
                    self.client
                        .get(format!("{base}/api/oauth/usage"))?
                        .bearer_auth(access)?
                        .header("anthropic-beta", "oauth-2025-04-20")
                };
                let first = self.response(request(&current.access_token)).await;
                let (response, subscription, access) = if matches!(
                    first,
                    Err(Error::Request(Some(401)) | Error::RequestWithRetry { status: 401, .. })
                ) {
                    match store.resolve(source, now, true).await {
                        Ok(Some(rotated)) if rotated.access_token != current.access_token => {
                            self.credentials
                                .current_account(&credential)
                                .map_err(|_| Error::InvalidResponse)?;
                            let access = rotated.access_token.clone();
                            (
                                self.response(request(&access)).await,
                                rotated.subscription_type,
                                access,
                            )
                        }
                        _ => (
                            first,
                            current.subscription_type,
                            current.access_token.clone(),
                        ),
                    }
                } else {
                    (
                        first,
                        current.subscription_type,
                        current.access_token.clone(),
                    )
                };
                self.credentials
                    .current_account(&credential)
                    .map_err(|_| Error::InvalidResponse)?;
                let label = match subscription
                    .as_deref()
                    .map(str::trim)
                    .map(str::to_ascii_lowercase)
                    .as_deref()
                {
                    Some("pro") => "Claude Pro",
                    Some("max") => "Claude Max",
                    _ => "Claude",
                };
                let mut snapshot = super::normalize_claude(provider, label, now, &response?)?;
                match self
                    .claude_prepaid_balance(base, store, source, &access, now)
                    .await
                {
                    Some(balance) => snapshot.windows.push(balance),
                    None => snapshot.message = Some("Prepaid balance unavailable".into()),
                }
                Ok(snapshot)
            }
            Some("openai") => {
                if let credential::Value::OAuth(oauth) = &value {
                    if ["chatgpt-browser", "chatgpt-headless"]
                        .iter()
                        .any(|method| oauth.method_id.as_lossless() == &(*method).into())
                    {
                        let base = self
                            .endpoints
                            .0
                            .get("codex")
                            .ok_or(Error::InvalidResponse)?;
                        let mut request = self
                            .client
                            .get(format!("{base}/wham/usage"))
                            .and_then(|req| req.bearer_auth(&key))
                            .and_then(|req| req.header("OAI-Product-Sku", "CODEX"))
                            .and_then(|req| req.header("originator", codex_originator()));
                        if let Some(account) = oauth
                            .metadata
                            .as_ref()
                            .and_then(|m| m.get(&"accountID".into()))
                            .and_then(text)
                        {
                            request =
                                request.and_then(|req| req.header("ChatGPT-Account-ID", account));
                        }
                        return normalize_codex(
                            provider,
                            "Codex",
                            now,
                            &self.response(request).await?,
                            "provider_internal_api",
                            "best_effort",
                        );
                    }
                    return Err(Error::InvalidResponse);
                }
                let credential::Value::Key(key_value) = &value else {
                    return Err(Error::InvalidResponse);
                };
                if !key_value.metadata.as_ref().is_some_and(|m| {
                    ["usageAdmin", "usage_admin"]
                        .iter()
                        .any(|key| m.get(&(*key).into()) == Some(&JsonValue::Bool(true)))
                }) {
                    let window = self.openai_credit_balance(base, &key).await?;
                    let mut snapshot =
                        empty(provider, label, now, "provider_internal_api", "best_effort");
                    snapshot.windows = vec![window];
                    return Ok(snapshot);
                }
                let (week, month) = utc_starts(now);
                let query = format!(
                    "start_time={}&end_time={}&bucket_width=1d&limit=31",
                    week.min(month),
                    now.div_euclid(1000)
                );
                let organization = async {
                    let usage = self
                        .pages(
                            format!("{base}/organization/usage/completions?{query}"),
                            &key,
                        )
                        .await?;
                    let costs = self
                        .pages(format!("{base}/organization/costs?{query}"), &key)
                        .await?;
                    normalize_organization(
                        provider.clone(),
                        label,
                        now,
                        (week as f64, month as f64),
                        &usage,
                        &costs,
                    )
                }
                .await;
                match organization {
                    Ok(mut snapshot) => {
                        match self.openai_credit_balance(base, &key).await {
                            Ok(window) => {
                                snapshot.source = "provider_internal_api".into();
                                snapshot.stability = "best_effort".into();
                                snapshot.windows.push(window);
                            }
                            Err(_) => {
                                snapshot.message = Some("API credit balance unavailable".into());
                            }
                        }
                        Ok(snapshot)
                    }
                    Err(usage_error) => {
                        let window = self
                            .openai_credit_balance(base, &key)
                            .await
                            .map_err(|_| usage_error)?;
                        let mut snapshot =
                            empty(provider, label, now, "provider_internal_api", "best_effort");
                        snapshot.windows = vec![window];
                        snapshot.message = Some("Organization usage unavailable".into());
                        Ok(snapshot)
                    }
                }
            }
            Some("openrouter") => {
                if !matches!(value, credential::Value::Key(_)) {
                    return Err(Error::InvalidResponse);
                }
                let response = self.request(format!("{base}/key"), &key).await;
                let initial = match &response {
                    Ok(response) => {
                        normalize_openrouter(provider.clone(), label, now, response, None)?
                    }
                    Err(
                        Error::Request(Some(401 | 403))
                        | Error::RequestWithRetry {
                            status: 401 | 403, ..
                        },
                    ) => empty(provider.clone(), label, now, "provider_api", "stable"),
                    Err(error) => return Err(*error),
                };
                match self.request(format!("{base}/credits"), &key).await {
                    Ok(credits) => {
                        let payload = response.as_ref().ok().cloned().unwrap_or_else(|| {
                            ycoding_schema::parse_json(r#"{"data":{}}"#).expect("static JSON")
                        });
                        match normalize_openrouter(provider, label, now, &payload, Some(&credits)) {
                            Ok(snapshot) => Ok(snapshot),
                            Err(_) if response.is_ok() => Ok(initial),
                            Err(error) => Err(error),
                        }
                    }
                    Err(_) if response.is_ok() => Ok(initial),
                    Err(error) => Err(error),
                }
            }
            _ => Err(Error::InvalidResponse),
        }
    }
    async fn openai_credit_balance(
        &self,
        base: &str,
        key: &str,
    ) -> Result<provider_usage::Window, Error> {
        let body = self
            .request(format!("{base}/dashboard/billing/credit_grants"), key)
            .await?;
        let Some(JsonValue::Number(total)) = field(&body, "total_available") else {
            return Err(Error::InvalidResponse);
        };
        if !total.is_finite() || *total < 0.0 {
            return Err(Error::InvalidResponse);
        }
        let mut window = super::window("api-credit-balance", "API credit balance", "usd");
        window.remaining = Some(*total);
        Ok(window)
    }
    async fn claude_prepaid_balance(
        &self,
        base: &str,
        store: &crate::resources::auth::claude::Store,
        source: &str,
        access: &str,
        now: i64,
    ) -> Option<provider_usage::Window> {
        let profile = self
            .request(format!("{base}/api/oauth/profile"), access)
            .await
            .ok()?;
        let organization = field(&profile, "organization")?;
        let organization = field(organization, "uuid").and_then(text)?;
        if !valid_organization_uuid(organization) {
            return None;
        }
        let current = store.reload(source, now).await.ok().flatten()?;
        if current.access_token != access {
            return None;
        }
        let body = self
            .response(
                self.client
                    .get(format!(
                        "{base}/api/oauth/organizations/{organization}/prepaid/credits"
                    ))
                    .and_then(|req| req.bearer_auth(access))
                    .and_then(|req| req.header("x-organization-uuid", organization))
                    .and_then(|req| req.header("anthropic-version", "2023-06-01")),
            )
            .await
            .ok()?;
        let Some(JsonValue::Number(amount)) = field(&body, "amount") else {
            return None;
        };
        if !amount.is_finite() || *amount < 0.0 {
            return None;
        }
        if !field(&body, "currency")
            .and_then(text)
            .is_some_and(|currency| currency.eq_ignore_ascii_case("USD"))
        {
            return None;
        }
        let latest = store.reload(source, now).await.ok().flatten()?;
        if latest.access_token != access {
            return None;
        }
        let mut window = super::window("prepaid-balance", "Prepaid balance", "usd");
        window.remaining = Some(amount / 100.0);
        Some(window)
    }
    async fn request(&self, url: String, key: &str) -> Result<JsonValue, Error> {
        self.response(self.client.get(url).and_then(|req| req.bearer_auth(key)))
            .await
    }
    async fn response(
        &self,
        request: cyper::Result<cyper::RequestBuilder>,
    ) -> Result<JsonValue, Error> {
        let request = request
            .and_then(|req| req.header("Accept", "application/json"))
            .and_then(|req| req.header("User-Agent", &self.user_agent))
            .map_err(|_| Error::Request(None))?;
        let body = crate::exec::timeout(Duration::from_secs(10), async {
            let response = request.send().await.map_err(|_| Error::Request(None))?;
            if !response.status().is_success() {
                if let Some(retry) = response
                    .headers()
                    .get("retry-after")
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| retry_after_ms(value, chrono::Utc::now()))
                {
                    return Err(Error::RequestWithRetry {
                        status: response.status().as_u16(),
                        retry_after_ms: retry,
                    });
                }
                return Err(Error::Request(Some(response.status().as_u16())));
            }
            response.text().await.map_err(|_| Error::InvalidResponse)
        })
        .await
        .map_err(|_| Error::Request(None))??;
        ycoding_schema::parse_json(&body).map_err(|_| Error::InvalidResponse)
    }
    async fn pages(&self, url: String, key: &str) -> Result<Vec<JsonValue>, Error> {
        let mut values = Vec::new();
        let mut next = None;
        loop {
            let target = next
                .as_ref()
                .map(|next: &String| {
                    format!(
                        "{url}&page={}",
                        url::form_urlencoded::byte_serialize(next.as_bytes()).collect::<String>()
                    )
                })
                .unwrap_or_else(|| url.clone());
            let response = self.request(target, key).await?;
            let Some(JsonValue::Array(data)) = field(&response, "data") else {
                return Err(Error::InvalidResponse);
            };
            values.extend(data.iter().cloned());
            next = if field(&response, "has_more") == Some(&JsonValue::Bool(true)) {
                field(&response, "next_page")
                    .and_then(text)
                    .map(str::to_owned)
            } else {
                None
            };
            if next.is_none() {
                return Ok(values);
            }
        }
    }
}
fn record_refresh(result: Result<Snapshot, Error>) -> Result<Snapshot, Error> {
    use ycoding_store::analytics::operations::{Metric, Outcome, record};
    let outcome = match &result {
        Ok(snapshot) if snapshot.status.as_str() == Some("available") => Outcome::Ok,
        Err(Error::Timeout) => Outcome::Timeout,
        Err(Error::ClientUnavailable) | Ok(_) => return result,
        Err(_) => Outcome::Failed,
    };
    record(Metric::ProviderQuotaRefresh, 1, outcome);
    result
}
fn utc_starts(now: i64) -> (i64, i64) {
    let day = now.div_euclid(86400000);
    let week = day - (day + 3).rem_euclid(7);
    let z = day + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    (
        week * 86400,
        date_millis(&format!("{year:04}-{month:02}-01")).unwrap_or(0.0) as i64 / 1000,
    )
}
fn observed(at: i64) -> NonNegativeInt {
    NonNegativeInt::new(at).expect("observation times come from validated snapshot times")
}
fn supports_quota_staging(store: &ycoding_store::Client) -> bool {
    use ycoding_store::{
        TableSpec, analytics,
        resources::{ProviderQuotaSampleTable, ProviderQuotaSnapshotTable},
    };
    let tables = store.catalog().tables();
    [
        ProviderQuotaSnapshotTable::NAME,
        ProviderQuotaSampleTable::NAME,
        analytics::DeliveryTable::NAME,
        analytics::IntentTable::NAME,
    ]
    .into_iter()
    .all(|name| tables.iter().any(|table| table.name == name))
}
fn visible_nonempty(value: &LosslessString) -> bool {
    value.to_utf8().is_ok_and(|text| !text.trim().is_empty())
}
fn has_at(value: &LosslessString) -> bool {
    value.code_units().any(|unit| unit == u16::from(b'@'))
}
fn codex_originator() -> String {
    std::env::var("CODEX_INTERNAL_ORIGINATOR_OVERRIDE")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "Codex Desktop".to_owned())
}
fn valid_organization_uuid(value: &str) -> bool {
    let groups = value.split('-').collect::<Vec<_>>();
    if groups.len() != 5
        || groups.iter().zip([8, 4, 4, 4, 12]).any(|(group, length)| {
            group.len() != length || !group.chars().all(|c| c.is_ascii_hexdigit())
        })
    {
        return false;
    }
    groups[2]
        .chars()
        .next()
        .is_some_and(|c| ('1'..='8').contains(&c))
        && groups[3]
            .chars()
            .next()
            .is_some_and(|c| matches!(c, '8' | '9' | 'a' | 'b' | 'A' | 'B'))
}
fn merge_claude_observation(
    mut observation: Snapshot,
    fetched: &Snapshot,
    now: i64,
    refresh_interval_ms: i64,
) -> (Snapshot, Vec<provider_usage::Window>) {
    if observation.updated_at < fetched.updated_at {
        observation
            .windows
            .retain(|window| exhausted_window(window, now));
    }
    if observation.windows.is_empty() {
        return (fetched.clone(), vec![]);
    }
    let mut windows = observation.windows.clone();
    windows.extend(
        fetched
            .windows
            .iter()
            .filter(|window| !observation.windows.iter().any(|seen| seen.id == window.id))
            .cloned(),
    );
    if windows.len() == observation.windows.len()
        && fetched.status == "available".into()
        && fetched.message.is_none()
    {
        let observed_windows = observation.windows.clone();
        return (observation, observed_windows);
    }
    let mut merged = fetched.clone();
    merged.windows = windows;
    if fetched.status == "stale".into() || now - fetched.updated_at.get() >= refresh_interval_ms {
        merged.status = "stale".into();
    }
    (merged, observation.windows)
}
fn subscription_usage(
    snapshot: &Snapshot,
    bound: bool,
) -> Option<(ycoding_store::analytics::operations::ProviderRoute, u64)> {
    use ycoding_store::analytics::operations::ProviderRoute;
    if snapshot.status.as_str() != Some("available") {
        return None;
    }
    let route = match (snapshot.provider_id.0.as_str()?, snapshot.source.as_str()?) {
        ("openai", "provider_internal_api") if bound => ProviderRoute::Codex,
        ("anthropic", "provider_internal_api") if bound => ProviderRoute::ClaudeCode,
        ("antigravity", "local_client_rpc") => ProviderRoute::Antigravity,
        _ => return None,
    };
    let used = snapshot
        .windows
        .iter()
        .filter(|w| w.unit.as_str() == Some("percent") && w.unlimited != Some(true))
        .filter_map(|w| w.used)
        .filter(|n| (0.0..=100.0).contains(n))
        .map(|n| (n * 100.0).round() as u64)
        .max()?;
    Some((route, used))
}

fn cache_key(provider: &provider::Id, credential: &Info) -> String {
    format!(
        "{:?}:{:?}",
        provider,
        super::super::account_identity(credential)
    )
}
fn safe_profile(credential: &Info) -> Option<LosslessString> {
    let label = credential.label();
    (!label.is_empty() && !label.code_units().any(|unit| unit == u16::from(b'@')))
        .then(|| label.clone())
}
fn current_observation(snapshot: &Snapshot, now: i64) -> Option<Snapshot> {
    let mut snapshot = snapshot.clone();
    if snapshot.provider_id.0 == "anthropic".into() && snapshot.source == "response_headers".into()
    {
        snapshot
            .windows
            .retain(|window| window.reset_at.is_none_or(|reset| reset.get() > now));
        if snapshot.windows.is_empty() {
            return None;
        }
    }
    Some(snapshot)
}
pub(super) fn exhausted_window(window: &provider_usage::Window, now: i64) -> bool {
    window.unit == "percent".into()
        && window.used.is_some_and(|used| used >= 100.0)
        && window.unlimited != Some(true)
        && window.reset_at.is_some_and(|reset| reset.get() > now)
}
fn unavailable(
    provider: provider::Id,
    label: &str,
    now: i64,
    status: &str,
    message: &str,
) -> Snapshot {
    let mut snapshot = empty(provider, label, now, "provider_api", "stable");
    snapshot.status = status.into();
    snapshot.message = Some(message.into());
    snapshot
}
fn retired(id: &provider::Id) -> bool {
    id.0.as_str().is_some_and(provider::is_retired)
}

fn label(provider: &provider::Id) -> String {
    match provider.0.as_str() {
        Some("anthropic") => return "Anthropic".into(),
        Some("openai") => return "OpenAI".into(),
        Some("openrouter") => return "OpenRouter".into(),
        _ => {}
    }
    provider
        .0
        .as_str()
        .unwrap_or("Provider")
        .split(['-', '_'])
        .filter(|s| !s.is_empty())
        .map(|s| {
            let mut c = s.chars();
            c.next()
                .map(|c| c.to_uppercase().collect::<String>())
                .unwrap_or_default()
                + c.as_str()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn deliver(evaluator: &super::pace_alerts::Evaluator, job: AlertJob) {
    let mut queue = VecDeque::from(evaluator.observe(job.observation));
    while let Some(delivery) = queue.pop_front() {
        let sent = publish(job.events.as_ref(), delivery.alert());
        queue.extend(delivery.settle(sent));
    }
}

fn publish(events: Option<&crate::event_feed::Feed>, alert: &super::pace_alerts::Alert) -> bool {
    let (Some(events), Ok(reset_at)) = (events, NonNegativeInt::new(alert.reset_at)) else {
        return false;
    };
    events
        .emit(
            Data::ProviderQuotaPace(Box::new(provider_usage::QuotaPaceAlert {
                provider_id: alert.provider_id.clone(),
                window_id: alert.window_id.clone(),
                milestone: provider_usage::PaceMilestone(alert.milestone.as_str().into()),
                reset_at,
                title: alert.milestone.title().into(),
                body: alert.body.clone(),
            })),
            None,
        )
        .is_ok()
}

#[cfg(test)]
mod pure_read_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use ycoding_schema::{DomainDecode, parse_json};
    use ycoding_store::{Metadata, Options, Store, native};

    #[compio::test]
    async fn antigravity_quota_never_binds_to_old_oauth_profiles() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([77; 16], 1),
        )
        .unwrap();
        let credentials = crate::resources::credential::Service::new(store.client());
        let provider = provider::Id(antigravity::PROVIDER_ID.into());
        let service = Service::new(credentials.clone(), Endpoints::default()).unwrap();
        for profile in ["first", "second"] {
            let secret = ycoding_store::resources::Secret::new(
                parse_json(r#"{"type":"oauth","methodID":"google","access":"synthetic","refresh":"synthetic","expires":9000000}"#).unwrap(),
            )
            .unwrap();
            credentials
                .create(
                    profile.into(),
                    provider.0.clone(),
                    Some(profile.into()),
                    secret,
                    1,
                )
                .await
                .unwrap();
            let prepared = service
                .snapshots(std::slice::from_ref(&provider), 1)
                .unwrap();
            assert_eq!(prepared.len(), 1);
            assert!(prepared[0].account.is_none());
            assert!(prepared[0].snapshot.profile.is_none());
        }
        service.shutdown().await.unwrap();
        credentials.shutdown().await.unwrap();
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn cold_quota_lookup_preserves_a_local_refusal_only_for_its_location_and_current_account()
    {
        use crate::resources::{auth::claude, credential};
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new(crate::platform::random().unwrap(), 1),
        )
        .unwrap();
        let client = store.client();
        let credentials = credential::Service::new(client.clone());
        let provider = provider::Id(claude::PROVIDER_ID.into());
        let now = chrono::Utc::now().timestamp_millis();
        let profile = crate::platform::identifier("local_")
            .unwrap()
            .to_ascii_lowercase();
        let selected = credentials
            .create(
                crate::platform::identifier("cred_").unwrap().into(),
                provider.0.clone(),
                Some(profile.as_str().into()),
                claude::managed_secret(&profile).unwrap(),
                now,
            )
            .await
            .unwrap();
        let here = |dir: &std::path::Path| location::Ref {
            directory: ycoding_schema::schema::AbsolutePath::new(dir.to_str().unwrap()).unwrap(),
            workspace_id: None,
        };
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let location = here(root);
        let other = here(root.parent().unwrap());
        let service = Service::new(credentials.clone(), Endpoints::provider())
            .unwrap()
            .with_store(client.clone());
        assert!(service.claude.is_none());
        let observed = service
            .get(provider.clone(), Some(selected.id()), false, now)
            .await;
        assert_eq!(observed.status.as_str(), Some("unauthorized"));
        assert!(observed.windows.is_empty());
        let prepared = service
            .snapshots(std::slice::from_ref(&provider), now)
            .unwrap();
        service.persist_snapshots(&location, &prepared).await;
        service.shutdown().await.unwrap();
        drop(service);

        let cold = Service::new(credentials.clone(), Endpoints::default())
            .unwrap()
            .with_store(client.clone());
        let read = |location: &location::Ref, account: &Info| {
            let bound = client.read_statement(3);
            let position = client.projection_position();
            assert!(cold.read_prepared(location, 0).unwrap().is_none());
            let result = stored(bound.client(), location, &provider, account).unwrap();
            assert_eq!(client.projection_position(), position);
            assert!(matches!(bound.usage().work, 1 | 3));
            assert_eq!(client.active_snapshots(), 0);
            assert!(!cold.requested(location, 0));
            result
        };
        assert!(read(&other, &selected).is_none());
        assert_eq!(read(&location, &selected), Some(observed.clone()));
        assert_eq!(read(&location, &selected), Some(observed));
        let replacement = credentials
            .create(
                crate::platform::identifier("cred_").unwrap().into(),
                provider.0.clone(),
                Some(selected.label().clone()),
                claude::managed_secret(&profile).unwrap(),
                now,
            )
            .await
            .unwrap();
        assert_ne!(
            replacement.account_generation(),
            selected.account_generation()
        );
        assert!(read(&location, &selected).is_none());
        assert!(read(&location, &replacement).is_none());
        credentials
            .remove(replacement.id().clone(), now)
            .await
            .unwrap();
        assert!(read(&location, &replacement).is_none());
        cold.shutdown().await.unwrap();
        credentials.shutdown().await.unwrap();
        store.shutdown().unwrap();
    }

    #[test]
    fn quota_feedback_requires_subscription_source_and_real_percentages() {
        use ycoding_store::analytics::operations::ProviderRoute;
        let mut snapshot = normalize_codex(
            provider::Id("openai".into()),
            "Codex",
            1,
            &parse_json(r#"{"primary":{"usedPercent":0},"secondary":{"usedPercent":86.25}}"#)
                .unwrap(),
            "provider_internal_api",
            "best_effort",
        )
        .unwrap();
        assert_eq!(
            subscription_usage(&snapshot, true),
            Some((ProviderRoute::Codex, 8625))
        );
        assert_eq!(subscription_usage(&snapshot, false), None);
        snapshot.windows.truncate(1);
        assert_eq!(
            subscription_usage(&snapshot, true),
            Some((ProviderRoute::Codex, 0))
        );
        snapshot.source = "provider_api".into();
        assert_eq!(subscription_usage(&snapshot, true), None);
    }

    #[compio::test]
    async fn prepared_forecast_keeps_a_partial_rejection_scoped_to_its_account_and_source() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([78; 16], 1),
        )
        .unwrap();
        let credentials = crate::resources::credential::Service::new(store.client());
        let provider = provider::Id("anthropic".into());
        let service = Service::new(credentials.clone(), Endpoints::default())
            .unwrap()
            .with_store(store.client());
        let views = crate::usage_view::Service::new(
            crate::session::store::Service::new(store.client()),
            None,
        );
        let location =
            location::Ref::decode(&parse_json(r#"{"directory":"/synthetic"}"#).unwrap()).unwrap();
        let reset = 3_600_000;
        let make_window = |id: &str, used| provider_usage::Window {
            used: Some(used),
            reset_at: Some(observed(reset)),
            ..super::super::window(id, "Fixture", "percent")
        };
        for profile in ["first", "second"] {
            credentials
                .create(
                    profile.into(),
                    provider.0.clone(),
                    Some(profile.into()),
                    ycoding_store::resources::Secret::new(
                        parse_json(r#"{"type":"key","key":"synthetic-key"}"#).unwrap(),
                    )
                    .unwrap(),
                    1,
                )
                .await
                .unwrap();
        }
        for credential in credentials.list(&provider.0).unwrap() {
            let now = 1_200_000;
            let mut cached = empty(
                provider.clone(),
                "Claude",
                now,
                "provider_internal_api",
                "best_effort",
            );
            cached.windows = vec![
                make_window("five-hour", 20.0),
                make_window("seven-day", 10.0),
            ];
            service
                .cache
                .get(
                    cache_key(&provider, &credential),
                    credential.generation(),
                    now,
                    60_000,
                    false,
                    || async { Ok(cached) },
                )
                .await
                .unwrap();
            if credential.label().as_str() != Some("first") {
                continue;
            }
            let account = Some(super::super::super::account_identity(&credential));
            for (at, window) in [
                (60_000, make_window("five-hour", 100.0)),
                (now, make_window("seven-day", 25.0)),
            ] {
                service
                    .observe(
                        Observation {
                            provider_id: provider.clone(),
                            label: "Claude".into(),
                            source: "response_headers".into(),
                            stability: "observed".into(),
                            observed_at: observed(at),
                            windows: vec![window],
                        },
                        account.clone(),
                    )
                    .unwrap();
            }
        }
        service
            .observe(
                Observation {
                    provider_id: provider.clone(),
                    label: "Claude".into(),
                    source: "response_headers".into(),
                    stability: "observed".into(),
                    observed_at: observed(1_200_000),
                    windows: vec![make_window("five-hour", 100.0)],
                },
                None,
            )
            .unwrap();
        service
            .publish(
                &views,
                &location,
                1,
                std::slice::from_ref(&provider),
                observed(1_201_000),
            )
            .await
            .unwrap();
        let published = service.read_prepared(&location, 1).unwrap().unwrap();
        let quotas = published.backend.quotas.as_ref().unwrap();
        let get = |profile: &str, window: &str| {
            quotas
                .iter()
                .find(|quota| {
                    quota.profile.as_ref().and_then(|p| p.0.as_str()) == Some(profile)
                        && quota.window_id.as_str() == Some(window)
                })
                .unwrap()
        };
        let rejected = get("first", "five-hour");
        assert_eq!(rejected.state.0.as_str(), Some("exhausted"));
        assert_eq!(rejected.source.0.as_str(), Some("response_headers"));
        assert_eq!(rejected.updated_at.get(), 60_000);
        let samples = store
            .snapshot()
            .unwrap()
            .scan::<ycoding_store::resources::ProviderQuotaSampleTable>(
                std::ops::Bound::Unbounded,
                std::ops::Bound::Unbounded,
                16,
            )
            .unwrap();
        assert!(
            samples
                .iter()
                .any(|sample| sample.window_id.as_str() == Some("five-hour")
                    && sample.source.as_str() == Some("response_headers")
                    && sample.observed_at == 60_000
                    && sample.used == Some(100.0))
        );

        assert_eq!(rejected.exhaustion_at, None);
        assert_eq!(rejected.pace, None);
        assert_ne!(
            get("first", "seven-day").state.0.as_str(),
            Some("exhausted")
        );
        let other = get("second", "five-hour");
        assert_ne!(other.state.0.as_str(), Some("exhausted"));
        assert_eq!(other.source.0.as_str(), Some("provider_internal_api"));
        let unbound = quotas.iter().find(|quota| quota.profile.is_none()).unwrap();
        assert_eq!(unbound.reason, Some("Quota account is unbound".into()));
        assert_eq!(
            published.providers[published.primary[&provider]].profile,
            Some("second".into())
        );
        service.shutdown().await.unwrap();
    }

    #[compio::test]
    async fn observer_retirement_closes_quota_callbacks_for_all_clones() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([67; 16], 1),
        )
        .unwrap();
        let service = Service::new(
            crate::resources::credential::Service::new(store.client()),
            Endpoints::default(),
        )
        .unwrap();
        let seen = Arc::new(AtomicUsize::new(0));
        let observe = || {
            let changed = seen.clone();
            let change_obs = service.observe_changes(move || {
                changed.fetch_add(1, Ordering::SeqCst);
                true
            });
            let published = seen.clone();
            let publication_obs = service.observe_publications(move |_, _| {
                published.fetch_add(1, Ordering::SeqCst);
            });
            (change_obs, publication_obs)
        };
        let _first = observe();
        service.notify_changes();
        assert_eq!(Arc::strong_count(&seen), 3);
        service.clone().retire_publications();
        assert_eq!(
            Arc::strong_count(&seen),
            1,
            "terminal quota observers retained"
        );
        let _second = observe();
        service.notify_changes();
        assert_eq!(seen.load(Ordering::SeqCst), 1);
        assert_eq!(Arc::strong_count(&seen), 1);
        service.shutdown().await.unwrap();
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn dropping_quota_observations_unregisters_without_retirement() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([74; 16], 1),
        )
        .unwrap();
        let service = Service::new(
            crate::resources::credential::Service::new(store.client()),
            Endpoints::default(),
        )
        .unwrap();
        let seen = Arc::new(AtomicUsize::new(0));
        for _ in 0..80 {
            let changed = seen.clone();
            let change_obs = service.observe_changes(move || {
                changed.fetch_add(1, Ordering::SeqCst);
                true
            });
            let published = seen.clone();
            let publication_obs = service.observe_publications(move |_, _| {
                published.fetch_add(1, Ordering::SeqCst);
            });
            assert_eq!(service.observer_counts(), (1, 1));
            drop((change_obs, publication_obs));
            assert_eq!(service.observer_counts(), (0, 0));
            assert_eq!(Arc::strong_count(&seen), 1);
        }
        service.notify_changes();
        assert_eq!(seen.load(Ordering::SeqCst), 0);
        service.shutdown().await.unwrap();
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn read_prepared_is_pure_survives_unrelated_commits_and_refresh_until_revocation() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([75; 16], 1),
        )
        .unwrap();
        let credentials = crate::resources::credential::Service::new(store.client());
        let service = Service::new(credentials, Endpoints::default())
            .unwrap()
            .with_store(store.client());
        let views = crate::usage_view::Service::new(
            crate::session::store::Service::new(store.client()),
            None,
        );
        let location =
            location::Ref::decode(&parse_json(r#"{"directory":"/synthetic"}"#).unwrap()).unwrap();

        let wakes = Arc::new(AtomicUsize::new(0));
        let observed = wakes.clone();
        let _change_obs = service.observe_changes(move || {
            observed.fetch_add(1, Ordering::SeqCst);
            true
        });

        assert!(service.read_prepared(&location, 3).unwrap().is_none());
        assert_eq!(wakes.load(Ordering::SeqCst), 0);
        assert!(!service.requested(&location, 3));

        assert!(
            service
                .publish(&views, &location, 3, &[], NonNegativeInt::new(1).unwrap())
                .await
                .unwrap()
        );
        let first = service.read_prepared(&location, 3).unwrap().unwrap();
        assert_eq!(wakes.load(Ordering::SeqCst), 0);
        assert!(!service.requested(&location, 3));

        store
            .submit(|tx| {
                tx.put::<ycoding_store::resources::KvTable>(&ycoding_store::resources::Kv {
                    key: "unrelated_key".into(),
                    value: ycoding_store::session::Document::new(JsonValue::Bool(true))?,
                    time_created: 1,
                    time_updated: 1,
                })
            })
            .unwrap()
            .wait()
            .unwrap();
        let after_unrelated = service.read_prepared(&location, 3).unwrap().unwrap();
        assert!(Arc::ptr_eq(&first, &after_unrelated));
        assert_eq!(wakes.load(Ordering::SeqCst), 0);

        service.request_refresh(&location, 3).unwrap();
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        let during_refresh = service.read_prepared(&location, 3).unwrap().unwrap();
        assert!(Arc::ptr_eq(&first, &during_refresh));

        let secret = ycoding_store::resources::Secret::new(
            parse_json(r#"{"type":"oauth","methodID":"chatgpt-browser","access":"synthetic-access","refresh":"synthetic-refresh","expires":9007199254740000,"metadata":{"accountID":"synthetic-account"}}"#).unwrap(),
        )
        .unwrap();
        store
            .submit(move |tx| {
                tx.put::<ycoding_store::resources::CredentialTable>(
                    &ycoding_store::resources::Credential {
                        id: "cred_quota_test".into(),
                        integration_id: Some("openrouter".into()),
                        label: "work".into(),
                        value: secret,
                        connector_id: None,
                        method_id: None,
                        active: Some(1),
                        generation: 1,
                        account_generation: 1,
                        time_created: 1,
                        time_updated: 1,
                    },
                )
            })
            .unwrap()
            .wait()
            .unwrap();
        assert!(service.read_prepared(&location, 3).unwrap().is_none());

        service.shutdown().await.unwrap();
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn read_prepared_serves_coherent_last_good_across_expiry_revision_and_transient_error() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([76; 16], 1),
        )
        .unwrap();
        let credentials = crate::resources::credential::Service::new(store.client());
        let service = Service::new(credentials, Endpoints::default())
            .unwrap()
            .with_store(store.client());
        let views = crate::usage_view::Service::new(
            crate::session::store::Service::new(store.client()),
            None,
        );
        let location =
            location::Ref::decode(&parse_json(r#"{"directory":"/synthetic"}"#).unwrap()).unwrap();

        assert!(
            service
                .publish(&views, &location, 4, &[], NonNegativeInt::new(1).unwrap())
                .await
                .unwrap()
        );
        let first = service.read_prepared(&location, 4).unwrap().unwrap();

        let key = publication_key(&location);
        {
            let mut state = service.publication.lock().unwrap();
            state.revision = state.revision.wrapping_add(1);
            if let Some(entry) = state.values.get_mut(&key) {
                entry.expires = Instant::now()
                    .checked_sub(Duration::from_secs(1))
                    .unwrap_or_else(Instant::now);
            }
        }
        let stale_served = service.read_prepared(&location, 4).unwrap().unwrap();
        assert!(Arc::ptr_eq(&first, &stale_served));

        {
            let mut state = service.publication.lock().unwrap();
            let revision = state.revision;
            if let Some(entry) = state.values.get_mut(&key) {
                entry.observation = revision;
                entry.expires = Instant::now() + Duration::from_secs(60);
                entry.value = Err(Error::Worker);
            }
        }
        let error_fallback = service.read_prepared(&location, 4).unwrap().unwrap();
        assert!(Arc::ptr_eq(&first, &error_fallback));

        views.invalidate();
        assert!(service.read_prepared(&location, 4).unwrap().is_none());

        service.shutdown().await.unwrap();
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn observations_are_bounded_at_256_entries() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([77; 16], 1),
        )
        .unwrap();
        let credentials = crate::resources::credential::Service::new(store.client());
        let service = Service::new(credentials, Endpoints::default()).unwrap();
        for index in 0..300_i64 {
            let observation = Observation::decode(
                &parse_json(&format!(
                    r#"{{"providerID":"provider-{index}","label":"P{index}","source":"response_stream","stability":"observed","observedAt":{},"windows":[]}}"#,
                    index + 1
                ))
                .unwrap(),
            )
            .unwrap();
            service.observe(observation, None).unwrap();
        }
        let len = service.observations.lock().unwrap().len();
        assert_eq!(len, 256);
        assert!(
            !service
                .observations
                .lock()
                .unwrap()
                .contains_key(&(provider::Id("provider-0".into()), None))
        );
        assert!(
            service
                .observations
                .lock()
                .unwrap()
                .contains_key(&(provider::Id("provider-299".into()), None))
        );
        service.shutdown().await.unwrap();
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn privacy_change_fences_quota_values_and_last_good_even_without_analytics() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([78; 16], 1),
        )
        .unwrap();
        let credentials = crate::resources::credential::Service::new(store.client());
        let service = Service::new(credentials, Endpoints::default())
            .unwrap()
            .with_store(store.client());
        let views = crate::usage_view::Service::new(
            crate::session::store::Service::new(store.client()),
            None,
        );
        let location =
            location::Ref::decode(&parse_json(r#"{"directory":"/synthetic"}"#).unwrap()).unwrap();

        assert!(
            service
                .publish(&views, &location, 5, &[], NonNegativeInt::new(1).unwrap())
                .await
                .unwrap()
        );
        assert!(service.read_prepared(&location, 5).unwrap().is_some());

        store
            .submit(|tx| {
                ycoding_store::analytics::privacy_changed(tx, Vec::new(), true).map(|_| ())
            })
            .unwrap()
            .wait()
            .unwrap();

        assert!(service.read_prepared(&location, 5).unwrap().is_none());
        assert!(service.needs_publish(&location, 5).unwrap());

        assert!(
            service
                .publish(&views, &location, 5, &[], NonNegativeInt::new(2).unwrap())
                .await
                .unwrap()
        );
        assert!(service.read_prepared(&location, 5).unwrap().is_some());

        service.shutdown().await.unwrap();
        store.shutdown().unwrap();
    }

    #[test]
    fn read_prepared_serves_coherent_last_good_during_accounting_projection_lag() {
        let _serial = crate::usage_view::ANALYTICS_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        compio::runtime::Runtime::new().unwrap().block_on(async {
            let store = Store::disposable(
                Options::core(),
                native::catalog(native::DatabaseKind::Core),
                Metadata::new([79; 16], 1),
            )
            .unwrap();
            let client = store.client();
            let root = std::env::temp_dir().join(format!(
                "ycoding-quota-lag-{}",
                crate::meeting::store::uuid().unwrap()
            ));
            let engine = ycoding_store::analytics::reports::start(client.clone(), &root).unwrap();
            while !ycoding_store::usage_cells::maintain(&client).unwrap() {}
            let views = crate::usage_view::Service::new(
                crate::session::store::Service::new(client.clone()),
                None,
            );
            assert!(views.publish().unwrap());
            engine.prepare_presentations().unwrap();

            let credentials = crate::resources::credential::Service::new(client.clone());
            let service = Service::new(credentials, Endpoints::default())
                .unwrap()
                .with_store(client.clone());
            let location =
                location::Ref::decode(&parse_json(r#"{"directory":"/synthetic"}"#).unwrap())
                    .unwrap();
            assert!(
                service
                    .publish(&views, &location, 6, &[], NonNegativeInt::new(1).unwrap())
                    .await
                    .unwrap()
            );
            let first = service.read_prepared(&location, 6).unwrap().unwrap();
            assert!(first.accounting_revision.is_some());

            client
                .submit(|tx| {
                    ycoding_store::project::ProjectTable::insert(
                        tx,
                        &ycoding_store::project::Project {
                            id: "prj_quota_lag".into(),
                            worktree: "/synthetic-lag".into(),
                            vcs: None,
                            name: None,
                            icon_url: None,
                            icon_url_override: None,
                            icon_color: None,
                            time_created: 1,
                            time_updated: 1,
                            time_initialized: None,
                            sandboxes: vec![],
                            commands: None,
                        },
                    )
                })
                .unwrap()
                .wait()
                .unwrap();

            let during_lag = service
                .read_prepared(&location, 6)
                .unwrap()
                .expect("coherent last_good must stay readable during accounting projection lag");
            assert!(Arc::ptr_eq(&first, &during_lag));
            assert!(views.publish().unwrap());
            engine.prepare_presentations().unwrap();
            assert!(
                service.needs_publish(&location, 6).unwrap(),
                "a new accounting revision republishes provider limits"
            );

            client
                .submit(|tx| {
                    ycoding_store::analytics::privacy_changed(tx, Vec::new(), true).map(|_| ())
                })
                .unwrap()
                .wait()
                .unwrap();
            assert!(service.read_prepared(&location, 6).unwrap().is_none());

            service.shutdown().await.unwrap();
            engine.shutdown().unwrap();
            let _ = std::fs::remove_dir_all(&root);
            store.shutdown().unwrap();
        });
    }

    #[compio::test]
    async fn a_location_publishes_while_another_is_held_in_provider_or_auxiliary_work() {
        for stalled_in in ["provider work", "auxiliary work"] {
            let store = Store::disposable(
                Options::core(),
                native::catalog(native::DatabaseKind::Core),
                Metadata::new([79; 16], 1),
            )
            .unwrap();
            let credentials = crate::resources::credential::Service::new(store.client());
            let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let endpoint = format!("http://{}", silent.local_addr().unwrap());
            let mut service = Service::new(
                credentials.clone(),
                Endpoints(std::collections::BTreeMap::from([
                    ("openai".to_owned(), endpoint.clone()),
                    ("codex".to_owned(), endpoint),
                ])),
            )
            .unwrap()
            .with_store(store.client());
            let provider = if stalled_in == "provider work" {
                credentials
                    .create(
                        "first".into(),
                        "openai".into(),
                        Some("first".into()),
                        ycoding_store::resources::Secret::new(
                            parse_json(r#"{"type":"oauth","methodID":"chatgpt-browser","access":"synthetic-access","refresh":"synthetic-refresh","expires":9007199254740000,"metadata":{"accountID":"synthetic-account"}}"#).unwrap(),
                        )
                        .unwrap(),
                        1,
                    )
                    .await
                    .unwrap();
                provider::Id("openai".into())
            } else {
                service.app_server = Some(super::super::AppServerCommand {
                    command: "sleep".into(),
                    args: vec!["30".into()],
                    timeout_ms: Some(30_000.0),
                    cwd: None,
                });
                provider::Id("openai".into())
            };
            let views = crate::usage_view::Service::new(
                crate::session::store::Service::new(store.client()),
                None,
            );
            let location = |directory: &str| {
                location::Ref::decode(
                    &parse_json(&format!(r#"{{"directory":"{directory}"}}"#)).unwrap(),
                )
                .unwrap()
            };
            let (a, b) = (location("/location-a"), location("/location-b"));
            let held = compio::runtime::spawn({
                let (service, views, a) = (service.clone(), views.clone(), a.clone());
                async move {
                    service
                        .publish(&views, &a, 1, &[provider], observed(1_000))
                        .await
                }
            });
            crate::exec::sleep(std::time::Duration::from_millis(200)).await;
            if held.is_finished() {
                panic!("{stalled_in}: a finished early: {:?}", held.await);
            }
            let published = crate::exec::timeout(
                std::time::Duration::from_secs(5),
                service.publish(&views, &b, 1, &[], observed(1_000)),
            )
            .await
            .unwrap_or_else(|_| panic!("{stalled_in}: b waited for a"))
            .unwrap();
            assert!(published, "{stalled_in}");
            assert!(service.read_prepared(&b, 1).unwrap().is_some());
            assert!(!held.is_finished(), "{stalled_in}: a stays held");
        }
    }
}

#[cfg(test)]
mod label_tests {
    use super::*;

    #[test]
    fn quota_rows_spell_provider_names_as_the_providers_do() {
        let named = |id: &str| label(&provider::Id(id.into()));
        assert_eq!(named("openai"), "OpenAI");
        assert_eq!(named("openrouter"), "OpenRouter");
        assert_eq!(named("anthropic"), "Anthropic");
        assert_eq!(named("google"), "Google");
    }
}
