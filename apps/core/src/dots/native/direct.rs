use super::{Configuration, Host, Lifecycle, Pins, Subscription};
use crate::{
    cca::error::{BoxFuture, ExecutorError},
    dots::{Admission, authority::Gate},
    tools::{
        code_mode::Cancellation,
        external::{self, CurrentCheck},
        registry::Failure,
    },
};
use ring::digest;
use std::sync::{Arc, Mutex};
use ycoding_schema::{LosslessString, session, tool_invocation};

fn unavailable() -> ExecutorError {
    ExecutorError::new(-32603, "Direct MCP authority unavailable")
}

struct Inner {
    host: Host,
    expected: Configuration,
    environment_id: String,
    connection_id: LosslessString,
    cancellation: Cancellation,
    subscription: Mutex<Option<Subscription>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
}

#[derive(Clone)]
pub struct Authority(Arc<Inner>);

#[derive(Clone)]
pub struct Grant {
    admission: Admission,
    lifecycle: Lifecycle,
    current: CurrentCheck,
    cancellation: Cancellation,
    principal: Arc<Principal>,
}

struct Principal {
    profile: String,
    credential_id: String,
    account_id: String,
    account_generation: i64,
    environment_id: String,
}

impl Authority {
    pub(crate) fn new(
        host: Host,
        expected: Configuration,
        environment_id: String,
        connection_id: LosslessString,
    ) -> Result<Self, ExecutorError> {
        if connection_id.is_empty() || connection_id.len() > 256 {
            return Err(unavailable());
        }
        let cancellation = Cancellation::default();
        let retired = cancellation.clone();
        let authority = Self(Arc::new(Inner {
            host: host.clone(),
            expected,
            environment_id,
            connection_id,
            cancellation,
            subscription: Mutex::new(None),
        }));
        *authority
            .0
            .subscription
            .lock()
            .unwrap_or_else(|error| error.into_inner()) =
            Some(host.subscribe_configuration(Arc::new(move || retired.cancel())));
        authority.check()?;
        Ok(authority)
    }

    pub fn grant(
        &self,
        target: Option<&session::Id>,
    ) -> BoxFuture<'_, Result<Grant, ExecutorError>> {
        let target = target.cloned();
        Box::pin(async move {
            self.check()?;
            let root = target
                .as_ref()
                .map(|target| self.family_root(target))
                .transpose()?;
            self.granted(root)
        })
    }

    pub fn grant_unresolved_root(
        &self,
        target: &session::Id,
    ) -> BoxFuture<'_, Result<Grant, ExecutorError>> {
        let target = target.clone();
        Box::pin(async move {
            self.check()?;
            self.granted(Some(target))
        })
    }

    pub fn cancellation(&self) -> Cancellation {
        self.0.cancellation.clone()
    }

    pub fn retire(&self) {
        self.0.cancellation.cancel();
    }

    pub fn current(&self) -> Result<(), Failure> {
        self.check().map_err(|_| Failure::Cancelled)
    }

    fn check(&self) -> Result<(), ExecutorError> {
        if self.0.cancellation.is_cancelled()
            || self.0.host.configuration().ok().as_ref() != Some(&self.0.expected)
        {
            self.0.cancellation.cancel();
            return Err(unavailable());
        }
        Ok(())
    }

    fn family_root(&self, target: &session::Id) -> Result<session::Id, ExecutorError> {
        let mut current = target.clone();
        for _ in 0..64 {
            let info = self
                .0
                .host
                .0
                .options
                .sessions
                .get(&current)
                .map_err(|_| unavailable())?
                .ok_or_else(unavailable)?;
            match info.parent_id {
                Some(parent) => current = parent,
                None => return Ok(current),
            }
        }
        Err(unavailable())
    }

    fn granted(&self, root: Option<session::Id>) -> Result<Grant, ExecutorError> {
        let principal = Arc::new(self.principal()?);
        let current_authority = self.clone();
        let current: CurrentCheck = Arc::new(move || {
            let authority = current_authority.clone();
            Box::pin(async move { authority.check().map_err(|_| Failure::Cancelled) })
        });
        let pin_cancellation = self.0.cancellation.clone();
        let pins = self.pins(Arc::new(move || !pin_cancellation.is_cancelled()))?;
        let admission = Admission {
            gate: Gate {
                configuration: self.0.expected.clone(),
                global: self.0.host.0.options.global.clone(),
                pins,
                lifetimes: vec![],
                root,
                source: None,
                current: None,
            },
        };
        Ok(Grant {
            lifecycle: Lifecycle::new(self.0.host.clone(), admission.clone()),
            admission,
            current,
            cancellation: self.0.cancellation.clone(),
            principal,
        })
    }

    fn principal(&self) -> Result<Principal, ExecutorError> {
        let Configuration::Enabled {
            profile,
            credential_id,
            account_id,
            account_generation,
            ..
        } = &self.0.expected
        else {
            return Err(unavailable());
        };
        Ok(Principal {
            profile: profile.clone(),
            credential_id: credential_id.clone(),
            account_id: account_id.clone(),
            account_generation: *account_generation,
            environment_id: self.0.environment_id.clone(),
        })
    }

    fn pins(&self, is_current: Arc<dyn Fn() -> bool + Send + Sync>) -> Result<Pins, ExecutorError> {
        let Configuration::Enabled {
            access_revision,
            profile,
            credential_id,
            account_id,
            account_generation,
        } = &self.0.expected
        else {
            return Err(unavailable());
        };
        Ok(Pins {
            access_revision: *access_revision,
            profile: profile.clone(),
            credential_id: credential_id.clone(),
            account_id: account_id.clone(),
            account_generation: *account_generation,
            environment_id: self.0.environment_id.clone(),
            connection_id: self.0.connection_id.clone(),
            is_current,
        })
    }
}

impl Grant {
    pub fn principal(
        &self,
        invocation_id: &LosslessString,
    ) -> Result<external::Principal, crate::dots::access::Error> {
        Ok(external::Principal::admitted(
            self.source(invocation_id)?,
            self.durable_key(invocation_id),
            self.clone(),
        ))
    }

    pub fn source(
        &self,
        invocation_id: &LosslessString,
    ) -> Result<tool_invocation::ExternalSource, crate::dots::access::Error> {
        if invocation_id.is_empty() || invocation_id.len() > 256 {
            return Err(crate::dots::access::Error::InvalidInput);
        }
        Ok(tool_invocation::ExternalSource {
            invocation_id: invocation_id.clone(),
        })
    }

    pub fn admission(&self) -> &Admission {
        &self.admission
    }

    pub fn lifecycle(&self) -> &Lifecycle {
        &self.lifecycle
    }

    pub fn current(&self) -> CurrentCheck {
        self.current.clone()
    }

    pub fn cancelled(&self) -> Cancellation {
        self.cancellation.clone()
    }

    pub fn durable_key(&self, invocation_id: &LosslessString) -> [u8; 32] {
        let mut value = Vec::new();
        let generation = self.principal.account_generation.to_string();
        let invocation = invocation_id
            .code_units()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        for part in [
            self.principal.profile.as_bytes(),
            self.principal.credential_id.as_bytes(),
            self.principal.account_id.as_bytes(),
            generation.as_bytes(),
            self.principal.environment_id.as_bytes(),
            invocation.as_slice(),
        ] {
            value.extend_from_slice(&(part.len() as u64).to_le_bytes());
            value.extend_from_slice(part);
        }
        let digest = digest::digest(&digest::SHA256, &value);
        let mut key = [0u8; 32];
        key.copy_from_slice(digest.as_ref());
        key
    }
}
