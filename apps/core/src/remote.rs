use crate::resources::mcp::skills::encode_base64;
use futures_util::StreamExt;
use http::header::{CONTENT_TYPE, RETRY_AFTER};
use ring::{
    rand::{SecureRandom, SystemRandom},
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair},
};
use serde_json::{Map, Value, json};
use std::{
    collections::hash_map::RandomState,
    ffi::OsString,
    hash::{BuildHasher as _, Hasher as _},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub const FILE: &str = "remote-device.json";
const DEADLINE: Duration = Duration::from_secs(30);
const LIMIT: usize = 64 * 1024;
const SAFE_INTEGER: u64 = 9_007_199_254_740_991;
// ring's P-256 PKCS#8 v1 layout: prefix || private scalar || middle || uncompressed public point.
const PKCS8_PREFIX: [u8; 36] = [
    0x30, 0x81, 0x87, 0x02, 0x01, 0x00, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02,
    0x01, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x04, 0x6d, 0x30, 0x6b, 0x02,
    0x01, 0x01, 0x04, 0x20,
];
const PKCS8_MIDDLE: [u8; 5] = [0xa1, 0x44, 0x03, 0x42, 0x00];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Store,
    NotEnrolled,
    Revoked,
    Relay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialState {
    NotAuthenticated,
    Valid,
    Expired,
    Revoked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub device_id: String,
    pub name: String,
    pub relay_origin: String,
    pub enrolled_at: u64,
    pub credential_state: CredentialState,
    pub credential_expires_at: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnrollError {
    InvalidOrigin,
    InvalidCode,
    MissingName,
    AlreadyEnrolled,
    RelayRejected,
    RelayUnavailable,
    KeyFailed,
    StoreFailed,
    Partial(Summary),
}

pub struct Enrollment {
    pub relay_origin: String,
    pub enrollment_id: String,
    pub code: String,
    pub name: Option<String>,
    pub replace: bool,
}

pub struct Access {
    pub token: String,
    pub expires_at: u64,
    pub device_id: String,
    pub relay_origin: String,
    reused: bool,
}

impl Access {
    pub fn is_reused(&self) -> bool {
        self.reused
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CooldownPolicy {
    pub transient_base: Duration,
    pub transient_max: Duration,
    pub rate_limit_base: Duration,
    pub rate_limit_max: Duration,
}

impl Default for CooldownPolicy {
    fn default() -> Self {
        Self {
            transient_base: Duration::from_secs(2),
            transient_max: Duration::from_secs(30),
            rate_limit_base: Duration::from_secs(15),
            rate_limit_max: Duration::from_secs(300),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cooldown {
    pub remaining: Duration,
    pub rate_limited: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AccessMetrics {
    pub cache_hits: u64,
    pub shared_results: u64,
    pub issuances: u64,
    pub renewals_due: u64,
    pub forced_rotations: u64,
    pub confirmed_rotations: u64,
    pub rejected_outcomes: u64,
    pub uncertain_outcomes: u64,
    pub retries: u64,
    pub cooldown_skips: u64,
    pub rate_limited_errors: u64,
    pub invalidations: u64,
}

#[derive(Clone)]
pub struct Device(Arc<Inner>);

struct Inner {
    path: PathBuf,
    http: crate::exec::HttpClient,
    writer: maitake_sync::Mutex<()>,
    policy: CooldownPolicy,
    state: Mutex<AccessState>,
}

#[derive(Default)]
struct AccessState {
    revoked: Option<String>,
    epoch: u64,
    next_flight_id: u64,
    cached: Option<CachedAccess>,
    in_flight: Option<InFlight>,
    cooldown: Option<ActiveCooldown>,
    failure_streak: u32,
    metrics: AccessMetrics,
}

#[derive(Clone, PartialEq, Eq)]
struct Binding {
    device_id: String,
    relay_origin: String,
    enrolled_at: u64,
    public_key: Value,
}

impl Binding {
    fn from_identity(identity: &Identity) -> Self {
        Self {
            device_id: identity.device_id.clone(),
            relay_origin: identity.relay_origin.clone(),
            enrolled_at: identity.enrolled_at,
            public_key: identity.public_key.clone(),
        }
    }
}

#[derive(Clone)]
struct CachedAccess {
    binding: Binding,
    epoch: u64,
    token: String,
    expires_at: u64,
    renew_at_ms: u64,
    renew_at_instant: Instant,
    expires_at_instant: Instant,
}

impl CachedAccess {
    fn new(
        binding: Binding,
        epoch: u64,
        token: String,
        expires_at: u64,
        now_ms: u64,
        now_instant: Instant,
    ) -> Option<Self> {
        if expires_at <= now_ms {
            return None;
        }
        let ttl = expires_at - now_ms;
        let lead = (ttl / 4).min(60_000);
        let renew_at_ms = expires_at.saturating_sub(lead);
        let renew_delay = Duration::from_millis(renew_at_ms.saturating_sub(now_ms));
        let expiry_delay = Duration::from_millis(ttl);
        Some(Self {
            binding,
            epoch,
            token,
            expires_at,
            renew_at_ms,
            renew_at_instant: now_instant + renew_delay,
            expires_at_instant: now_instant + expiry_delay,
        })
    }

    fn reusable(&self, binding: &Binding, epoch: u64, now_ms: u64, now_instant: Instant) -> bool {
        self.epoch == epoch
            && self.binding == *binding
            && now_ms < self.renew_at_ms
            && now_ms < self.expires_at
            && now_instant < self.renew_at_instant
            && now_instant < self.expires_at_instant
    }

    fn unexpired(&self, binding: &Binding, epoch: u64, now_ms: u64, now_instant: Instant) -> bool {
        self.epoch == epoch
            && self.binding == *binding
            && now_ms < self.expires_at
            && now_instant < self.expires_at_instant
    }

    fn into_access(self, reused: bool) -> Access {
        Access {
            token: self.token,
            expires_at: self.expires_at,
            device_id: self.binding.device_id,
            relay_origin: self.binding.relay_origin,
            reused,
        }
    }
}

#[derive(Clone)]
enum FlightOutcome {
    Pending,
    Ready(Box<CachedAccess>),
    Failed(Error),
    Cancelled,
}

struct InFlight {
    id: u64,
    binding: Binding,
    epoch: u64,
    outcome: see::sync::Sender<FlightOutcome>,
}

struct ActiveCooldown {
    binding: Binding,
    until: Instant,
    rate_limited: bool,
}

struct FlightGuard {
    inner: Arc<Inner>,
    id: u64,
    outcome: see::sync::Sender<FlightOutcome>,
    settled: bool,
}

impl FlightGuard {
    fn settle(&mut self, state: &mut AccessState, outcome: FlightOutcome) {
        if state.in_flight.as_ref().is_some_and(|f| f.id == self.id) {
            state.in_flight = None;
        }
        self.settled = true;
        let _ = self.outcome.send_replace(outcome);
    }
}

impl Drop for FlightGuard {
    fn drop(&mut self) {
        if self.settled {
            return;
        }
        if let Ok(mut state) = self.inner.state.lock() {
            if state.in_flight.as_ref().is_some_and(|f| f.id == self.id) {
                state.in_flight = None;
            }
            state.metrics.uncertain_outcomes = state.metrics.uncertain_outcomes.saturating_add(1);
        }
        let _ = self.outcome.send_replace(FlightOutcome::Cancelled);
    }
}

struct Identity {
    device_id: String,
    name: String,
    relay_origin: String,
    public_key: Value,
    private_key: Value,
    refresh_token: Option<String>,
    refresh_expires_at: Option<u64>,
    enrolled_at: u64,
}

struct Tokens {
    access_token: String,
    access_expires_at: u64,
    refresh_token: String,
    refresh_expires_at: u64,
}

struct Authentication {
    live: Mutex<bool>,
    deadline: Instant,
}

impl Authentication {
    fn current(&self) -> bool {
        self.live
            .lock()
            .is_ok_and(|live| *live && Instant::now() < self.deadline)
    }
}

struct Rotation(Arc<Authentication>);

impl Drop for Rotation {
    fn drop(&mut self) {
        if let Ok(mut live) = self.0.live.lock() {
            *live = false;
        }
    }
}

enum Posted {
    Accepted(Value),
    Unauthorized(u16),
    RateLimited(Option<Duration>),
    Rejected,
    Unavailable,
}

enum RotateError {
    Revoked,
    RateLimited(Option<Duration>),
    Unavailable,
    Store,
}

impl Device {
    pub fn new(state: &Path) -> Result<Self, Error> {
        Self::with_cooldown_policy(state, CooldownPolicy::default())
    }

    pub fn with_cooldown_policy(state: &Path, policy: CooldownPolicy) -> Result<Self, Error> {
        Ok(Self(Arc::new(Inner {
            path: state.join(FILE),
            http: crate::exec::HttpClient::no_redirect(),
            writer: maitake_sync::Mutex::new(()),
            policy,
            state: Mutex::new(AccessState::default()),
        })))
    }

    pub fn invalidate(&self) {
        if let Ok(mut state) = self.0.state.lock() {
            state.cached = None;
            state.epoch = state.epoch.wrapping_add(1);
            state.metrics.invalidations = state.metrics.invalidations.saturating_add(1);
            tracing::debug!(
                operation = "remote_access_invalidate",
                epoch = state.epoch,
                "invalidated cached remote device access"
            );
        }
    }

    pub fn cooldown(&self) -> Option<Cooldown> {
        let now = Instant::now();
        let mut state = self.0.state.lock().ok()?;
        let active = state.cooldown.as_ref()?;
        if now < active.until {
            Some(Cooldown {
                remaining: active.until.saturating_duration_since(now),
                rate_limited: active.rate_limited,
            })
        } else {
            state.cooldown = None;
            None
        }
    }

    pub fn metrics(&self) -> AccessMetrics {
        self.0
            .state
            .lock()
            .map(|state| state.metrics)
            .unwrap_or_default()
    }

    pub async fn summary(&self, now: u64) -> Result<Option<Summary>, Error> {
        Ok(self
            .read()
            .await?
            .map(|identity| self.summarize(&identity, now)))
    }

    pub async fn enrolled(&self) -> Result<(String, String), Error> {
        let identity = self.read().await?.ok_or(Error::NotEnrolled)?;
        Ok((identity.relay_origin, identity.device_id))
    }

    pub async fn enroll(&self, input: Enrollment, now: u64) -> Result<Summary, EnrollError> {
        let result = self.register(input, now).await;
        match &result {
            Ok(_) => tracing::info!("remote device enrolled"),
            Err(error) => tracing::warn!(
                reason = enroll_reason(error),
                "remote device enrollment failed"
            ),
        }
        result
    }

    pub async fn access(&self, now: u64) -> Result<Access, Error> {
        self.resolve(now, false, None).await
    }

    pub async fn renew(&self, now: u64) -> Result<Access, Error> {
        self.resolve(now, true, None).await
    }

    pub async fn renew_after(&self, now: u64, current_expires_at: u64) -> Result<Access, Error> {
        self.resolve(now, false, Some(current_expires_at)).await
    }

    async fn resolve(
        &self,
        now: u64,
        force: bool,
        min_expires_at: Option<u64>,
    ) -> Result<Access, Error> {
        enum Action {
            Return(Access),
            Wait {
                rx: see::sync::Receiver<FlightOutcome>,
                binding: Binding,
                expected_epoch: u64,
                same_flight: bool,
            },
            Lead {
                flight_id: u64,
                flight_epoch: u64,
                binding: Binding,
                outcome: see::sync::Sender<FlightOutcome>,
            },
        }

        loop {
            let identity = match self.read().await {
                Ok(Some(identity)) => identity,
                Ok(None) => {
                    if let Ok(mut state) = self.0.state.lock() {
                        state.cached = None;
                        state.epoch = state.epoch.wrapping_add(1);
                    }
                    return Err(Error::NotEnrolled);
                }
                Err(error) => {
                    if let Ok(mut state) = self.0.state.lock() {
                        state.cached = None;
                        state.epoch = state.epoch.wrapping_add(1);
                    }
                    return Err(error);
                }
            };
            let binding = Binding::from_identity(&identity);
            let now_instant = Instant::now();
            let action = {
                let mut state_guard = self.0.state.lock().map_err(|_| Error::Store)?;
                let state = &mut *state_guard;
                if state.revoked.as_deref() == Some(binding.device_id.as_str()) {
                    state.cached = None;
                    return Err(Error::Revoked);
                }
                if state
                    .cached
                    .as_ref()
                    .is_some_and(|cached| cached.binding != binding)
                {
                    state.cached = None;
                    state.epoch = state.epoch.wrapping_add(1);
                }
                if state
                    .cooldown
                    .as_ref()
                    .is_some_and(|cooldown| cooldown.binding != binding)
                {
                    state.cooldown = None;
                    state.failure_streak = 0;
                }
                if !force
                    && let Some(cached) = &state.cached
                    && cached.reusable(&binding, state.epoch, now, now_instant)
                    && min_expires_at.is_none_or(|min| cached.expires_at > min)
                {
                    let access = cached.clone().into_access(true);
                    state.metrics.cache_hits = state.metrics.cache_hits.saturating_add(1);
                    Action::Return(access)
                } else if let Some(flight) = &state.in_flight {
                    let same_flight = flight.binding == binding && flight.epoch == state.epoch;
                    Action::Wait {
                        rx: flight.outcome.subscribe(),
                        binding: binding.clone(),
                        expected_epoch: state.epoch,
                        same_flight,
                    }
                } else if let Some(cooldown) = &state.cooldown
                    && now_instant < cooldown.until
                {
                    let remaining_ms = cooldown
                        .until
                        .saturating_duration_since(now_instant)
                        .as_millis() as u64;
                    let reason = if cooldown.rate_limited {
                        "rate_limited_cooldown"
                    } else {
                        "upstream_cooldown"
                    };
                    state.metrics.cooldown_skips = state.metrics.cooldown_skips.saturating_add(1);
                    tracing::warn!(
                        operation = "remote_access_cooldown_skip",
                        reason,
                        remaining_ms,
                        "remote device credential renewal skipped during shared cooldown"
                    );
                    return Err(Error::Relay);
                } else {
                    state.cooldown = None;
                    if force || min_expires_at.is_some() {
                        state.metrics.forced_rotations =
                            state.metrics.forced_rotations.saturating_add(1);
                    } else if identity.refresh_token.is_none()
                        || identity.refresh_expires_at.is_none_or(|exp| exp <= now)
                    {
                        state.metrics.issuances = state.metrics.issuances.saturating_add(1);
                    } else {
                        state.metrics.renewals_due = state.metrics.renewals_due.saturating_add(1);
                    }
                    state.next_flight_id = state.next_flight_id.wrapping_add(1);
                    let flight_id = state.next_flight_id;
                    let flight_epoch = state.epoch;
                    let (outcome, _) = see::sync::channel(FlightOutcome::Pending);
                    state.in_flight = Some(InFlight {
                        id: flight_id,
                        binding: binding.clone(),
                        epoch: flight_epoch,
                        outcome: outcome.clone(),
                    });
                    Action::Lead {
                        flight_id,
                        flight_epoch,
                        binding,
                        outcome,
                    }
                }
            };

            match action {
                Action::Return(access) => return Ok(access),
                Action::Wait {
                    mut rx,
                    binding,
                    expected_epoch,
                    same_flight,
                } => {
                    let ready = rx
                        .wait_for(|outcome| !matches!(outcome, FlightOutcome::Pending))
                        .await
                        .ok()
                        .map(|guard| guard.clone());
                    let waited = ready.unwrap_or_else(|| rx.borrow().clone());
                    if !same_flight {
                        continue;
                    }
                    match waited {
                        FlightOutcome::Ready(cached) => {
                            let now_instant = Instant::now();
                            let mut state = self.0.state.lock().map_err(|_| Error::Store)?;
                            if state.epoch == expected_epoch
                                && state.revoked.as_deref() != Some(binding.device_id.as_str())
                                && cached.unexpired(&binding, state.epoch, now, now_instant)
                                && min_expires_at.is_none_or(|min| cached.expires_at > min)
                            {
                                state.metrics.shared_results =
                                    state.metrics.shared_results.saturating_add(1);
                                return Ok((*cached).into_access(true));
                            }
                            continue;
                        }
                        FlightOutcome::Failed(error) => return Err(error),
                        FlightOutcome::Cancelled | FlightOutcome::Pending => continue,
                    }
                }
                Action::Lead {
                    flight_id,
                    flight_epoch,
                    binding,
                    outcome,
                } => {
                    let mut guard = FlightGuard {
                        inner: self.0.clone(),
                        id: flight_id,
                        outcome,
                        settled: false,
                    };
                    let _writer = self.0.writer.lock().await;
                    let rotation = Rotation(Arc::new(Authentication {
                        live: Mutex::new(true),
                        deadline: Instant::now() + DEADLINE,
                    }));
                    let mut identity = match self.read().await {
                        Ok(Some(identity)) => identity,
                        Ok(None) => {
                            let mut state = self.0.state.lock().map_err(|_| Error::Store)?;
                            state.cached = None;
                            state.epoch = state.epoch.wrapping_add(1);
                            guard.settle(&mut state, FlightOutcome::Failed(Error::NotEnrolled));
                            return Err(Error::NotEnrolled);
                        }
                        Err(error) => {
                            let mut state = self.0.state.lock().map_err(|_| Error::Store)?;
                            state.cached = None;
                            state.epoch = state.epoch.wrapping_add(1);
                            guard.settle(&mut state, FlightOutcome::Failed(error));
                            return Err(error);
                        }
                    };
                    let current_binding = Binding::from_identity(&identity);
                    let binding_changed = {
                        let mut state = self.0.state.lock().map_err(|_| Error::Store)?;
                        if current_binding != binding || state.epoch != flight_epoch {
                            guard.settle(&mut state, FlightOutcome::Cancelled);
                            true
                        } else {
                            false
                        }
                    };
                    if binding_changed {
                        continue;
                    }

                    let rotated = match crate::exec::timeout_at(
                        rotation.0.deadline,
                        self.rotate(&identity, now, &rotation.0),
                    )
                    .await
                    {
                        Ok(result) => result,
                        Err(_) => Err(RotateError::Unavailable),
                    };

                    let tokens = match rotated {
                        Ok(tokens) => tokens,
                        Err(RotateError::Revoked) => {
                            tracing::warn!("remote relay no longer authorizes this device");
                            let mut state = self.0.state.lock().map_err(|_| Error::Store)?;
                            state.cached = None;
                            state.epoch = state.epoch.wrapping_add(1);
                            state.revoked = Some(identity.device_id.clone());
                            state.metrics.rejected_outcomes =
                                state.metrics.rejected_outcomes.saturating_add(1);
                            guard.settle(&mut state, FlightOutcome::Failed(Error::Revoked));
                            return Err(Error::Revoked);
                        }
                        Err(RotateError::RateLimited(retry_after)) => {
                            let mut state = self.0.state.lock().map_err(|_| Error::Store)?;
                            state.failure_streak = state.failure_streak.saturating_add(1).min(10);
                            state.metrics.rate_limited_errors =
                                state.metrics.rate_limited_errors.saturating_add(1);
                            state.metrics.retries = state.metrics.retries.saturating_add(1);
                            let delay =
                                rate_limit_delay(&self.0.policy, state.failure_streak, retry_after);
                            state.cooldown = Some(ActiveCooldown {
                                binding,
                                until: Instant::now() + delay,
                                rate_limited: true,
                            });
                            tracing::warn!(
                                operation = "remote_access_rate_limited",
                                streak = state.failure_streak,
                                cooldown_ms = delay.as_millis() as u64,
                                "remote device credential renewal rate limited"
                            );
                            guard.settle(&mut state, FlightOutcome::Failed(Error::Relay));
                            return Err(Error::Relay);
                        }
                        Err(RotateError::Unavailable) => {
                            let mut state = self.0.state.lock().map_err(|_| Error::Store)?;
                            state.failure_streak = state.failure_streak.saturating_add(1).min(10);
                            state.metrics.uncertain_outcomes =
                                state.metrics.uncertain_outcomes.saturating_add(1);
                            state.metrics.retries = state.metrics.retries.saturating_add(1);
                            if state.failure_streak >= 2 {
                                let delay = transient_delay(&self.0.policy, state.failure_streak);
                                state.cooldown = Some(ActiveCooldown {
                                    binding,
                                    until: Instant::now() + delay,
                                    rate_limited: false,
                                });
                                tracing::warn!(
                                    operation = "remote_access_upstream_cooldown",
                                    streak = state.failure_streak,
                                    cooldown_ms = delay.as_millis() as u64,
                                    "remote device credential renewal entered transient cooldown"
                                );
                            }
                            guard.settle(&mut state, FlightOutcome::Failed(Error::Relay));
                            return Err(Error::Relay);
                        }
                        Err(RotateError::Store) => {
                            let mut state = self.0.state.lock().map_err(|_| Error::Store)?;
                            state.metrics.uncertain_outcomes =
                                state.metrics.uncertain_outcomes.saturating_add(1);
                            guard.settle(&mut state, FlightOutcome::Failed(Error::Store));
                            return Err(Error::Store);
                        }
                    };

                    identity.refresh_token = Some(tokens.refresh_token);
                    identity.refresh_expires_at = Some(tokens.refresh_expires_at);
                    if let Err(error) = write(
                        self.0.path.clone(),
                        encode(&identity),
                        false,
                        Some(rotation.0.clone()),
                    )
                    .await
                    {
                        let mut state = self.0.state.lock().map_err(|_| Error::Store)?;
                        state.metrics.uncertain_outcomes =
                            state.metrics.uncertain_outcomes.saturating_add(1);
                        guard.settle(&mut state, FlightOutcome::Failed(error));
                        return Err(error);
                    }

                    let mut state = self.0.state.lock().map_err(|_| Error::Store)?;
                    state.failure_streak = 0;
                    state.cooldown = None;
                    state.metrics.confirmed_rotations =
                        state.metrics.confirmed_rotations.saturating_add(1);
                    if state.epoch != flight_epoch {
                        guard.settle(&mut state, FlightOutcome::Failed(Error::Relay));
                        return Err(Error::Relay);
                    }
                    let access = Access {
                        token: tokens.access_token.clone(),
                        expires_at: tokens.access_expires_at,
                        device_id: identity.device_id,
                        relay_origin: identity.relay_origin,
                        reused: false,
                    };
                    if let Some(cached) = CachedAccess::new(
                        binding,
                        flight_epoch,
                        tokens.access_token,
                        tokens.access_expires_at,
                        now,
                        Instant::now(),
                    ) {
                        state.cached = Some(cached.clone());
                        guard.settle(&mut state, FlightOutcome::Ready(Box::new(cached)));
                    } else {
                        guard.settle(&mut state, FlightOutcome::Cancelled);
                    }
                    return Ok(access);
                }
            }
        }
    }

    async fn register(&self, input: Enrollment, now: u64) -> Result<Summary, EnrollError> {
        let origin = normalize_origin(&input.relay_origin).ok_or(EnrollError::InvalidOrigin)?;
        if !enrollment_code(&input.code) {
            return Err(EnrollError::InvalidCode);
        }
        let _writer = self.0.writer.lock().await;
        let existing = self.read().await.map_err(|_| EnrollError::StoreFailed)?;
        if existing.is_some() && !input.replace {
            return Err(EnrollError::AlreadyEnrolled);
        }
        let name = input
            .name
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty())
            .or_else(hostname)
            .ok_or(EnrollError::MissingName)?;
        let (public_key, private_key) = generate().ok_or(EnrollError::KeyFailed)?;
        let posted = crate::exec::timeout(
            DEADLINE,
            self.post(
                &origin,
                "enroll",
                json!({
                    "enrollmentID": input.enrollment_id.trim(),
                    "code": input.code,
                    "name": name,
                    "publicKey": public_key,
                }),
                None,
            ),
        )
        .await
        .unwrap_or(Posted::Unavailable);
        let device_id = match posted {
            Posted::Accepted(value) => text(&value, "deviceID")
                .filter(|value| bounded(value, 128))
                .ok_or(EnrollError::RelayUnavailable)?
                .to_owned(),
            Posted::Unauthorized(_) | Posted::Rejected => return Err(EnrollError::RelayRejected),
            Posted::RateLimited(_) | Posted::Unavailable => {
                return Err(EnrollError::RelayUnavailable);
            }
        };
        let identity = Identity {
            device_id,
            name,
            relay_origin: origin,
            public_key,
            private_key,
            refresh_token: None,
            refresh_expires_at: None,
            enrolled_at: now,
        };
        write(
            self.0.path.clone(),
            encode(&identity),
            existing.is_none(),
            None,
        )
        .await
        .map_err(|_| EnrollError::Partial(self.summarize(&identity, now)))?;
        if let Ok(mut state) = self.0.state.lock() {
            state.cached = None;
            state.revoked = None;
            state.cooldown = None;
            state.failure_streak = 0;
            state.epoch = state.epoch.wrapping_add(1);
        }
        Ok(self.summarize(&identity, now))
    }

    async fn rotate(
        &self,
        identity: &Identity,
        now: u64,
        authentication: &Authentication,
    ) -> Result<Tokens, RotateError> {
        if let (Some(refresh_token), Some(expires_at)) =
            (&identity.refresh_token, identity.refresh_expires_at)
            && expires_at > now
        {
            let posted = self
                .post(
                    &identity.relay_origin,
                    "refresh",
                    json!({ "deviceID": identity.device_id, "refreshToken": refresh_token }),
                    Some(authentication),
                )
                .await;
            if !matches!(posted, Posted::Unauthorized(401)) {
                return tokens(accepted(posted)?);
            }
        }
        let challenge = accepted(
            self.post(
                &identity.relay_origin,
                "challenge",
                json!({ "deviceID": identity.device_id }),
                Some(authentication),
            )
            .await,
        )?;
        let challenge_id = text(&challenge, "challengeID").ok_or(RotateError::Unavailable)?;
        let nonce = text(&challenge, "nonce").ok_or(RotateError::Unavailable)?;
        let signature =
            sign(&identity.private_key, challenge_id, nonce).ok_or(RotateError::Store)?;
        let posted = self
            .post(
                &identity.relay_origin,
                "token",
                json!({
                    "deviceID": identity.device_id,
                    "challengeID": challenge_id,
                    "signature": signature,
                }),
                Some(authentication),
            )
            .await;
        tokens(accepted(posted)?)
    }

    async fn post(
        &self,
        origin: &str,
        operation: &'static str,
        body: Value,
        authentication: Option<&Authentication>,
    ) -> Posted {
        if !authentication.is_none_or(Authentication::current) {
            return Posted::Unavailable;
        }
        let Ok(body) = serde_json::to_vec(&body) else {
            return Posted::Unavailable;
        };
        if !authentication.is_none_or(Authentication::current) {
            return Posted::Unavailable;
        }
        let Ok(request) = self
            .0
            .http
            .post(format!("{origin}/api/devices/{operation}"))
            .and_then(|req| req.header(CONTENT_TYPE, "application/json"))
        else {
            return Posted::Unavailable;
        };
        let Ok(mut response) = request.body(body).send().await else {
            return Posted::Unavailable;
        };
        if !authentication.is_none_or(Authentication::current) {
            return Posted::Unavailable;
        }
        let status = response.status().as_u16();
        let retry_after = parse_retry_after(&response);
        match status {
            200..=299 => {}
            status @ (401 | 403 | 410) => {
                tracing::debug!(status, operation, "remote device authorization rejected");
                return Posted::Unauthorized(status);
            }
            429 => {
                tracing::warn!(
                    status,
                    operation,
                    retry_after_ms = retry_after.map(|d| d.as_millis() as u64),
                    "remote device request rate limited"
                );
                return Posted::RateLimited(retry_after);
            }
            503 => {
                let mut bytes = Vec::new();
                while let Some(Ok(chunk)) = response.next().await {
                    if bytes.len() + chunk.len() > LIMIT {
                        break;
                    }
                    bytes.extend(chunk);
                    if !authentication.is_none_or(Authentication::current) {
                        return Posted::Unavailable;
                    }
                }
                if is_quota_or_rate_limit_body(&bytes) {
                    tracing::warn!(
                        status,
                        operation,
                        retry_after_ms = retry_after.map(|d| d.as_millis() as u64),
                        "remote device request blocked by upstream quota"
                    );
                    return Posted::RateLimited(retry_after);
                }
                return Posted::Unavailable;
            }
            408 | 500..=599 => return Posted::Unavailable,
            _ => return Posted::Rejected,
        }
        let mut bytes = Vec::new();
        loop {
            if !authentication.is_none_or(Authentication::current) {
                return Posted::Unavailable;
            }
            match response.next().await {
                Some(Ok(chunk)) if bytes.len() + chunk.len() <= LIMIT => bytes.extend(chunk),
                None => break,
                _ => return Posted::Unavailable,
            }
        }
        if !authentication.is_none_or(Authentication::current) {
            return Posted::Unavailable;
        }
        serde_json::from_slice::<Value>(&bytes)
            .ok()
            .filter(Value::is_object)
            .map_or(Posted::Unavailable, Posted::Accepted)
    }

    async fn read(&self) -> Result<Option<Identity>, Error> {
        let path = self.0.path.clone();
        crate::exec::spawn_blocking(move || read(&path))
            .await
            .map_err(|_| Error::Store)?
    }

    fn summarize(&self, identity: &Identity, now: u64) -> Summary {
        let revoked = self
            .0
            .state
            .lock()
            .is_ok_and(|state| state.revoked.as_deref() == Some(identity.device_id.as_str()));
        let expires_at = identity
            .refresh_token
            .as_ref()
            .and(identity.refresh_expires_at);
        Summary {
            device_id: identity.device_id.clone(),
            name: identity.name.clone(),
            relay_origin: identity.relay_origin.clone(),
            enrolled_at: identity.enrolled_at,
            credential_state: match expires_at {
                _ if revoked => CredentialState::Revoked,
                None => CredentialState::NotAuthenticated,
                Some(expires_at) if expires_at <= now => CredentialState::Expired,
                Some(_) => CredentialState::Valid,
            },
            credential_expires_at: expires_at,
        }
    }
}

pub fn normalize_origin(origin: &str) -> Option<String> {
    let uri = url::Url::parse(origin).ok()?;
    let loopback = uri.scheme() == "http"
        && matches!(uri.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if !uri.username().is_empty()
        || uri.password().is_some()
        || uri.query().is_some()
        || uri.fragment().is_some()
        || uri.path() != "/"
        || uri.scheme() != "https" && !loopback
    {
        return None;
    }
    Some(uri.origin().ascii_serialization())
}

fn enrollment_code(code: &str) -> bool {
    code.len() == 24
        && code.bytes().enumerate().all(|(index, byte)| {
            if index % 5 == 4 {
                byte == b'-'
            } else {
                byte.is_ascii_uppercase() || byte.is_ascii_digit()
            }
        })
}

fn enroll_reason(error: &EnrollError) -> &'static str {
    match error {
        EnrollError::InvalidOrigin => "invalid_origin",
        EnrollError::InvalidCode => "invalid_code",
        EnrollError::MissingName => "missing_name",
        EnrollError::AlreadyEnrolled => "already_enrolled",
        EnrollError::RelayRejected => "relay_rejected",
        EnrollError::RelayUnavailable => "relay_unavailable",
        EnrollError::KeyFailed => "key_failed",
        EnrollError::StoreFailed => "store_failed",
        EnrollError::Partial(_) => "partial_failure",
    }
}

fn accepted(posted: Posted) -> Result<Value, RotateError> {
    match posted {
        Posted::Accepted(value) => Ok(value),
        Posted::Unauthorized(_) => Err(RotateError::Revoked),
        Posted::RateLimited(retry_after) => Err(RotateError::RateLimited(retry_after)),
        Posted::Rejected | Posted::Unavailable => Err(RotateError::Unavailable),
    }
}

fn tokens(value: Value) -> Result<Tokens, RotateError> {
    Ok(Tokens {
        access_token: text(&value, "accessToken")
            .ok_or(RotateError::Unavailable)?
            .to_owned(),
        access_expires_at: safe(value.get("accessExpiresAt")).ok_or(RotateError::Unavailable)?,
        refresh_token: text(&value, "refreshToken")
            .ok_or(RotateError::Unavailable)?
            .to_owned(),
        refresh_expires_at: safe(value.get("refreshExpiresAt")).ok_or(RotateError::Unavailable)?,
    })
}

const MAX_RETRY_AFTER_SECS: u64 = 86_400;

fn parse_retry_after(response: &cyper::Response) -> Option<Duration> {
    let raw = response.headers().get(RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(seconds) = raw.parse::<u64>() {
        return Some(Duration::from_secs(seconds.min(MAX_RETRY_AFTER_SECS)));
    }
    let until = chrono::DateTime::parse_from_rfc2822(raw)
        .ok()?
        .timestamp_millis();
    let now = chrono::Utc::now().timestamp_millis();
    let delta = until.saturating_sub(now).max(0) as u64;
    Some(Duration::from_millis(
        delta.min(MAX_RETRY_AFTER_SECS * 1_000),
    ))
}

fn is_quota_or_rate_limit_body(bytes: &[u8]) -> bool {
    let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
        return false;
    };
    let code = value
        .get("error")
        .and_then(|error| error.get("code"))
        .and_then(Value::as_str)
        .or_else(|| value.get("code").and_then(Value::as_str));
    matches!(
        code,
        Some("quota_exceeded" | "d1_quota_exceeded" | "rate_limited" | "daily_quota_exceeded")
    )
}

fn rate_limit_delay(
    policy: &CooldownPolicy,
    streak: u32,
    retry_after: Option<Duration>,
) -> Duration {
    if let Some(after) = retry_after
        && !after.is_zero()
    {
        let bounded = after.min(Duration::from_secs(MAX_RETRY_AFTER_SECS));
        let extra = (bounded / 10).min(Duration::from_secs(5));
        let jitter = if extra.is_zero() {
            Duration::from_millis(1)
        } else {
            let max_ms = extra.as_millis() as u64;
            let min_ms = (max_ms / 5).max(1);
            let span = max_ms.saturating_sub(min_ms);
            let hash = RandomState::new().build_hasher().finish();
            Duration::from_millis(min_ms + (hash % (span.saturating_add(1))))
        };
        return bounded.saturating_add(jitter);
    }
    let exp = streak.saturating_sub(1).min(5);
    let base = policy
        .rate_limit_base
        .saturating_mul(2u32.saturating_pow(exp));
    jittered_duration(base, policy.rate_limit_max)
}

fn transient_delay(policy: &CooldownPolicy, streak: u32) -> Duration {
    let exp = streak.saturating_sub(2).min(5);
    let base = policy
        .transient_base
        .saturating_mul(2u32.saturating_pow(exp));
    jittered_duration(base, policy.transient_max)
}

fn jittered_duration(base: Duration, max: Duration) -> Duration {
    let clamped = base.min(max);
    let millis = clamped.as_millis() as u64;
    if millis <= 1 {
        return clamped;
    }
    let quarter = (millis / 4).max(1);
    let hash = RandomState::new().build_hasher().finish();
    let offset = hash % (quarter + 1);
    Duration::from_millis(millis.saturating_sub(quarter).saturating_add(offset)).min(max)
}

fn text<'a>(value: &'a Value, field: &str) -> Option<&'a str> {
    value
        .get(field)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

fn safe(value: Option<&Value>) -> Option<u64> {
    value
        .and_then(Value::as_u64)
        .filter(|value| *value <= SAFE_INTEGER)
}

fn bounded(value: &str, max: usize) -> bool {
    !value.is_empty() && value.encode_utf16().count() <= max
}

fn read(path: &Path) -> Result<Option<Identity>, Error> {
    use std::io::Read;
    let info = match std::fs::symlink_metadata(path) {
        Ok(info) => info,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Error::Store),
    };
    if !info.file_type().is_file() || !private(&info) {
        return Err(Error::Store);
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(path).map_err(|_| Error::Store)?;
    let opened = file.metadata().map_err(|_| Error::Store)?;
    if !opened.is_file() || !private(&opened) || opened.len() > LIMIT as u64 {
        return Err(Error::Store);
    }
    let mut bytes = Vec::new();
    file.take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Store)?;
    decode(&bytes).map(Some).ok_or(Error::Store)
}

async fn write(
    path: PathBuf,
    bytes: Vec<u8>,
    create: bool,
    authentication: Option<Arc<Authentication>>,
) -> Result<(), Error> {
    crate::exec::spawn_blocking(move || store(&path, &bytes, create, authentication.as_deref()))
        .await
        .map_err(|_| Error::Store)?
}

fn store(
    path: &Path,
    bytes: &[u8],
    create: bool,
    authentication: Option<&Authentication>,
) -> Result<(), Error> {
    use std::io::Write;
    match std::fs::symlink_metadata(path) {
        Ok(info) if create || info.file_type().is_symlink() => return Err(Error::Store),
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(Error::Store),
    }
    std::fs::create_dir_all(path.parent().ok_or(Error::Store)?).map_err(|_| Error::Store)?;
    let mut suffix = [0_u8; 16];
    SystemRandom::new()
        .fill(&mut suffix)
        .map_err(|_| Error::Store)?;
    let mut temp = OsString::from(path.as_os_str());
    temp.push(format!(
        ".{}.tmp",
        suffix
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    ));
    let temp = PathBuf::from(temp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp).map_err(|_| Error::Store)?;
    // Rename replaces the destination entry itself, so a link planted there cannot redirect the write.
    let result = (|| {
        file.write_all(bytes).map_err(|_| Error::Store)?;
        file.sync_all().map_err(|_| Error::Store)?;
        let live = authentication
            .map(|authentication| authentication.live.lock())
            .transpose()
            .map_err(|_| Error::Store)?;
        if live.as_ref().is_some_and(|live| !**live)
            || authentication
                .is_some_and(|authentication| Instant::now() >= authentication.deadline)
        {
            return Err(Error::Relay);
        }
        std::fs::rename(&temp, path).map_err(|_| Error::Store)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

#[cfg(unix)]
fn private(info: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    private_mode(info.mode(), info.uid(), unsafe { libc::getuid() })
}

#[cfg(unix)]
fn private_mode(mode: u32, owner: u32, user: u32) -> bool {
    mode & 0o077 == 0 && owner == user
}

#[cfg(not(unix))]
fn private(_: &std::fs::Metadata) -> bool {
    true
}

fn decode(bytes: &[u8]) -> Option<Identity> {
    let value = serde_json::from_slice::<Value>(bytes).ok()?;
    let optional = |field| value.get(field);
    Some(Identity {
        device_id: text(&value, "deviceID")
            .filter(|value| bounded(value, 128))?
            .to_owned(),
        name: text(&value, "name")
            .filter(|value| bounded(value, 128))?
            .to_owned(),
        relay_origin: normalize_origin(text(&value, "relayURL")?)?,
        public_key: key(value.get("publicKey")?, false)?,
        private_key: key(value.get("privateKey")?, true)?,
        refresh_token: match optional("refreshToken") {
            None => None,
            Some(token) => Some(token.as_str()?.to_owned()),
        },
        refresh_expires_at: match optional("refreshExpiresAt") {
            None => None,
            Some(expires_at) => Some(safe(Some(expires_at))?),
        },
        enrolled_at: safe(value.get("enrolledAt"))?,
    })
}

fn key(value: &Value, private: bool) -> Option<Value> {
    if value.get("kty")?.as_str()? != "EC" || value.get("crv")?.as_str()? != "P-256" {
        return None;
    }
    let mut key = Map::new();
    key.insert("kty".into(), "EC".into());
    key.insert("crv".into(), "P-256".into());
    let fields: &[&str] = if private {
        &["x", "y", "d"]
    } else {
        &["x", "y"]
    };
    for field in fields {
        key.insert((*field).into(), value.get(*field)?.as_str()?.into());
    }
    Some(Value::Object(key))
}

fn encode(identity: &Identity) -> Vec<u8> {
    let mut object = Map::new();
    object.insert("deviceID".into(), identity.device_id.as_str().into());
    object.insert("name".into(), identity.name.as_str().into());
    object.insert("relayURL".into(), identity.relay_origin.as_str().into());
    object.insert("publicKey".into(), identity.public_key.clone());
    object.insert("privateKey".into(), identity.private_key.clone());
    if let Some(token) = &identity.refresh_token {
        object.insert("refreshToken".into(), token.as_str().into());
    }
    if let Some(expires_at) = identity.refresh_expires_at {
        object.insert("refreshExpiresAt".into(), expires_at.into());
    }
    object.insert("enrolledAt".into(), identity.enrolled_at.into());
    Value::Object(object).to_string().into_bytes()
}

fn generate() -> Option<(Value, Value)> {
    let random = SystemRandom::new();
    let document = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &random).ok()?;
    let bytes = document.as_ref();
    let private_end = PKCS8_PREFIX.len() + 32;
    let public_start = private_end + PKCS8_MIDDLE.len();
    if bytes.len() != public_start + 65
        || bytes[..PKCS8_PREFIX.len()] != PKCS8_PREFIX
        || bytes[private_end..public_start] != PKCS8_MIDDLE
    {
        return None;
    }
    let scalar = &bytes[PKCS8_PREFIX.len()..private_end];
    let point = &bytes[public_start..];
    EcdsaKeyPair::from_private_key_and_public_key(
        &ECDSA_P256_SHA256_FIXED_SIGNING,
        scalar,
        point,
        &random,
    )
    .ok()?;
    let x = encode_base64(&point[1..33], true);
    let y = encode_base64(&point[33..], true);
    Some((
        json!({ "kty": "EC", "crv": "P-256", "x": x, "y": y }),
        json!({ "kty": "EC", "crv": "P-256", "x": x, "y": y, "d": encode_base64(scalar, true) }),
    ))
}

fn sign(private_key: &Value, challenge_id: &str, nonce: &str) -> Option<String> {
    let coordinate = |field| {
        decode_base64url(private_key.get(field)?.as_str()?).filter(|bytes| bytes.len() == 32)
    };
    let scalar = coordinate("d")?;
    let mut point = vec![4];
    point.extend(coordinate("x")?);
    point.extend(coordinate("y")?);
    let random = SystemRandom::new();
    let pair = EcdsaKeyPair::from_private_key_and_public_key(
        &ECDSA_P256_SHA256_FIXED_SIGNING,
        &scalar,
        &point,
        &random,
    )
    .ok()?;
    let signature = pair
        .sign(
            &random,
            format!("ycoding-device-v1\n{challenge_id}\n{nonce}").as_bytes(),
        )
        .ok()?;
    Some(encode_base64(signature.as_ref(), true))
}

fn decode_base64url(text: &str) -> Option<Vec<u8>> {
    if text.len() % 4 == 1 {
        return None;
    }
    let mut bytes = Vec::new();
    let mut bits = 0_u32;
    let mut count = 0;
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        };
        bits = (bits << 6 | u32::from(value)) & 0xffff;
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
        }
    }
    Some(bytes)
}

#[cfg(unix)]
fn hostname() -> Option<String> {
    let mut buffer = [0_u8; 256];
    if unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) } != 0 {
        return None;
    }
    let end = buffer.iter().position(|byte| *byte == 0)?;
    std::str::from_utf8(&buffer[..end])
        .ok()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
}

#[cfg(not(unix))]
fn hostname() -> Option<String> {
    std::env::var("COMPUTERNAME")
        .ok()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
}

#[cfg(all(test, unix))]
mod tests {
    #[test]
    fn private_files_require_owner_only_mode_and_the_current_user() {
        assert!(super::private_mode(0o100600, 501, 501));
        assert!(super::private_mode(0o100400, 501, 501));
        assert!(!super::private_mode(0o100600, 0, 501));
        assert!(!super::private_mode(0o100640, 501, 501));
        assert!(!super::private_mode(0o100604, 501, 501));
    }
}
