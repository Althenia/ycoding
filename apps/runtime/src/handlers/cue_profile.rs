use super::{Failure, Invocation, convert, ids, v5};
use std::sync::{Arc, atomic::Ordering};
use ycoding_core::{
    tools::{
        builtin::memory::{Memory, ProfileRefusal},
        code_mode::Cancellation,
        context::{
            CurrentCheck,
            policy::{DirectLeaf, LeafPolicy},
        },
        registry::Failure as ToolFailure,
    },
    ycoding_schema::{JsonValue, LosslessString, ObjectEncoder, session},
};

fn input(payload: v5::CueProfileRequestPayload) -> Result<JsonValue, Failure> {
    use v5::{CueProfileAction as Action, CueProfileScope as Scope};
    let invalid = |_| Failure::Invalid("Invalid Cue profile selection".into());
    let action = match Action::try_from(payload.action).map_err(invalid)? {
        Action::Status => "status",
        Action::ModelInstall => "model-install",
        Action::ModelPause => "model-pause",
        Action::ModelResume => "model-resume",
        Action::ModelRetry => "model-retry",
        Action::ModelReindex => "model-reindex",
        Action::ModelSwitch => "model-switch",
        Action::ModelRollback => "model-rollback",
    };
    let scope: Option<LosslessString> = match payload
        .scope
        .map(Scope::try_from)
        .transpose()
        .map_err(invalid)?
    {
        Some(Scope::Repository) => Some("repository".into()),
        Some(Scope::Knowledge) => Some("knowledge".into()),
        None => None,
    };
    let text = |value: Option<v5::LosslessString>| value.as_ref().map(convert::domain).transpose();
    Ok(ObjectEncoder::new()
        .field("action", action)
        .optional("scope", &scope)
        .optional("profile", &text(payload.profile)?)
        .optional("authorized", &payload.authorized)
        .optional("expectedDigest", &text(payload.expected_digest)?)
        .optional("baselineDigest", &text(payload.baseline_digest)?)
        .optional("candidateDigest", &text(payload.candidate_digest)?)
        .finish())
}

fn refusal(error: ToolFailure) -> Failure {
    let reason = ProfileRefusal::classify(&error);
    let message = format!("Cue profile: {}", reason.code());
    match reason {
        ProfileRefusal::InvalidInput => Failure::Invalid(message),
        ProfileRefusal::Denied => Failure::Forbidden(message),
        ProfileRefusal::Stale | ProfileRefusal::Cancelled => Failure::Conflict(message),
        ProfileRefusal::Unavailable | ProfileRefusal::NotReady => Failure::Unavailable(message),
    }
}

fn eligible(info: &session::Info) -> bool {
    info.scope == session::Scope::Bound
        && info.parent_id.is_none()
        && info.origin.is_none()
        && info.time.archived.is_none()
        && info.time.removed.is_none()
        && info.revert.is_none()
}

struct Pending(Cancellation);

impl Drop for Pending {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

pub(super) async fn settle(
    invocation: Invocation,
    request: v5::CueProfileRequest,
) -> Result<v5::CueProfileResult, Failure> {
    let denied = || Failure::Forbidden("Cue profile: denied".into());
    let unavailable = || Failure::Unavailable("Cue profile: unavailable".into());
    if invocation.remote
        || invocation.mcp.is_some()
        || invocation.external.is_some()
        || invocation.older_peer
    {
        return Err(denied());
    }
    let id = invocation.session(&request.params.session_id)?;
    let input = input(request.payload)?;
    let core = invocation.core()?;
    let sessions = core.sessions.clone();
    let locations = core.locations.clone();
    let owner = sessions
        .get_cached_async(&id)
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(|| Failure::SessionNotFound(convert::readable(id.as_lossless())))?;
    if !eligible(&owner.info) {
        return Err(denied());
    }
    let (_, held) = locations
        .session_async(&id)
        .await
        .map_err(|_| unavailable())?;
    if held.info.project.id != owner.info.project_id
        || held.info.workspace_id != owner.info.location.workspace_id
        || held.info.directory != owner.info.location.directory
    {
        return Err(denied());
    }
    let service = held
        .production
        .as_ref()
        .ok_or_else(unavailable)?
        .memory
        .clone();
    let agents = held.agents.snapshot();
    let agent = agents
        .resolve(owner.info.agent.as_ref())
        .ok_or_else(denied)?
        .id
        .clone();
    let memory = Memory {
        service,
        sessions: Some(sessions.clone()),
        policy: Arc::new(LeafPolicy {
            permissions: held.permissions.clone(),
            guardrails: held.guardrails.clone(),
        }),
    };
    let pending = Pending(Cancellation::default());
    let cancelled = invocation.cancelled;
    let current: CurrentCheck = Arc::new(move || {
        let current = !cancelled.load(Ordering::Acquire)
            && locations.is_current(&held)
            && Arc::ptr_eq(&agents, &held.agents.snapshot())
            && sessions.index_snapshot().is_ok_and(|snapshot| {
                snapshot
                    .get(owner.info.id.as_lossless())
                    .is_some_and(|entry| {
                        let info = &entry.info;
                        eligible(info)
                            && info.time.created == owner.info.time.created
                            && info.project_id == owner.info.project_id
                            && info.location == owner.info.location
                            && info.agent == owner.info.agent
                            && info.permission_ceiling == owner.info.permission_ceiling
                    })
            });
        Box::pin(std::future::ready(
            current.then_some(()).ok_or(ToolFailure::Cancelled),
        ))
    });
    let context = DirectLeaf {
        session_id: id,
        agent,
        invocation_id: ids::prefixed("cue_").map_err(|_| unavailable())?,
        cancellation: pending.0.clone(),
    }
    .cue_profile(current.clone());
    let result = memory.settle_local(input, context).await.map_err(refusal)?;
    current().await.map_err(refusal)?;
    Ok(v5::CueProfileResult {
        data: convert::json_to_value(&result.structured),
    })
}
