use super::Context;
use crate::{
    process::guardrails::{self, Guardrails, Input, Reservation},
    tools::{
        code_mode::Cancellation,
        policy::permissions::{self, Permissions},
        registry::Failure,
    },
};
use ycoding_schema::{
    JsonObject, LosslessString, agent, guardrail, permission, session, session_message,
};

pub struct DirectLeaf {
    pub session_id: session::Id,
    pub agent: agent::Id,
    pub invocation_id: LosslessString,
    pub cancellation: Cancellation,
}

struct Identity<'a> {
    session: &'a session::Id,
    agent: &'a agent::Id,
    holder: &'a LosslessString,
    message: Option<&'a session_message::Id>,
    cancellation: &'a Cancellation,
}

impl<'a> From<&'a Context> for Identity<'a> {
    fn from(context: &'a Context) -> Self {
        Self {
            session: &context.session_id,
            agent: &context.agent,
            holder: &context.call_id,
            message: Some(&context.message_id),
            cancellation: &context.cancellation,
        }
    }
}

impl<'a> From<&'a DirectLeaf> for Identity<'a> {
    fn from(context: &'a DirectLeaf) -> Self {
        Self {
            session: &context.session_id,
            agent: &context.agent,
            holder: &context.invocation_id,
            message: None,
            cancellation: &context.cancellation,
        }
    }
}

#[derive(Clone)]
pub struct LeafPolicy {
    pub permissions: Permissions,
    pub guardrails: Guardrails,
}

impl LeafPolicy {
    pub async fn assert(
        &self,
        context: &Context,
        action: &str,
        resources: Vec<LosslessString>,
        save: Vec<LosslessString>,
        metadata: Option<JsonObject>,
    ) -> Result<(), Failure> {
        self.assert_with(context, action, resources, save, metadata)
            .await?
            .map_err(|error| Failure::message(format!("Permission rejected: {error:?}")))
    }
    pub async fn assert_with(
        &self,
        context: &Context,
        action: &str,
        resources: Vec<LosslessString>,
        save: Vec<LosslessString>,
        metadata: Option<JsonObject>,
    ) -> Result<Result<(), permissions::Error>, Failure> {
        self.assert_with_review(context, action, resources, save, metadata, true)
            .await
    }

    pub async fn assert_with_review(
        &self,
        context: &Context,
        action: &str,
        resources: Vec<LosslessString>,
        save: Vec<LosslessString>,
        metadata: Option<JsonObject>,
        consume_review: bool,
    ) -> Result<Result<(), permissions::Error>, Failure> {
        self.permission(
            context.into(),
            action,
            resources,
            save,
            metadata,
            consume_review,
        )
        .await
    }

    pub(crate) async fn assert_direct(
        &self,
        context: &DirectLeaf,
        action: &str,
        resources: Vec<LosslessString>,
        save: Vec<LosslessString>,
        metadata: Option<JsonObject>,
    ) -> Result<(), Failure> {
        self.permission(context.into(), action, resources, save, metadata, false)
            .await?
            .map_err(|error| Failure::message(format!("Permission rejected: {error:?}")))
    }

    async fn permission(
        &self,
        identity: Identity<'_>,
        action: &str,
        resources: Vec<LosslessString>,
        save: Vec<LosslessString>,
        metadata: Option<JsonObject>,
        consume_review: bool,
    ) -> Result<Result<(), permissions::Error>, Failure> {
        let request = permission::Request {
            id: permission::Id::new(
                crate::platform::identifier("per_")
                    .map_err(|error| Failure::Defect(error.to_string()))?,
            )
            .map_err(|error| Failure::Defect(error.to_string()))?,
            session_id: identity.session.clone(),
            action: action.into(),
            resources,
            save: Some(save),
            metadata,
            source: identity.message.map(|message| permission::Source {
                message_id: message.as_lossless().clone(),
                call_id: identity.holder.clone(),
            }),
            escalation: None,
            coordination_escalation: None,
        };
        tokio::select! {
            result = self.permissions.assert_with_review(request, Some(identity.agent.clone()), consume_review) => Ok(result),
            _ = identity.cancellation.cancelled() => Err(Failure::Cancelled),
        }
    }
    pub async fn reserve(
        &self,
        context: &Context,
        action: &str,
        resources: Vec<LosslessString>,
        metadata: Option<JsonObject>,
    ) -> Result<Reservation, Failure> {
        self.reserve_with(context, action, resources, metadata, false)
            .await
    }
    pub async fn reserve_with(
        &self,
        context: &Context,
        action: &str,
        resources: Vec<LosslessString>,
        metadata: Option<JsonObject>,
        skip_review: bool,
    ) -> Result<Reservation, Failure> {
        self.admit(context, action, resources, metadata, skip_review)
            .await?
            .map_err(|error| {
                Failure::message(
                    error
                        .review_message()
                        .unwrap_or_else(|| format!("Session guardrail rejected: {error:?}")),
                )
            })
    }
    pub async fn admit(
        &self,
        context: &Context,
        action: &str,
        resources: Vec<LosslessString>,
        metadata: Option<JsonObject>,
        skip_review: bool,
    ) -> Result<Result<Reservation, guardrails::Error>, Failure> {
        self.guardrail(context.into(), action, resources, metadata, skip_review)
            .await
    }

    pub(crate) async fn reserve_direct(
        &self,
        context: &DirectLeaf,
        action: &str,
        resources: Vec<LosslessString>,
        metadata: Option<JsonObject>,
    ) -> Result<Reservation, Failure> {
        self.guardrail(context.into(), action, resources, metadata, false)
            .await?
            .map_err(|error| {
                Failure::message(
                    error
                        .review_message()
                        .unwrap_or_else(|| format!("Session guardrail rejected: {error:?}")),
                )
            })
    }

    async fn guardrail(
        &self,
        identity: Identity<'_>,
        action: &str,
        resources: Vec<LosslessString>,
        metadata: Option<JsonObject>,
        skip_review: bool,
    ) -> Result<Result<Reservation, guardrails::Error>, Failure> {
        let admission = match self.guardrails.assert(Input {
            session_id: identity.session.clone(),
            action: action.into(),
            resources,
            metadata,
            skip_review,
            holder: Some(identity.holder.clone()),
            source: identity.message.map(|message| guardrail::Source {
                message_id: message.clone(),
                call_id: identity.holder.clone(),
            }),
        }) {
            Ok(admission) => admission,
            Err(error) => return Ok(Err(error)),
        };
        if let Some(wait) = admission.wait {
            return tokio::select! {
                result = wait => result.map_err(|_| Failure::Cancelled),
                _ = identity.cancellation.cancelled() => Err(Failure::Cancelled),
            };
        }
        admission
            .reservation
            .map(Ok)
            .ok_or_else(|| Failure::Defect("Guardrail admission has no reservation".into()))
    }
}
