use super::{Control, Credentials, Peer, mcp::Lease};
use futures_util::FutureExt as _;
use std::{
    cell::Cell,
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};
use ycoding_core::{
    mcp_events::{
        Authorization, Cancellation, Grant, Permit, ResultFuture,
        authorization::{self, Http},
    },
    tools::context::CurrentCheck,
    ycoding_schema::{
        DomainEncode, JsonValue, LosslessString, ObjectEncoder,
        mcp_events::{Failure, FailureCategory, FailureReason, Principal, RequestContext},
        parse_json, stringify_json,
    },
};

pub type LeaseAuthority = Arc<dyn Fn(Option<&str>) -> Option<Lease> + Send + Sync>;

pub struct Dependencies {
    pub credentials: Arc<dyn Credentials>,
    pub lease: LeaseAuthority,
    pub http: Arc<dyn Http>,
    pub clock: Arc<dyn Fn() -> i64 + Send + Sync>,
}
pub struct Authorizer {
    deps: Option<Dependencies>,
    native: NativeRegistry,
}

#[derive(Clone, Default)]
pub struct NativeRegistry(Arc<NativeState>);

#[derive(Default)]
struct NativeState {
    entries: Mutex<BTreeMap<String, NativeEntry>>,
    next: AtomicU64,
}

#[derive(Clone)]
struct NativeEntry {
    serial: u64,
    principal: ycoding_core::ycoding_schema::mcp_events::ContextPrincipal,
    grant_id: LosslessString,
    current: CurrentCheck,
    target_current: CurrentCheck,
    cancellation: Cancellation,
}

pub struct NativeInput {
    pub owner_id: LosslessString,
    pub device_id: LosslessString,
    pub current: CurrentCheck,
    pub target_current: CurrentCheck,
    pub cancellation: Cancellation,
}

pub struct NativeRegistration {
    registry: NativeRegistry,
    serial: u64,
    context: ycoding_core::ycoding_schema::mcp_events::ContextPrincipal,
    epoch: LosslessString,
}

thread_local! {
    static NATIVE_REQUEST: Cell<bool> = const { Cell::new(false) };
}

struct NativeScope<F> {
    future: F,
}

impl<F: Future> Future for NativeScope<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        struct Reset(bool);
        impl Drop for Reset {
            fn drop(&mut self) {
                NATIVE_REQUEST.set(self.0);
            }
        }
        let previous = NATIVE_REQUEST.replace(true);
        let _reset = Reset(previous);
        let future = unsafe { self.map_unchecked_mut(|this| &mut this.future) };
        future.poll(cx)
    }
}
enum Reply {
    Supported,
    Unsupported,
    Grant(Grant),
}
impl Authorizer {
    pub fn new(deps: Dependencies) -> Self {
        Self {
            deps: Some(deps),
            native: NativeRegistry::default(),
        }
    }

    pub fn native_only() -> Self {
        Self {
            deps: None,
            native: NativeRegistry::default(),
        }
    }

    pub fn native(&self) -> NativeRegistry {
        self.native.clone()
    }
    pub fn production(control: Control) -> Result<Self, Failure> {
        Ok(Self::new(Dependencies {
            credentials: Arc::new(control.device().clone()),
            lease: Arc::new(|_| None),
            http: Arc::new(authorization::RelayHttp::new()?),
            clock: Arc::new(crate::ids::now_millis),
        }))
    }

    async fn request(
        &self,
        action: &str,
        context: Option<&RequestContext>,
        principal: Option<&Principal>,
        cancellation: Cancellation,
    ) -> Result<Reply, Failure> {
        let deps = self.deps.as_ref().ok_or_else(unavailable)?;
        if cancellation.is_cancelled() {
            return Err(unavailable());
        }
        let epoch = context
            .map(|value| &value.epoch)
            .or_else(|| principal.map(|value| &value.epoch));
        let epoch = epoch
            .map(|epoch| epoch.as_str().ok_or_else(unauthorized))
            .transpose()?;
        if epoch.is_some_and(|epoch| !super::mcp::stable_id(epoch)) {
            return Err(unauthorized());
        }
        let lease = (deps.lease)(epoch).ok_or_else(|| {
            if (deps.lease)(None).is_some() {
                unauthorized()
            } else {
                unavailable()
            }
        })?;
        let (bound, authority) = lease.authority(epoch).ok_or_else(unavailable)?;
        let work = async {
            let enrolled = deps
                .credentials
                .enrolled()
                .await
                .map_err(|_| unavailable())?;
            let credential = deps
                .credentials
                .access()
                .await
                .map_err(|_| unauthorized())?;
            let peer = Peer::authenticate(&enrolled, &credential, (deps.clock)())
                .map_err(|_| unauthorized())?;
            if !peer.authorized()
                || peer.device() != bound.device()
                || peer.mcp_resource() != bound.mcp_resource()
                || !super::mcp::stable_id(peer.device())
            {
                return Err(unauthorized());
            }
            let supplied = context
                .map(|context| context.principal.clone())
                .or_else(|| principal.map(Principal::context));
            if let Some(supplied) = &supplied
                && (supplied.device_id.as_str() != Some(peer.device())
                    || !valid_id(&supplied.owner_id)
                    || !valid_id(&supplied.device_id)
                    || supplied.client_id.is_empty()
                    || supplied.client_id.len() > 2048
                    || supplied
                        .client_id
                        .code_units()
                        .any(|unit| matches!(unit, 0 | 10 | 13)))
            {
                return Err(unauthorized());
            }
            let mut body = ObjectEncoder::new().field("action", action);
            if let Some(context) = context {
                if !valid_id(&context.request_id) {
                    return Err(unauthorized());
                }
                body = body
                    .field("requestID", &context.request_id)
                    .field("principal", &context.principal)
                    .field("epoch", &context.epoch);
            }
            if let Some(principal) = principal {
                if !valid_id(&principal.grant_id) {
                    return Err(unauthorized());
                }
                body = body
                    .field("grantID", &principal.grant_id)
                    .field("principal", &principal.context())
                    .field("epoch", &principal.epoch);
            }
            let mut url = url::Url::parse(&peer.mcp_resource()).map_err(|_| unavailable())?;
            url.set_path(&format!(
                "/api/devices/{}/mcp/events/authorize",
                peer.device()
            ));
            let combined = Cancellation::default();
            let response = {
                let mut cancel = std::pin::pin!(cancellation.cancelled().fuse());
                let mut auth = std::pin::pin!(authority.cancelled().fuse());
                let mut req = std::pin::pin!(
                    ycoding_core::exec::timeout(
                        Duration::from_secs(10),
                        deps.http.post(
                            authorization::Request {
                                url: url.to_string(),
                                bearer: credential.token.clone(),
                                body: stringify_json(&body.finish()),
                            },
                            combined.clone(),
                        ),
                    )
                    .fuse()
                );
                futures_util::select_biased! {
                    _ = cancel => {
                        combined.cancel();
                        return Err(unavailable());
                    }
                    _ = auth => {
                        combined.cancel();
                        return Err(unauthorized());
                    }
                    response = req => {
                        combined.cancel();
                        response.map_err(|_| unavailable())??
                    }
                }
            };
            if cancellation.is_cancelled()
                || authority.is_cancelled()
                || lease.authority(epoch).is_none()
            {
                return Err(unauthorized());
            }
            let current = deps
                .credentials
                .enrolled()
                .await
                .map_err(|_| unavailable())?;
            if cancellation.is_cancelled()
                || authority.is_cancelled()
                || lease.authority(epoch).is_none()
                || (deps.lease)(epoch).is_none()
            {
                return Err(unauthorized());
            }
            if Peer::authenticate(&current, &credential, (deps.clock)()).is_err() {
                return Err(unavailable());
            }
            if action == "capabilities" && response.status == 404 {
                return Ok(Reply::Unsupported);
            }
            if matches!(response.status, 401 | 403) {
                return Err(unauthorized());
            }
            if response.status != 200 || response.body.len() > 8192 {
                return Err(unavailable());
            }
            let JsonValue::Object(value) = parse_json(&response.body).map_err(|_| unavailable())?
            else {
                return Err(unavailable());
            };
            let get = |key: &str| value.get(&key.into());
            if get("action") != Some(&action.encode()) {
                return Err(unavailable());
            }
            if action == "capabilities" {
                if value.len() != 2 || get("supported") != Some(&JsonValue::Bool(true)) {
                    return Err(unavailable());
                }
                return Ok(Reply::Supported);
            }
            if get("authorized") == Some(&JsonValue::Bool(false)) {
                if value.len() != 3 {
                    return Err(unavailable());
                }
                return Err(match get("reason") {
                    Some(JsonValue::String(reason))
                        if matches!(
                            reason.as_str(),
                            Some("unauthorized" | "forbidden" | "not_found")
                        ) =>
                    {
                        unauthorized()
                    }
                    Some(JsonValue::String(reason)) if reason.as_str() == Some("unavailable") => {
                        unavailable()
                    }
                    _ => unavailable(),
                });
            }
            if get("authorized") != Some(&JsonValue::Bool(true)) || value.len() != 4 {
                return Err(unavailable());
            }
            let Some(JsonValue::String(grant)) = get("grantID") else {
                return Err(unavailable());
            };
            if !valid_id(grant) {
                return Err(unavailable());
            }
            let Some(JsonValue::Number(expires)) = get("expiresAt") else {
                return Err(unavailable());
            };
            if !expires.is_finite()
                || expires.fract() != 0.0
                || *expires <= 0.0
                || *expires > 9_007_199_254_740_991.0
                || (*expires as i64) <= (deps.clock)()
            {
                return Err(unavailable());
            }
            if principal.is_some_and(|principal| principal.grant_id != *grant) {
                return Err(unauthorized());
            }
            Ok(Reply::Grant(Grant {
                grant_id: grant.clone(),
                expires_at: *expires as i64,
            }))
        };
        let mut cancel = std::pin::pin!(cancellation.cancelled().fuse());
        let mut auth = std::pin::pin!(authority.cancelled().fuse());
        let mut run =
            std::pin::pin!(ycoding_core::exec::timeout(Duration::from_secs(10), work).fuse());
        futures_util::select_biased! {
            _ = cancel => Err(unavailable()),
            _ = auth => Err(unauthorized()),
            result = run => result.map_err(|_| unavailable())?,
        }
    }
}

impl NativeRegistry {
    pub async fn scope<F: std::future::Future>(&self, future: F) -> F::Output {
        NativeScope { future }.await
    }

    pub fn register(&self, input: NativeInput) -> Result<NativeRegistration, Failure> {
        if !valid_native_id(&input.owner_id) || !valid_native_id(&input.device_id) {
            return Err(unauthorized());
        }
        let serial = self.0.next.fetch_add(1, Ordering::Relaxed);
        let nonce = crate::ids::prefixed("mne_").map_err(|_| unavailable())?;
        let nonce = nonce.as_str().ok_or_else(unavailable)?;
        let principal = ycoding_core::ycoding_schema::mcp_events::ContextPrincipal {
            owner_id: input.owner_id,
            device_id: input.device_id,
            client_id: format!("native-client-{nonce}").into(),
        };
        let grant_id: LosslessString = format!("native-grant-{nonce}").into();
        let epoch: LosslessString = format!("native-epoch-{nonce}").into();
        self.0
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(
                epoch.as_str().ok_or_else(unavailable)?.to_owned(),
                NativeEntry {
                    serial,
                    principal: principal.clone(),
                    grant_id: grant_id.clone(),
                    current: input.current,
                    target_current: input.target_current,
                    cancellation: input.cancellation,
                },
            );
        Ok(NativeRegistration {
            registry: self.clone(),
            serial,
            context: principal,
            epoch,
        })
    }

    async fn capable(&self, cancellation: &Cancellation) -> bool {
        if cancellation.is_cancelled() {
            return false;
        }
        let entries = self
            .0
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .values()
            .cloned()
            .collect::<Vec<_>>();
        for entry in entries {
            if !entry.cancellation.is_cancelled() && (entry.current)().await.is_ok() {
                return true;
            }
        }
        false
    }

    fn entry(&self, epoch: &LosslessString) -> Option<NativeEntry> {
        self.0
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(epoch.as_str()?)
            .cloned()
    }

    async fn resolve(
        &self,
        context: &RequestContext,
        cancellation: &Cancellation,
    ) -> Option<Result<Grant, Failure>> {
        if !native_epoch(&context.epoch) {
            return None;
        }
        let result = async {
            let entry = self.entry(&context.epoch).ok_or_else(unauthorized)?;
            if entry.principal != context.principal
                || entry.cancellation.is_cancelled()
                || cancellation.is_cancelled()
            {
                return Err(unauthorized());
            }
            (entry.current)().await.map_err(|_| unauthorized())?;
            Ok(Grant {
                grant_id: entry.grant_id,
                expires_at: 9_007_199_254_740_991,
            })
        }
        .await;
        Some(result)
    }

    async fn check(
        &self,
        principal: &Principal,
        cancellation: &Cancellation,
    ) -> Option<Result<Permit, Failure>> {
        if !native_epoch(&principal.epoch) {
            return None;
        }
        let result = async {
            let entry = self.entry(&principal.epoch).ok_or_else(unauthorized)?;
            if entry.principal != principal.context()
                || entry.grant_id != principal.grant_id
                || entry.cancellation.is_cancelled()
                || cancellation.is_cancelled()
            {
                return Err(unauthorized());
            }
            (entry.current)().await.map_err(|_| unauthorized())?;
            (entry.target_current)()
                .await
                .map_err(|_| scope_mismatch())?;
            Ok(Permit {
                expires_at: 9_007_199_254_740_991,
                cancellation: entry.cancellation,
            })
        }
        .await;
        Some(result)
    }
}

impl NativeRegistration {
    pub fn context(&self, request_id: LosslessString) -> Result<RequestContext, Failure> {
        if request_id.is_empty() || request_id.len() > 256 {
            return Err(unauthorized());
        }
        Ok(RequestContext {
            request_id,
            principal: self.context.clone(),
            epoch: self.epoch.clone(),
        })
    }
}

impl Drop for NativeRegistration {
    fn drop(&mut self) {
        let Some(epoch) = self.epoch.as_str() else {
            return;
        };
        let mut entries = self
            .registry
            .0
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if entries
            .get(epoch)
            .is_some_and(|entry| entry.serial == self.serial)
        {
            entries.remove(epoch);
        }
    }
}

impl Authorization for Authorizer {
    fn capabilities(&self, cancellation: Cancellation) -> ResultFuture<'_, bool> {
        Box::pin(async move {
            if NATIVE_REQUEST.get() {
                return Ok(self.native.capable(&cancellation).await);
            }
            if self
                .deps
                .as_ref()
                .is_none_or(|deps| (deps.lease)(None).is_none())
            {
                return Ok(false);
            }
            self.request("capabilities", None, None, cancellation)
                .await
                .map(|reply| matches!(reply, Reply::Supported))
        })
    }
    fn resolve(
        &self,
        context: RequestContext,
        cancellation: Cancellation,
    ) -> ResultFuture<'_, Grant> {
        Box::pin(async move {
            if let Some(result) = self.native.resolve(&context, &cancellation).await {
                return result;
            }
            let Reply::Grant(grant) = self
                .request("resolve", Some(&context), None, cancellation)
                .await?
            else {
                return Err(unavailable());
            };
            Ok(grant)
        })
    }
    fn check(&self, principal: Principal, cancellation: Cancellation) -> ResultFuture<'_, Permit> {
        Box::pin(async move {
            if let Some(result) = self.native.check(&principal, &cancellation).await {
                return result;
            }
            let Reply::Grant(grant) = self
                .request("check", None, Some(&principal), cancellation)
                .await?
            else {
                return Err(unavailable());
            };
            let epoch = principal.epoch.as_str().ok_or_else(unauthorized)?;
            let deps = self.deps.as_ref().ok_or_else(unavailable)?;
            let lease = (deps.lease)(Some(epoch)).ok_or_else(unavailable)?;
            let (_, cancellation) = lease.authority(Some(epoch)).ok_or_else(unavailable)?;
            Ok(Permit {
                expires_at: grant.expires_at,
                cancellation,
            })
        })
    }
}

fn native_epoch(value: &LosslessString) -> bool {
    value
        .as_str()
        .is_some_and(|value| value.starts_with("native-epoch-mne_"))
}

fn valid_native_id(value: &LosslessString) -> bool {
    value.as_str().is_some_and(super::mcp::stable_id)
}

fn valid_id(value: &LosslessString) -> bool {
    value.as_str().is_some_and(super::mcp::stable_id)
}
fn unavailable() -> Failure {
    Failure {
        category: FailureCategory::Unavailable,
        reason: FailureReason::AuthorizationUnavailable,
    }
}
fn unauthorized() -> Failure {
    Failure {
        category: FailureCategory::Unauthorized,
        reason: FailureReason::GrantRevoked,
    }
}

fn scope_mismatch() -> Failure {
    Failure {
        category: FailureCategory::Unauthorized,
        reason: FailureReason::PrincipalScopeMismatch,
    }
}
