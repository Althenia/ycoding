use super::Context;
use crate::{
    process::guardrails::{self, Guardrails, Input, Reservation},
    tools::{
        code_mode::Cancellation,
        policy::permissions::{self, Permissions},
        registry::Failure,
    },
};
use futures_util::FutureExt;
use ycoding_schema::{JsonObject, LosslessString, agent, permission, session};

pub struct DirectLeaf {
    pub session_id: session::Id,
    pub agent: agent::Id,
    pub invocation_id: LosslessString,
    pub cancellation: Cancellation,
}

impl DirectLeaf {
    pub fn cue_profile(self, current: super::CurrentCheck) -> Context {
        let source = Identity::from(&self).source;
        Context {
            session_id: self.session_id,
            agent: self.agent,
            history: Default::default(),
            source,
            invocation_id: self.invocation_id,
            current: Some(current),
            invocation_settled: None,
            progress: None,
            cancellation: self.cancellation,
            attribution: crate::session::usage_attribution::Attribution::Unanchored,
        }
    }
}

struct Identity<'a> {
    provider: Option<crate::tools::builtin::antigravity::acp::Launch>,
    session: &'a session::Id,
    agent: &'a agent::Id,
    holder: &'a LosslessString,
    source: ycoding_schema::tool_invocation::Source,
    cancellation: &'a Cancellation,
    current: Option<&'a super::CurrentCheck>,
}

impl<'a> From<&'a Context> for Identity<'a> {
    fn from(context: &'a Context) -> Self {
        Self {
            provider: None,
            session: &context.session_id,
            agent: &context.agent,
            holder: context.invocation_id(),
            source: context.source.clone(),
            cancellation: &context.cancellation,
            current: context.current.as_ref(),
        }
    }
}

impl<'a> From<&'a DirectLeaf> for Identity<'a> {
    fn from(context: &'a DirectLeaf) -> Self {
        Self {
            provider: None,
            session: &context.session_id,
            agent: &context.agent,
            holder: &context.invocation_id,
            source: ycoding_schema::tool_invocation::Source::External(
                ycoding_schema::tool_invocation::ExternalSource {
                    invocation_id: context.invocation_id.clone(),
                },
            ),
            cancellation: &context.cancellation,
            current: None,
        }
    }
}

#[derive(Clone)]
pub struct LeafPolicy {
    pub permissions: Permissions,
    pub guardrails: Guardrails,
}

impl LeafPolicy {
    pub(crate) async fn permitted(&self, context: &Context, action: &str, resource: &str) -> bool {
        use crate::tools::policy::Effect;
        let policy = self.clone();
        let context = context.clone();
        let action = action.to_owned();
        let resource = LosslessString::from(resource);
        crate::exec::spawn_read_blocking(move || {
            !context.cancellation.is_cancelled()
                && matches!(
                    policy.permissions.evaluate_effective(
                        &context.session_id,
                        Some(&context.agent),
                        &action.as_str().into(),
                        &resource,
                    ),
                    Ok(Effect::Allow | Effect::Ask)
                )
                && policy
                    .guardrails
                    .evaluate(&Input {
                        session_id: context.session_id,
                        action,
                        resources: vec![resource],
                        metadata: None,
                        skip_review: false,
                        holder: Some(context.invocation_id),
                        source: Some(context.source),
                    })
                    .is_ok_and(|evaluation| evaluation.effect != Effect::Deny)
        })
        .await
        .unwrap_or(false)
    }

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

    pub(crate) async fn assert_launch(
        &self,
        context: &Context,
        resources: Vec<LosslessString>,
        provider: Option<crate::tools::builtin::antigravity::acp::Launch>,
    ) -> Result<(), Failure> {
        let identity = Identity {
            provider,
            ..context.into()
        };
        self.permission(identity, "shell", resources.clone(), resources, None, true)
            .await?
            .map_err(|error| Failure::message(format!("Permission rejected: {error:?}")))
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
        if let Some(current) = identity.current
            && current().await.is_err()
        {
            return Err(Failure::Cancelled);
        }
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
            source: Some(identity.source.clone()),
            escalation: None,
            coordination_escalation: None,
            root_session_id: None,
            created: None,
        };
        let result = futures_util::select! {
            result = self.permissions.assert_with_review(request, Some(identity.agent.clone()), consume_review,identity.provider).fuse() => Ok(result),
            _ = identity.cancellation.cancelled().fuse() => Err(Failure::Cancelled),
        }?;
        if let Some(current) = identity.current
            && current().await.is_err()
        {
            return Err(Failure::Cancelled);
        }
        ycoding_store::analytics::operations::record(
            ycoding_store::analytics::operations::Metric::AutonomyDecision,
            1,
            if result.is_ok() {
                ycoding_store::analytics::operations::Outcome::Ok
            } else {
                ycoding_store::analytics::operations::Outcome::Failed
            },
        );
        Ok(result)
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
        if let Some(current) = identity.current
            && current().await.is_err()
        {
            return Err(Failure::Cancelled);
        }
        let guardrails = self.guardrails.clone();
        let input = Input {
            session_id: identity.session.clone(),
            action: action.into(),
            resources,
            metadata,
            skip_review,
            holder: Some(identity.holder.clone()),
            source: Some(identity.source.clone()),
        };
        let admission = match crate::exec::spawn_blocking(move || guardrails.assert(input))
            .await
            .map_err(|_| Failure::message("Session guardrail check stopped"))?
        {
            Ok(admission) => admission,
            Err(error) => {
                ycoding_store::analytics::operations::record(
                    ycoding_store::analytics::operations::Metric::AutonomyDecision,
                    1,
                    ycoding_store::analytics::operations::Outcome::Failed,
                );
                return Ok(Err(error));
            }
        };
        if let Some(wait) = admission.wait {
            let result = futures_util::select! {
                result = wait.fuse() => result.map_err(|_| Failure::Cancelled),
                _ = identity.cancellation.cancelled().fuse() => Err(Failure::Cancelled),
            }?;
            if let Some(current) = identity.current
                && current().await.is_err()
            {
                return Err(Failure::Cancelled);
            }
            ycoding_store::analytics::operations::record(
                ycoding_store::analytics::operations::Metric::AutonomyDecision,
                1,
                if result.is_ok() {
                    ycoding_store::analytics::operations::Outcome::Ok
                } else {
                    ycoding_store::analytics::operations::Outcome::Failed
                },
            );
            return Ok(result);
        }
        let result = admission
            .reservation
            .map(Ok)
            .ok_or_else(|| Failure::Defect("Guardrail admission has no reservation".into()));
        ycoding_store::analytics::operations::record(
            ycoding_store::analytics::operations::Metric::AutonomyDecision,
            1,
            if result.is_ok() {
                ycoding_store::analytics::operations::Outcome::Ok
            } else {
                ycoding_store::analytics::operations::Outcome::Failed
            },
        );
        result
    }
}
