use crate::connector::mcp_events_authorization::{NativeInput, NativeRegistration, NativeRegistry};
use std::{collections::BTreeMap, sync::Arc};
use ycoding_core::{
    dots::native::direct::{Authority, Grant},
    mcp_events::{Cancellation, Service},
    session::store,
    tools::{context::CurrentCheck, registry},
    ycoding_schema::{LosslessString, mcp_events, session},
};

#[derive(Clone)]
pub struct Runtime {
    service: Arc<Service>,
    registry: NativeRegistry,
    sessions: store::Service,
}

pub struct Connection {
    runtime: Runtime,
    base: async_lock::OnceCell<Arc<NativeRegistration>>,
    targets: maitake_sync::Mutex<BTreeMap<String, Arc<NativeRegistration>>>,
}

impl Runtime {
    pub fn new(service: Arc<Service>, registry: NativeRegistry, sessions: store::Service) -> Self {
        Self {
            service,
            registry,
            sessions,
        }
    }

    pub fn connection(&self) -> Connection {
        Connection {
            runtime: self.clone(),
            base: async_lock::OnceCell::new(),
            targets: maitake_sync::Mutex::new(BTreeMap::new()),
        }
    }
}

impl Connection {
    pub async fn capability(&self, authority: &Authority) -> bool {
        self.base(authority).await.is_ok()
            && self
                .runtime
                .registry
                .scope(self.runtime.service.status())
                .await
    }

    pub async fn list(
        &self,
        authority: &Authority,
    ) -> Result<mcp_events::ListResult, mcp_events::Failure> {
        self.base(authority).await?;
        Ok(self.runtime.service.list())
    }

    pub async fn subscribe(
        &self,
        authority: &Authority,
        input: mcp_events::Subscribe,
    ) -> Result<mcp_events::Subscription, mcp_events::Failure> {
        let registration = self
            .target(authority, &input.arguments.session_id, true)
            .await?;
        self.runtime
            .registry
            .scope(self.runtime.service.subscribe(
                registration.context(request_id()?)?,
                input,
                registration_cancellation(authority)?,
            ))
            .await
    }

    pub async fn unsubscribe(
        &self,
        authority: &Authority,
        input: mcp_events::Unsubscribe,
    ) -> Result<(), mcp_events::Failure> {
        let registration = self
            .target(authority, &input.arguments.session_id, false)
            .await?;
        self.runtime
            .registry
            .scope(self.runtime.service.unsubscribe(
                registration.context(request_id()?)?,
                input,
                registration_cancellation(authority)?,
            ))
            .await
    }

    async fn base(
        &self,
        authority: &Authority,
    ) -> Result<&Arc<NativeRegistration>, mcp_events::Failure> {
        self.base
            .get_or_try_init(|| async {
                let grant = authority.grant(None).await.map_err(|_| unauthorized())?;
                self.register(grant, None)
            })
            .await
    }

    async fn target(
        &self,
        authority: &Authority,
        target: &session::Id,
        validate: bool,
    ) -> Result<Arc<NativeRegistration>, mcp_events::Failure> {
        let key = target.as_lossless().as_str().ok_or_else(unauthorized)?;
        let mut targets = self.targets.lock().await;
        if let Some(registration) = targets.get(key) {
            if validate {
                let grant = authority
                    .grant(Some(target))
                    .await
                    .map_err(|_| unauthorized())?;
                grant
                    .admission()
                    .validate(&self.runtime.sessions, Some(target))
                    .await
                    .map_err(|_| scope_mismatch())?;
            }
            return Ok(registration.clone());
        }
        let grant = authority
            .grant(Some(target))
            .await
            .map_err(|_| unauthorized())?;
        grant
            .admission()
            .validate(&self.runtime.sessions, Some(target))
            .await
            .map_err(|_| scope_mismatch())?;
        let registration = self.register(grant, Some(target.clone()))?;
        targets.insert(key.to_owned(), registration.clone());
        Ok(registration)
    }

    fn register(
        &self,
        grant: Grant,
        target: Option<session::Id>,
    ) -> Result<Arc<NativeRegistration>, mcp_events::Failure> {
        let current = grant.current();
        let target_current = match target {
            Some(target) => {
                let sessions = self.runtime.sessions.clone();
                let admission = grant.admission().clone();
                let current = current.clone();
                Arc::new(move || {
                    let sessions = sessions.clone();
                    let admission = admission.clone();
                    let target = target.clone();
                    let current = current.clone();
                    let future: ycoding_core::tools::context::CurrentFuture =
                        Box::pin(async move {
                            current().await?;
                            admission
                                .validate(&sessions, Some(&target))
                                .await
                                .map_err(|_| registry::Failure::Cancelled)
                        });
                    future
                }) as CurrentCheck
            }
            None => current.clone(),
        };
        let owner_id = opaque("dots-owner-", grant.durable_key(&"mcp-events-owner".into()));
        let device_id = opaque(
            "dots-device-",
            grant.durable_key(&"mcp-events-device".into()),
        );
        self.runtime
            .registry
            .register(NativeInput {
                owner_id,
                device_id,
                current,
                target_current,
                cancellation: grant.cancelled(),
            })
            .map(Arc::new)
    }
}

fn registration_cancellation(authority: &Authority) -> Result<Cancellation, mcp_events::Failure> {
    authority
        .current()
        .map_err(|_| unauthorized())
        .map(|_| authority.cancellation())
}

fn request_id() -> Result<LosslessString, mcp_events::Failure> {
    crate::ids::prefixed("mnr_").map_err(|_| unavailable())
}

fn opaque(prefix: &str, digest: [u8; 32]) -> LosslessString {
    let value = digest[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("{prefix}{value}").into()
}

fn unauthorized() -> mcp_events::Failure {
    mcp_events::Failure {
        category: mcp_events::FailureCategory::Unauthorized,
        reason: mcp_events::FailureReason::GrantRevoked,
    }
}

fn scope_mismatch() -> mcp_events::Failure {
    mcp_events::Failure {
        category: mcp_events::FailureCategory::Unauthorized,
        reason: mcp_events::FailureReason::PrincipalScopeMismatch,
    }
}

fn unavailable() -> mcp_events::Failure {
    mcp_events::Failure {
        category: mcp_events::FailureCategory::Unavailable,
        reason: mcp_events::FailureReason::ServiceUnavailable,
    }
}
