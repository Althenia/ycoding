use super::{Local, antigravity, error, publish};
use crate::{
    instructions,
    platform::shell::Shell,
    process::guardrails,
    resources::{command, config::Configuration, model},
    session::{
        cache_diagnostics,
        cleanups::DirectoryLease,
        compaction_gate, compaction_job, compaction_policy, context_pressure, instruction_assembly,
        instruction_state, model_history, model_switch, pending, projector,
        run_coordinator::{Coordinator, Error, InterruptReason},
    },
};
use futures_util::FutureExt;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use ycoding_schema::{
    DomainDecode, JsonObject, JsonValue, LosslessString, ObjectEncoder, event, instruction,
    location, model as model_schema, schema::RelativePath, session, session_compaction,
    session_message, session_pending, session_skill_status, shell, skill,
};
use ycoding_store::session::{AdmissionReceipt, ContextStateTable, Job, NewEvent};

#[derive(Debug)]
pub enum IngressError {
    Execution(Error),
    Compaction(compaction_job::CompactionError),
    SkillNotFound(skill::Id),
    SkillConflictNotFound,
    CommandNotFound(LosslessString),
    CommandEvaluation {
        command: LosslessString,
        message: String,
    },
    Invalid(String),
    Io(std::io::Error),
    Guardrail(guardrails::Error),
}
impl From<Error> for IngressError {
    fn from(error: Error) -> Self {
        Self::Execution(error)
    }
}
impl From<ycoding_store::Error> for IngressError {
    fn from(error: ycoding_store::Error) -> Self {
        Self::Execution(error.into())
    }
}
impl From<compaction_job::CompactionError> for IngressError {
    fn from(error: compaction_job::CompactionError) -> Self {
        Self::Compaction(error)
    }
}
impl std::fmt::Display for IngressError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{self:?}")
    }
}
impl std::error::Error for IngressError {}

pub struct CommandInput<'a> {
    pub request: pending::Request,
    pub name: &'a LosslessString,
    pub arguments: &'a LosslessString,
    pub agent: Option<ycoding_schema::agent::Id>,
    pub model: Option<model_schema::Ref>,
    pub resume: Option<bool>,
}

pub struct ShellInput<'a> {
    pub session: &'a session::Id,
    pub id: Option<session_message::Id>,
    pub command: LosslessString,
    pub shell: &'a Arc<Shell>,
    pub config: &'a Arc<Configuration>,
}

const MAX_COMPACTION_RENEWALS: usize = 2;

impl Local {
    async fn read_ingress<T: Send + 'static>(
        &self,
        read: impl FnOnce(&Self) -> Result<T, IngressError> + Send + 'static,
    ) -> Result<T, IngressError> {
        let local = self.clone();
        crate::exec::spawn_read_blocking(move || read(&local))
            .await
            .map_err(|_| ycoding_store::Error::Closed)?
    }

    pub async fn create(
        &self,
        event: NewEvent,
        inherited_binding: Option<&ycoding_schema::session_event::ProfileBinding>,
    ) -> Result<session::Info, Error> {
        let store = &self.0.services.store;
        let id = session::Id::new(event.aggregate_id.clone())
            .map_err(|_| error("session.create", "Session ID is invalid"))?;
        if let Some(recorded) = store.get_async(&id).await? {
            return Ok(recorded);
        }
        let selection: Option<model_schema::Ref> =
            ycoding_schema::ObjectDecoder::new(&event.data, &ycoding_schema::JsonPath::default())
                .and_then(|object| object.optional("model"))
                .map_err(|_| error("session.create", "Session model is invalid"))?;
        if let Some(selection) = selection.as_ref().filter(|selection| {
            selection.provider_id.is_retired() && !self.uses_antigravity_cli(selection)
        }) {
            return Err(super::model_resolution_error(
                selection,
                model::Error::ProviderRetired,
                None,
            ));
        }
        if let Some(selection) = selection
            .as_ref()
            .filter(|selection| self.uses_antigravity_cli(selection))
        {
            self.validate_antigravity(selection).await?;
        }
        let binding = match selection.filter(|selection| selection.profile.is_some()) {
            Some(selection) => {
                let credentials = self.0.services.credentials.clone();
                let saved = crate::exec::spawn_read_blocking(move || credentials.all())
                    .await
                    .map_err(|_| ycoding_store::Error::Closed)?
                    .map_err(|_| error("provider.auth", "Provider account is unavailable"))?;
                let resolved = self
                    .resolve_model(&selection, &saved, inherited_binding)
                    .await?;
                if resolved
                    .resolved
                    .info
                    .package
                    .as_ref()
                    .and_then(LosslessString::as_str)
                    == Some(crate::resources::auth::claude::sdk::PACKAGE)
                    && let Some(connection) = resolved.connection.as_ref()
                    && let Some(host) = self.0.services.claude.as_ref()
                    && let Some(sdk) = host.accounts.sdk()
                {
                    sdk.validate(
                        host.accounts.cli_source(),
                        connection,
                        &resolved.resolved.info,
                    )
                    .await
                    .map_err(|err| error("model.claude", &err.to_string()))?;
                }
                resolved.binding
            }
            None => None,
        };
        Ok(store.create_with_binding(event, binding).await?)
    }

    pub fn location(&self) -> &location::Ref {
        &self.0.services.location
    }
    pub fn models(&self) -> &Arc<model::Resolver> {
        &self.0.services.models
    }
    pub fn agents(&self) -> Arc<crate::resources::agent::Service> {
        self.0.services.agents.snapshot()
    }
    pub fn attachments(&self) -> Arc<crate::resources::attachment_store::Store> {
        self.0.services.attachments.clone()
    }
    pub fn compaction(&self) -> super::super::compaction_policy::Resolved {
        self.0.services.compaction
    }
    pub fn subagent_depth(&self, config: &Configuration) -> usize {
        match config.latest("subagent_depth") {
            Some(JsonValue::Number(value)) => *value as usize,
            _ => 1,
        }
    }
    pub(super) fn ingress_lock(
        &self,
        key: LosslessString,
    ) -> Arc<super::super::step_boundary::Keyed<maitake_sync::Mutex<()>>> {
        super::super::step_boundary::Keyed::acquire(&self.0.ingress, key, Default::default)
    }
    async fn require_session(&self, id: &session::Id) -> Result<session::Info, IngressError> {
        let session = self
            .0
            .services
            .store
            .get_async(id)
            .await?
            .ok_or_else(|| error("not_found", "Session not found"))?;
        if session.location != self.0.services.location {
            return Err(IngressError::Invalid("Session placement changed".into()));
        }
        Ok(session)
    }
    pub async fn skill_status(
        &self,
        id: &session::Id,
    ) -> Result<Vec<session_skill_status::Info>, IngressError> {
        self.skill_status_with(id, instruction_state::prepared)
            .await
    }
    async fn skill_status_with(
        &self,
        id: &session::Id,
        read: fn(
            &ycoding_store::Snapshot,
            &session::Id,
        )
            -> Result<Option<ycoding_store::session::InstructionState>, ycoding_store::Error>,
    ) -> Result<Vec<session_skill_status::Info>, IngressError> {
        let session = self.require_session(id).await?;
        let services = &self.0.services;
        let agents = services.agents.snapshot();
        agents
            .resolve(session.agent.as_ref())
            .ok_or_else(|| error("agent.not_found", "Session agent unavailable"))?;
        let sources = instructions::combine(vec![
            services.instructions.clone(),
            self.read_session(id, |store, id| Ok(store.instruction_entry_sources(id)?))
                .await?,
        ])
        .map_err(|error| IngressError::Invalid(error.to_string()))?;
        let observed = instructions::read(&sources)
            .await
            .map_err(|error| IngressError::Invalid(error.to_string()))?;
        let owner = id.clone();
        let keys = self
            .read_ingress(move |local| {
                let store = &local.0.services.store;
                let state = read(&store.client.snapshot()?, &owner)?;
                let keys = instruction_assembly::observation(&owner, observed, state.as_ref())
                    .map_err(|error| IngressError::Invalid(error.to_string()))?
                    .current
                    .0
                    .iter()
                    .filter_map(|(key, _)| {
                        instruction::Key::decode(&JsonValue::String(key.clone())).ok()
                    })
                    .collect::<Vec<_>>();
                Ok(keys)
            })
            .await?;
        Ok(services.store.skills_async(id, &keys).await?)
    }
    pub async fn load_skill(
        &self,
        id: &session::Id,
        message: Option<session_message::Id>,
        skill_id: &skill::Id,
    ) -> Result<bool, IngressError> {
        let session = self.require_session(id).await?;
        let agents = self.0.services.agents.snapshot();
        let agent = agents
            .resolve(session.agent.as_ref())
            .ok_or_else(|| error("agent.not_found", "Session agent unavailable"))?;
        let mut rules = agent.permissions.clone();
        rules.extend(
            session
                .permission_ceiling
                .as_deref()
                .unwrap_or_default()
                .iter()
                .cloned(),
        );
        if crate::tools::policy::evaluate(&"skill".into(), skill_id, &rules)
            .effect
            .0
            .as_str()
            == Some("deny")
        {
            return Err(IngressError::SkillNotFound(skill_id.clone()));
        }
        let resolver =
            self.0.services.skill_resolver.as_ref().ok_or_else(|| {
                IngressError::Invalid("Session skill resolver unavailable".into())
            })?;
        let info = resolver
            .list()
            .await
            .map_err(IngressError::Invalid)?
            .into_iter()
            .find(|info| &info.id == skill_id)
            .ok_or_else(|| IngressError::SkillNotFound(skill_id.clone()))?;
        let lock = self.ingress_lock(instructions::join(
            &["skill:".into(), id.as_lossless().clone()],
            "",
        ));
        let _guard = lock.lock().await;
        if self
            .0
            .services
            .store
            .skills_async(id, &[])
            .await?
            .iter()
            .any(|status| {
                status.id == info.id && status.state == session_skill_status::State::Active
            })
        {
            return Ok(false);
        }
        let event_id = message
            .as_ref()
            .map(|id| {
                event::Id::new(format!(
                    "evt_{}",
                    id.as_lossless()
                        .to_utf8()
                        .unwrap_or_default()
                        .trim_start_matches("msg_")
                ))
            })
            .transpose()
            .map_err(|error| IngressError::Invalid(error.to_string()))?;
        if let Some(existing_id) = event_id.clone()
            && let Some(existing) = self
                .read_session(id, move |store, _| {
                    Ok(store
                        .client
                        .snapshot()?
                        .get::<ycoding_store::session::EventTable>(&crate::session::key(
                            existing_id.as_lossless(),
                        ))?)
                })
                .await?
            && existing.aggregate_id == *session.id.as_lossless()
            && existing.type_.as_str() == Some("session.skill.activated.1")
            && matches!(
                &existing.data,
                JsonValue::Object(fields)
                    if fields.get(&"id".into()) == Some(&ycoding_schema::DomainEncode::encode(&info.id))
            )
        {
            return Ok(false);
        }
        let text = resolver
            .instructions(&info)
            .await
            .map_err(IngressError::Invalid)?;
        self.activate_skill(&session, event_id, &info, &text)
            .await?;
        Ok(true)
    }
    pub(super) async fn activate_skill(
        &self,
        session: &session::Info,
        event_id: Option<event::Id>,
        info: &skill::Info,
        text: &LosslessString,
    ) -> Result<(), IngressError> {
        let id = match event_id {
            Some(id) => id,
            None => projector::random_event_id()?,
        };
        let directory = Path::new(info.location.as_lossless().as_str().unwrap_or_default())
            .parent()
            .map(|directory| directory.to_string_lossy().into_owned())
            .unwrap_or_default();
        let event = NewEvent {
            id: id.as_lossless().clone(),
            aggregate_id: session.id.as_lossless().clone(),
            created: self.0.services.clock.now(),
            type_: "session.skill.activated.1".into(),
            data: ObjectEncoder::new()
                .field("sessionID", &session.id)
                .field("id", &info.id)
                .field("name", &info.name)
                .field("text", text)
                .field("directory", directory.as_str())
                .optional("conflicts", &info.conflicts)
                .finish(),
        };
        self.0
            .services
            .store
            .client
            .submit(move |tx| {
                crate::session::skill::mark_origin(tx, &event, false)?;
                projector::append(tx, &event)
            })?
            .await?;
        Ok(())
    }
    pub async fn resolve_skill_conflict(
        &self,
        id: &session::Id,
        winner: &skill::Id,
        loser: &skill::Id,
    ) -> Result<(), IngressError> {
        let lock = self.ingress_lock(instructions::join(
            &["skill:".into(), id.as_lossless().clone()],
            "",
        ));
        let _guard = lock.lock().await;
        let statuses = self.skill_status_with(id, instruction_state::read).await?;
        let win = statuses.iter().find(|status| {
            &status.id == winner && status.state == session_skill_status::State::Active
        });
        let lose = statuses.iter().find(|status| {
            &status.id == loser && status.state == session_skill_status::State::Active
        });
        let Some(lose) = lose.filter(|lose| {
            win.is_some()
                && lose.conflicts.iter().any(|conflict| {
                    conflict.r#type.as_str() == Some("skill") && &conflict.id == winner
                })
        }) else {
            return Err(IngressError::SkillConflictNotFound);
        };
        publish(
            &self.0.services.store,
            id,
            None,
            "session.skill.deactivated",
            ObjectEncoder::new()
                .field("id", loser)
                .field("activationMessageID", &lose.activation_message_id)
                .field("reason", "conflict_resolved")
                .finish(),
            self.0.services.clock.now(),
        )
        .await?;
        Ok(())
    }
    pub async fn switch_agent(
        &self,
        id: &session::Id,
        agent: &ycoding_schema::agent::Id,
    ) -> Result<bool, IngressError> {
        let session = self.require_session(id).await?;
        let replaced_missing = self
            .0
            .services
            .agents
            .snapshot()
            .resolve(session.agent.as_ref())
            .is_none();
        if agent.as_str() == Some("decision") {
            return Err(IngressError::Invalid(
                "The internal decision helper cannot be selected as a foreground Session agent."
                    .into(),
            ));
        }
        let store = &self.0.services.store;
        let event = NewEvent {
            id: projector::random_event_id()?.as_lossless().clone(),
            aggregate_id: id.as_lossless().clone(),
            created: self.0.services.clock.now(),
            type_: "session.agent.selected.1".into(),
            data: ObjectEncoder::new()
                .field("sessionID", id)
                .field("agent", agent)
                .finish(),
        };
        store.publish(event).await?;
        Ok(replaced_missing)
    }
    /// `None` returns the Session to Auto: the next Step resolves the agent's or default model.
    pub async fn clear_model(
        &self,
        coordinator: &Coordinator,
        id: &session::Id,
    ) -> Result<model_switch::Outcome, IngressError> {
        let services = &self.0.services;
        let boundary = super::super::step_boundary::for_client(&services.store.client);
        let selection = boundary.selection(id);
        let _ordered = selection.ordered().await;
        let _boundary = boundary.boundary_guard(id).await;
        let session = self.require_session(id).await?;
        if session.time.archived.is_some() {
            return Err(IngressError::Invalid(
                "Session changed during selection".into(),
            ));
        }
        let Some(current) = session.model else {
            return Ok(model_switch::Outcome::Switched);
        };
        let saved = self
            .read_ingress(|local| {
                local
                    .0
                    .services
                    .credentials
                    .all()
                    .map_err(|error| IngressError::Invalid(error.to_string()))
            })
            .await?;
        let resolved = services
            .models
            .catalog()
            .default_selection(&saved)
            .unwrap_or(current);
        let _transition = coordinator.transition(id).now_or_never().ok_or_else(|| {
            IngressError::Invalid(
                "Session transition in progress; retry the model selection".into(),
            )
        })??;
        let applied = ObjectEncoder::new()
            .field("revision", &projector::random_event_id()?)
            .field("state", "applied")
            .finish();
        let event = projector::random_event_id()?;
        let owner = id.clone();
        let now = services.clock.now();
        services
            .store
            .client
            .submit(move |tx| {
                ycoding_store::resources::set_kv(
                    tx,
                    &model_switch::intent_key(&owner),
                    &ycoding_store::session::Document::new(applied)?,
                    now,
                )?;
                projector::append(
                    tx,
                    &NewEvent {
                        id: event.as_lossless().clone(),
                        aggregate_id: owner.as_lossless().clone(),
                        created: now,
                        type_: "session.model.selected.1".into(),
                        data: ObjectEncoder::new()
                            .field("sessionID", &owner)
                            .field("model", &resolved)
                            .field("automatic", &true)
                            .finish(),
                    },
                )?;
                Ok(())
            })?
            .await?;
        drop(_transition);
        drop(_boundary);
        if let Some(sdk) = services
            .claude
            .as_ref()
            .and_then(|host| host.accounts.sdk())
        {
            sdk.cancel(id.as_lossless()).await;
        }
        Ok(model_switch::Outcome::Switched)
    }
    pub async fn switch_model(
        &self,
        coordinator: &Coordinator,
        id: &session::Id,
        target: &model_schema::Ref,
        admission: Option<crate::dots::authority::Admission>,
    ) -> Result<model_switch::Outcome, IngressError> {
        if let Some(admission) = &admission {
            admission
                .validate_async(&self.0.services.store, Some(id))
                .await?;
        }
        let services = &self.0.services;
        let boundary = super::super::step_boundary::for_client(&services.store.client);
        let selection = boundary.selection(id);
        let _ordered = selection.ordered().await;
        let revision = projector::random_event_id()?;
        let owner = id.clone();
        let key = model_switch::intent_key(id);
        let pending = ObjectEncoder::new()
            .field("revision", &revision)
            .field("requested", target)
            .field("state", "pending")
            .finish();
        let intent = pending.clone();
        let now = services.clock.now();
        services
            .store
            .client
            .submit(move |tx| {
                if tx
                    .get::<ycoding_store::session::SessionTable>(&crate::session::key(
                        owner.as_lossless(),
                    ))?
                    .is_none()
                {
                    return Err(tx.reject(ycoding_store::Error::Rejected("Session not found")));
                }
                ycoding_store::resources::set_kv(
                    tx,
                    &key,
                    &ycoding_store::session::Document::new(intent)?,
                    now,
                )
            })?
            .await?;
        let result = Box::pin(async {
            if let Some(admission) = &admission {
                admission
                    .validate_async(&self.0.services.store, Some(id))
                    .await?;
            }
            let current = self.require_session(id).await?;
            let external = self.uses_antigravity_cli(target);
            if target.provider_id.is_retired() && !external {
                return Err(super::model_resolution_error(
                    target,
                    model::Error::ProviderRetired,
                    None,
                )
                .into());
            }
            if external {
                self.validate_antigravity(target).await?;
            }
            let (binding, budget) = if external {
                let budget = if self
                    .read_session(id, |store, id| {
                        let mut only_system = true;
                        model_history::each(
                            &store.client.snapshot()?,
                            id,
                            std::ops::Bound::Unbounded,
                            |entry| {
                                only_system =
                                    matches!(entry.message, session_message::Info::System(_));
                                Ok(match only_system {
                                    true => std::ops::ControlFlow::Continue(()),
                                    false => std::ops::ControlFlow::Break(()),
                                })
                            },
                        )?;
                        Ok(only_system)
                    })
                    .await?
                {
                    None
                } else {
                    let agent = self.0.services.agents.snapshot();
                    let agent = agent
                        .resolve(current.agent.as_ref())
                        .ok_or_else(|| error("agent.not-found", "Selected agent is unavailable"))?;
                    let context = antigravity::launch_context(
                        id,
                        &agent.id,
                        session_message::Id::from_event(&projector::random_event_id()?),
                    );
                    Some(self.antigravity_switch_budget(target, &context).await?)
                };
                (None, budget)
            } else {
                let saved = self
                    .read_ingress(|local| {
                        local
                            .0
                            .services
                            .credentials
                            .all()
                            .map_err(|error| IngressError::Invalid(error.to_string()))
                    })
                    .await?;
                let resolved = self.resolve_model(target, &saved, None).await?;
                if resolved
                    .resolved
                    .info
                    .package
                    .as_ref()
                    .and_then(LosslessString::as_str)
                    == Some(crate::resources::auth::claude::sdk::PACKAGE)
                    && let Some(connection) = resolved.connection.as_ref()
                    && let Some(host) = self.0.services.claude.as_ref()
                    && let Some(sdk) = host.accounts.sdk()
                {
                    let agent = self.0.services.agents.snapshot();
                    let agent = agent
                        .resolve(current.agent.as_ref())
                        .ok_or_else(|| error("agent.not-found", "Selected agent is unavailable"))?;
                    let context = antigravity::launch_context(
                        id,
                        &agent.id,
                        session_message::Id::from_event(&projector::random_event_id()?),
                    );
                    sdk.verify_selection(host, connection, &resolved.resolved.info, &context)
                        .await
                        .map_err(|err| error("model.claude", &err.to_string()))?;
                }
                let window = context_pressure::effective_input_window(
                    &resolved.resolved.info,
                    self.output_reserve(&current, &resolved.model.route.id),
                );
                let budget = window - self.0.services.compaction.context_safety_margin_tokens;
                if window > 0 && budget <= 0 {
                    return Err(IngressError::Compaction(
                        compaction_job::CompactionError::Conflict {
                            id: None,
                            message: "Target model has no positive compaction input budget".into(),
                        },
                    ));
                }
                (resolved.binding, (window > 0).then_some(budget))
            };
            if let Some(admission) = &admission {
                admission
                    .validate_async(&self.0.services.store, Some(id))
                    .await?;
            }
            let _boundary = boundary.boundary_guard(id).await;
            let session = self.require_session(id).await?;
            if session.model != current.model || session.time.archived.is_some() {
                return Err(IngressError::Invalid(
                    "Session changed during selection".into(),
                ));
            }
            if let Some(budget) = budget {
                let checked = self
                    .check_model_switch(&session, target, budget, false)
                    .await?;
                if matches!(checked, model_switch::Outcome::Blocked(_))
                    && !self
                        .compact_for_switch(
                            &session,
                            target,
                            budget,
                            admission.as_ref(),
                            &_boundary,
                        )
                        .await?
                {
                    return self
                        .check_model_switch(&session, target, budget, true)
                        .await;
                }
            }
            let _transition = coordinator.transition(id).now_or_never().ok_or_else(|| {
                IngressError::Invalid(
                    "Session transition in progress; retry the model selection".into(),
                )
            })??;
            let reloaded = self.require_session(id).await?;
            if reloaded.model != current.model
                || reloaded.agent != current.agent
                || reloaded.time.archived.is_some()
            {
                return Err(IngressError::Invalid(
                    "Session changed during selection".into(),
                ));
            }
            let applied = ObjectEncoder::new()
                .field("revision", &revision)
                .field("requested", target)
                .field("state", "applied")
                .finish();
            let expected = pending.clone();
            let changed = reloaded.model.as_ref() != Some(target);
            let selected = target.clone();
            let attempted_id = id;
            let id = id.clone();
            let now = self.0.services.clock.now();
            self.0
                .services
                .store
                .client
                .submit(move |tx| {
                    if let Some(admission) = &admission {
                        admission.validate_in(tx, Some(&id))?;
                    }
                    let key = model_switch::intent_key(&id);
                    let row =
                        tx.get::<ycoding_store::resources::KvTable>(&crate::session::key(&key))?;
                    if row.is_none_or(|row| row.value.value() != &expected) {
                        return Err(
                            tx.reject(ycoding_store::Error::Rejected("Selection superseded"))
                        );
                    }
                    ycoding_store::resources::set_kv(
                        tx,
                        &key,
                        &ycoding_store::session::Document::new(applied)?,
                        now,
                    )?;
                    if !changed && selected.profile.is_none() {
                        return Ok(());
                    }
                    projector::append(
                        tx,
                        &NewEvent {
                            id: projector::random_event_id()?.as_lossless().clone(),
                            aggregate_id: id.as_lossless().clone(),
                            created: now,
                            type_: "session.model.selected.1".into(),
                            data: ObjectEncoder::new()
                                .field("sessionID", &id)
                                .field("model", &selected)
                                .finish(),
                        },
                    )?;
                    if binding.is_some()
                        || reloaded
                            .model
                            .as_ref()
                            .is_some_and(|model| model.profile.is_some())
                    {
                        projector::append(
                            tx,
                            &NewEvent {
                                id: projector::random_event_id()?.as_lossless().clone(),
                                aggregate_id: id.as_lossless().clone(),
                                created: now,
                                type_: "session.profile.bound.1".into(),
                                data: ObjectEncoder::new()
                                    .field("sessionID", &id)
                                    .optional("binding", &binding)
                                    .finish(),
                            },
                        )?;
                    }
                    Ok(())
                })?
                .await?;
            drop(_transition);
            drop(_boundary);
            if changed
                && let Some(sdk) = self
                    .0
                    .services
                    .claude
                    .as_ref()
                    .and_then(|host| host.accounts.sdk())
            {
                sdk.cancel(attempted_id.as_lossless()).await;
            }
            Ok(model_switch::Outcome::Switched)
        })
        .await;
        if !matches!(&result, Ok(model_switch::Outcome::Switched)) {
            let key = model_switch::intent_key(id);
            let rejected = ObjectEncoder::new()
                .field("revision", &revision)
                .field("requested", target)
                .field("state", "rejected")
                .finish();
            let now = services.clock.now();
            services
                .store
                .client
                .submit(move |tx| {
                    if tx
                        .get::<ycoding_store::resources::KvTable>(&crate::session::key(&key))?
                        .is_some_and(|row| row.value.value() == &pending)
                    {
                        ycoding_store::resources::set_kv(
                            tx,
                            &key,
                            &ycoding_store::session::Document::new(rejected)?,
                            now,
                        )?;
                    }
                    Ok(())
                })?
                .await?;
        }
        result
    }
    async fn check_model_switch(
        &self,
        session: &session::Info,
        target: &model_schema::Ref,
        budget: i64,
        exact: bool,
    ) -> Result<model_switch::Outcome, IngressError> {
        let (session, target) = (session.clone(), target.clone());
        self.read_ingress(move |local| {
            let tokens = model_switch::context_tokens(
                &local.0.services.store,
                &session.id,
                &local.0.services.attachments,
                &target,
                local.uses_antigravity_cli(&target),
                (!exact).then_some(budget),
            )?;
            Ok(model_switch::decide_tokens(
                session.model.as_ref(),
                &target,
                tokens,
                budget,
            ))
        })
        .await
    }
    async fn compact_for_switch(
        &self,
        session: &session::Info,
        target: &model_schema::Ref,
        budget: i64,
        admission: Option<&crate::dots::authority::Admission>,
        guard: &super::super::step_boundary::Guard,
    ) -> Result<bool, IngressError> {
        let mut admitted = false;
        loop {
            let mut own = false;
            if let Some(admission) = admission {
                admission
                    .validate_async(&self.0.services.store, Some(&session.id))
                    .await?;
            }
            let active = self
                .0
                .services
                .store
                .compaction_pending(&session.id)
                .await?;
            let job = match active.first() {
                Some(job) => job.clone(),
                None => {
                    let boundary = match admitted {
                        true => None,
                        false => self.requested_place(&session.id).await?,
                    };
                    let Some(boundary) = boundary else {
                        return Ok(false);
                    };
                    let input = || {
                        self.compaction_input(
                            session,
                            boundary.clone(),
                            None,
                            session_compaction::Trigger::Automatic,
                            compaction_gate::target_input_tokens(budget),
                            compaction_policy::job_digest(
                                &self.0.services.compaction,
                                session.model.as_ref().unwrap_or(target),
                                "model-switch",
                            ),
                        )
                    };
                    if self
                        .0
                        .services
                        .store
                        .compaction_has_unchanged_deterministic_failure(input().await?)
                        .await?
                    {
                        return Ok(false);
                    }
                    if let Some(admission) = admission {
                        admission
                            .validate_async(&self.0.services.store, Some(&session.id))
                            .await?;
                    }
                    admitted = true;
                    own = true;
                    self.0
                        .services
                        .store
                        .compaction_admit(input().await?, self.0.services.clock.now())
                        .await?
                }
            };
            if let Some(admission) = admission
                && let Err(failure) = admission
                    .validate_async(&self.0.services.store, Some(&session.id))
                    .await
            {
                if own {
                    self.abandon_compaction(&job).await;
                }
                return Err(failure.into());
            }
            let selected = session.model.as_ref().unwrap_or(target);
            if self
                .run_compaction(session, selected, &job, Some(guard.clone()))
                .await?
                .status
                .as_str()
                != Some("ended")
            {
                return Ok(false);
            }
            if self
                .check_model_switch(
                    &self.require_session(&session.id).await?,
                    target,
                    budget,
                    false,
                )
                .await?
                == model_switch::Outcome::Switched
            {
                return Ok(true);
            }
        }
    }
    pub async fn compact(
        &self,
        id: &session::Id,
        job_id: Option<session_compaction::Id>,
    ) -> Result<Job, IngressError> {
        let place = self.request_place();
        let (request, job) = self
            .admit_compaction(id, job_id, false, place.is_some())
            .await?;
        if place.is_none() {
            return match job.status.as_str() {
                Some("pending" | "running") => Err(too_many_requests()),
                _ => Ok(job),
            };
        }
        self.settle_compaction(id, request, job).await
    }

    pub async fn compact_admitted(
        &self,
        id: &session::Id,
        job_id: Option<session_compaction::Id>,
    ) -> Result<(session_compaction::Id, Job), IngressError> {
        let place = self.request_place();
        let (request, job) = self
            .admit_compaction(id, job_id, false, place.is_some())
            .await?;
        if matches!(job.status.as_str(), Some("pending" | "running"))
            && let Some(waiter) =
                super::super::step_boundary::Keyed::claim(&self.0.settling, job.id.clone())
        {
            let place = place.ok_or_else(too_many_requests)?;
            let (local, id) = (self.clone(), id.clone());
            let (request, job) = (request.clone(), job.clone());
            crate::exec::spawn(async move {
                let _held = (waiter, place);
                if let Err(failure) = Box::pin(local.settle_compaction(&id, request, job)).await {
                    tracing::warn!(%failure, "Requested compaction ended without a settled job");
                }
            })
            .detach();
        }
        Ok((request, job))
    }

    fn request_place(&self) -> Option<super::super::step_boundary::Place> {
        super::super::step_boundary::for_client(&self.0.services.store.client)
            .free_place(super::super::step_boundary::Class::Request)
    }

    async fn settle_compaction(
        &self,
        id: &session::Id,
        request: session_compaction::Id,
        mut job: Job,
    ) -> Result<Job, IngressError> {
        let mut renewals = 0;
        loop {
            let ready = async {
                let session = self.require_session(id).await?;
                let selected = self.compaction_model(&session).await?;
                Ok::<_, IngressError>((session, selected))
            };
            let (session, selected) = match ready.await {
                Ok(ready) => ready,
                Err(failure) => {
                    self.abandon_compaction(&job).await;
                    return Err(failure);
                }
            };
            job = Box::pin(self.run_compaction(&session, &selected, &job, None)).await?;
            if !compaction_job::superseded(&job) || renewals == MAX_COMPACTION_RENEWALS {
                return Ok(job);
            }
            renewals += 1;
            match self
                .admit_compaction(id, Some(request.clone()), true, true)
                .await
            {
                Ok((_, renewed)) if renewed.id != job.id => job = renewed,
                Ok(_) | Err(IngressError::Compaction(_) | IngressError::Invalid(_)) => {
                    return Ok(job);
                }
                Err(failure) => return Err(failure),
            }
        }
    }

    async fn compaction_model(
        &self,
        session: &session::Info,
    ) -> Result<model_schema::Ref, IngressError> {
        if let Some(model) = &session.model {
            return Ok(model.clone());
        }
        self.read_ingress(|local| {
            let saved = local
                .0
                .services
                .credentials
                .all()
                .map_err(|error| IngressError::Invalid(error.to_string()))?;
            local
                .0
                .services
                .models
                .catalog()
                .default_selection(&saved)
                .ok_or_else(|| {
                    IngressError::Compaction(compaction_job::CompactionError::Conflict {
                        id: None,
                        message: "Selected model unavailable".into(),
                    })
                })
        })
        .await
    }

    async fn admit_compaction(
        &self,
        id: &session::Id,
        job_id: Option<session_compaction::Id>,
        renew: bool,
        placed: bool,
    ) -> Result<(session_compaction::Id, Job), IngressError> {
        let session = self.require_session(id).await?;
        let store = &self.0.services.store;
        if !renew
            && let Some(request) = &job_id
            && let Some(job) = store.compaction_requested(id, request).await?
        {
            return Ok((request.clone(), job));
        }
        if !placed {
            return Err(too_many_requests());
        }
        let boundary = self
            .requested_place(id)
            .await?
            .ok_or_else(no_compaction_boundary)?;
        let request = match job_id {
            Some(request) => request,
            None => compaction_job::new_id()?,
        };
        let conflict = |message: String| {
            IngressError::Compaction(compaction_job::CompactionError::Conflict {
                id: None,
                message,
            })
        };
        let saved = self
            .read_ingress(|local| {
                local
                    .0
                    .services
                    .credentials
                    .all()
                    .map_err(|error| IngressError::Invalid(error.to_string()))
            })
            .await?;
        let selected = self.compaction_model(&session).await?;
        let (context, route) = if self.uses_antigravity_cli(&selected) {
            let agents = self.0.services.agents.snapshot();
            let agent = agents
                .resolve(session.agent.as_ref())
                .ok_or_else(|| error("agent.not-found", "Selected agent is unavailable"))?;
            let context = antigravity::launch_context(
                id,
                &agent.id,
                session_message::Id::from_event(&projector::random_event_id()?),
            );
            Box::pin(self.antigravity_capacity(&selected, &context))
                .await
                .map(|capacity| {
                    (
                        capacity - self.0.services.compaction.output_reserve_tokens(None),
                        "antigravity-acp".to_string(),
                    )
                })
        } else {
            Box::pin(
                self.resolve_model(
                    &selected,
                    &saved,
                    self.read_session(id, |store, id| Ok(store.profile_binding(id)?))
                        .await?
                        .as_ref(),
                ),
            )
            .await
            .map(|resolved| {
                let route = resolved.model.route.id.clone();
                let window = context_pressure::effective_input_window(
                    &resolved.resolved.info,
                    self.output_reserve(&session, &route),
                );
                (window, route)
            })
        }
        .map_err(|error| match error {
            Error::Runner(error) => conflict(error.message.to_utf8().unwrap_or_default()),
            error => IngressError::Execution(error),
        })?;
        let policy = &self.0.services.compaction;
        let hard_cap = context - policy.context_safety_margin_tokens;
        if hard_cap <= 0 {
            return Err(IngressError::Compaction(
                compaction_job::CompactionError::Conflict {
                    id: None,
                    message: if context <= 0 {
                        "Selected model has no known context limit; set its limit.context to compact"
                            .into()
                    } else {
                        "Selected model has no positive compaction input budget".into()
                    },
                },
            ));
        }
        self.0
            .services
            .store
            .ensure_compaction_revision(id, self.0.services.clock.now())
            .await?;
        let input = self
            .compaction_input(
                &session,
                boundary,
                Some(request.clone()),
                session_compaction::Trigger::Manual,
                compaction_gate::target_input_tokens(hard_cap),
                compaction_policy::job_digest(policy, &selected, &route),
            )
            .await?;
        let job = store
            .compaction_request(input, renew, self.0.services.clock.now())
            .await?;
        Ok((request, job))
    }

    pub(super) fn output_reserve(&self, session: &session::Info, route: &str) -> i64 {
        let agents = self.0.services.agents.snapshot();
        let requested =
            context_pressure::requested_output_tokens(agents.resolve(session.agent.as_ref()))
                .filter(|_| !cache_diagnostics::subscription_context(route));
        self.0.services.compaction.output_reserve_tokens(requested)
    }

    async fn requested_place(
        &self,
        id: &session::Id,
    ) -> Result<Option<(session_message::Id, i64)>, IngressError> {
        let id = id.clone();
        self.read_ingress(move |local| Ok(local.requested_boundary(&id)?))
            .await
    }

    async fn compaction_input(
        &self,
        session: &session::Info,
        (message, seq): (session_message::Id, i64),
        id: Option<session_compaction::Id>,
        trigger: session_compaction::Trigger,
        budget: i64,
        config_digest: String,
    ) -> Result<compaction_job::AdmitInput, IngressError> {
        let owner = session.id.clone();
        let revision = self
            .read_ingress(move |local| {
                Ok(local
                    .0
                    .services
                    .store
                    .client
                    .snapshot()?
                    .get::<ContextStateTable>(&crate::session::key(owner.as_lossless()))?
                    .map_or(0, |state| state.revision))
            })
            .await?;
        Ok(compaction_job::AdmitInput {
            id,
            session: session.id.clone(),
            trigger,
            requested_through_message: message,
            requested_through_seq: seq,
            base_context_revision: revision,
            target_max_input_tokens: budget,
            config_digest,
            pressure: None,
        })
    }
    pub async fn command(
        &self,
        execution: &crate::session::execution::Execution,
        commands: &command::Service,
        mcp: Option<&crate::resources::mcp::Service>,
        config: &Configuration,
        input: CommandInput<'_>,
    ) -> Result<AdmissionReceipt, IngressError> {
        self.command_from(
            execution,
            commands,
            mcp,
            config,
            input,
            crate::session::autonomy::Origin::User,
        )
        .await
    }
    pub async fn command_from(
        &self,
        execution: &crate::session::execution::Execution,
        commands: &command::Service,
        mcp: Option<&crate::resources::mcp::Service>,
        config: &Configuration,
        input: CommandInput<'_>,
        origin: crate::session::autonomy::Origin,
    ) -> Result<AdmissionReceipt, IngressError> {
        self.command_with_paths_from(
            execution,
            commands,
            mcp,
            config,
            input,
            (origin, Vec::new()),
        )
        .await
    }

    pub async fn command_with_paths(
        &self,
        execution: &crate::session::execution::Execution,
        commands: &command::Service,
        mcp: Option<&crate::resources::mcp::Service>,
        config: &Configuration,
        input: CommandInput<'_>,
        paths: Vec<super::super::attachment_admission::VerifiedPath>,
    ) -> Result<AdmissionReceipt, IngressError> {
        self.command_with_paths_from(
            execution,
            commands,
            mcp,
            config,
            input,
            (crate::session::autonomy::Origin::User, paths),
        )
        .await
    }

    async fn command_with_paths_from(
        &self,
        execution: &crate::session::execution::Execution,
        commands: &command::Service,
        mcp: Option<&crate::resources::mcp::Service>,
        config: &Configuration,
        input: CommandInput<'_>,
        cue: (
            crate::session::autonomy::Origin,
            Vec<super::super::attachment_admission::VerifiedPath>,
        ),
    ) -> Result<AdmissionReceipt, IngressError> {
        let (origin, paths) = cue;
        let agents = self.0.services.agents.snapshot();
        let lock = self.ingress_lock(instructions::join(
            &["command:".into(), input.request.id.as_lossless().clone()],
            "",
        ));
        let _guard = lock.lock().await;
        let current = self.require_session(&input.request.session_id).await?;
        let input_id = input.request.id.clone();
        let (exists, receipt) = self
            .read_session(&input.request.session_id, move |store, id| {
                if store.pending(&input_id)?.is_some() || store.message(&input_id)?.is_some() {
                    return Ok((true, None));
                }
                Ok((false, store.admission(id, &input_id, "user")?))
            })
            .await?;
        if exists {
            return Ok(execution
                .prompt_with_origin(input.request, input.resume, origin)
                .await?);
        }
        if let Some(receipt) = receipt {
            return Ok(receipt);
        }
        let command = commands.get(input.name);
        let agent = command
            .and_then(|command| command.agent.as_ref())
            .or(input.agent.as_ref());
        if agent.and_then(LosslessString::as_str) == Some("decision") {
            return Err(IngressError::CommandEvaluation {
                command: input.name.clone(),
                message:
                    "The internal decision helper cannot be selected as a foreground Session agent."
                        .into(),
            });
        }
        let mut request = input.request;
        let session_pending::Message::User(user) = &mut request.input else {
            return Err(IngressError::Invalid("Command requires user input".into()));
        };
        let evaluated = match command {
            Some(command) => crate::session::command::evaluate(
                &command.template,
                input.arguments,
                Path::new(
                    current
                        .location
                        .directory
                        .as_lossless()
                        .as_str()
                        .ok_or_else(|| {
                            IngressError::Invalid("Session directory is not Unicode".into())
                        })?,
                ),
                config,
            )
            .await
            .map(|expansion| {
                for file in user.data.files.iter_mut().flatten() {
                    file.mention = file
                        .mention
                        .as_ref()
                        .and_then(|mention| expansion.mention(mention));
                }
                Some(expansion.into_text())
            }),
            None => match mcp {
                Some(mcp) => {
                    crate::session::command::evaluate_mcp(mcp, input.name, input.arguments)
                        .await
                        .inspect(|_| {
                            for file in user.data.files.iter_mut().flatten() {
                                file.mention = None;
                            }
                        })
                }
                None => Ok(None),
            },
        };
        let text = evaluated
            .map_err(|message| IngressError::CommandEvaluation {
                command: input.name.clone(),
                message,
            })?
            .ok_or_else(|| IngressError::CommandNotFound(input.name.clone()))?;
        let model = command
            .and_then(|command| command.model.as_ref())
            .or_else(|| {
                command
                    .and_then(|command| command.agent.as_ref())
                    .and_then(|agent| agents.get(agent))
                    .and_then(|agent| agent.model.as_ref())
            })
            .or(input.model.as_ref());
        if let Some(agent) = agent.filter(|agent| current.agent.as_ref() != Some(*agent)) {
            self.switch_agent(&current.id, agent).await?;
        }
        if let Some(model) = model {
            match self
                .switch_model(execution.coordinator(), &current.id, model, None)
                .await
            {
                Ok(_) => {}
                Err(error) => {
                    return Err(IngressError::CommandEvaluation {
                        command: input.name.clone(),
                        message: match error {
                            IngressError::Execution(Error::Runner(error)) => {
                                String::from_utf16_lossy(
                                    &error.message.code_units().collect::<Vec<_>>(),
                                )
                            }
                            error => error.to_string(),
                        },
                    });
                }
            }
        }
        user.data.text = text;
        if user.delivery == ycoding_schema::session_delivery::Delivery::Queue {
            user.data
                .metadata
                .get_or_insert_with(JsonObject::new)
                .insert("expandedCommand".into(), JsonValue::Bool(true));
        }
        let cue = if let (Some(name), Some(arguments)) =
            (input.name.as_str(), input.arguments.as_str())
            && !name
                .chars()
                .chain(arguments.chars())
                .any(|c| matches!(c, '\'' | '"' | '\\'))
        {
            Some(super::CommandCue(
                std::iter::once(name.to_owned())
                    .chain(arguments.split_whitespace().map(str::to_owned))
                    .collect(),
            ))
        } else {
            None
        };
        let admitted = execution
            .prompt_command(request, input.resume, origin, cue, paths)
            .await?;
        Ok(admitted)
    }
    pub async fn shell(
        &self,
        coordinator: &Coordinator,
        input: ShellInput<'_>,
    ) -> Result<(), IngressError> {
        let session = self.require_session(input.session).await?;
        let lock = self.ingress_lock(instructions::join(
            &["shell:".into(), input.session.as_lossless().clone()],
            "",
        ));
        let _guard = lock.lock().await;
        let outcome: Result<(), IngressError> = coordinator
            .with_transition(input.session, async {
                coordinator.await_idle(input.session).await;
                let mut metadata = JsonObject::new();
                metadata.insert(
                    "workdir".into(),
                    JsonValue::String(session.location.directory.as_lossless().clone()),
                );
                metadata.insert("source".into(), JsonValue::String("session.shell".into()));
                let guardrails = self.0.services.guardrails.clone();
                let guardrail_input = guardrails::Input {
                    session_id: session.id.clone(),
                    action: "shell".into(),
                    resources: vec![input.command.clone()],
                    metadata: Some(metadata),
                    skip_review: false,
                    holder: None,
                    source: None,
                };
                let admission =
                    crate::exec::spawn_blocking(move || guardrails.assert(guardrail_input))
                        .await
                        .map_err(|_| ycoding_store::Error::Closed)?
                        .map_err(IngressError::Guardrail)?;
                let reservation = match admission.wait {
                    Some(wait) => wait
                        .await
                        .map_err(|_| {
                            IngressError::Invalid("Shell guardrail wait cancelled".into())
                        })?
                        .map_err(IngressError::Guardrail)?,
                    None => admission.reservation.ok_or_else(|| {
                        IngressError::Invalid("Shell admission lacks reservation".into())
                    })?,
                };
                let mut metadata = JsonObject::new();
                metadata.insert(
                    "sessionID".into(),
                    JsonValue::String(session.id.as_lossless().clone()),
                );
                let execution = self
                    .read_session(&session.id, |store, id| {
                        Ok(crate::session::autonomy::Service::new(store.client.clone())
                            .effective(id)
                            .map(|effective| effective.execution)
                            .unwrap_or(crate::session::autonomy::ExecutionMode::Sandboxed))
                    })
                    .await?;
                let create = shell::CreateInput {
                    command: input.command,
                    cwd: Some(session.location.directory.as_lossless().clone()),
                    timeout: ycoding_schema::schema::NonNegativeInt::new(0).expect("zero"),
                    memory_limit_mb: None,
                    metadata: Some(metadata),
                };
                let shell = input.shell.clone();
                let config = input.config.clone();
                let mut prepared = crate::exec::spawn_blocking(move || {
                    shell.prepare_with_execution(create, &config, execution)
                })
                .await
                .map_err(|_| ycoding_store::Error::Closed)?
                .map_err(IngressError::Io)?;
                let started = input
                    .shell
                    .create(&mut prepared)
                    .await
                    .map_err(IngressError::Io)?;
                let event_id = input
                    .id
                    .map(|id| {
                        event::Id::new(format!(
                            "evt_{}",
                            id.as_lossless()
                                .to_utf8()
                                .unwrap_or_default()
                                .trim_start_matches("msg_")
                        ))
                    })
                    .transpose()
                    .map_err(|error| IngressError::Invalid(error.to_string()))?
                    .unwrap_or(projector::random_event_id()?);
                let event = NewEvent {
                    id: event_id.as_lossless().clone(),
                    aggregate_id: session.id.as_lossless().clone(),
                    created: self.0.services.clock.now(),
                    type_: "session.shell.started.1".into(),
                    data: ObjectEncoder::new()
                        .field("sessionID", &session.id)
                        .field("shell", &started)
                        .finish(),
                };
                let warnings = prepared
                    .warnings
                    .iter()
                    .map(|warning| JsonValue::String(warning.as_str().into()))
                    .collect::<Vec<_>>();
                if warnings.is_empty() {
                    self.0.services.store.publish(event).await?;
                } else {
                    let mut metadata = JsonObject::new();
                    metadata.insert("sandboxWarnings".into(), JsonValue::Array(warnings));
                    self.0
                        .services
                        .store
                        .client
                        .submit(move |tx| projector::append_with_metadata(tx, &event, metadata))?
                        .await?;
                }
                let ended = match input.shell.wait(&started.id).await {
                    Ok(ended) => ended,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        let mut ended = started.clone();
                        ended.status = shell::Status::Killed;
                        ended.time.completed = Some(
                            ycoding_schema::schema::Finite::new(self.0.services.clock.now() as f64)
                                .map_err(|error| IngressError::Invalid(error.to_string()))?,
                        );
                        ended
                    }
                    Err(error) => return Err(IngressError::Io(error)),
                };
                let output = match input.shell.output(&started.id, 0, 1024 * 1024).await {
                    Ok(output) => output,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        let output = "Shell command output is no longer available.".to_owned();
                        crate::platform::shell::paging::Page {
                            cursor: output.len(),
                            size: output.len(),
                            output,
                            truncated: false,
                        }
                    }
                    Err(error) => return Err(IngressError::Io(error)),
                };
                publish(
                    &self.0.services.store,
                    &session.id,
                    None,
                    "session.shell.ended",
                    ObjectEncoder::new()
                        .field("shell", &ended)
                        .field(
                            "output",
                            &ObjectEncoder::new()
                                .field("output", output.output.as_str())
                                .field("cursor", &(output.cursor as f64))
                                .field("size", &(output.size as f64))
                                .field("truncated", &output.truncated)
                                .finish(),
                        )
                        .finish(),
                    self.0.services.clock.now(),
                )
                .await?;
                reservation.release();
                Ok(())
            })
            .await?;
        let wake = coordinator.wake(input.session);
        outcome?;
        wake?;
        Ok(())
    }
    pub async fn move_to(
        &self,
        coordinator: &Coordinator,
        id: &session::Id,
        destination: &location::Info,
        lease: DirectoryLease,
    ) -> Result<(), IngressError> {
        let _transition = coordinator.transition(id).await?;
        let current = self.require_session(id).await?;
        let target = location::Ref {
            directory: destination.directory.clone(),
            workspace_id: destination.workspace_id.clone(),
        };
        if current.location == target {
            return Ok(());
        }
        if coordinator.is_active(id) {
            coordinator.interrupt(id, InterruptReason::User).await?;
            coordinator.await_idle(id).await;
        }
        let directory = Path::new(
            destination
                .directory
                .as_lossless()
                .as_str()
                .ok_or_else(|| IngressError::Invalid("Destination is not Unicode".into()))?,
        );
        let project_directory = Path::new(
            destination
                .project
                .directory
                .as_lossless()
                .as_str()
                .ok_or_else(|| IngressError::Invalid("Project directory is not Unicode".into()))?,
        );
        let common = directory
            .components()
            .zip(project_directory.components())
            .take_while(|(left, right)| left == right)
            .count();
        let subpath = if common == 0 {
            directory.to_path_buf()
        } else {
            project_directory
                .components()
                .skip(common)
                .map(|_| Path::new(".."))
                .chain(
                    directory
                        .components()
                        .skip(common)
                        .map(|component| Path::new(component.as_os_str())),
                )
                .collect::<PathBuf>()
        }
        .to_string_lossy()
        .replace('\\', "/");
        let subpath =
            RelativePath::new(subpath).map_err(|error| IngressError::Invalid(error.to_string()))?;
        let moved = super::event(
            id,
            None,
            "session.moved",
            ObjectEncoder::new()
                .field("location", &target)
                .field("projectID", &destination.project.id)
                .field("subpath", &subpath)
                .finish(),
            self.0.services.clock.now(),
        )?;
        self.0
            .services
            .store
            .client
            .submit(move |tx| {
                projector::append(tx, &moved)?;
                Ok(lease)
            })?
            .await?;
        Ok(())
    }
}

fn too_many_requests() -> IngressError {
    IngressError::Compaction(compaction_job::CompactionError::Conflict {
        id: None,
        message:
            "Too many Sessions are waiting to be compacted. Try again when one of them has finished"
                .into(),
    })
}

fn no_compaction_boundary() -> IngressError {
    IngressError::Compaction(compaction_job::CompactionError::Conflict {
        id: None,
        message: "Session has no completed message boundary to compact".into(),
    })
}
