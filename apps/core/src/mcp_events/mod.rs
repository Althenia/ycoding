pub mod authorization;
pub mod capture;
pub mod delivery;
pub mod identity;
pub mod protected_http;
pub mod secret_box;

use crate::event_feed::{Feed, Payload as FeedPayload, Subscriber};
pub use crate::tools::code_mode::Cancellation;
use std::ops::Bound;
use std::{
    collections::BTreeMap,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, LosslessString, ObjectEncoder, Presence,
    mcp_events::{
        self, Failure, FailureCategory, FailureReason, Principal, RequestContext, Subscribe,
        Subscription, Unsubscribe,
    },
};
use ycoding_store::{
    Client, IndexOrder, IndexQuery, KeyPart, TableSpec, Write,
    analytics::facts,
    mcp_events::{Outbox, OutboxTable, SubscriptionTable},
    session::SessionTable,
    tuple_key,
};

pub const CONSUMER: &str = "mcp_events";
const STABLE_KEY_FILE: &str = "mcp-events.key";
const UNMATCHED_FACT_WAKE_THRESHOLD: u64 = 64;

pub type ResultFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, Failure>> + Send + 'a>>;
pub struct Grant {
    pub grant_id: LosslessString,
    pub expires_at: i64,
}
pub struct Permit {
    pub expires_at: i64,
    pub cancellation: Cancellation,
}
pub trait Authorization: Send + Sync {
    fn capabilities(&self, cancellation: Cancellation) -> ResultFuture<'_, bool>;
    fn resolve(
        &self,
        context: RequestContext,
        cancellation: Cancellation,
    ) -> ResultFuture<'_, Grant>;
    fn check(&self, principal: Principal, cancellation: Cancellation) -> ResultFuture<'_, Permit>;
}
#[derive(Clone)]
pub struct HttpRequest {
    pub url: String,
    pub body: String,
    pub headers: BTreeMap<String, String>,
    pub timeout_ms: u64,
}
pub struct HttpResponse {
    pub status: u16,
    pub body: String,
}
pub trait Transport: Send + Sync {
    fn send(
        &self,
        request: HttpRequest,
        cancellation: Cancellation,
    ) -> ResultFuture<'_, HttpResponse>;
}
pub enum Secrets {
    Memory(Arc<secret_box::SecretBox>),
    File(PathBuf),
}
pub struct Dependencies {
    pub store: Client,
    pub authorization: Arc<dyn Authorization>,
    pub transport: Arc<dyn Transport>,
    pub secrets: Secrets,
    pub clock: Arc<dyn Fn() -> i64 + Send + Sync>,
}
pub struct EventInput {
    pub event_type: LosslessString,
    pub id: LosslessString,
    pub created: i64,
    pub data: JsonValue,
}
pub struct Service {
    deps: Dependencies,
    loaded: OnceLock<Result<Arc<secret_box::SecretBox>, Failure>>,
    mutations: maitake_sync::Mutex<()>,
    capture_gate: maitake_sync::Mutex<()>,
    dispatch_gate: maitake_sync::Mutex<()>,
    handoff: maitake_sync::Mutex<()>,
    verified: Mutex<BTreeMap<String, i64>>,
    inflight: Mutex<BTreeMap<LosslessString, Cancellation>>,
    capture_failed: AtomicBool,
    delivery_failed: AtomicBool,
    delivery_wake: Arc<maitake_sync::WaitQueue>,
    stop: Cancellation,
    worker: Mutex<Option<crate::exec::TaskHandle<Result<(), Failure>>>>,
}

impl Service {
    pub fn new(deps: Dependencies) -> Self {
        Self {
            deps,
            loaded: OnceLock::new(),
            mutations: maitake_sync::Mutex::new(()),
            capture_gate: maitake_sync::Mutex::new(()),
            dispatch_gate: maitake_sync::Mutex::new(()),
            handoff: maitake_sync::Mutex::new(()),
            verified: Mutex::new(BTreeMap::new()),
            inflight: Mutex::new(BTreeMap::new()),
            capture_failed: AtomicBool::new(false),
            delivery_failed: AtomicBool::new(false),
            delivery_wake: Arc::new(maitake_sync::WaitQueue::new()),
            stop: Cancellation::default(),
            worker: Mutex::new(None),
        }
    }

    pub async fn status(&self) -> bool {
        if self.stop.is_cancelled()
            || self.capture_failed.load(Ordering::Acquire)
            || self.delivery_failed.load(Ordering::Acquire)
        {
            return false;
        }
        matches!(
            self.deps
                .authorization
                .capabilities(self.stop.clone())
                .await,
            Ok(true)
        ) && self.secret_box().is_ok()
    }
    pub fn list(&self) -> mcp_events::ListResult {
        mcp_events::definitions()
    }

    fn secret_box(&self) -> Result<Arc<secret_box::SecretBox>, Failure> {
        match &self.deps.secrets {
            Secrets::Memory(value) => Ok(value.clone()),
            Secrets::File(path) => self
                .loaded
                .get_or_init(|| self.load_key(path).map(Arc::new))
                .clone(),
        }
    }

    fn load_key(&self, native: &Path) -> Result<secret_box::SecretBox, Failure> {
        let (active, skipped) = self.active_ciphertexts()?;
        let load = |path: &Path| secret_box::SecretBox::load(path).map_err(|_| secure_storage());
        let box_ = match (
            load(native)?,
            load(&native.with_file_name(STABLE_KEY_FILE))?,
        ) {
            (Some(native), Some(stable)) if native.same_key(&stable) => native,
            (Some(_), Some(_)) => return Err(secure_storage()),
            (Some(key), None) | (None, Some(key)) => key,
            (None, None) if active.is_empty() && skipped == 0 => {
                secret_box::SecretBox::load_or_create(native).map_err(|_| secure_storage())?
            }
            (None, None) => return Err(secure_storage()),
        };
        if active.iter().any(|ciphertext| {
            ciphertext
                .as_str()
                .and_then(|ciphertext| box_.decrypt(ciphertext))
                .is_none()
        }) {
            return Err(secure_storage());
        }
        Ok(box_)
    }

    fn active_ciphertexts(&self) -> Result<(Vec<LosslessString>, usize), Failure> {
        let now = (self.deps.clock)();
        let snapshot = self.deps.store.snapshot().map_err(storage)?;
        let mut found = vec![];
        let mut skipped = 0;
        let mut after: Option<Vec<u8>> = None;
        loop {
            let page = crate::skip::page::<SubscriptionTable>(
                &snapshot,
                after.as_deref(),
                100,
                "MCP Events key",
            )
            .map_err(storage)?;
            skipped += page.skipped;
            found.extend(
                page.records
                    .into_iter()
                    .filter(|row| row.disabled == 0 && row.expires_at > now)
                    .map(|row| row.secret_ciphertext),
            );
            let Some(next) = page.next else {
                return Ok((found, skipped));
            };
            after = Some(next);
        }
    }

    fn recorded(&self, dedupe_key: &LosslessString) -> Result<bool, Failure> {
        let prefix = tuple_key(&[KeyPart::String(dedupe_key)]);
        Ok(!self
            .deps
            .store
            .snapshot()
            .map_err(storage)?
            .index_range_each::<OutboxTable>(
                "mcp_event_outbox_dedupe_idx",
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Unbounded,
                    prefix: Some(&prefix),
                    order: IndexOrder::Ascending,
                    after: None,
                    limit: 1,
                },
            )
            .map_err(storage)?
            .is_empty())
    }

    fn history(&self, id: &LosslessString) -> Result<Vec<Outbox>, Failure> {
        crate::skip::index_all::<OutboxTable>(
            &self.deps.store.snapshot().map_err(storage)?,
            "mcp_event_outbox_subscription_seq_idx",
            &tuple_key(&[KeyPart::String(id)]),
            "MCP Events replay",
        )
        .map_err(storage)
    }

    pub async fn subscribe(
        &self,
        context: RequestContext,
        input: Subscribe,
        cancellation: Cancellation,
    ) -> Result<Subscription, Failure> {
        let request_hash = context
            .request_id
            .as_str()
            .filter(|id| id.len() <= 256)
            .map(|id| secret_box::fingerprint(id.as_bytes()))
            .unwrap_or_default();
        let settled = self.settle(context, input, cancellation).await;
        match &settled {
            Ok(subscription) => tracing::info!(
                request_hash = %request_hash,
                subscription_id = %subscription.id.as_str().unwrap_or_default(),
                "MCP Events subscription active"
            ),
            Err(failure) => tracing::warn!(
                request_hash = %request_hash,
                category = %failure.category.as_str(),
                reason = %failure.reason.as_str(),
                "MCP Events subscription failed"
            ),
        }
        settled
    }

    async fn settle(
        &self,
        context: RequestContext,
        input: Subscribe,
        cancellation: Cancellation,
    ) -> Result<Subscription, Failure> {
        let _mutation = self.mutations.lock().await;
        let input = Subscribe::decode(&input.encode()).map_err(|_| {
            failure(
                FailureCategory::InvalidParams,
                FailureReason::InvalidArguments,
            )
        })?;
        let context = RequestContext::decode(&context.encode()).map_err(|_| {
            failure(
                FailureCategory::Unauthorized,
                FailureReason::UnauthorizedPrincipal,
            )
        })?;
        self.require_active(&cancellation)?;
        if !self
            .deps
            .authorization
            .capabilities(cancellation.clone())
            .await?
        {
            return Err(authorization_unavailable());
        }
        let key = tuple_key(&[KeyPart::String(input.arguments.session_id.as_lossless())]);
        if self
            .deps
            .store
            .snapshot()
            .map_err(storage)?
            .get::<SessionTable>(&key)
            .map_err(storage)?
            .is_none()
        {
            return Err(failure(
                FailureCategory::InvalidParams,
                FailureReason::SessionNotFound,
            ));
        }
        let url = utf8(&input.delivery.url)?;
        if protected_http::callback_url(&url).is_err() {
            return Err(failure(
                FailureCategory::InvalidParams,
                FailureReason::InvalidDelivery,
            ));
        }
        let secret = secret_box::decode_secret(&utf8(&input.delivery.secret)?)
            .map_err(|_| failure(FailureCategory::InvalidParams, FailureReason::InvalidSecret))?;
        let now = (self.deps.clock)();
        let grant = self
            .deps
            .authorization
            .resolve(context.clone(), cancellation.clone())
            .await?;
        if grant.expires_at <= now {
            return Err(failure(
                FailureCategory::Unauthorized,
                FailureReason::GrantExpired,
            ));
        }
        let principal = Principal {
            owner_id: context.principal.owner_id,
            device_id: context.principal.device_id,
            client_id: context.principal.client_id,
            grant_id: grant.grant_id,
            epoch: context.epoch,
        };
        let identity = identity::subscription(
            &principal,
            &input.delivery.url,
            input.name,
            &input.arguments,
        );
        let box_ = self.secret_box()?;
        let replay = match &input.cursor {
            Presence::Value(cursor) => {
                if !identity::replayable(input.name) {
                    return Err(invalid_cursor());
                }
                Some(
                    box_.decode_cursor(&utf8(&identity.hash)?, &utf8(cursor)?)
                        .ok_or_else(invalid_cursor)?,
                )
            }
            _ => None,
        };
        let ttl = match input.ttl_ms {
            Presence::Value(ttl) => Some(ttl.get()),
            _ => None,
        };
        let expires = identity::ttl(now, ttl, grant.expires_at);
        if expires <= now {
            return Err(failure(
                FailureCategory::Unauthorized,
                FailureReason::GrantExpired,
            ));
        }
        self.verify(
            &principal,
            &identity,
            &url,
            &secret,
            &box_,
            cancellation.clone(),
        )
        .await?;
        let permit = self
            .deps
            .authorization
            .check(principal.clone(), cancellation.clone())
            .await?;
        self.require_active(&cancellation)?;
        let confirmed = (self.deps.clock)();
        if permit.cancellation.is_cancelled()
            || permit.expires_at <= confirmed
            || expires <= confirmed
        {
            return Err(failure(
                FailureCategory::Unauthorized,
                FailureReason::GrantExpired,
            ));
        }
        let fingerprint = box_.fingerprint(&secret);
        let encrypted = box_.encrypt(&secret).map_err(|_| secure_storage())?;
        let name = input.name.as_str();
        let replayable = identity::replayable(input.name);
        let scope_text = utf8(&identity.hash)?;
        let id = identity.id.clone();
        let scope = identity.hash.clone();
        let clock = self.deps.clock.clone();
        let refused = Arc::new(Mutex::new(None));
        let outcome = refused.clone();
        let _dispatch = if replay.is_some() {
            Some(self.dispatch_gate.lock().await)
        } else {
            None
        };
        let history = self.history(&id)?;
        let settled = self
            .deps
            .store
            .submit(move |tx| {
                let old = tx.get::<SubscriptionTable>(&tuple_key(&[KeyPart::String(&id)]))?;
                if old.as_ref().is_some_and(|row| row.identity_hash != scope) {
                    return Err(tx.reject(ycoding_store::Error::Rejected(
                        "MCP Events subscription identity mismatch",
                    )));
                }
                if old.as_ref().is_some_and(|row| row.disabled != 0) {
                    return Err(refuse(tx, &outcome, authorization_unavailable()));
                }
                let rotated = old.as_ref().is_some_and(|old| {
                    old.secret_fingerprint.as_str() != Some(fingerprint.as_str())
                });
                let previous = if rotated {
                    old.as_ref().map(|row| row.secret_ciphertext.clone())
                } else {
                    old.as_ref()
                        .and_then(|row| row.previous_secret_ciphertext.clone())
                };
                let previous_until = if rotated {
                    Some(confirmed.saturating_add(120_000))
                } else {
                    old.as_ref().and_then(|row| row.previous_secret_until)
                };
                let expires_at = expires.min(permit.expires_at);
                let pruned = old.as_ref().map_or(0, |row| row.pruned_through);
                SubscriptionTable::put(
                    tx,
                    &ycoding_store::mcp_events::Subscription {
                        id: id.clone(),
                        identity_hash: scope,
                        owner_id: principal.owner_id,
                        device_id: principal.device_id,
                        client_id: principal.client_id,
                        grant_id: principal.grant_id,
                        epoch: principal.epoch,
                        name: name.into(),
                        session_id: input.arguments.session_id.into_lossless(),
                        include_descendants: i64::from(input.arguments.include_descendants),
                        callback_url: input.delivery.url,
                        secret_ciphertext: encrypted.into(),
                        secret_fingerprint: fingerprint.into(),
                        previous_secret_ciphertext: previous,
                        previous_secret_until: previous_until,
                        expires_at,
                        disabled: 0,
                        pruned_through: pruned,
                        time_created: old.as_ref().map_or(now, |row| row.time_created),
                        time_updated: confirmed,
                    },
                )?;
                if let Some(after) = replay {
                    delivery::replay(tx, &history, after, confirmed)?;
                }
                let watermark = delivery::watermark(tx, &history, pruned)?;
                let refresh_before = match timestamp(expires_at) {
                    Ok(value) => value,
                    Err(failure) => return Err(refuse(tx, &outcome, failure)),
                };
                let cursor = if replayable {
                    let Some(cursor) = box_.encode_cursor(&scope_text, watermark) else {
                        return Err(refuse(tx, &outcome, invalid_cursor()));
                    };
                    Some(cursor.into())
                } else {
                    None
                };
                if expires_at <= clock() {
                    return Err(refuse(
                        tx,
                        &outcome,
                        failure(FailureCategory::Unauthorized, FailureReason::GrantExpired),
                    ));
                }
                if permit.cancellation.is_cancelled() {
                    return Err(refuse(tx, &outcome, authorization_unavailable()));
                }
                Ok(Subscription {
                    id,
                    refresh_before: Some(refresh_before.into()),
                    cursor,
                    truncated: replay.is_some_and(|cursor| cursor < pruned),
                })
            })
            .map_err(storage)?
            .await;
        if settled.is_ok() && replay.is_some() {
            self.delivery_wake.wake();
        }
        settled.map_err(|error| {
            refused
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
                .unwrap_or_else(|| storage(error))
        })
    }

    async fn verify(
        &self,
        principal: &Principal,
        identity: &identity::Identity,
        url: &str,
        secret: &[u8],
        box_: &secret_box::SecretBox,
        cancellation: Cancellation,
    ) -> Result<(), Failure> {
        let cache = ObjectEncoder::new()
            .field("principal", principal)
            .field("url", url)
            .finish();
        let cache = format!(
            "{}:{}",
            box_.fingerprint(identity::canonical_json(&cache).as_bytes()),
            box_.fingerprint(secret)
        );
        let now = (self.deps.clock)();
        {
            let mut verified = self
                .verified
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            verified.retain(|_, expires| *expires > now);
            if verified.get(&cache).is_some_and(|expires| *expires > now) {
                return Ok(());
            }
        }
        let challenge = crate::resources::mcp::skills::encode_base64(
            &crate::platform::random::<24>().map_err(|_| unavailable())?,
            true,
        );
        let body = ycoding_schema::stringify_json(
            &ObjectEncoder::new()
                .field("type", "verification")
                .field("challenge", challenge.as_str())
                .finish(),
        );
        let id = random_id("msg_verification_")?;
        let timestamp = now / 1000;
        let response = self
            .send(
                HttpRequest {
                    url: url.to_owned(),
                    body: body.clone(),
                    headers: delivery::headers(
                        &utf8(&id)?,
                        timestamp,
                        &body,
                        &[secret],
                        &utf8(&identity.id)?,
                    ),
                    timeout_ms: 10_000,
                },
                cancellation.clone(),
                None,
            )
            .await?;
        if !(200..300).contains(&response.status) {
            return Err(failure(
                FailureCategory::CallbackEndpoint,
                FailureReason::ChallengeFailed,
            ));
        }
        let parsed = ycoding_schema::parse_json(&response.body).ok();
        let actual = parsed
            .as_ref()
            .and_then(|value| match value {
                JsonValue::Object(object) => object.get(&"challenge".into()),
                _ => None,
            })
            .and_then(|value| match value {
                JsonValue::String(value) => value.as_str(),
                _ => None,
            })
            .ok_or_else(|| {
                failure(
                    FailureCategory::CallbackEndpoint,
                    FailureReason::ChallengeFailed,
                )
            })?;
        let comparison = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, challenge.as_bytes());
        let expected = ring::hmac::sign(&comparison, challenge.as_bytes());
        if actual.len() != challenge.len()
            || ring::hmac::verify(&comparison, actual.as_bytes(), expected.as_ref()).is_err()
        {
            return Err(failure(
                FailureCategory::CallbackEndpoint,
                FailureReason::ChallengeFailed,
            ));
        }
        self.require_active(&cancellation)?;
        self.verified
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(cache, now.saturating_add(300_000));
        Ok(())
    }

    pub async fn unsubscribe(
        &self,
        context: RequestContext,
        input: Unsubscribe,
        cancellation: Cancellation,
    ) -> Result<(), Failure> {
        let _mutation = self.mutations.lock().await;
        self.require_active(&cancellation)?;
        let context = RequestContext::decode(&context.encode()).map_err(|_| {
            failure(
                FailureCategory::Unauthorized,
                FailureReason::UnauthorizedPrincipal,
            )
        })?;
        let input = Unsubscribe::decode(&input.encode()).map_err(|_| {
            failure(
                FailureCategory::InvalidParams,
                FailureReason::InvalidArguments,
            )
        })?;
        if !self
            .deps
            .authorization
            .capabilities(cancellation.clone())
            .await?
        {
            return Err(authorization_unavailable());
        }
        let grant = self
            .deps
            .authorization
            .resolve(context.clone(), cancellation.clone())
            .await?;
        if grant.expires_at <= (self.deps.clock)() {
            return Err(failure(
                FailureCategory::Unauthorized,
                FailureReason::GrantExpired,
            ));
        }
        let principal = Principal {
            owner_id: context.principal.owner_id,
            device_id: context.principal.device_id,
            client_id: context.principal.client_id,
            grant_id: grant.grant_id,
            epoch: context.epoch,
        };
        let id = identity::subscription(
            &principal,
            &input.delivery.url,
            input.name,
            &input.arguments,
        )
        .id;
        let handoff = self.handoff.lock().await;
        self.abort_subscription(&id);
        let now = (self.deps.clock)();
        let saved = id.clone();
        self.deps
            .store
            .submit(move |tx| {
                let key = tuple_key(&[KeyPart::String(&saved)]);
                if let Some(mut row) = tx.get::<SubscriptionTable>(&key)? {
                    row.disabled = 1;
                    row.time_updated = now;
                    SubscriptionTable::put(tx, &row)?;
                }
                Ok(())
            })
            .map_err(storage)?
            .await
            .map_err(storage)?;
        drop(handoff);
        let mut after = None;
        loop {
            let prefix = tuple_key(&[KeyPart::String(&id)]);
            let page = crate::skip::index_page::<OutboxTable>(
                &self.deps.store.snapshot().map_err(storage)?,
                "mcp_event_outbox_subscription_seq_idx",
                IndexQuery {
                    lower: Bound::Unbounded,
                    upper: Bound::Unbounded,
                    prefix: Some(&prefix),
                    order: IndexOrder::Ascending,
                    after: after.as_ref(),
                    limit: 100,
                },
                "MCP Events unsubscribe",
            )
            .map_err(storage)?;
            after = page.next;
            let rows = page.records;
            self.deps
                .store
                .submit(move |tx| {
                    for entry in rows {
                        if let Some(mut row) =
                            tx.get::<OutboxTable>(&OutboxTable::primary_key(&entry))?
                        {
                            row.dead = 1;
                            OutboxTable::put(tx, &row)?;
                        }
                    }
                    Ok(())
                })
                .map_err(storage)?
                .await
                .map_err(storage)?;
            self.delivery_wake.wake();
            if after.is_none() {
                break;
            }
            crate::exec::yield_now().await;
        }
        Ok(())
    }

    fn require_active(&self, cancellation: &Cancellation) -> Result<(), Failure> {
        if self.capture_failed.load(Ordering::Acquire) {
            return Err(unavailable());
        }
        if self.stop.is_cancelled() || cancellation.is_cancelled() {
            return Err(authorization_unavailable());
        }
        Ok(())
    }
    fn abort_subscription(&self, id: &LosslessString) {
        if let Some(token) = self
            .inflight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
        {
            token.cancel();
        }
    }
    pub fn close(&self) {
        self.stop.cancel();
        for token in self
            .inflight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
        {
            token.cancel();
        }
    }
    pub async fn shutdown(&self) -> Result<(), Failure> {
        self.close();
        let worker = self
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(worker) = worker {
            worker.await.map_err(|_| unavailable())??;
        }
        Ok(())
    }

    pub fn start(self: &Arc<Self>, feed: Feed) -> Result<(), Failure> {
        let notify = Arc::new(maitake_sync::WaitQueue::new());
        let wake = notify.clone();
        let mut subscriber = feed
            .subscribe_recovery(capture::TYPES, move || wake.wake())
            .map_err(|_| unavailable())?;
        let mut owner = self
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if owner.is_some() {
            return Err(unavailable());
        }
        let weak = Arc::downgrade(self);
        let stop = self.stop.clone();
        let delivery_wake = self.delivery_wake.clone();
        *owner = Some(crate::exec::spawn(async move {
            use futures_util::FutureExt;
            let durable = if let Some(service) = weak.upgrade() {
                if let Err(error) = service.reconcile().await {
                    service.capture_failed.store(true, Ordering::Release);
                    return Err(error);
                }
                match service.ensure_durable_consumer().await {
                    Ok(durable) => durable,
                    Err(error) => {
                        service.capture_failed.store(true, Ordering::Release);
                        return Err(error);
                    }
                }
            } else {
                return Ok(());
            };
            let capture = crate::exec::spawn({
                let weak = weak.clone();
                let stop = stop.clone();
                async move {
                    let _commit_observation = if durable && let Some(service) = weak.upgrade() {
                        let unmatched_fact_commits = AtomicU64::new(0);
                        let weak_notify = Arc::downgrade(&notify);
                        let observer_stop = stop.clone();
                        let observation = service.deps.store.observe_commits(move |tables| {
                            if observer_stop.is_cancelled() {
                                return false;
                            }
                            let Some(notify) = weak_notify.upgrade() else {
                                return false;
                            };
                            if tables.contains(&facts::FactTable::NAME)
                                && (unmatched_fact_commits.fetch_add(1, Ordering::AcqRel) + 1)
                                    .is_multiple_of(UNMATCHED_FACT_WAKE_THRESHOLD)
                            {
                                notify.wake();
                            }
                            true
                        });
                        if let Err(error) = service.drain_durable_facts().await
                            && !service.deps.store.low_on_space()
                        {
                            service.capture_failed.store(true, Ordering::Release);
                            tracing::error!("MCP Events capture is unavailable");
                            return Err(error);
                        }
                        Some(observation)
                    } else {
                        None
                    };
                    loop {
                        let cancelled = stop.cancelled().fuse();
                        let notified = notify.wait().fuse();
                        futures_util::pin_mut!(cancelled, notified);
                        futures_util::select_biased! {
                            _ = cancelled => {
                                if let Some(service) = weak.upgrade() {
                                    service
                                        .consume_live(&mut subscriber, &feed, &notify, durable)
                                        .await?;
                                }
                                return Ok::<_, Failure>(());
                            }
                            _ = notified => {}
                        }
                        let Some(service) = weak.upgrade() else {
                            return Ok(());
                        };
                        if let Err(error) = service
                            .consume_live(&mut subscriber, &feed, &notify, durable)
                            .await
                            && !service.deps.store.low_on_space()
                        {
                            service.capture_failed.store(true, Ordering::Release);
                            tracing::error!("MCP Events capture is unavailable");
                            return Err(error);
                        }
                    }
                }
            });
            let delivery = crate::exec::spawn({
                let weak = weak.clone();
                let stop = stop.clone();
                let wake = delivery_wake;
                async move {
                    loop {
                        if stop.is_cancelled() {
                            return Ok::<_, Failure>(());
                        }
                        let Some(service) = weak.upgrade() else {
                            return Ok(());
                        };
                        let outcome = match service.dispatch_pending(stop.clone()).await {
                            Ok(()) => service.next_delivery_deadline().await,
                            Err(error) => Err(error),
                        };
                        if stop.is_cancelled() {
                            return Ok(());
                        }
                        let failed = outcome.is_err();
                        let old = service.delivery_failed.swap(failed, Ordering::AcqRel);
                        if failed && !old {
                            tracing::error!("MCP Events delivery is unavailable");
                        }
                        let delay = match outcome {
                            Ok(Some(deadline)) => Some(std::time::Duration::from_millis(
                                deadline.saturating_sub((service.deps.clock)()).max(0) as u64,
                            )),
                            Ok(None) => None,
                            Err(_) => Some(std::time::Duration::from_secs(1)),
                        };
                        drop(service);
                        if let Some(delay) = delay {
                            let cancelled = stop.cancelled().fuse();
                            let woken = wake.wait().fuse();
                            let slept = crate::exec::sleep(delay).fuse();
                            futures_util::pin_mut!(cancelled, woken, slept);
                            futures_util::select_biased! {
                                _ = cancelled => return Ok(()),
                                _ = woken => {},
                                _ = slept => {},
                            }
                        } else {
                            let cancelled = stop.cancelled().fuse();
                            let woken = wake.wait().fuse();
                            futures_util::pin_mut!(cancelled, woken);
                            futures_util::select_biased! {
                                _ = cancelled => return Ok(()),
                                _ = woken => {},
                            }
                        }
                    }
                }
            });
            let mut capture = capture.fuse();
            let mut delivery = delivery.fuse();
            futures_util::select! {
                result = capture => {
                    stop.cancel();
                    delivery.await.map_err(|_| unavailable())??;
                    result.map_err(|_| unavailable())?
                }
                result = delivery => {
                    stop.cancel();
                    capture.await.map_err(|_| unavailable())??;
                    result.map_err(|_| unavailable())?
                }
            }
        }));
        Ok(())
    }

    async fn ensure_durable_consumer(&self) -> Result<bool, Failure> {
        let store = self.deps.store.clone();
        match crate::exec::spawn_blocking(move || facts::ensure_consumer(&store, CONSUMER))
            .await
            .map_err(|_| unavailable())?
        {
            Ok(_) => Ok(true),
            Err(ycoding_store::Error::UnregisteredTable(_)) => Ok(false),
            Err(error) => Err(storage(error)),
        }
    }

    async fn drain_durable_facts(&self) -> Result<(), Failure> {
        loop {
            let store = self.deps.store.clone();
            let read = crate::exec::spawn_blocking(move || {
                let snapshot = store.snapshot()?;
                let batch = facts::read_event_batch(&snapshot, CONSUMER, 64)?;
                let floor = if batch.behind_floor {
                    facts::retained_floor(&snapshot)?
                } else {
                    0
                };
                Ok::<_, ycoding_store::Error>((batch, floor))
            })
            .await
            .map_err(|_| unavailable())?;
            let (batch, floor) = match read {
                Ok(value) => value,
                Err(ycoding_store::Error::UnregisteredTable(_)) => return Ok(()),
                Err(error) => return Err(storage(error)),
            };
            if batch.behind_floor {
                tracing::warn!(
                    consumer = CONSUMER,
                    cursor = batch.position.cursor,
                    floor,
                    "MCP Events durable cursor fell behind retained fact floor"
                );
            }
            let target = if batch.behind_floor {
                batch.last_sequence.max(floor)
            } else {
                batch.last_sequence
            };
            if target <= batch.position.cursor {
                return Ok(());
            }
            for (_, event) in batch.events {
                if event
                    .type_
                    .as_str()
                    .is_some_and(|kind| capture::TYPES.contains(&kind))
                {
                    self.capture(EventInput {
                        event_type: event.type_,
                        id: event.id,
                        created: event.created,
                        data: event.data,
                    })
                    .await?;
                }
            }
            let store = self.deps.store.clone();
            match crate::exec::spawn_blocking(move || {
                facts::advance_consumer(&store, CONSUMER, target)
            })
            .await
            .map_err(|_| unavailable())?
            {
                Ok(()) | Err(ycoding_store::Error::UnregisteredTable(_)) => {}
                Err(error) => return Err(storage(error)),
            }
            crate::exec::yield_now().await;
        }
    }

    async fn consume_live(
        &self,
        subscriber: &mut Subscriber,
        feed: &Feed,
        notify: &Arc<maitake_sync::WaitQueue>,
        durable: bool,
    ) -> Result<(), Failure> {
        loop {
            let item = match subscriber.next() {
                Ok(Some(item)) => item,
                Ok(None) => break,
                Err(_) => {
                    tracing::warn!(
                        "MCP Events feed overflowed; resubscribing and draining durable facts"
                    );
                    let wake = notify.clone();
                    *subscriber = feed
                        .subscribe_recovery(capture::TYPES, move || wake.wake())
                        .map_err(|_| unavailable())?;
                    break;
                }
            };
            match &item.payload {
                FeedPayload::Durable(event) if !durable => {
                    self.capture(EventInput {
                        event_type: event.type_.clone(),
                        id: event.id.clone(),
                        created: event.created,
                        data: event.data.clone(),
                    })
                    .await?;
                }
                FeedPayload::Durable(_) => {}
                FeedPayload::Ephemeral(event) => {
                    self.capture(EventInput {
                        event_type: event.data.name().into(),
                        id: event.id.clone(),
                        created: event.created,
                        data: event.data.encode(),
                    })
                    .await?;
                }
            }
        }
        if durable {
            self.drain_durable_facts().await?;
        }
        Ok(())
    }

    pub async fn consume(&self, subscriber: &Subscriber) -> Result<(), Failure> {
        loop {
            let item = match subscriber.next() {
                Ok(Some(item)) => item,
                Ok(None) => return Ok(()),
                Err(_) => {
                    self.capture_failed.store(true, Ordering::Release);
                    return Err(unavailable());
                }
            };
            let input = match &item.payload {
                FeedPayload::Durable(event) => EventInput {
                    event_type: event.type_.clone(),
                    id: event.id.clone(),
                    created: event.created,
                    data: event.data.clone(),
                },
                FeedPayload::Ephemeral(event) => EventInput {
                    event_type: event.data.name().into(),
                    id: event.id.clone(),
                    created: event.created,
                    data: event.data.encode(),
                },
            };
            if let Err(error) = self.capture(input).await {
                self.capture_failed.store(true, Ordering::Release);
                return Err(error);
            }
        }
    }

    async fn send(
        &self,
        request: HttpRequest,
        cancellation: Cancellation,
        authority: Option<Cancellation>,
    ) -> Result<HttpResponse, Failure> {
        let combined = Cancellation::default();
        let authority = authority.unwrap_or_default();
        self.require_active(&cancellation)?;
        if authority.is_cancelled() {
            return Err(failure(
                FailureCategory::Unauthorized,
                FailureReason::GrantRevoked,
            ));
        }
        let timeout = std::time::Duration::from_millis(request.timeout_ms.min(10_000));
        use futures_util::FutureExt;
        let stop = self.stop.cancelled().fuse();
        let cancelled = cancellation.cancelled().fuse();
        let auth = authority.cancelled().fuse();
        let send =
            crate::exec::timeout(timeout, self.deps.transport.send(request, combined.clone()))
                .fuse();
        futures_util::pin_mut!(stop, cancelled, auth, send);
        futures_util::select_biased! {
            _ = stop => {
                combined.cancel();
                Err(authorization_unavailable())
            }
            _ = cancelled => {
                combined.cancel();
                Err(authorization_unavailable())
            }
            _ = auth => {
                combined.cancel();
                Err(failure(FailureCategory::Unauthorized, FailureReason::GrantRevoked))
            }
            result = send => {
                combined.cancel();
                result.map_err(|_| failure(FailureCategory::CallbackEndpoint, FailureReason::Timeout))?
            }
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.stop.cancel();
        if let Some(mut worker) = self
            .worker
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            worker.abort();
        }
    }
}
fn refuse(
    tx: &mut Write<'_>,
    slot: &Mutex<Option<Failure>>,
    failure: Failure,
) -> ycoding_store::Error {
    *slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(failure);
    tx.reject(ycoding_store::Error::Rejected(
        "MCP Events subscription refused",
    ))
}
pub(crate) fn failure(category: FailureCategory, reason: FailureReason) -> Failure {
    Failure { category, reason }
}
pub(crate) fn unavailable() -> Failure {
    failure(
        FailureCategory::Unavailable,
        FailureReason::ServiceUnavailable,
    )
}
pub(crate) fn authorization_unavailable() -> Failure {
    failure(
        FailureCategory::Unavailable,
        FailureReason::AuthorizationUnavailable,
    )
}
fn secure_storage() -> Failure {
    failure(
        FailureCategory::Unavailable,
        FailureReason::SecureStorageUnavailable,
    )
}
fn invalid_cursor() -> Failure {
    failure(FailureCategory::InvalidParams, FailureReason::InvalidCursor)
}
pub(crate) fn storage(_: ycoding_store::Error) -> Failure {
    unavailable()
}
pub(crate) fn utf8(value: &LosslessString) -> Result<String, Failure> {
    value.to_utf8().map_err(|_| unavailable())
}
pub(crate) fn random_id(prefix: &str) -> Result<LosslessString, Failure> {
    Ok(format!(
        "{prefix}{}",
        crate::platform::random::<16>()
            .map_err(|_| unavailable())?
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    )
    .into())
}
pub(crate) fn timestamp(value: i64) -> Result<String, Failure> {
    chrono::DateTime::from_timestamp_millis(value)
        .map(|date| date.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .ok_or_else(unavailable)
}
