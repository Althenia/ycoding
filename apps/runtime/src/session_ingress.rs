use crate::{
    convert,
    dispatch::{Dispatcher, Failure, Invocation, RegistrationError},
    ids, message,
    services::SessionServices,
    session_placement,
};
use ycoding_core::{
    session::{
        compaction_execution, model_switch, orchestration, pending,
        runner::{CommandInput, IngressError, ShellInput},
    },
    tools::code_mode::Cancellation,
    ycoding_schema::{
        DomainDecode, JsonValue, LosslessString, ObjectEncoder, location, model, session,
        session_compaction, session_delivery, session_message, session_pending,
        session_skill_status, tool_invocation,
    },
    ycoding_store::session::Job,
};
use ycoding_protocol::v5;

pub fn register(dispatcher: &mut Dispatcher) -> Result<(), RegistrationError> {
    dispatcher.handle("session.command", command)?;
    dispatcher.handle("session.shell", shell)?;
    dispatcher.handle("session.skill", skill)?;
    dispatcher.handle("session.skills", skills)?;
    dispatcher.handle("session.resolveSkillConflict", resolve_skill_conflict)?;
    dispatcher.handle("session.compact", compact)?;
    dispatcher.handle("session.generate", generate)?;
    dispatcher.handle("session.move", move_session)?;
    dispatcher.handle("session.relocate", relocate_session)?;
    dispatcher.handle("session.switchAgent", switch_agent)?;
    dispatcher.handle("session.switchModel", switch_model)?;
    dispatcher.handle("session.subagent.launch", launch)?;
    dispatcher.handle("session.subagent.switchModel", switch_child_model)?;
    Ok(())
}

async fn services(
    invocation: &Invocation,
    id: &session::Id,
) -> Result<
    (
        std::sync::Arc<crate::LocationServices>,
        crate::CatalogServices,
        SessionServices,
    ),
    Failure,
> {
    let core = invocation.core()?;
    let (_, location) = core.locations.session_async(id).await?;
    let (catalogs, services) = core.session_services(&location).await?;
    Ok((location, catalogs, services))
}

pub(crate) fn model_ref(value: &v5::ModelRef) -> Result<model::Ref, Failure> {
    model::Ref::decode(
        &ObjectEncoder::new()
            .field("providerID", &convert::domain(&value.provider_id)?)
            .field("id", &convert::domain(&value.id)?)
            .optional(
                "variant",
                &value.variant.as_ref().map(convert::domain).transpose()?,
            )
            .optional(
                "profile",
                &value.profile.as_ref().map(convert::domain).transpose()?,
            )
            .finish(),
    )
    .map_err(|error| Failure::Invalid(error.to_string()))
}

fn failure(error: IngressError) -> Failure {
    match error {
        IngressError::CommandNotFound(name) => Failure::CommandNotFound(name),
        IngressError::CommandEvaluation { command, message } => {
            Failure::CommandEvaluation { command, message }
        }
        IngressError::SkillNotFound(id) => Failure::SkillNotFound(id),
        IngressError::SkillConflictNotFound => Failure::SkillConflictNotFound,
        IngressError::Compaction(error) => Failure::Conflict(error.to_string()),
        IngressError::Invalid(message) => Failure::Invalid(message),
        IngressError::Io(error) if error.kind() == std::io::ErrorKind::Unsupported => {
            Failure::ServiceUnavailable {
                service: if error.to_string().contains("memory") {
                    "shell-memory"
                } else {
                    "shell-sandbox"
                },
                message: error.to_string(),
            }
        }
        IngressError::Io(error) => Failure::Invalid(error.to_string()),
        IngressError::Guardrail(error) => error
            .capacity_message()
            .map(|message| Failure::ServiceUnavailable {
                service: "guardrail",
                message,
            })
            .unwrap_or_else(|| {
                Failure::Invalid(
                    error
                        .review_message()
                        .unwrap_or_else(|| format!("Session guardrail: {error:?}")),
                )
            }),
        IngressError::Execution(ycoding_core::session::run_coordinator::Error::Store(error))
            if matches!(
                error.as_ref(),
                ycoding_core::ycoding_store::Error::Domain {
                    kind: "input_identity",
                    ..
                }
            ) =>
        {
            Failure::Conflict(error.to_string())
        }
        IngressError::Execution(ycoding_core::session::run_coordinator::Error::Runner(error))
            if error.r#type.as_str() == Some(ycoding_core::session::run_coordinator::DISK_FULL) =>
        {
            crate::handlers::disk_full(ycoding_core::ycoding_store::Error::DiskFull.to_string())
        }
        IngressError::Execution(error) => Failure::Unavailable(error.to_string()),
    }
}

async fn command(
    invocation: Invocation,
    request: v5::SessionCommandRequest,
) -> Result<v5::SessionCommandResult, Failure> {
    let core = invocation.core()?;
    let id = invocation.session(&request.params.session_id)?;
    let (location, catalogs, services) = services(&invocation, &id).await?;
    let commands = catalogs.commands.snapshot();
    let payload = request.payload;
    let command = convert::domain(&payload.command)?;
    let resolver = core.platform.as_ref().ok_or_else(|| {
        Failure::Unavailable("Location platform services are not composed".into())
    })?;
    let platform = crate::services::off_core(resolver, services.runner.location())
        .await
        .map_err(Failure::Unavailable)?;
    if platform.shell.directory()
        != std::path::Path::new(convert::readable(location.info.directory.as_lossless()).as_str())
    {
        return Err(Failure::Unavailable(
            "Location Shell owner disagrees".into(),
        ));
    }
    let event_id = ids::event_id().map_err(|error| Failure::Unavailable(error.to_string()))?;
    let mcp = match core
        .mcp
        .as_ref()
        .filter(|_| commands.get(&command).is_none())
    {
        Some(resolver) => Some(
            crate::services::off_core(resolver, &location.info)
                .await
                .map_err(Failure::Unavailable)?,
        ),
        None => None,
    };
    let message_id = payload
        .id
        .as_ref()
        .map(convert::identifier)
        .transpose()?
        .unwrap_or_else(|| session_message::Id::from_event(&event_id));
    let delivery = match payload.delivery {
        Some(2) => "queue",
        _ => "steer",
    };
    // A reused command ID returns the admitted record without resolving attachments again.
    let sessions = core.sessions.clone();
    let lookup_session = id.clone();
    let lookup_message = message_id.clone();
    let admitted_before = ycoding_core::exec::spawn_blocking(move || {
        sessions.admission(&lookup_session, &lookup_message, "user")
    })
    .await
    .map_err(|_| Failure::Unavailable("Session store unavailable".into()))?
    .map_err(|error| crate::handlers::store_failure(error, &id))?
    .is_some();
    let (files, paths, _admission_lease) = match payload.files {
        Some(files) if !admitted_before && !files.items.is_empty() => {
            let materialized =
                crate::prompt_attachments::materialize(&invocation, &id, &files.items).await?;
            (
                Some(materialized.files),
                materialized.paths,
                Some(materialized.admission_lease),
            )
        }
        files => (files.map(|_| Vec::new()), Vec::new(), None),
    };
    let admitted = services
        .runner
        .command_with_paths(
            core.execution,
            &commands,
            mcp.as_deref(),
            &platform.config,
            CommandInput {
                request: pending::Request {
                    id: message_id,
                    session_id: id,
                    event_id,
                    created: ids::now_millis(),
                    input: session_pending::Message::User(session_pending::UserMessage {
                        data: session_pending::UserData {
                            text: "".into(),
                            files,
                            agents: payload
                                .agents
                                .map(|agents| {
                                    agents.items.iter().map(convert::agent_domain).collect()
                                })
                                .transpose()?,
                            metadata: None,
                        },
                        delivery: session_delivery::Delivery::decode(&JsonValue::String(
                            delivery.into(),
                        ))
                        .map_err(|error| Failure::Invalid(error.to_string()))?,
                    }),
                },
                name: &command,
                arguments: &payload
                    .arguments
                    .as_ref()
                    .map(convert::domain)
                    .transpose()?
                    .unwrap_or_default(),
                agent: payload.agent.as_ref().map(convert::domain).transpose()?,
                model: payload.model.as_ref().map(model_ref).transpose()?,
                resume: payload.resume,
            },
            paths,
        )
        .await
        .map_err(failure)?;
    Ok(v5::SessionCommandResult {
        data: message::admission_receipt(&admitted)
            .map_err(|_| Failure::Unavailable("Admitted command is not representable".into()))?,
    })
}

async fn shell(
    invocation: Invocation,
    request: v5::SessionShellRequest,
) -> Result<v5::SessionShellResult, Failure> {
    let core = invocation.core()?;
    let id = invocation.session(&request.params.session_id)?;
    let (location, _, services) = services(&invocation, &id).await?;
    let resolver = core.platform.as_ref().ok_or_else(|| {
        Failure::Unavailable("Location platform services are not composed".into())
    })?;
    let platform = crate::services::off_core(resolver, services.runner.location())
        .await
        .map_err(Failure::Unavailable)?;
    if platform.shell.directory()
        != std::path::Path::new(convert::readable(location.info.directory.as_lossless()).as_str())
    {
        return Err(Failure::Unavailable(
            "Location Shell owner disagrees".into(),
        ));
    }
    services
        .runner
        .shell(
            core.execution.coordinator(),
            ShellInput {
                session: &id,
                id: request
                    .payload
                    .id
                    .as_ref()
                    .map(convert::identifier)
                    .transpose()?,
                command: convert::domain(&request.payload.command)?,
                shell: &platform.shell,
                config: &platform.config,
            },
        )
        .await
        .map_err(failure)?;
    Ok(v5::SessionShellResult { data: v5::Empty {} })
}

async fn skill(
    invocation: Invocation,
    request: v5::SessionSkillRequest,
) -> Result<v5::SessionSkillResult, Failure> {
    let core = invocation.core()?;
    let id = invocation.session(&request.params.session_id)?;
    let (_location, _, services) = services(&invocation, &id).await?;
    services
        .runner
        .load_skill(
            &id,
            request
                .payload
                .id
                .as_ref()
                .map(convert::identifier)
                .transpose()?,
            &convert::domain(&request.payload.skill)?,
        )
        .await
        .map_err(failure)?;
    if request.payload.resume != Some(false)
        && let Err(error) = core.execution.request_resume(&id).await
    {
        tracing::warn!(
            session_id = convert::readable(id.as_lossless()),
            error = %error,
            "failed to schedule background resume after skill load"
        );
    }
    Ok(v5::SessionSkillResult { data: v5::Empty {} })
}

async fn skills(
    invocation: Invocation,
    request: v5::SessionSkillsRequest,
) -> Result<v5::SessionSkillsResult, Failure> {
    let id = invocation.session(&request.params.session_id)?;
    let (_location, _, services) = services(&invocation, &id).await?;
    Ok(v5::SessionSkillsResult {
        data: v5::SessionSkillsResultData {
            items: services
                .runner
                .skill_status(&id)
                .await
                .map_err(failure)?
                .iter()
                .map(skill_status)
                .collect::<Result<_, _>>()?,
        },
    })
}

fn skill_status(
    status: &session_skill_status::Info,
) -> Result<v5::SessionSkillsResultDataItem, Failure> {
    use v5::session_skills_result_data_item::Kind;
    let declarations = v5::SkillConflicts {
        skills: v5::SkillConflictsSkills {
            items: status
                .declarations
                .skills
                .iter()
                .map(convert::wire)
                .collect(),
        },
        instructions: v5::SkillConflictsInstructions {
            items: status
                .declarations
                .instructions
                .iter()
                .map(convert::identity)
                .collect::<Result<_, _>>()?,
        },
    };
    let activated_by = if status.activated_by.as_str() == Some("reference") {
        1
    } else {
        2
    };
    let conflict_type = |type_: &LosslessString| {
        if type_.as_str() == Some("skill") {
            1
        } else {
            2
        }
    };
    Ok(v5::SessionSkillsResultDataItem {
        kind: Some(match &status.state {
            session_skill_status::State::Active => {
                Kind::Value1(v5::SessionSkillsResultDataItemValue1 {
                    id: convert::wire(&status.id),
                    name: convert::wire(&status.name),
                    activated_by,
                    activation_message_id: convert::wire(
                        status.activation_message_id.as_lossless(),
                    ),
                    content: convert::wire(&status.content),
                    conflicts: v5::SessionSkillsResultDataItemValue1Conflicts {
                        items: status
                            .conflicts
                            .iter()
                            .map(
                                |conflict| v5::SessionSkillsResultDataItemValue1ConflictsItem {
                                    r#type: conflict_type(&conflict.r#type),
                                    id: convert::wire(&conflict.id),
                                    name: convert::wire(&conflict.name),
                                },
                            )
                            .collect(),
                    },
                    declarations,
                    state: 1,
                })
            }
            session_skill_status::State::Inactive { inactive_reason } => {
                Kind::Value2(v5::SessionSkillsResultDataItemValue2 {
                    id: convert::wire(&status.id),
                    name: convert::wire(&status.name),
                    activated_by,
                    activation_message_id: convert::wire(
                        status.activation_message_id.as_lossless(),
                    ),
                    content: convert::wire(&status.content),
                    conflicts: v5::SessionSkillsResultDataItemValue2Conflicts {
                        items: status
                            .conflicts
                            .iter()
                            .map(
                                |conflict| v5::SessionSkillsResultDataItemValue2ConflictsItem {
                                    r#type: conflict_type(&conflict.r#type),
                                    id: convert::wire(&conflict.id),
                                    name: convert::wire(&conflict.name),
                                },
                            )
                            .collect(),
                    },
                    declarations,
                    state: 1,
                    inactive_reason: match inactive_reason.as_str() {
                        Some("agent_switched") => 1,
                        Some("compacted") => 2,
                        Some("conflict_resolved") => 3,
                        _ => {
                            return Err(Failure::Unavailable(
                                "Skill deactivation is not representable".into(),
                            ));
                        }
                    },
                })
            }
        }),
    })
}

async fn resolve_skill_conflict(
    invocation: Invocation,
    request: v5::SessionResolveSkillConflictRequest,
) -> Result<v5::SessionResolveSkillConflictResult, Failure> {
    let id = invocation.session(&request.params.session_id)?;
    let (_location, _, services) = services(&invocation, &id).await?;
    services
        .runner
        .resolve_skill_conflict(
            &id,
            &convert::domain(&request.payload.winner)?,
            &convert::domain(&request.payload.loser)?,
        )
        .await
        .map_err(failure)?;
    Ok(v5::SessionResolveSkillConflictResult { data: v5::Empty {} })
}

async fn compact(
    invocation: Invocation,
    request: v5::SessionCompactRequest,
) -> Result<v5::SessionCompactResult, Failure> {
    let id = invocation.session(&request.params.session_id)?;
    let (_location, _, services) = services(&invocation, &id).await?;
    let job_id = request
        .payload
        .id
        .as_ref()
        .map(|id| {
            compaction_execution::job_id(&convert::domain(id)?)
                .map_err(|error| Failure::Invalid(error.to_string()))
        })
        .transpose()?;
    let requested = request
        .payload
        .id
        .as_ref()
        .map(convert::domain)
        .transpose()?;
    let compacted = if request.payload.return_on_admission == Some(true) {
        services
            .runner
            .compact_admitted(&id, job_id)
            .await
            .map(|(requested, job)| (Some(requested), job))
    } else {
        services
            .runner
            .compact(&id, job_id)
            .await
            .map(|job| (None, job))
    };
    let asked = request.payload.id.clone();
    let (admitted, result) = compacted.map_err(|error| match error {
        IngressError::Compaction(error) => Failure::Conflict(format!(
            "Compaction job ID conflicts with an existing durable record: {}{error}",
            requested
                .as_ref()
                .map(|id: &LosslessString| format!("{}: ", convert::readable(id)))
                .unwrap_or_default()
        )),
        error => failure(error),
    })?;
    let mut data = compaction_result(&result, admitted.as_ref())?;
    if let Some(asked) = asked.filter(|_| admitted.is_none()) {
        data.id = asked;
    }
    Ok(v5::SessionCompactResult { data })
}

fn compaction_result(
    job: &Job,
    request: Option<&session_compaction::Id>,
) -> Result<v5::SessionCompactionResult, Failure> {
    let failure = job
        .error_code
        .as_ref()
        .map(|code| {
            let code = session_compaction::FailureCode::decode(&JsonValue::String(code.clone()))
                .map_err(|error| Failure::Unavailable(error.to_string()))?;
            let codes = [
                "cancelled",
                "superseded",
                "invalid_manifest",
                "protected_state_changed",
                "context_limit_unresolved",
                "migration_failed",
                "provider_failed",
            ];
            Ok(codes
                .iter()
                .position(|name| *name == code.as_str())
                .ok_or_else(|| {
                    Failure::Unavailable("Compaction failure is not representable".into())
                })? as i32
                + 1)
        })
        .transpose()?;
    Ok(v5::SessionCompactionResult {
        id: convert::wire(&job.id),
        session_id: convert::wire(&job.session_id),
        trigger: match job.trigger.as_str() {
            Some("manual") => 4,
            Some("mandatory" | "consider" | "advised") => 3,
            _ => {
                return Err(Failure::Unavailable(
                    "Compaction trigger is not representable".into(),
                ));
            }
        },
        status: match job.status.as_str() {
            Some("ended") => 1,
            Some("failed") => 2,
            Some("pending") if request.is_some() => 3,
            Some("running") if request.is_some() => 4,
            _ => return Err(Failure::Unavailable("Compaction has not settled".into())),
        },
        requested_through: v5::SessionCompactionBoundary {
            message_id: convert::wire(&job.requested_through_message_id),
            seq: job.requested_through_seq as u64,
        },
        time_created: job.time_created as f64,
        failure,
        request_id: request.map(convert::identity).transpose()?,
    })
}

async fn generate(
    invocation: Invocation,
    request: v5::SessionGenerateRequest,
) -> Result<v5::SessionGenerateResult, Failure> {
    let id = invocation.session(&request.params.session_id)?;
    let (_location, _, services) = services(&invocation, &id).await?;
    let text = services
        .generate
        .generate(
            &id,
            convert::domain(&request.payload.prompt)?,
            &Cancellation::default(),
        )
        .await
        .map_err(|error| Failure::ServiceUnavailable {
            service: "session generation",
            message: error.to_string(),
        })?;
    Ok(v5::SessionGenerateResult {
        data: v5::SessionGenerateResponse {
            data: v5::SessionGenerateResponseData {
                text: convert::wire(&text),
            },
        },
    })
}

async fn switch_agent(
    invocation: Invocation,
    request: v5::SessionSwitchAgentRequest,
) -> Result<v5::SessionSwitchAgentResult, Failure> {
    let id = invocation.session(&request.params.session_id)?;
    let (_location, _, services) = services(&invocation, &id).await?;
    let replaced_missing = services
        .runner
        .switch_agent(&id, &convert::domain(&request.payload.agent)?)
        .await
        .map_err(failure)?;
    let core = invocation.core()?;
    let _ = core.execution.interrupt(&id).await;
    core.locations.cancel_session(&id).await?;
    if replaced_missing {
        let _ = core.execution.wake(&id);
    }
    Ok(v5::SessionSwitchAgentResult { data: v5::Empty {} })
}

async fn switch_model(
    invocation: Invocation,
    request: v5::SessionSwitchModelRequest,
) -> Result<v5::SessionSwitchModelResult, Failure> {
    let id = invocation.session(&request.params.session_id)?;
    let (_location, _, services) = services(&invocation, &id).await?;
    let coordinator = invocation.core()?.execution.coordinator();
    let outcome = match &request.payload.model {
        Some(model) => {
            services
                .runner
                .switch_model(coordinator, &id, &model_ref(model)?, None)
                .await
        }
        None => services.runner.clear_model(coordinator, &id).await,
    };
    match outcome.map_err(|error| switch_failure(&id, error))? {
        model_switch::Outcome::Switched => Ok(v5::SessionSwitchModelResult { data: v5::Empty {} }),
        model_switch::Outcome::Blocked(blocked) => Err(Failure::ModelSwitchBlocked(blocked)),
    }
}

fn switch_failure(id: &session::Id, error: IngressError) -> Failure {
    if let IngressError::Execution(ycoding_core::session::run_coordinator::Error::Runner(error)) =
        &error
        && error.r#type.as_str() == Some("model.claude")
    {
        return Failure::InvalidRequest {
            kind: "claude-cli",
            message: convert::readable(&error.message),
        };
    }
    if let IngressError::Execution(ycoding_core::session::run_coordinator::Error::Runner(error)) =
        &error
        && error.r#type.as_str() == Some("model.antigravity")
    {
        return Failure::InvalidRequest {
            kind: "antigravity-cli",
            message: convert::readable(&error.message),
        };
    }
    let kind = match &error {
        IngressError::Compaction(_) => Some("compaction"),
        IngressError::Execution(ycoding_core::session::run_coordinator::Error::Runner(error)) => {
            error.r#type.as_str()
        }
        _ => None,
    };
    let category = match kind {
        Some("compaction") => (
            "compaction-failed",
            "Context compaction could not complete the model switch. The prior model remains selected; inspect compaction status before retrying.",
        ),
        Some("model.profile") => {
            return Failure::InvalidField {
                field: "model.profile",
                message:
                    "Selected model profile is unavailable. Reconnect or select the profile again."
                        .into(),
            };
        }
        Some("model.unavailable") => (
            "model-unavailable",
            "Target model is unavailable. Refresh the model catalog and select an available model.",
        ),
        Some("model.variant") => (
            "variant-unavailable",
            "Target model variant is unavailable. Select a supported variant.",
        ),
        Some("model.unsupported") => (
            "unsupported-provider",
            "Target model uses an unsupported provider package. Check provider configuration.",
        ),
        Some("provider.auth") => (
            "provider-authorization",
            "Provider authorization failed. Reconnect the provider and retry the model switch.",
        ),
        _ => return failure(error),
    };
    use std::hash::{BuildHasher, Hasher};
    let reference = format!(
        "err_{:08x}",
        std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish() as u32
    );
    tracing::error!(
        r#ref = reference,
        session_id = convert::readable(id.as_lossless()),
        category = category.0,
        "session model switch failed"
    );
    Failure::Unknown {
        message: category.1.into(),
        reference,
    }
}

async fn relocate_session(
    invocation: Invocation,
    request: v5::SessionRelocateRequest,
) -> Result<v5::SessionRelocateResult, Failure> {
    use crate::remote_derived::target;
    let core = invocation.core()?;
    let id = invocation.session(&request.params.session_id)?;
    let current = target::root_async(&invocation).await?;
    if current.scope == session::Scope::Standalone || core.execution.is_active(&id) {
        return Err(target::error(7, "Choose an idle workspace Session to move"));
    }
    let workspace = convert::domain(&request.payload.workspace_id)?;
    let destination = target::activate_workspace_async(core, &workspace).await?;
    let info = &destination.info;
    if info.directory != current.location.directory
        || info.workspace_id != current.location.workspace_id
    {
        move_session(
            invocation,
            v5::SessionMoveRequest {
                params: v5::SessionMoveRequestParams {
                    session_id: request.params.session_id,
                },
                payload: v5::LocationRef {
                    directory: convert::wire(info.directory.as_lossless()),
                    workspace_id: info
                        .workspace_id
                        .as_ref()
                        .map(|id| convert::wire(id.as_lossless())),
                },
            },
        )
        .await?;
    }
    Ok(v5::SessionRelocateResult { data: v5::Empty {} })
}

async fn move_session(
    invocation: Invocation,
    request: v5::SessionMoveRequest,
) -> Result<v5::SessionMoveResult, Failure> {
    let core = invocation.core()?;
    let id = invocation.session(&request.params.session_id)?;
    let (held, _, services) = services(&invocation, &id).await?;
    if core.locations.session_async(&id).await?.0.scope == session::Scope::Standalone {
        return Err(session_placement::unavailable());
    }
    let value = convert::domain(&request.payload.directory)?
        .to_utf8()
        .map_err(|error| Failure::Invalid(error.to_string()))?;
    let value = value.trim();
    let expanded = if value == "~" || value.starts_with("~/") {
        std::path::PathBuf::from(
            std::env::var("HOME")
                .map_err(|_| Failure::Invalid("Home directory unavailable".into()))?,
        )
        .join(value.strip_prefix("~/").unwrap_or(""))
    } else {
        std::path::PathBuf::from(value)
    };
    let path = ycoding_core::platform::filesystem::normalize(
        &std::path::Path::new(convert::readable(held.info.directory.as_lossless()).as_str())
            .join(expanded),
    );
    let leases = core.locations.directory_leases().clone();
    let state = core.state.clone();
    let (path, lease) = ycoding_core::exec::spawn_blocking(move || {
        let lease = leases
            .load(&path)
            .map_err(|_| Failure::Unavailable("Destination Location is unavailable".into()))?;
        session_placement::reserved(&state, &path)?;
        let stat = std::fs::metadata(&path).map_err(|_| {
            Failure::Invalid(format!("Directory does not exist: {}", path.display()))
        })?;
        if !stat.is_dir() {
            return Err(Failure::Invalid(format!(
                "Not a directory: {}",
                path.display()
            )));
        }
        let physical =
            std::fs::canonicalize(&path).map_err(|_| session_placement::unavailable())?;
        if physical.starts_with(session_placement::standalone_root(&state)?) {
            return Err(session_placement::unavailable());
        }
        Ok((path, lease))
    })
    .await
    .map_err(|_| Failure::Unavailable("Destination validation worker failed".into()))??;
    let target = location::Ref {
        directory: ycoding_core::ycoding_schema::schema::AbsolutePath::new(
            path.to_string_lossy().as_ref(),
        )
        .map_err(|error| Failure::Invalid(error.to_string()))?,
        workspace_id: request
            .payload
            .workspace_id
            .as_ref()
            .map(convert::identifier)
            .transpose()?,
    };
    if services.runner.location() == &target {
        return Ok(v5::SessionMoveResult { data: v5::Empty {} });
    }
    let destination = services.destination.as_ref().ok_or_else(|| {
        Failure::Unavailable("Session destination resolver is not composed".into())
    })?;
    let info = (destination.resolve)(target.clone())
        .await
        .map_err(Failure::Unavailable)?;
    if info.directory != target.directory || info.workspace_id != target.workspace_id {
        return Err(Failure::Unavailable(
            "Destination resolver returned another Location".into(),
        ));
    }
    if core.execution.is_active(&id) {
        if invocation.remote {
            return Err(crate::remote_derived::target::error(
                7,
                "The Session started work before it could be moved",
            ));
        }
        core.execution
            .interrupt(&id)
            .await
            .map_err(|error| Failure::Unavailable(error.to_string()))?;
        core.execution.await_idle(&id).await;
    }
    if held.info.project.id != info.project.id {
        (destination.invalidate)(target)
            .await
            .map_err(Failure::Unavailable)?;
    }
    services
        .runner
        .move_to(core.execution.coordinator(), &id, &info, lease)
        .await
        .map_err(failure)?;
    core.locations.cancel_session(&id).await?;
    Ok(v5::SessionMoveResult { data: v5::Empty {} })
}

async fn launch(
    invocation: Invocation,
    request: v5::SessionSubagentLaunchRequest,
) -> Result<v5::SessionSubagentLaunchResult, Failure> {
    let core = invocation.core()?;
    let parent = invocation.session(&request.params.parent_id)?;
    let (location, catalogs, services) = services(&invocation, &parent).await?;
    let prepared = orchestration::Preflight::new(
        core.sessions.clone(),
        catalogs.agents.clone(),
        catalogs.models.clone(),
        core.credentials.clone(),
    )
    .with_antigravity(services.runner.antigravity_host())
    .prepare(
        &parent,
        &orchestration::PreflightRequest {
            agent: convert::domain(&request.payload.agent)?,
            model: request.payload.model.as_ref().map(model_ref).transpose()?,
            caller: None,
        },
    )
    .await
    .map_err(crate::session_subagent::failure)?;
    let resolver = core.platform.as_ref().ok_or_else(|| {
        Failure::Unavailable("Location platform services are not composed".into())
    })?;
    let platform = crate::services::off_core(resolver, services.runner.location())
        .await
        .map_err(Failure::Unavailable)?;
    let task = core
        .orchestration
        .launch(orchestration::LaunchInput {
            parent_id: parent,
            source: tool_invocation::Source::Assistant(tool_invocation::AssistantSource {
                message_id: convert::identifier(&request.payload.parent_assistant_message_id)?,
                call_id: convert::domain(&request.payload.tool_call_id)?,
            }),
            invocation_id: convert::domain(&request.payload.tool_call_id)?,
            description: convert::domain(&request.payload.description)?
                .to_utf8()
                .map_err(|error| Failure::Invalid(error.to_string()))?,
            prompt: convert::domain(&request.payload.prompt)?
                .to_utf8()
                .map_err(|error| Failure::Invalid(error.to_string()))?,
            depth_limit: services.runner.subagent_depth(&platform.config),
            prepared,
            guardrails: location.guardrails.clone(),
        })
        .await
        .map_err(crate::session_subagent::failure)?;
    Ok(v5::SessionSubagentLaunchResult {
        data: crate::session_subagent::task_reply(&core.orchestration, &task, None).await?,
    })
}

async fn switch_child_model(
    invocation: Invocation,
    request: v5::SessionSubagentSwitchModelRequest,
) -> Result<v5::SessionSubagentSwitchModelResult, Failure> {
    let core = invocation.core()?;
    let parent = invocation.session(&request.params.parent_id)?;
    let child = convert::identifier::<session::Id>(&request.params.child_id)?;
    let (_, catalogs, services) = services(&invocation, &parent).await?;
    let resolver = orchestration::Preflight::new(
        core.sessions.clone(),
        catalogs.agents.clone(),
        catalogs.models.clone(),
        core.credentials.clone(),
    )
    .with_antigravity(services.runner.antigravity_host())
    .model_switch(services.runner.compaction(), services.runner.attachments());
    let expected = model_ref(&request.payload.expected_model)?;
    let model = model_ref(&request.payload.model)?;
    let task = core
        .orchestration
        .switch_model(orchestration::SwitchModel {
            parent_id: &parent,
            child_id: &child,
            expected_model: &expected,
            model: &model,
            resolver: &resolver,
            authorize: None,
            permitted: None,
        })
        .await
        .map_err(child_switch_failure)?;
    Ok(v5::SessionSubagentSwitchModelResult {
        data: crate::session_subagent::task_reply(&core.orchestration, &task, Some(&invocation))
            .await?,
    })
}

fn child_switch_failure(error: orchestration::Error) -> Failure {
    match error {
        orchestration::Error::ModelBlocked(blocked) => Failure::ModelSwitchBlocked(blocked),
        orchestration::Error::ProfileUnavailable { .. } => Failure::InvalidField {
            field: "model.profile",
            message: "Selected model profile is unavailable. Reconnect or select the profile again."
                .into(),
        },
        orchestration::Error::InvalidRequest(_) | orchestration::Error::CompactionConflict(_) => {
            Failure::InvalidField {
                field: "model",
                message: "The selected model cannot be used without changing the child's context or profile."
                    .into(),
            }
        }
        orchestration::Error::ModelResolution(_) | orchestration::Error::Authorization(_) => {
            Failure::InvalidField {
                field: "model",
                message: "The model, variant, provider or authority is unavailable; the child's selection is unchanged."
                    .into(),
            }
        }
        error => crate::session_subagent::failure(error),
    }
}
