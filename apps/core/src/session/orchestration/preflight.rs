use super::service::{Blocked, Error, Prepared};
use crate::{
    process::guardrails::{Guardrails, Input, Reservation},
    resources::{agent, attachment_store, credential, domain_state::DomainState, model},
    session::{
        compaction_policy, context_pressure, model_switch,
        prompt_cache::{canonical_json, sha256},
        runner::{AntigravityHost, AntigravityHostError, antigravity_launch_context},
        store,
    },
    tools::{builtin::antigravity, context::Context, policy::permissions::Permissions},
};
use std::sync::Arc;
use ycoding_schema::coordination::SubagentRequestBlockedReason as Reason;
use ycoding_schema::{
    DomainEncode, JsonValue, LosslessString, ObjectEncoder, permission, session,
    session_event::ProfileBinding, session_message,
};

pub struct Request {
    pub agent: ycoding_schema::agent::Id,
    pub model: Option<ycoding_schema::model::Ref>,
    pub caller: Option<ycoding_schema::agent::Id>,
}

pub struct ToolCall {
    pub agent: LosslessString,
    pub source: ycoding_schema::tool_invocation::Source,
    pub invocation_id: LosslessString,
}

#[derive(Clone)]
pub struct Preflight {
    sessions: store::Service,
    agents: DomainState<agent::Service>,
    models: Arc<model::Resolver>,
    credentials: credential::Service,
    antigravity: Option<Arc<AntigravityHost>>,
}

impl Preflight {
    pub fn new(
        sessions: store::Service,
        agents: DomainState<agent::Service>,
        models: Arc<model::Resolver>,
        credentials: credential::Service,
    ) -> Self {
        Self {
            sessions,
            agents,
            models,
            credentials,
            antigravity: None,
        }
    }

    pub fn with_antigravity(mut self, host: Option<Arc<AntigravityHost>>) -> Self {
        self.antigravity = host;
        self
    }

    pub(crate) fn model_facts(&self, model: &ycoding_schema::model::Ref) -> Option<String> {
        let saved = self.credentials.all().ok()?;
        let info = self
            .models
            .catalog()
            .available(&saved)
            .into_iter()
            .find(|info| info.provider_id == model.provider_id && info.id == model.id)?;
        let number = |value: JsonValue| ycoding_schema::stringify_json(&value);
        let price = info.cost.first().map_or_else(
            || "price unknown".to_owned(),
            |cost| {
                format!(
                    "USD per million tokens: {} in, {} out",
                    number(cost.input.encode()),
                    number(cost.output.encode())
                )
            },
        );
        Some(format!(
            "context {} tokens; reads {}; tools {}; {price}",
            number(info.limit.context.encode()),
            info.capabilities
                .input
                .iter()
                .map(|kind| kind.to_utf8().unwrap_or_default())
                .collect::<Vec<_>>()
                .join(", "),
            if info.capabilities.tools { "yes" } else { "no" },
        ))
    }

    pub fn model_switch(
        &self,
        compaction: compaction_policy::Resolved,
        attachments: Arc<attachment_store::Store>,
    ) -> ModelSwitch {
        let mut switch = ModelSwitch::new(
            self.sessions.clone(),
            self.models.clone(),
            self.credentials.clone(),
            self.agents.clone(),
            compaction,
            attachments,
        );
        switch.antigravity = self.antigravity.clone();
        switch
    }

    pub async fn prepare(
        &self,
        parent_id: &session::Id,
        request: &Request,
    ) -> Result<Prepared, Error> {
        let agents = self.agents.snapshot();
        let parent = self
            .sessions
            .get(parent_id)?
            .ok_or_else(|| Error::SessionNotFound(parent_id.clone()))?;
        let target = agents
            .resolve(Some(&request.agent))
            .ok_or_else(|| missing(format!("Unknown agent: {}", text(&request.agent))))?;
        if target.mode.as_str() == Some("primary") {
            return Err(missing(format!(
                "Agent {} cannot run as a subagent",
                text(&request.agent)
            )));
        }
        let caller = agents
            .resolve(request.caller.as_ref().or(parent.agent.as_ref()))
            .ok_or_else(|| missing("Parent agent is unavailable".into()))?;
        let explicit = request.model.as_ref().or(target.model.as_ref());
        let rebind = explicit.is_some_and(|selected| selected.profile.is_some());
        let (selection, binding) = self
            .select(&parent, explicit, rebind)
            .await
            .map_err(unroutable)?;
        Ok(Prepared {
            agent: target.id.clone(),
            caller_permissions: caller.permissions.clone(),
            model: selection,
            profile_binding: binding,
        })
    }

    async fn select(
        &self,
        parent: &session::Info,
        explicit: Option<&ycoding_schema::model::Ref>,
        rebind: bool,
    ) -> Result<(ycoding_schema::model::Ref, Option<ProfileBinding>), Error> {
        let saved = self
            .credentials
            .all()
            .map_err(|_| invalid("Credentials could not be read".into()))?;
        let selection = explicit
            .cloned()
            .or_else(|| {
                parent
                    .model
                    .clone()
                    .map(crate::session::persistent::automatic)
            })
            .or_else(|| self.models.catalog().default_selection(&saved))
            .ok_or_else(|| {
                invalid(format!(
                    "No model is available for session {}",
                    text(parent.id.as_lossless())
                ))
            })?;
        let catalog = self.models.catalog();
        if catalog.uses_antigravity_cli(&selection) {
            if selection.provider_id.0.as_str() == Some("agy") {
                return Err(invalid(antigravity::Error::ReselectionRequired.to_string()));
            }
            if !antigravity::antigravity_allowed(&catalog, &selection) {
                return Err(invalid(antigravity::Error::ModelUnavailable.to_string()));
            }
            let source = self
                .antigravity
                .as_ref()
                .ok_or_else(|| invalid(antigravity::Error::MissingExecutable.to_string()))?
                .catalog();
            source
                .executable_path()
                .await
                .map_err(|cause| invalid(cause.to_string()))?;
            let catalog = match source.selection(&selection).await {
                Ok(catalog) => catalog,
                Err(antigravity::Error::CatalogUnavailable)
                    if antigravity::selected(&selection) && selection.profile.is_none() =>
                {
                    return Ok((selection, None));
                }
                Err(cause) => return Err(invalid(cause.to_string())),
            };
            catalog
                .resolve(&selection)
                .map_err(|cause| invalid(cause.to_string()))?;
            return Ok((selection, None));
        }
        let provider = catalog
            .provider(&selection.provider_id)
            .ok_or_else(|| invalid("Selected provider is unavailable".into()))?;
        let integration = provider
            .integration_id
            .as_ref()
            .map(|id| id.as_lossless())
            .unwrap_or(&provider.id.0);
        let unavailable =
            || invalid("Selected profile is unavailable; select the profile again".into());
        let saved_binding = if rebind {
            None
        } else {
            self.sessions.profile_binding(&parent.id)?
        };
        let binding = selection
            .profile
            .as_ref()
            .map(|profile| {
                match saved_binding.as_ref().filter(|binding| {
                    binding.provider_id == selection.provider_id && binding.profile == *profile
                }) {
                    Some(binding) => Ok(credential::Binding::from_domain(binding.clone())),
                    None => self.credentials.bind(
                        selection.provider_id.0.clone(),
                        integration.clone(),
                        profile.0.clone(),
                    ),
                }
            })
            .transpose()
            .map_err(|_| unavailable())?;
        let connection = match (&binding, &selection.profile) {
            (Some(binding), Some(profile)) => Some(
                self.credentials
                    .resolve_selection(&selection.provider_id.0, integration, &profile.0, binding)
                    .map_err(|_| unavailable())?,
            ),
            _ => self
                .credentials
                .active(integration)
                .map_err(|_| invalid("Provider account is unavailable".into()))?,
        };
        self.models
            .resolve(&selection, &saved, connection.as_ref())
            .map_err(|error| invalid(error.to_string()))?;
        let binding = binding
            .map(|binding| binding.domain())
            .transpose()
            .map_err(|_| invalid("Selected profile binding is invalid".into()))?;
        Ok((selection, binding))
    }
}

pub async fn authorize(
    permissions: &Permissions,
    parent_id: &session::Id,
    target: &ycoding_schema::agent::Id,
    call: &ToolCall,
) -> Result<(), Error> {
    let request = permission::Request {
        id: permission::Id::new(
            crate::platform::identifier("per_")
                .map_err(|error| invalid(format!("Permission identifier unavailable: {error}")))?,
        )
        .map_err(|error| invalid(error.to_string()))?,
        session_id: parent_id.clone(),
        action: "subagent".into(),
        resources: vec![target.clone()],
        save: Some(vec![target.clone()]),
        metadata: None,
        source: Some(call.source.clone()),
        escalation: None,
        coordination_escalation: None,
        root_session_id: None,
        created: None,
    };
    permissions
        .assert(request, Some(call.agent.clone()))
        .await
        .map_err(|error| invalid(format!("Subagent denied: {} ({error:?})", text(target))))
}

pub async fn reserve(
    guardrails: &Guardrails,
    parent_id: &session::Id,
    target: &ycoding_schema::agent::Id,
    description: &str,
    call: &ToolCall,
) -> Result<Reservation, Error> {
    let rejected = |error: crate::process::guardrails::Error| {
        if let Some(message) = error.capacity_message() {
            return Blocked::error(Reason::ConcurrencyCeiling, message);
        }
        Blocked::error(
            Reason::PermissionDenied,
            error.review_message().unwrap_or_else(|| {
                format!("Session guardrail rejected subagent: {}", text(target))
            }),
        )
    };
    let mut metadata = ycoding_schema::JsonObject::new();
    metadata.insert(
        "description".into(),
        ycoding_schema::JsonValue::String(description.into()),
    );
    let admission = guardrails
        .assert(Input {
            session_id: parent_id.clone(),
            action: "subagent".into(),
            resources: vec![target.clone()],
            metadata: Some(metadata),
            skip_review: false,
            holder: Some(call.invocation_id.clone()),
            source: Some(call.source.clone()),
        })
        .map_err(rejected)?;
    if let Some(wait) = admission.wait {
        return wait
            .await
            .map_err(|_| invalid("Subagent guardrail wait was cancelled".into()))?
            .map_err(rejected);
    }
    admission
        .reservation
        .ok_or_else(|| invalid("Guardrail admission has no reservation".into()))
}

fn invalid(message: String) -> Error {
    Error::InvalidRequest(message)
}

fn missing(message: String) -> Error {
    Blocked::error(Reason::AgentMissing, message)
}

fn unroutable(error: Error) -> Error {
    match error {
        Error::InvalidRequest(message) => Blocked::error(Reason::RouteUnavailable, message),
        other => other,
    }
}

fn host_unavailable(cause: AntigravityHostError) -> Error {
    match cause {
        AntigravityHostError::Antigravity(cause) => Error::ModelResolution(cause.to_string()),
        AntigravityHostError::Cancelled => {
            Error::Authorization("Antigravity provider launch was cancelled".into())
        }
    }
}

#[derive(Clone)]
pub struct ModelSwitch {
    sessions: store::Service,
    models: Arc<model::Resolver>,
    credentials: credential::Service,
    agents: DomainState<agent::Service>,
    compaction: compaction_policy::Resolved,
    attachments: Arc<attachment_store::Store>,
    antigravity: Option<Arc<AntigravityHost>>,
}

pub struct ResolvedSwitch {
    pub binding: Option<ProfileBinding>,
    pub digest: LosslessString,
    pub budget: i64,
}

impl ModelSwitch {
    pub fn new(
        sessions: store::Service,
        models: Arc<model::Resolver>,
        credentials: credential::Service,
        agents: DomainState<agent::Service>,
        compaction: compaction_policy::Resolved,
        attachments: Arc<attachment_store::Store>,
    ) -> Self {
        Self {
            sessions,
            models,
            credentials,
            agents,
            compaction,
            attachments,
            antigravity: None,
        }
    }

    pub(super) fn uses_antigravity_cli(&self, target: &ycoding_schema::model::Ref) -> bool {
        self.models.catalog().uses_antigravity_cli(target)
    }

    pub(crate) async fn resolve_for_session(
        &self,
        session: &session::Info,
        target: &ycoding_schema::model::Ref,
        prior: Option<&ResolvedSwitch>,
    ) -> Result<ResolvedSwitch, Error> {
        if self.uses_antigravity_cli(target) {
            self.resolve_antigravity(session, target, prior).await
        } else {
            self.resolve(
                target,
                prior.and_then(|resolved| resolved.binding.as_ref()),
                context_pressure::requested_output_tokens(
                    self.agents.snapshot().resolve(session.agent.as_ref()),
                ),
            )
        }
    }

    async fn antigravity_catalog(
        &self,
        session: &session::Info,
        target: &ycoding_schema::model::Ref,
    ) -> Result<
        (
            &Arc<AntigravityHost>,
            Arc<antigravity::LinkedCatalog>,
            Context,
        ),
        Error,
    > {
        if target.provider_id.0.as_str() == Some("agy") {
            return Err(Error::ModelResolution(
                antigravity::Error::ReselectionRequired.to_string(),
            ));
        }
        let catalog = self.models.catalog();
        if !antigravity::antigravity_allowed(&catalog, target) {
            return Err(Error::ModelResolution(
                antigravity::Error::ModelUnavailable.to_string(),
            ));
        }
        let host = self.antigravity.as_ref().ok_or_else(|| {
            Error::ModelResolution(antigravity::Error::MissingExecutable.to_string())
        })?;
        if session.parent_id.is_some() && session.agent.is_none() {
            return Err(Error::Authorization(
                "The child has no selected agent".into(),
            ));
        }
        let agents = self.agents.snapshot();
        let agent = agents
            .resolve(session.agent.as_ref())
            .ok_or_else(|| Error::Authorization("Selected agent is unavailable".into()))?;
        let message = session_message::Id::from_event(
            &crate::session::projector::random_event_id()
                .map_err(|cause| Error::ModelResolution(cause.to_string()))?,
        );
        let context = antigravity_launch_context(&session.id, &agent.id, message);
        let linked = host
            .selection(target, &context)
            .await
            .map_err(host_unavailable)?;
        if !antigravity::antigravity_allowed(&self.models.catalog(), target) {
            return Err(Error::ModelResolution(
                antigravity::Error::ModelUnavailable.to_string(),
            ));
        }
        Ok((host, linked, context))
    }

    pub async fn validate_antigravity(
        &self,
        session: &session::Info,
        target: &ycoding_schema::model::Ref,
    ) -> Result<(), Error> {
        let (_, linked, _) = self.antigravity_catalog(session, target).await?;
        linked
            .resolve(target)
            .map(drop)
            .map_err(|cause| Error::ModelResolution(cause.to_string()))
    }

    pub(super) async fn resolve_antigravity(
        &self,
        session: &session::Info,
        target: &ycoding_schema::model::Ref,
        prior: Option<&ResolvedSwitch>,
    ) -> Result<ResolvedSwitch, Error> {
        let (host, linked, context) = self.antigravity_catalog(session, target).await?;
        let choice = linked
            .resolve(target)
            .map_err(|cause| Error::ModelResolution(cause.to_string()))?;
        let digest = sha256(&canonical_json(
            &ObjectEncoder::new()
                .field("selection", target)
                .field("agent", &context.agent)
                .field("cliSlug", choice.slug)
                .finish(),
        ))
        .into();
        let budget = if let Some(prior) = prior {
            prior.budget
        } else {
            let capacity = host
                .capacity_for(&linked, target, choice.slug, &context)
                .await
                .map_err(host_unavailable)?;
            self.models.catalog().effective_context_window(
                &target.provider_id,
                &target.id,
                capacity,
            ) - self.compaction.output_reserve_tokens(None)
                - self.compaction.context_safety_margin_tokens
        };
        Ok(ResolvedSwitch {
            binding: None,
            digest,
            budget,
        })
    }

    pub fn resolve(
        &self,
        target: &ycoding_schema::model::Ref,
        saved_binding: Option<&ProfileBinding>,
        requested_output: Option<f64>,
    ) -> Result<ResolvedSwitch, Error> {
        if target.provider_id.is_retired() {
            return Err(Error::ModelResolution(format!(
                "{}: {}/{}",
                ycoding_schema::provider::RETIRED_DIAGNOSTIC,
                text(&target.provider_id.0),
                text(&target.id),
            )));
        }
        let saved = self
            .credentials
            .all()
            .map_err(|error| switch_credential_error(error, target))?;
        let catalog = self.models.catalog();
        let provider = catalog.provider(&target.provider_id).ok_or_else(|| {
            Error::ModelResolution(format!(
                "Model unavailable: {}/{}",
                text(&target.provider_id.0),
                text(&target.id)
            ))
        })?;
        let integration = provider
            .integration_id
            .as_ref()
            .map(|id| id.as_lossless())
            .unwrap_or(&provider.id.0);
        let profile_unavailable = |target: &ycoding_schema::model::Ref| Error::ProfileUnavailable {
            provider_id: target.provider_id.0.clone(),
            profile: target
                .profile
                .as_ref()
                .map_or_else(LosslessString::default, |profile| profile.0.clone()),
        };
        let binding = target
            .profile
            .as_ref()
            .map(|profile| {
                match saved_binding.filter(|binding| {
                    binding.provider_id == target.provider_id && binding.profile == *profile
                }) {
                    Some(binding) => Ok(credential::Binding::from_domain(binding.clone())),
                    None => self.credentials.bind(
                        target.provider_id.0.clone(),
                        integration.clone(),
                        profile.0.clone(),
                    ),
                }
            })
            .transpose()
            .map_err(|_| profile_unavailable(target))?;
        let connection = match (&binding, &target.profile) {
            (Some(binding), Some(profile)) => Some(
                self.credentials
                    .resolve_selection(&target.provider_id.0, integration, &profile.0, binding)
                    .map_err(|_| profile_unavailable(target))?,
            ),
            _ => self
                .credentials
                .active(integration)
                .map_err(|error| switch_credential_error(error, target))?,
        };
        let resolved = self
            .models
            .resolve(target, &saved, connection.as_ref())
            .map_err(|error| match error {
                model::Error::ProfileUnavailable => profile_unavailable(target),
                model::Error::ModelUnavailable => Error::ModelResolution(format!(
                    "Model unavailable: {}/{}",
                    text(&target.provider_id.0),
                    text(&target.id)
                )),
                model::Error::VariantUnavailable => Error::ModelResolution(format!(
                    "Variant unavailable for {}/{}: {}",
                    text(&target.provider_id.0),
                    text(&target.id),
                    target.variant.as_ref().map_or("", |variant| text(variant))
                )),
                other => Error::ModelResolution(other.to_string()),
            })?;
        let binding = binding
            .map(|binding| binding.domain())
            .transpose()
            .map_err(|_| profile_unavailable(target))?;
        let digest = sha256(&canonical_json(
            &ObjectEncoder::new()
                .field("provider", &resolved.info.provider_id)
                .field("model", &resolved.info.id)
                .field("apiModel", &resolved.info.model_id)
                .optional("variant", &target.variant)
                .optional(
                    "credential",
                    &connection.as_ref().map(|info| info.id().clone()),
                )
                .optional(
                    "generation",
                    &connection.as_ref().map(|info| info.generation() as f64),
                )
                .optional(
                    "accountGeneration",
                    &connection
                        .as_ref()
                        .map(|info| info.account_generation() as f64),
                )
                .optional("binding", &binding.as_ref().map(|binding| binding.encode()))
                .finish(),
        ));
        Ok(ResolvedSwitch {
            binding,
            digest: digest.into(),
            budget: context_pressure::hard_input_cap_tokens(&context_pressure::capabilities(
                &resolved.info,
                self.compaction.context_safety_margin_tokens,
                self.compaction.output_reserve_tokens(requested_output),
            )),
        })
    }

    pub fn context_tokens(
        &self,
        session: &session::Info,
        target: &ycoding_schema::model::Ref,
    ) -> Result<i64, Error> {
        Ok(model_switch::context_tokens(
            &self.sessions,
            &session.id,
            &self.attachments,
            target,
            self.uses_antigravity_cli(target),
            None,
        )?)
    }
}

fn switch_credential_error(error: credential::Error, target: &ycoding_schema::model::Ref) -> Error {
    match error {
        credential::Error::ProfileUnavailable => Error::ProfileUnavailable {
            provider_id: target.provider_id.0.clone(),
            profile: target
                .profile
                .as_ref()
                .map_or_else(LosslessString::default, |profile| profile.0.clone()),
        },
        credential::Error::Rejected
        | credential::Error::CodeRequired
        | credential::Error::ProviderRetired => Error::Authorization(error.to_string()),
        other => Error::ModelResolution(other.to_string()),
    }
}

fn text(value: &LosslessString) -> &str {
    value.as_str().unwrap_or_default()
}
