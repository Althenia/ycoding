use crate::{
    convert,
    dispatch::{Failure, Invocation},
    ids,
};
use std::collections::BTreeSet;
use ycoding_core::tools::policy::{Effect, Error as AuthorityError, permissions::Error};
use ycoding_core::ycoding_schema::{
    DomainDecode, JsonValue, permission, permission_saved, project_id::ProjectId,
    session_id::SessionId, tool_invocation::AssistantSource,
};
use ycoding_protocol::v5;

pub async fn create(
    invocation: Invocation,
    request: v5::SessionPermissionCreateRequest,
) -> Result<v5::SessionPermissionCreateResult, Failure> {
    let session = invocation.session(&request.params.session_id)?;
    let (_, services) = invocation.core()?.locations.session_async(&session).await?;
    let payload = request.payload;
    let id = match &payload.id {
        Some(id) => convert::identifier::<permission::Id>(id)?,
        None => ids::prefixed("per_")
            .and_then(permission::Id::new)
            .map_err(|_| Failure::Unavailable("permission ID generation failed".into()))?,
    };
    if invocation
        .core()?
        .locations
        .policy_sets(&services.info)
        .iter()
        .any(|services| services.permissions.get(&id).is_some())
    {
        return Err(failure(Error::Duplicate));
    }
    let admission = services
        .permissions
        .ask(
            permission::Request {
                id,
                session_id: session,
                action: convert::domain(&payload.action)?,
                resources: payload
                    .resources
                    .items
                    .iter()
                    .map(convert::domain)
                    .collect::<Result<_, _>>()?,
                save: payload
                    .save
                    .map(|save| save.items.iter().map(convert::domain).collect())
                    .transpose()?,
                metadata: payload
                    .metadata
                    .map(|metadata| {
                        convert::object_domain(
                            metadata
                                .entries
                                .iter()
                                .map(|entry| (&entry.key, &entry.value)),
                        )
                    })
                    .transpose()?,
                source: payload
                    .source
                    .map(|source| {
                        Ok::<_, Failure>(permission::Source::Assistant(AssistantSource {
                            message_id: convert::identifier(&source.message_id)?,
                            call_id: convert::domain(&source.call_id)?,
                        }))
                    })
                    .transpose()?,
                escalation: None,
                coordination_escalation: None,
                root_session_id: None,
                created: None,
            },
            payload.agent.as_ref().map(convert::domain).transpose()?,
        )
        .map_err(failure)?;
    Ok(v5::SessionPermissionCreateResult {
        data: v5::SessionPermissionCreateResultData {
            id: convert::identity(&admission.id)?,
            effect: match admission.effect {
                Effect::Allow => v5::PermissionEffect::Allow,
                Effect::Deny => v5::PermissionEffect::Deny,
                Effect::Ask => v5::PermissionEffect::Ask,
            } as i32,
        },
    })
}

pub async fn list(
    invocation: Invocation,
    request: v5::SessionPermissionListRequest,
) -> Result<v5::SessionPermissionListResult, Failure> {
    let session = invocation.session(&request.params.session_id)?;
    let family = request.query.and_then(|query| query.family) == Some(true);
    let locations = &invocation.core()?.locations;
    let mut sets = locations.session_policy_sets(&session).await?;
    if family {
        sets.extend(locations.loaded_groups().into_iter().flatten());
    }
    let mut seen = BTreeSet::new();
    Ok(v5::SessionPermissionListResult {
        data: v5::SessionPermissionListResultData {
            items: sets
                .iter()
                .flat_map(|services| {
                    if family {
                        services.permissions.family(&session)
                    } else {
                        services.permissions.for_session(&session)
                    }
                })
                .filter(|request| seen.insert(request.id.clone()))
                .map(|request| wire(&request))
                .collect::<Result<_, _>>()?,
        },
    })
}

pub async fn get(
    invocation: Invocation,
    request: v5::SessionPermissionGetRequest,
) -> Result<v5::SessionPermissionGetResult, Failure> {
    let session = invocation.session(&request.params.session_id)?;
    let (_, services) = invocation.core()?.locations.session_async(&session).await?;
    let id = convert::identifier::<permission::Id>(&request.params.request_id)?;
    let owned = invocation
        .core()?
        .locations
        .policy_sets(&services.info)
        .iter()
        .find_map(|services| {
            services
                .permissions
                .get(&id)
                .filter(|found| found.session_id == session)
        })
        .ok_or_else(|| missing(&request.params.request_id))?;
    Ok(v5::SessionPermissionGetResult {
        data: wire(&owned)?,
    })
}

pub async fn reply(
    invocation: Invocation,
    request: v5::SessionPermissionReplyRequest,
) -> Result<v5::SessionPermissionReplyResult, Failure> {
    let session = invocation.session(&request.params.session_id)?;
    let (_, services) = invocation.core()?.locations.session_async(&session).await?;
    let id = convert::identifier::<permission::Id>(&request.params.request_id)?;
    let services = invocation
        .core()?
        .locations
        .policy_sets(&services.info)
        .into_iter()
        .find(|services| {
            services
                .permissions
                .get(&id)
                .is_some_and(|found| found.session_id == session)
        })
        .ok_or_else(|| missing(&request.params.request_id))?;
    services
        .permissions
        .get(&id)
        .filter(|found| found.session_id == session)
        .ok_or_else(|| missing(&request.params.request_id))?;
    let reply = match v5::PermissionReply::try_from(request.payload.reply) {
        Ok(v5::PermissionReply::Once) => "once",
        Ok(v5::PermissionReply::Always) => "always",
        Ok(v5::PermissionReply::Reject) => "reject",
        Err(_) => return Err(Failure::Invalid("invalid permission reply".into())),
    };
    services
        .permissions
        .reply(
            &id,
            permission::Reply::decode(&JsonValue::String(reply.into()))
                .map_err(|_| Failure::Invalid("invalid permission reply".into()))?,
            request
                .payload
                .message
                .as_ref()
                .map(convert::domain)
                .transpose()?,
        )
        .map_err(|error| match error {
            Error::NotFound => missing(&request.params.request_id),
            other => failure(other),
        })?;
    Ok(v5::SessionPermissionReplyResult { data: v5::Empty {} })
}

pub async fn reject(
    invocation: Invocation,
    request: v5::SessionPermissionRejectRequest,
) -> Result<v5::SessionPermissionRejectResult, Failure> {
    let session = invocation.session(&request.params.session_id)?;
    let (_, services) = invocation.core()?.locations.session_async(&session).await?;
    let id = convert::identifier::<permission::Id>(&request.params.request_id)?;
    invocation
        .core()?
        .locations
        .policy_sets(&services.info)
        .into_iter()
        .find(|services| {
            services
                .permissions
                .get(&id)
                .is_some_and(|found| found.session_id == session)
        })
        .ok_or_else(|| missing(&request.params.request_id))?
        .permissions
        .reject(
            &id,
            request
                .payload
                .message
                .as_ref()
                .map(convert::domain)
                .transpose()?,
        )
        .map_err(|error| match error {
            Error::NotFound => missing(&request.params.request_id),
            other => failure(other),
        })?;
    Ok(v5::SessionPermissionRejectResult { data: v5::Empty {} })
}

pub async fn request_list(
    invocation: Invocation,
    request: v5::PermissionRequestListRequest,
) -> Result<v5::PermissionRequestListResult, Failure> {
    let info = invocation
        .location_info_async(request.query.location.as_ref())
        .await?;
    Ok(v5::PermissionRequestListResult {
        location: convert::location_info(&info),
        data: v5::PermissionRequestListResultData {
            items: invocation
                .core()?
                .locations
                .policy_sets(&info)
                .iter()
                .flat_map(|services| services.permissions.list())
                .map(|request| wire(&request))
                .collect::<Result<_, _>>()?,
        },
    })
}

pub async fn saved_list(
    invocation: Invocation,
    request: v5::PermissionSavedListRequest,
) -> Result<v5::PermissionSavedListResult, Failure> {
    let services = invocation.location_async(None).await?;
    let project = match &request.query.project_id {
        Some(project) => convert::identifier::<ProjectId>(project)?,
        None => services.info.project.id.clone(),
    };
    let saved = services.saved.clone();
    let rows = ycoding_core::exec::spawn_read_blocking(move || saved.list(Some(&project)))
        .await
        .map_err(|_| Failure::Unavailable("Saved permissions read failed".into()))?
        .map_err(failure)?;
    Ok(v5::PermissionSavedListResult {
        data: v5::PermissionSavedListResultData {
            items: rows
                .iter()
                .map(|saved| {
                    Ok(v5::PermissionSavedInfo {
                        id: convert::wire(&saved.id.0),
                        project_id: convert::wire(saved.project_id.as_lossless()),
                        action: convert::wire(&saved.action),
                        resource: convert::wire(&saved.resource),
                    })
                })
                .collect::<Result<_, Failure>>()?,
        },
    })
}

pub async fn saved_remove(
    invocation: Invocation,
    request: v5::PermissionSavedRemoveRequest,
) -> Result<v5::PermissionSavedRemoveResult, Failure> {
    let services = invocation.location_async(None).await?;
    services
        .saved
        .remove(&permission_saved::Id(convert::domain(&request.params.id)?))
        .await
        .map_err(failure)?;
    Ok(v5::PermissionSavedRemoveResult { data: v5::Empty {} })
}

pub(crate) fn wire(request: &permission::Request) -> Result<v5::PermissionRequest, Failure> {
    Ok(v5::PermissionRequest {
        id: convert::identity(&request.id)?,
        session_id: convert::wire(request.session_id.as_lossless()),
        action: convert::wire(&request.action),
        resources: v5::PermissionRequestResources {
            items: request.resources.iter().map(convert::wire).collect(),
        },
        save: request.save.as_ref().map(|save| v5::PermissionRequestSave {
            items: save.iter().map(convert::wire).collect(),
        }),
        metadata: request
            .metadata
            .as_ref()
            .map(|metadata| v5::PermissionRequestMetadata {
                entries: metadata
                    .iter()
                    .map(|(key, value)| v5::PermissionRequestMetadataEntry {
                        key: convert::wire(key),
                        value: convert::json_to_value(value),
                    })
                    .collect(),
            }),
        source: request
            .source
            .as_ref()
            .and_then(|source| source.assistant())
            .map(|source| v5::PermissionSource {
                r#type: v5::PermissionSourceType::Tool as i32,
                message_id: convert::wire(source.message_id.as_lossless()),
                call_id: convert::wire(&source.call_id),
            }),
        escalation: request.escalation.as_ref().map(convert::escalation),
        coordination_escalation: request
            .coordination_escalation
            .as_ref()
            .map(convert::coordination_escalation),
        root_session_id: request
            .root_session_id
            .as_ref()
            .map(|id| convert::wire(id.as_lossless())),
        created: request.created.map(|created| created.get() as u64),
    })
}

fn missing(id: &v5::LosslessString) -> Failure {
    Failure::PermissionNotFound(
        convert::domain(id)
            .map(|id| convert::readable(&id))
            .unwrap_or_default(),
    )
}

fn failure(error: Error) -> Failure {
    match error {
        Error::Authority(AuthorityError::NotFound(id)) => {
            Failure::SessionNotFound(session_name(&id))
        }
        Error::Duplicate => Failure::Conflict("Permission request already exists".into()),
        _ => Failure::Unavailable("Permission service unavailable".into()),
    }
}

fn session_name(id: &SessionId) -> String {
    convert::readable(id.as_lossless())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ycoding_core::ycoding_schema::{DomainDecode, parse_json};

    #[test]
    fn request_wire_carries_coordination_escalation_only_when_present() {
        let request = |extra: &str| {
            permission::Request::decode(&parse_json(&format!(
                r#"{{"id":"per_fixture","sessionID":"ses_one","action":"edit","resources":["file"]{extra}}}"#
            )).unwrap()).unwrap()
        };
        let held = wire(&request(
            r#","coordinationEscalation":{"reasons":[{"sessionID":"ses_master","reason":"confirm"},{"sessionID":"ses_driver","reason":"outside"}]}"#,
        )).unwrap();
        assert_eq!(held.coordination_escalation.unwrap().reasons.items.len(), 2);
        assert!(
            wire(&request(""))
                .unwrap()
                .coordination_escalation
                .is_none()
        );
    }
}
