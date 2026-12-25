use super::{core_adapter::StdioContext, dot_events::DotEventRouter};
use crate::{
    Dispatcher, Environment, Invocation, connector::mcp::direct_outcome, convert,
    dispatch::ExternalAdmission,
};
use prost::Message;
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex, atomic::AtomicBool},
};
use ycoding_core::{
    coordination::runtime::{AttachInput, MemberInput},
    dots::native::Lifecycle,
    tools::external,
    ycoding_ai::llm::{ToolDefinition, ToolOutput},
    ycoding_schema::{
        DomainDecode, DomainEncode, JsonObject, JsonValue, LosslessString, Nullable, ObjectEncoder,
        coordination, domain, schema::PositiveInt, session, session_error,
    },
    ycoding_store::{
        KeyPart, resources,
        session::{Document, SessionTable},
        tuple_key,
    },
};
use ycoding_protocol::{OPERATIONS, domain_json, v5};

#[derive(Clone, Default)]
pub struct DotProjects {
    requests: Arc<Mutex<BTreeMap<String, (JsonValue, JsonValue)>>>,
}

impl DotProjects {
    pub fn new() -> Self {
        Self::default()
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn call(
        &self,
        name: &str,
        arguments: &JsonValue,
        context: &StdioContext,
        environment_id: &str,
        dispatcher: &Arc<Dispatcher>,
        environment: &Arc<Environment>,
        dot_events: Option<&DotEventRouter>,
        external: Option<ExternalAdmission>,
        lifecycle: Option<Lifecycle>,
    ) -> Option<(JsonValue, bool)> {
        if !matches_tool(name) {
            return None;
        }
        let outcome = match name {
            "dot_session_ensure" => {
                self.tool_ensure_session(
                    arguments,
                    context,
                    environment_id,
                    environment,
                    dot_events,
                    external,
                )
                .await
            }
            "project_promote_master" => {
                self.tool_promote_master(
                    arguments,
                    context,
                    environment_id,
                    environment,
                    dot_events,
                    external,
                )
                .await
            }
            "project_member_create" => {
                self.tool_member_create(arguments, environment, external)
                    .await
            }
            "project_member_delete" => {
                self.tool_member_delete(arguments, dispatcher, environment, lifecycle)
                    .await
            }
            "project_delete" => {
                self.tool_project_delete(arguments, dispatcher, environment, lifecycle)
                    .await
            }
            _ => return None,
        };
        Some(direct_outcome(outcome))
    }

    fn cached(
        &self,
        tool: &str,
        request_id: &str,
        arguments: &JsonValue,
    ) -> Result<Option<JsonValue>, external::Outcome> {
        let key = format!("{tool}:{request_id}");
        let state = self
            .requests
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Some((saved_args, saved_result)) = state.get(&key) else {
            return Ok(None);
        };
        if saved_args == arguments {
            return Ok(Some(saved_result.clone()));
        }
        Err(failed(
            "tool.conflict",
            "requestID was already used with different arguments",
        ))
    }

    fn remember(&self, tool: &str, request_id: &str, arguments: &JsonValue, result: &JsonValue) {
        let key = format!("{tool}:{request_id}");
        self.requests
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(key, (arguments.clone(), result.clone()));
    }

    async fn tool_ensure_session(
        &self,
        arguments: &JsonValue,
        context: &StdioContext,
        environment_id: &str,
        environment: &Arc<Environment>,
        dot_events: Option<&DotEventRouter>,
        external: Option<ExternalAdmission>,
    ) -> external::Outcome {
        if let Err(message) = check_object_keys(
            arguments,
            &[
                "requestID",
                "threadID",
                "directory",
                "title",
                "sessionID",
                "agent",
                "model",
            ],
        ) {
            return invalid(message);
        }
        let Some(request_id) = required_id(arguments, "requestID") else {
            return invalid("requestID must be nonempty text (1-256 characters)");
        };
        match self.cached("dot_session_ensure", &request_id, arguments) {
            Ok(Some(saved)) => return completed(saved),
            Ok(None) => {}
            Err(outcome) => return outcome,
        }
        match self
            .ensure_session_inner(
                &request_id,
                arguments,
                context,
                environment_id,
                environment,
                dot_events,
                external,
            )
            .await
        {
            Ok(result) => {
                self.remember("dot_session_ensure", &request_id, arguments, &result);
                completed(result)
            }
            Err(outcome) => outcome,
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn ensure_session_inner(
        &self,
        request_id: &str,
        arguments: &JsonValue,
        context: &StdioContext,
        environment_id: &str,
        environment: &Arc<Environment>,
        dot_events: Option<&DotEventRouter>,
        external: Option<ExternalAdmission>,
    ) -> Result<JsonValue, external::Outcome> {
        let core = environment
            .services
            .core
            .as_ref()
            .ok_or_else(|| failed("tool.unavailable", "Core is not ready"))?;
        let thread_id = match get(arguments, "threadID") {
            None | Some(JsonValue::Null) => context.thread_id.clone(),
            Some(JsonValue::String(value))
                if value.as_str().is_some_and(|text| !text.trim().is_empty()) =>
            {
                Some(value.as_str().unwrap().trim().to_owned())
            }
            _ => return Err(invalid("threadID must be nonempty text")),
        };
        let requested_id = match get(arguments, "sessionID") {
            None | Some(JsonValue::Null) => None,
            Some(value) => Some(
                session::Id::decode(value)
                    .map_err(|_| invalid("sessionID must name a valid Session"))?,
            ),
        };
        let mapping_key = thread_id.as_deref().map(|thread| {
            LosslessString::from(format!("dots.cca.thread.{environment_id}.{thread}"))
        });

        if let Some(key) = mapping_key.as_ref()
            && let Some(existing_id) = read_thread_mapping(core.locations.client(), key)
            && let Ok(Some(existing)) = core.sessions.get_async(&existing_id).await
            && existing.parent_id.is_none()
            && existing.time.archived.is_none()
        {
            return Ok(ObjectEncoder::new()
                .optional("threadID", &thread_id.as_deref().map(LosslessString::from))
                .field("sessionID", &existing.id)
                .field("created", &false)
                .field("session", &existing.encode())
                .finish());
        }

        let directory = resolve_directory(
            get(arguments, "directory"),
            context.cwd.as_deref(),
            core.roots.as_ref().map(|roots| roots.home.as_path()),
        )?;
        let title = match get(arguments, "title") {
            Some(JsonValue::String(value))
                if value.as_str().is_some_and(|text| !text.trim().is_empty()) =>
            {
                Some(value.as_str().unwrap().trim().to_owned())
            }
            None | Some(JsonValue::Null) => {
                let looked_up = match (thread_id.as_deref(), dot_events) {
                    (Some(thread), Some(router)) => router.thread_name(thread).await,
                    _ => None,
                };
                looked_up.or_else(|| {
                    Path::new(&directory)
                        .file_name()
                        .and_then(|name| name.to_str())
                        .filter(|name| !name.is_empty())
                        .map(|name| format!("Dots · {name}"))
                })
            }
            _ => return Err(invalid("title must be nonempty text")),
        };
        let agent = optional_agent(get(arguments, "agent"))?;
        let model = optional_model(get(arguments, "model"))?;
        let created = create_root_session(
            environment,
            request_id,
            requested_id.as_ref(),
            &directory,
            title.as_deref(),
            agent.as_deref(),
            model,
            external,
            true,
        )
        .await?;

        if let Some(key) = mapping_key {
            write_thread_mapping(core.locations.client(), &key, &created.id).await?;
        }

        Ok(ObjectEncoder::new()
            .optional("threadID", &thread_id.as_deref().map(LosslessString::from))
            .field("sessionID", &created.id)
            .field("created", &true)
            .field("session", &created.encode())
            .finish())
    }

    async fn tool_promote_master(
        &self,
        arguments: &JsonValue,
        context: &StdioContext,
        environment_id: &str,
        environment: &Arc<Environment>,
        dot_events: Option<&DotEventRouter>,
        external: Option<ExternalAdmission>,
    ) -> external::Outcome {
        if let Err(message) = check_object_keys(
            arguments,
            &[
                "requestID",
                "sessionID",
                "threadID",
                "directory",
                "title",
                "agent",
                "model",
                "groupID",
                "name",
                "memberSessionIDs",
                "maxConcurrency",
                "delegatedDecisions",
                "keepPreviousMasterAsMember",
            ],
        ) {
            return invalid(message);
        }
        let Some(request_id) = required_id(arguments, "requestID") else {
            return invalid("requestID must be nonempty text (1-256 characters)");
        };
        match self.cached("project_promote_master", &request_id, arguments) {
            Ok(Some(saved)) => return completed(saved),
            Ok(None) => {}
            Err(outcome) => return outcome,
        }
        match self
            .promote_master_inner(
                &request_id,
                arguments,
                context,
                environment_id,
                environment,
                dot_events,
                external,
            )
            .await
        {
            Ok(result) => {
                self.remember("project_promote_master", &request_id, arguments, &result);
                completed(result)
            }
            Err(outcome) => outcome,
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn promote_master_inner(
        &self,
        request_id: &str,
        arguments: &JsonValue,
        context: &StdioContext,
        environment_id: &str,
        environment: &Arc<Environment>,
        dot_events: Option<&DotEventRouter>,
        external: Option<ExternalAdmission>,
    ) -> Result<JsonValue, external::Outcome> {
        let core = environment
            .services
            .core
            .as_ref()
            .ok_or_else(|| failed("tool.unavailable", "Core is not ready"))?;
        let runtime = core
            .coordination_runtime
            .as_ref()
            .ok_or_else(|| failed("tool.unavailable", "Project runtime is not bound"))?;
        let thread_id = match get(arguments, "threadID") {
            None | Some(JsonValue::Null) => context.thread_id.clone(),
            Some(JsonValue::String(value))
                if value.as_str().is_some_and(|text| !text.trim().is_empty()) =>
            {
                Some(value.as_str().unwrap().trim().to_owned())
            }
            _ => return Err(invalid("threadID must be nonempty text")),
        };
        let (master_session, resolved_thread_id) = match get(arguments, "sessionID") {
            Some(value) if !matches!(value, JsonValue::Null) => {
                let id = session::Id::decode(value)
                    .map_err(|_| invalid("sessionID must name a valid Session"))?;
                let info = core
                    .sessions
                    .get(&id)
                    .map_err(|_| failed("tool.unavailable", "Session store is unavailable"))?
                    .ok_or_else(|| {
                        failed(
                            "tool.session_not_found",
                            &format!(
                                "Session {} does not exist",
                                id.as_lossless().as_str().unwrap_or("")
                            ),
                        )
                    })?;
                if info.parent_id.is_some() || info.time.archived.is_some() {
                    return Err(invalid("sessionID must name an active root Session"));
                }
                (info, thread_id)
            }
            _ => {
                let mut ensure_args = ObjectEncoder::new().field("requestID", request_id);
                if let Some(thread) = &thread_id {
                    ensure_args = ensure_args.field("threadID", thread.as_str());
                }
                if let Some(directory) = get(arguments, "directory") {
                    ensure_args = ensure_args.field("directory", directory);
                }
                if let Some(title) = get(arguments, "title") {
                    ensure_args = ensure_args.field("title", title);
                }
                if let Some(agent) = get(arguments, "agent") {
                    ensure_args = ensure_args.field("agent", agent);
                }
                if let Some(model) = get(arguments, "model") {
                    ensure_args = ensure_args.field("model", model);
                }
                let ensured = self
                    .ensure_session_inner(
                        request_id,
                        &ensure_args.finish(),
                        context,
                        environment_id,
                        environment,
                        dot_events,
                        external,
                    )
                    .await?;
                let id = session::Id::decode(
                    get(&ensured, "sessionID")
                        .ok_or_else(|| failed("tool.unavailable", "Ensured session missing ID"))?,
                )
                .map_err(|_| failed("tool.unavailable", "Ensured session ID invalid"))?;
                let info = core
                    .sessions
                    .get(&id)
                    .map_err(|_| failed("tool.unavailable", "Session store is unavailable"))?
                    .ok_or_else(|| {
                        failed("tool.unavailable", "Ensured session could not be loaded")
                    })?;
                let resolved_thread = text(get(&ensured, "threadID")).map(str::to_owned);
                (info, resolved_thread)
            }
        };

        let requested_members = parse_session_id_list(get(arguments, "memberSessionIDs"))?;
        let requested_name = match get(arguments, "name") {
            None | Some(JsonValue::Null) => None,
            Some(JsonValue::String(value))
                if value.as_str().is_some_and(|text| !text.trim().is_empty()) =>
            {
                Some(LosslessString::from(value.as_str().unwrap().trim()))
            }
            _ => return Err(invalid("name must be nonempty text")),
        };
        let requested_concurrency = match get(arguments, "maxConcurrency") {
            None => None,
            Some(JsonValue::Null) => Some(Nullable::Null),
            Some(value) => Some(Nullable::Value(
                PositiveInt::decode(value)
                    .map_err(|_| invalid("maxConcurrency must be a positive integer"))?,
            )),
        };
        let requested_decisions = match get(arguments, "delegatedDecisions") {
            None | Some(JsonValue::Null) => None,
            Some(value) => Some(
                coordination::DelegatedDecisions::decode(value)
                    .map_err(|_| invalid("delegatedDecisions is invalid"))?,
            ),
        };
        let keep_previous = match get(arguments, "keepPreviousMasterAsMember") {
            None | Some(JsonValue::Null) => true,
            Some(&JsonValue::Bool(value)) => value,
            _ => return Err(invalid("keepPreviousMasterAsMember must be a boolean")),
        };

        let group_info = match get(arguments, "groupID") {
            None | Some(JsonValue::Null) => {
                let name = requested_name.unwrap_or_else(|| master_session.title.clone());
                let members = requested_members
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|id| id != &master_session.id)
                    .collect::<Vec<_>>();
                let created = core
                    .coordination
                    .create(coordination::CreateInput {
                        name,
                        master_session_id: master_session.id.clone(),
                        member_session_ids: members,
                        outcome: None,
                    })
                    .await
                    .map_err(coordination_failure)?;
                if requested_concurrency.is_some() || requested_decisions.is_some() {
                    let current = runtime
                        .get(&created.id)
                        .await
                        .map_err(coordination_failure)?;
                    let settings = coordination::GroupSettings {
                        concurrency: requested_concurrency.unwrap_or(current.settings.concurrency),
                        delegated_decisions: requested_decisions
                            .or(current.settings.delegated_decisions),
                    };
                    core.coordination
                        .update(
                            &created.id,
                            coordination::UpdateInput {
                                revision: current.revision,
                                name: None,
                                master_session_id: None,
                                member_session_ids: None,
                                settings: Some(settings),
                            },
                        )
                        .await
                        .map_err(coordination_failure)?;
                }
                runtime
                    .get(&created.id)
                    .await
                    .map_err(coordination_failure)?
            }
            Some(value) => {
                let group_id = coordination::GroupId::decode(value)
                    .map_err(|_| invalid("groupID must name a valid Project"))?;
                let current = runtime.get(&group_id).await.map_err(coordination_failure)?;
                let mut members = Vec::new();
                for existing in &current.members {
                    if existing.session_id != master_session.id
                        && !members.contains(&existing.session_id)
                    {
                        members.push(existing.session_id.clone());
                    }
                }
                if keep_previous
                    && current.master.session_id != master_session.id
                    && !members.contains(&current.master.session_id)
                {
                    members.push(current.master.session_id.clone());
                }
                if let Some(extra) = requested_members {
                    for id in extra {
                        if id != master_session.id && !members.contains(&id) {
                            members.push(id);
                        }
                    }
                }
                let settings = if requested_concurrency.is_some() || requested_decisions.is_some() {
                    Some(coordination::GroupSettings {
                        concurrency: requested_concurrency.unwrap_or(current.settings.concurrency),
                        delegated_decisions: requested_decisions
                            .or(current.settings.delegated_decisions),
                    })
                } else {
                    None
                };
                core.coordination
                    .update(
                        &group_id,
                        coordination::UpdateInput {
                            revision: current.revision,
                            name: requested_name,
                            master_session_id: Some(master_session.id.clone()),
                            member_session_ids: Some(members),
                            settings,
                        },
                    )
                    .await
                    .map_err(coordination_failure)?;
                runtime.get(&group_id).await.map_err(coordination_failure)?
            }
        };

        Ok(ObjectEncoder::new()
            .field("groupID", &group_info.id)
            .field("masterSessionID", &master_session.id)
            .optional(
                "threadID",
                &resolved_thread_id.as_deref().map(LosslessString::from),
            )
            .field("group", &group_info.encode())
            .finish())
    }

    async fn tool_member_create(
        &self,
        arguments: &JsonValue,
        environment: &Arc<Environment>,
        external: Option<ExternalAdmission>,
    ) -> external::Outcome {
        if let Err(message) = check_object_keys(
            arguments,
            &[
                "requestID",
                "groupID",
                "directory",
                "id",
                "title",
                "agent",
                "model",
                "ownerSessionID",
            ],
        ) {
            return invalid(message);
        }
        let Some(request_id) = required_id(arguments, "requestID") else {
            return invalid("requestID must be nonempty text (1-256 characters)");
        };
        match self.cached("project_member_create", &request_id, arguments) {
            Ok(Some(saved)) => return completed(saved),
            Ok(None) => {}
            Err(outcome) => return outcome,
        }
        let result = async {
            let core = environment
                .services
                .core
                .as_ref()
                .ok_or_else(|| failed("tool.unavailable", "Core is not ready"))?;
            let runtime = core
                .coordination_runtime
                .as_ref()
                .ok_or_else(|| failed("tool.unavailable", "Project runtime is not bound"))?;
            let group_id = get(arguments, "groupID")
                .ok_or_else(|| invalid("missing groupID"))
                .and_then(|value| {
                    coordination::GroupId::decode(value)
                        .map_err(|_| invalid("groupID must name a valid Project"))
                })?;
            let group = runtime.get(&group_id).await.map_err(coordination_failure)?;
            let directory = resolve_directory(get(arguments, "directory"), None, None)?;
            let requested_id = match get(arguments, "id") {
                None | Some(JsonValue::Null) => None,
                Some(value) => Some(
                    session::Id::decode(value)
                        .map_err(|_| invalid("id must name a valid Session"))?,
                ),
            };
            let title = match get(arguments, "title") {
                None | Some(JsonValue::Null) => None,
                Some(JsonValue::String(value))
                    if value.as_str().is_some_and(|text| !text.trim().is_empty()) =>
                {
                    Some(value.as_str().unwrap().trim().to_owned())
                }
                _ => return Err(invalid("title must be nonempty text")),
            };
            let agent = optional_agent(get(arguments, "agent"))?;
            let model = optional_model(get(arguments, "model"))?;
            let owner_session_id = match get(arguments, "ownerSessionID") {
                None | Some(JsonValue::Null) => None,
                Some(value) => Some(
                    session::Id::decode(value)
                        .map_err(|_| invalid("ownerSessionID must name a valid Session"))?,
                ),
            };
            let created = create_root_session(
                environment,
                &request_id,
                requested_id.as_ref(),
                &directory,
                title.as_deref(),
                agent.as_deref(),
                model,
                external,
                false,
            )
            .await?;
            let member = runtime
                .attach(
                    &group.master.session_id,
                    AttachInput {
                        session_id: created.id.clone(),
                        owner_session_id,
                    },
                    Box::new(|_| Box::pin(async { Ok(()) })),
                    Some(&group_id),
                )
                .await
                .map_err(coordination_failure)?;
            Ok(ObjectEncoder::new()
                .field("groupID", &group_id)
                .field("sessionID", &created.id)
                .field("session", &created.encode())
                .field("member", &member.encode())
                .finish())
        }
        .await;
        match result {
            Ok(value) => {
                self.remember("project_member_create", &request_id, arguments, &value);
                completed(value)
            }
            Err(outcome) => outcome,
        }
    }

    async fn tool_member_delete(
        &self,
        arguments: &JsonValue,
        dispatcher: &Arc<Dispatcher>,
        environment: &Arc<Environment>,
        lifecycle: Option<Lifecycle>,
    ) -> external::Outcome {
        if let Err(message) = check_object_keys(arguments, &["requestID", "groupID", "sessionID"]) {
            return invalid(message);
        }
        let Some(request_id) = required_id(arguments, "requestID") else {
            return invalid("requestID must be nonempty text (1-256 characters)");
        };
        match self.cached("project_member_delete", &request_id, arguments) {
            Ok(Some(saved)) => return completed(saved),
            Ok(None) => {}
            Err(outcome) => return outcome,
        }
        let result = async {
            let core = environment
                .services
                .core
                .as_ref()
                .ok_or_else(|| failed("tool.unavailable", "Core is not ready"))?;
            let runtime = core
                .coordination_runtime
                .as_ref()
                .ok_or_else(|| failed("tool.unavailable", "Project runtime is not bound"))?;
            let group_id = get(arguments, "groupID")
                .ok_or_else(|| invalid("missing groupID"))
                .and_then(|value| {
                    coordination::GroupId::decode(value)
                        .map_err(|_| invalid("groupID must name a valid Project"))
                })?;
            let session_id = get(arguments, "sessionID")
                .ok_or_else(|| invalid("missing sessionID"))
                .and_then(|value| {
                    session::Id::decode(value)
                        .map_err(|_| invalid("sessionID must name a valid Session"))
                })?;
            let group = runtime.get(&group_id).await.map_err(coordination_failure)?;
            runtime
                .remove(
                    &group.master.session_id,
                    MemberInput {
                        session_id: session_id.clone(),
                    },
                    Some(&group_id),
                )
                .await
                .map_err(coordination_failure)?;
            if let Some(lifecycle) = lifecycle {
                lifecycle
                    .remove(&session_id)
                    .await
                    .map_err(|error| failed("tool.unavailable", &error.to_string()))?;
            } else {
                remove_session_local(dispatcher, environment, &request_id, &session_id).await?;
            }
            Ok(ObjectEncoder::new()
                .field("groupID", &group_id)
                .field("sessionID", &session_id)
                .field("deleted", &true)
                .finish())
        }
        .await;
        match result {
            Ok(value) => {
                self.remember("project_member_delete", &request_id, arguments, &value);
                completed(value)
            }
            Err(outcome) => outcome,
        }
    }

    async fn tool_project_delete(
        &self,
        arguments: &JsonValue,
        dispatcher: &Arc<Dispatcher>,
        environment: &Arc<Environment>,
        lifecycle: Option<Lifecycle>,
    ) -> external::Outcome {
        if let Err(message) =
            check_object_keys(arguments, &["requestID", "groupID", "archiveMembers"])
        {
            return invalid(message);
        }
        let Some(request_id) = required_id(arguments, "requestID") else {
            return invalid("requestID must be nonempty text (1-256 characters)");
        };
        let archive_members = match get(arguments, "archiveMembers") {
            None | Some(JsonValue::Null) => false,
            Some(JsonValue::Bool(flag)) => *flag,
            _ => return invalid("archiveMembers must be a boolean"),
        };
        match self.cached("project_delete", &request_id, arguments) {
            Ok(Some(saved)) => return completed(saved),
            Ok(None) => {}
            Err(outcome) => return outcome,
        }
        let result = async {
            let core = environment
                .services
                .core
                .as_ref()
                .ok_or_else(|| failed("tool.unavailable", "Core is not ready"))?;
            let group_id = get(arguments, "groupID")
                .ok_or_else(|| invalid("missing groupID"))
                .and_then(|value| {
                    coordination::GroupId::decode(value)
                        .map_err(|_| invalid("groupID must name a valid Project"))
                })?;
            let group = core
                .coordination
                .get(&group_id)
                .map_err(coordination_failure)?;
            core.coordination
                .delete(&group_id)
                .await
                .map_err(coordination_failure)?;
            let mut archived = Vec::new();
            if archive_members {
                let mut targets = vec![group.master_session_id.clone()];
                for member in &group.member_session_ids {
                    if !targets.contains(member) {
                        targets.push(member.clone());
                    }
                }
                for (index, target) in targets.into_iter().enumerate() {
                    let archived_ok = match &lifecycle {
                        Some(lifecycle) => lifecycle.archive(&target).await.is_ok(),
                        None => archive_session_local(
                            dispatcher,
                            environment,
                            &format!("{request_id}-archive-{index}"),
                            &target,
                        )
                        .await
                        .is_ok(),
                    };
                    if archived_ok {
                        archived.push(target);
                    }
                }
            }
            Ok(ObjectEncoder::new()
                .field("groupID", &group_id)
                .field("deleted", &true)
                .field("archivedSessionIDs", &archived)
                .finish())
        }
        .await;
        match result {
            Ok(value) => {
                self.remember("project_delete", &request_id, arguments, &value);
                completed(value)
            }
            Err(outcome) => outcome,
        }
    }
}

pub fn matches_tool(name: &str) -> bool {
    matches!(
        name,
        "dot_session_ensure"
            | "project_promote_master"
            | "project_member_create"
            | "project_member_delete"
            | "project_delete"
    )
}

pub fn definitions() -> Vec<ToolDefinition> {
    let model_schema = ObjectEncoder::new().field("type", "object").finish();
    let decisions_schema = ObjectEncoder::new().field("type", "object").finish();
    let session_array = ObjectEncoder::new()
        .field("type", "array")
        .field("items", &session_schema())
        .finish();
    vec![
        ToolDefinition {
            name: "dot_session_ensure".into(),
            description: "Resolve or create the canonical YCoding root Session bound to a Dot thread, persisting its thread mapping and adopting the thread name when title is omitted.".into(),
            input_schema: record(
                [
                    ("requestID", text_schema(256)),
                    ("threadID", text_schema(256)),
                    ("directory", text_schema(4096)),
                    ("title", text_schema(crate::session_create::TITLE_MAX_CHARS)),
                    ("sessionID", session_schema()),
                    ("agent", text_schema(128)),
                    ("model", model_schema.clone()),
                ],
                ["requestID"],
            ),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        },
        ToolDefinition {
            name: "project_promote_master".into(),
            description: "Promote the Dot thread's YCoding Session (auto-creating it if needed) or an explicit root Session to Project Master of a new or existing Project.".into(),
            input_schema: record(
                [
                    ("requestID", text_schema(256)),
                    ("sessionID", session_schema()),
                    ("threadID", text_schema(256)),
                    ("directory", text_schema(4096)),
                    ("title", text_schema(crate::session_create::TITLE_MAX_CHARS)),
                    ("agent", text_schema(128)),
                    ("model", model_schema.clone()),
                    ("groupID", group_schema()),
                    ("name", text_schema(120)),
                    ("memberSessionIDs", session_array),
                    ("maxConcurrency", positive_integer_schema()),
                    ("delegatedDecisions", decisions_schema),
                    ("keepPreviousMasterAsMember", bool_schema()),
                ],
                ["requestID"],
            ),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        },
        ToolDefinition {
            name: "project_member_create".into(),
            description: "Create a new member root Session in an existing absolute directory and immediately attach it to a Project.".into(),
            input_schema: record(
                [
                    ("requestID", text_schema(256)),
                    ("groupID", group_schema()),
                    ("directory", text_schema(4096)),
                    ("id", session_schema()),
                    ("title", text_schema(crate::session_create::TITLE_MAX_CHARS)),
                    ("agent", text_schema(128)),
                    ("model", model_schema),
                    ("ownerSessionID", session_schema()),
                ],
                ["requestID", "groupID", "directory"],
            ),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        },
        ToolDefinition {
            name: "project_member_delete".into(),
            description: "Detach a member Session from a Project and permanently delete it.".into(),
            input_schema: record(
                [
                    ("requestID", text_schema(256)),
                    ("groupID", group_schema()),
                    ("sessionID", session_schema()),
                ],
                ["requestID", "groupID", "sessionID"],
            ),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        },
        ToolDefinition {
            name: "project_delete".into(),
            description: "Delete a Project coordination group while preserving Session history, optionally archiving its master and member root Sessions.".into(),
            input_schema: record(
                [
                    ("requestID", text_schema(256)),
                    ("groupID", group_schema()),
                    ("archiveMembers", bool_schema()),
                ],
                ["requestID", "groupID"],
            ),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        },
    ]
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn create_root_session(
    environment: &Arc<Environment>,
    request_id: &str,
    requested_id: Option<&session::Id>,
    directory: &str,
    title: Option<&str>,
    agent: Option<&str>,
    model: Option<v5::ModelRef>,
    external: Option<ExternalAdmission>,
    tag_dots_origin: bool,
) -> Result<session::Info, external::Outcome> {
    let core = environment
        .services
        .core
        .as_ref()
        .ok_or_else(|| failed("tool.unavailable", "Core is not ready"))?;
    let id = match requested_id {
        Some(id) => id.clone(),
        None => crate::ids::session_id()
            .map_err(|_| failed("tool.unavailable", "Session ID generation failed"))?,
    };
    let id_text = id
        .as_lossless()
        .as_str()
        .ok_or_else(|| invalid("sessionID must be valid UTF-8"))?;
    let invocation = Invocation {
        environment: environment.clone(),
        connection_id: if external.is_some() {
            "dots-direct-mcp"
        } else {
            "local-direct-mcp"
        }
        .into(),
        scope: v5::Scope {
            target: Some(v5::scope::Target::Location(convert::text(directory))),
        },
        request_id: request_id.to_owned(),
        remote: false,
        older_peer: false,
        mcp: None,
        external: external.clone(),
        cancelled: Arc::new(AtomicBool::new(false)),
    };
    crate::session_create::create(
        invocation,
        v5::SessionCreateRequest {
            payload: v5::SessionCreateRequestPayload {
                id: Some(convert::text(id_text)),
                parent_id: None,
                agent: agent.map(convert::text),
                model,
                location: Some(v5::LocationRef {
                    directory: convert::text(directory),
                    workspace_id: None,
                }),
                title: title.map(convert::text),
                scope: None,
            },
        },
    )
    .await
    .map_err(|error| {
        failed(
            "tool.invalid_message",
            &format!("Session creation refused: {error:?}"),
        )
    })?;
    if tag_dots_origin && external.is_none() {
        let target = id.as_lossless().clone();
        core.locations
            .client()
            .submit(move |tx| {
                let key = tuple_key(&[KeyPart::String(&target)]);
                if let Some(mut row) = tx.get::<SessionTable>(&key)?
                    && row.origin.is_none()
                {
                    row.origin = Some(session::Origin::DotsExecutor.as_str().into());
                    SessionTable::put(tx, &row)?;
                }
                Ok(())
            })
            .map_err(|_| failed("tool.unavailable", "Session store is unavailable"))?
            .await
            .map_err(|_| failed("tool.unavailable", "Session store is unavailable"))?;
    }
    core.sessions
        .get_async(&id)
        .await
        .map_err(|_| failed("tool.unavailable", "Session store is unavailable"))?
        .ok_or_else(|| failed("tool.unavailable", "Created Session could not be loaded"))
}

async fn remove_session_local(
    dispatcher: &Arc<Dispatcher>,
    environment: &Arc<Environment>,
    request_id: &str,
    session_id: &session::Id,
) -> Result<(), external::Outcome> {
    let descriptor = OPERATIONS
        .iter()
        .find(|descriptor| descriptor.diagnostic_name == "session.remove")
        .ok_or_else(|| failed("tool.unavailable", "session.remove is unavailable"))?;
    let sid = session_id
        .as_lossless()
        .as_str()
        .ok_or_else(|| invalid("sessionID must be valid UTF-8"))?;
    let request = v5::SessionRemoveRequest {
        params: v5::SessionRemoveRequestParams {
            command_id: None,
            session_id: convert::text(sid),
        },
    };
    let settled = dispatcher
        .invoke(
            environment.clone(),
            "local-direct-mcp".into(),
            v5::Request {
                request_id: request_id.to_owned(),
                operation_id: descriptor.operation_id,
                scope: v5::Scope {
                    target: Some(v5::scope::Target::Session(sid.to_owned())),
                },
                payload: request.encode_to_vec(),
            },
        )
        .await
        .ok_or_else(|| failed("tool.unavailable", "session.remove is unavailable"))?;
    match settled {
        crate::Settled::Result(result) => match result.outcome {
            Some(v5::result::Outcome::Success(_)) => Ok(()),
            Some(v5::result::Outcome::Error(error)) => {
                Err(failed(error.type_name.as_str(), "Session removal failed"))
            }
            _ => Err(failed(
                "tool.unavailable",
                "Session removal returned no result",
            )),
        },
        crate::Settled::Bulk(_) | crate::Settled::Asset { .. } => Ok(()),
    }
}

async fn archive_session_local(
    dispatcher: &Arc<Dispatcher>,
    environment: &Arc<Environment>,
    request_id: &str,
    session_id: &session::Id,
) -> Result<(), external::Outcome> {
    let descriptor = OPERATIONS
        .iter()
        .find(|entry| entry.diagnostic_name == "session.archive")
        .ok_or_else(|| failed("tool.unavailable", "session.archive is unavailable"))?;
    let sid = session_id
        .as_lossless()
        .as_str()
        .ok_or_else(|| invalid("sessionID must be valid UTF-8"))?;
    let request = v5::SessionArchiveRequest {
        params: v5::SessionArchiveRequestParams {
            session_id: convert::text(sid),
        },
        payload: None,
    };
    let settled = dispatcher
        .invoke(
            environment.clone(),
            "local-direct-mcp".into(),
            v5::Request {
                request_id: request_id.to_owned(),
                operation_id: descriptor.operation_id,
                scope: v5::Scope {
                    target: Some(v5::scope::Target::Session(sid.to_owned())),
                },
                payload: request.encode_to_vec(),
            },
        )
        .await
        .ok_or_else(|| failed("tool.unavailable", "session.archive is unavailable"))?;
    match settled {
        crate::Settled::Result(result) => match result.outcome {
            Some(v5::result::Outcome::Success(_)) => Ok(()),
            Some(v5::result::Outcome::Error(error)) => {
                Err(failed(error.type_name.as_str(), "Session archive failed"))
            }
            _ => Err(failed(
                "tool.unavailable",
                "Session archive returned no result",
            )),
        },
        crate::Settled::Bulk(_) | crate::Settled::Asset { .. } => Ok(()),
    }
}

fn read_thread_mapping(
    client: &ycoding_core::ycoding_store::Client,
    key: &LosslessString,
) -> Option<session::Id> {
    let snapshot = client.snapshot().ok()?;
    let document = resources::get_kv(&snapshot, key).ok()??;
    let value = document.domain().ok()?.into_value();
    let sid = get(&value, "sessionID")?;
    session::Id::decode(sid).ok()
}

async fn write_thread_mapping(
    client: &ycoding_core::ycoding_store::Client,
    key: &LosslessString,
    session_id: &session::Id,
) -> Result<(), external::Outcome> {
    let key = key.clone();
    let mapping = ObjectEncoder::new().field("sessionID", session_id).finish();
    let value = domain::Json::new(mapping)
        .map_err(|_| failed("tool.unavailable", "Thread mapping could not be encoded"))?;
    let document = Document::from_domain(&value)
        .map_err(|_| failed("tool.unavailable", "Thread mapping could not be stored"))?;
    let now = crate::ids::now_millis();
    client
        .submit(move |tx| resources::set_kv(tx, &key, &document, now))
        .map_err(|_| failed("tool.unavailable", "Thread mapping write failed"))?
        .await
        .map_err(|_| failed("tool.unavailable", "Thread mapping write failed"))?;
    Ok(())
}

fn resolve_directory(
    explicit: Option<&JsonValue>,
    cwd: Option<&str>,
    home: Option<&Path>,
) -> Result<String, external::Outcome> {
    let candidate = match explicit {
        Some(JsonValue::String(value)) if value.as_str().is_some_and(|text| !text.is_empty()) => {
            value.as_str().unwrap().to_owned()
        }
        None | Some(JsonValue::Null) => cwd
            .filter(|dir| !dir.is_empty() && Path::new(dir).is_absolute())
            .map(str::to_owned)
            .or_else(|| home.and_then(|path| path.to_str().map(str::to_owned)))
            .ok_or_else(|| invalid("directory is required when no cwd or home is available"))?,
        _ => return Err(invalid("directory must be an absolute path")),
    };
    let path = Path::new(&candidate);
    if !path.is_absolute() {
        return Err(invalid("directory must be an absolute path"));
    }
    if !std::fs::metadata(path).is_ok_and(|metadata| metadata.is_dir()) {
        return Err(invalid("directory does not name an existing directory"));
    }
    Ok(candidate)
}

fn optional_agent(value: Option<&JsonValue>) -> Result<Option<String>, external::Outcome> {
    match value {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::String(value))
            if value
                .as_str()
                .is_some_and(|text| (1..=128).contains(&text.encode_utf16().count())) =>
        {
            Ok(Some(value.as_str().unwrap().to_owned()))
        }
        _ => Err(invalid("agent must be 1-128 characters")),
    }
}

pub(super) fn optional_model(
    value: Option<&JsonValue>,
) -> Result<Option<v5::ModelRef>, external::Outcome> {
    let Some(value) = value.filter(|value| !matches!(value, JsonValue::Null)) else {
        return Ok(None);
    };
    let encoded = domain_json::encode(
        "ycoding.v5.Model_Ref",
        &convert::json_domain(value),
        crate::connector::mcp::REQUEST_BYTES,
    )
    .map_err(|_| invalid("model is not a valid ModelRef"))?;
    let decoded = v5::ModelRef::decode(encoded.as_slice())
        .map_err(|_| invalid("model is not a valid ModelRef"))?;
    Ok(Some(decoded))
}

fn parse_session_id_list(
    value: Option<&JsonValue>,
) -> Result<Option<Vec<session::Id>>, external::Outcome> {
    match value {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::Array(items)) => {
            let mut ids = Vec::with_capacity(items.len());
            for item in items {
                let id = session::Id::decode(item)
                    .map_err(|_| invalid("memberSessionIDs must contain valid Session IDs"))?;
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            Ok(Some(ids))
        }
        _ => Err(invalid("memberSessionIDs must be an array of Session IDs")),
    }
}

fn coordination_failure(error: ycoding_core::coordination::Error) -> external::Outcome {
    let code = error.reason().unwrap_or("tool.unavailable");
    failed(code, &error.to_string())
}

fn required_id(arguments: &JsonValue, key: &str) -> Option<String> {
    text(get(arguments, key))
        .filter(|value| !value.is_empty() && value.encode_utf16().count() <= 256)
        .map(str::to_owned)
}

fn check_object_keys(arguments: &JsonValue, allowed: &[&str]) -> Result<(), &'static str> {
    let JsonValue::Object(entries) = arguments else {
        return Err("arguments must be an object");
    };
    for (key, _) in entries.iter() {
        let Some(name) = key.as_str() else {
            return Err("unknown argument");
        };
        if !allowed.contains(&name) {
            return Err("unknown argument");
        }
    }
    Ok(())
}

fn get<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(entries) => entries.get(&key.into()),
        _ => None,
    }
}

fn text(value: Option<&JsonValue>) -> Option<&str> {
    match value? {
        JsonValue::String(value) => value.as_str(),
        _ => None,
    }
}

fn completed(structured: JsonValue) -> external::Outcome {
    external::Outcome::Completed(ToolOutput {
        structured,
        content: Vec::new(),
    })
}

fn invalid(message: &str) -> external::Outcome {
    failed("tool.invalid_arguments", message)
}

fn failed(code: &str, message: &str) -> external::Outcome {
    external::Outcome::Failed(session_error::Error {
        r#type: code.into(),
        message: message.into(),
    })
}

fn record<const N: usize, const R: usize>(
    properties: [(&str, JsonValue); N],
    required: [&str; R],
) -> JsonValue {
    let mut fields = JsonObject::new();
    for (name, schema) in properties {
        fields.insert(name.into(), schema);
    }
    let mut encoder = ObjectEncoder::new()
        .field("type", "object")
        .field("properties", &fields);
    if !required.is_empty() {
        encoder = encoder.field("required", &required.map(LosslessString::from).to_vec());
    }
    encoder.field("additionalProperties", &false).finish()
}

fn text_schema(maximum: usize) -> JsonValue {
    ObjectEncoder::new()
        .field("type", "string")
        .field("minLength", &1.0)
        .field("maxLength", &(maximum as f64))
        .finish()
}

fn session_schema() -> JsonValue {
    ObjectEncoder::new()
        .field("type", "string")
        .field("minLength", &1.0)
        .field("maxLength", &128.0)
        .field("pattern", "^ses[A-Za-z0-9_-]+$")
        .finish()
}

fn group_schema() -> JsonValue {
    ObjectEncoder::new()
        .field("type", "string")
        .field("minLength", &6.0)
        .field("maxLength", &96.0)
        .field("pattern", "^cgrp_[A-Za-z0-9_-]+$")
        .finish()
}

fn bool_schema() -> JsonValue {
    ObjectEncoder::new().field("type", "boolean").finish()
}

fn positive_integer_schema() -> JsonValue {
    ObjectEncoder::new()
        .field("type", "integer")
        .field("minimum", &1.0)
        .field("maximum", &9_007_199_254_740_991.0)
        .finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dots::carrier::executor_rpc::dot_events::{
        DotMessenger, MessengerError, MessengerFuture,
    };
    use std::{
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
    };
    use ycoding_core::{
        dots::conversation,
        session::{execution, store},
    };

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "ycoding-dot-projects-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&path).unwrap();
            Self(std::fs::canonicalize(path).unwrap())
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct IdleLocations;
    struct IdleRunner;

    impl execution::Locations for IdleLocations {
        fn get(
            &self,
            _: &session::Info,
        ) -> Result<Arc<dyn execution::Runner>, ycoding_core::session::run_coordinator::Error>
        {
            Ok(Arc::new(IdleRunner))
        }
    }

    impl execution::Runner for IdleRunner {
        fn drain(
            &self,
            _: ycoding_core::session::run_coordinator::DrainRequest,
        ) -> ycoding_core::session::run_coordinator::RunFuture {
            Box::pin(async { Ok(()) })
        }
    }

    struct NamedThreadsMessenger;

    impl DotMessenger for NamedThreadsMessenger {
        fn call<'a>(
            &'a self,
            operation: conversation::Operation,
            _: JsonValue,
        ) -> MessengerFuture<'a, Result<JsonValue, MessengerError>> {
            Box::pin(async move {
                match operation {
                    conversation::Operation::Threads => Ok(ObjectEncoder::new()
                        .field("dotID", "dot_1")
                        .field("rootThreadID", "thr_root")
                        .field(
                            "threads",
                            &vec![
                                ObjectEncoder::new()
                                    .field("threadID", "thr_smoke_1")
                                    .field("kind", "task")
                                    .field("name", "Fresh V native smoke test")
                                    .finish(),
                            ],
                        )
                        .field("tasks", &Vec::<JsonValue>::new())
                        .finish()),
                    _ => Err("unsupported".into()),
                }
            })
        }
    }

    struct Harness {
        _dir: TempDir,
        _production: crate::production::tests::Fixture,
        project_dir: PathBuf,
        dispatcher: Arc<Dispatcher>,
        environment: Arc<Environment>,
        dot_events: DotEventRouter,
        projects: DotProjects,
    }

    impl Harness {
        fn new() -> Self {
            let dir = TempDir::new();
            let production = crate::production::tests::fixture("{}", "{}");
            let sessions = production.sessions();
            let client = production.client();
            let execution = match execution::Execution::global() {
                Some(execution) => execution,
                None => match execution::Execution::install(
                    store::Service::new(client.clone()),
                    Arc::new(IdleLocations),
                    ycoding_core::job::Jobs::new(),
                    None,
                ) {
                    Ok(execution) => execution,
                    Err(_) => execution::Execution::global().unwrap(),
                },
            };
            production.install_orchestration(execution);
            let locations = production.locations();
            let (root, held) = production.root_location(&locations);
            let project_dir =
                PathBuf::from(root.location.directory.as_lossless().as_str().unwrap());
            let home = project_dir.parent().unwrap().to_path_buf();
            let mut roots = ycoding_core::resources::config::Roots::development(
                &dir.0.join("dot-projects-runtime"),
            )
            .unwrap();
            roots.initialize().unwrap();
            roots.home = home.clone();
            roots.os_home = home.clone();
            let configuration = crate::Configuration {
                agents: held.agents.snapshot(),
                publisher: Arc::new(|_| Ok(())),
                helpers: None,
                guardrails: ycoding_core::process::guardrails::Settings {
                    workdir: home.to_string_lossy().as_ref().into(),
                    custom: Arc::new(Vec::new),
                    enabled: true,
                    limits: Default::default(),
                },
                snapshots: crate::SnapshotSettings {
                    git: Arc::new(ycoding_core::platform::git::Service::new(1024)),
                    data: dir.0.join("snapshots"),
                    enabled: false,
                },
            };
            let clock: Arc<dyn ycoding_core::session::runner::Clock> =
                Arc::new(ycoding_core::session::runner::WallClock);
            std::fs::create_dir_all(dir.0.join("state")).unwrap();
            let mut core = crate::Core::new(
                client.clone(),
                execution,
                configuration,
                ycoding_core::generation_activity::Service::new(clock.now(), clock.nanos()),
                dir.0.join("state"),
            );
            core.locations = locations.clone();
            core.configuration = Some(production.configuration_reader(locations.clone()));
            core.roots = Some(roots);
            let runtime = crate::coordination::bind(crate::coordination::Bindings {
                coordination: core.coordination.clone(),
                sessions: core.sessions.clone(),
                execution,
                locations: locations.downgrade(),
                settings: crate::coordination::default_settings(),
                configuration: None,
            });
            core.coordination_runtime = Some(runtime);
            let feed = core.events.clone();
            let dot_events = DotEventRouter::with_messenger(
                feed,
                sessions,
                Some(Arc::new(NamedThreadsMessenger)),
                None,
            );
            let dispatcher = Arc::new(crate::standard().unwrap());
            let environment = Arc::new(Environment {
                services: crate::Services {
                    identity: crate::services::Identity {
                        version: "dot-projects-test".into(),
                        pid: std::process::id() as u64,
                        source_epoch: "dot-projects-test".into(),
                    },
                    auth: crate::LocalAuth::disabled(),
                    cors: Vec::new(),
                    budgets: Default::default(),
                    core: Some(core),
                },
                urls: Vec::new(),
                subscriptions: Default::default(),
                uploads: Default::default(),
            });
            Self {
                _dir: dir,
                _production: production,
                project_dir,
                dispatcher,
                environment,
                dot_events,
                projects: DotProjects::new(),
            }
        }

        async fn call_ok(&self, name: &str, arguments: JsonValue, ctx: &StdioContext) -> JsonValue {
            let (result, _) = self
                .projects
                .call(
                    name,
                    &arguments,
                    ctx,
                    "env_test_1",
                    &self.dispatcher,
                    &self.environment,
                    Some(&self.dot_events),
                    None,
                    None,
                )
                .await
                .unwrap();
            assert_ne!(
                get(&result, "isError"),
                Some(&JsonValue::Bool(true)),
                "{name} failed: {}",
                ycoding_core::ycoding_schema::stringify_json(&result)
            );
            get(&result, "structuredContent").cloned().unwrap()
        }
    }

    #[compio::test]
    async fn dot_session_ensure_promote_master_and_member_lifecycle() {
        const CHILD: &str = "YCODING_DOT_PROJECTS_LIFECYCLE_TEST_PROCESS";
        if std::env::var_os(CHILD).is_none() {
            let thread = std::thread::current();
            let name = thread
                .name()
                .unwrap()
                .trim_start_matches("ycoding_runtime::");
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name, "--nocapture"])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                result.status.success()
                    && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
                "{}\n{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        }
        let harness = Harness::new();
        let dir_str = harness.project_dir.to_string_lossy().into_owned();
        let ctx = StdioContext {
            thread_id: Some("thr_smoke_1".into()),
            cwd: Some(dir_str.clone()),
            push: None,
        };

        let ensured = harness
            .call_ok(
                "dot_session_ensure",
                ObjectEncoder::new()
                    .field("requestID", "req-ensure-1")
                    .finish(),
                &ctx,
            )
            .await;
        assert_eq!(get(&ensured, "created"), Some(&JsonValue::Bool(true)));
        assert_eq!(text(get(&ensured, "threadID")), Some("thr_smoke_1"));
        let dot_sid = text(get(&ensured, "sessionID")).unwrap().to_owned();
        assert_eq!(
            text(get(&ensured, "session").and_then(|s| get(s, "title"))),
            Some("Fresh V native smoke test")
        );
        assert_eq!(
            text(get(&ensured, "session").and_then(|s| get(s, "origin"))),
            Some("dots-executor")
        );

        let reused = harness
            .call_ok(
                "dot_session_ensure",
                ObjectEncoder::new()
                    .field("requestID", "req-ensure-2")
                    .finish(),
                &ctx,
            )
            .await;
        assert_eq!(get(&reused, "created"), Some(&JsonValue::Bool(false)));
        assert_eq!(text(get(&reused, "sessionID")), Some(dot_sid.as_str()));

        let created_project = harness
            .call_ok(
                "project_promote_master",
                ObjectEncoder::new()
                    .field("requestID", "req-promote-new")
                    .field("maxConcurrency", &4.0)
                    .finish(),
                &ctx,
            )
            .await;
        let group_id = text(get(&created_project, "groupID")).unwrap().to_owned();
        assert_eq!(
            text(get(&created_project, "masterSessionID")),
            Some(dot_sid.as_str())
        );
        assert_eq!(
            text(get(&created_project, "group").and_then(|g| get(g, "name"))),
            Some("Fresh V native smoke test")
        );
        assert_eq!(
            get(&created_project, "group")
                .and_then(|g| get(g, "settings"))
                .and_then(|s| get(s, "concurrency")),
            Some(&JsonValue::Number(4.0))
        );

        let member = harness
            .call_ok(
                "project_member_create",
                ObjectEncoder::new()
                    .field("requestID", "req-member-create-1")
                    .field("groupID", group_id.as_str())
                    .field("directory", dir_str.as_str())
                    .field("title", "Worker Alpha")
                    .finish(),
                &ctx,
            )
            .await;
        let member_sid = text(get(&member, "sessionID")).unwrap().to_owned();
        assert_ne!(member_sid, dot_sid);
        assert_eq!(text(get(&member, "groupID")), Some(group_id.as_str()));

        let promoted_existing = harness
            .call_ok(
                "project_promote_master",
                ObjectEncoder::new()
                    .field("requestID", "req-promote-existing")
                    .field("groupID", group_id.as_str())
                    .field("sessionID", member_sid.as_str())
                    .field("name", "Promoted Project")
                    .finish(),
                &ctx,
            )
            .await;
        assert_eq!(
            text(get(&promoted_existing, "masterSessionID")),
            Some(member_sid.as_str())
        );
        let JsonValue::Array(members_after) = get(&promoted_existing, "group")
            .and_then(|g| get(g, "members"))
            .unwrap()
        else {
            panic!("expected members array");
        };
        assert!(
            members_after
                .iter()
                .any(|m| text(get(m, "sessionID")) == Some(dot_sid.as_str())),
            "previous master should be retained as member by default"
        );

        let deleted = harness
            .call_ok(
                "project_member_delete",
                ObjectEncoder::new()
                    .field("requestID", "req-member-delete-1")
                    .field("groupID", group_id.as_str())
                    .field("sessionID", dot_sid.as_str())
                    .finish(),
                &ctx,
            )
            .await;
        assert_eq!(get(&deleted, "deleted"), Some(&JsonValue::Bool(true)));
        let sessions = &harness.environment.services.core.as_ref().unwrap().sessions;
        assert!(
            sessions
                .get(&session::Id::new(dot_sid.as_str()).unwrap())
                .unwrap()
                .is_none(),
            "deleted member session must be permanently removed"
        );

        let project_deleted = harness
            .call_ok(
                "project_delete",
                ObjectEncoder::new()
                    .field("requestID", "req-project-delete-1")
                    .field("groupID", group_id.as_str())
                    .field("archiveMembers", &true)
                    .finish(),
                &ctx,
            )
            .await;
        assert_eq!(
            get(&project_deleted, "deleted"),
            Some(&JsonValue::Bool(true))
        );
        let group_parsed = coordination::GroupId::new(group_id.as_str()).unwrap();
        assert!(
            harness
                .environment
                .services
                .core
                .as_ref()
                .unwrap()
                .coordination
                .get(&group_parsed)
                .is_err(),
            "deleted project must no longer exist"
        );
        let archived_master = sessions
            .get(&session::Id::new(member_sid.as_str()).unwrap())
            .unwrap()
            .unwrap();
        assert!(
            archived_master.time.archived.is_some(),
            "archiveMembers: true must archive remaining master session while keeping history"
        );

        harness.dot_events.shutdown().await;
    }
}
