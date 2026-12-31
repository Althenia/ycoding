use super::target;
use crate::{
    convert, cursor,
    dispatch::{Failure, Invocation},
    ids,
};
use futures_util::{StreamExt, TryStreamExt, stream};
use std::{
    cmp::{Ordering, Reverse},
    collections::{BTreeMap, BTreeSet},
    ops::Bound,
    sync::{Arc, Mutex, PoisonError},
};
use ycoding_core::{
    regexp::{Budget, RegExp},
    session::{
        index::{SessionEntry, UpdatedKey},
        list::{Background, Order, Parent, Query},
        prompt_cache::sha256,
    },
    ycoding_schema::{
        JsonValue, LosslessString, ObjectEncoder, location, session, session_message, shell,
    },
    ycoding_store::session::NewEvent,
};
use ycoding_protocol::v5;

pub async fn status(
    invocation: Invocation,
    _: v5::SessionStatusRequest,
) -> Result<v5::SessionStatusResult, Failure> {
    let core = invocation.core()?;
    let index = core
        .sessions
        .index_snapshot()
        .map_err(|_| target::error(10, "Session inventory unavailable"))?;
    let roots = ycoding_core::session::outstanding::roots(
        &index,
        v5::CollectionLimit::StatusRunningMaxCount as usize,
    )
    .ok_or_else(|| target::error(2, "Session status exceeds the root bound"))?;
    let items = |ids: Vec<&LosslessString>| ids.into_iter().map(convert::wire).collect();
    Ok(v5::SessionStatusResult {
        running: v5::SessionStatusResultRunning {
            items: items(roots.running),
        },
        attention: v5::SessionStatusResultAttention {
            items: items(roots.attention),
        },
        outstanding: (!roots.outstanding.is_empty()).then(|| v5::SessionStatusResultOutstanding {
            items: items(roots.outstanding),
        }),
        failed: (!roots.failed.is_empty()).then(|| v5::SessionStatusResultFailed {
            items: items(roots.failed),
        }),
        lost: (!roots.lost.is_empty()).then(|| v5::SessionStatusResultLost {
            items: items(roots.lost),
        }),
    })
}

const REMOTE_MEMBER_LIMIT: usize = 15;
const FAMILY_CONCURRENCY: usize = 4;
const SHELL_LIMIT: usize = 50;

fn selected(
    invocation: &Invocation,
    ids: &[v5::LosslessString],
) -> Result<Vec<session::Id>, Failure> {
    if invocation.remote && ids.len() > REMOTE_MEMBER_LIMIT {
        return Err(target::error(
            1,
            "Remote family selections admit at most 15 members",
        ));
    }
    let ids = ids
        .iter()
        .map(convert::identifier::<session::Id>)
        .collect::<Result<Vec<_>, _>>()?;
    if ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
        return Err(target::error(1, "Duplicate family member"));
    }
    Ok(ids)
}

fn distinct_placements<'a>(
    members: impl Iterator<Item = &'a Arc<SessionEntry>>,
) -> impl Iterator<Item = Arc<SessionEntry>> {
    let mut seen = BTreeSet::new();
    members
        .filter(move |member| {
            let info = &member.info;
            seen.insert((
                &info.project_id,
                &info.location.directory,
                &info.location.workspace_id,
            ))
        })
        .cloned()
}

async fn verify_placements(
    core: &crate::Core,
    placements: Vec<Arc<SessionEntry>>,
) -> Result<(), Failure> {
    stream::iter(placements)
        .map(|entry| {
            let core = core.clone();
            async move {
                ycoding_core::exec::spawn_read_blocking(move || {
                    target::verify_recorded_entry(&core, &entry)
                })
                .await
                .map_err(|_| target::error(10, "Session placement check failed"))?
            }
        })
        .buffered(FAMILY_CONCURRENCY)
        .try_collect()
        .await
}

async fn selected_members(
    core: &crate::Core,
    ids: &[session::Id],
) -> Result<Vec<Arc<SessionEntry>>, Failure> {
    let index = core
        .sessions
        .index_snapshot()
        .map_err(|_| target::error(10, "Session lifecycle unavailable"))?;
    let entries = ids
        .iter()
        .map(|id| {
            index
                .get(id.as_lossless())
                .cloned()
                .ok_or_else(|| target::error(5, "Session is deleted"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    drop(index);
    verify_placements(core, distinct_placements(entries.iter()).collect()).await?;
    Ok(entries)
}

pub async fn economics(
    invocation: Invocation,
    request: v5::SessionTeamEconomicsRequest,
) -> Result<v5::SessionTeamEconomicsResult, Failure> {
    let root = target::root_async(&invocation).await?;
    let core = invocation.core()?;
    let selected_ids = selected(&invocation, &request.payload.session_i_ds.items)?;
    let members = selected_members(core, &selected_ids).await?;
    for member in &members {
        target::check_member(&root, &member.info)?;
    }

    let sessions = core.sessions.clone();
    let items = ycoding_core::exec::spawn_read_blocking(move || {
        members
            .iter()
            .map(|entry| {
                let member = &entry.info;
                let diagnostics = sessions
                    .step_diagnostics(&member.id)
                    .map_err(|_| target::error(10, "Session diagnostics unavailable"))?;
                let occupancy = diagnostics.as_ref().and_then(|value| value.occupancy);
                let diagnostics = diagnostics.as_ref().map(|value| &value.info);
                let wire = convert::session_info(member)
                    .map_err(|_| target::error(15, "Session is unrepresentable"))?;
                Ok(v5::SessionTeamEconomicsResultDataItem {
                    session_id: wire.id,
                    cost: wire.cost,
                    tokens: wire.tokens,
                    context_total: occupancy.map(|value| value.get() as f64),
                    context_limit: diagnostics
                        .and_then(|value| value.context.limit.map(|value| value.get() as f64)),
                    cache_hit_ratio: diagnostics.and_then(|value| value.cache.hit_ratio),
                    cache_read: diagnostics
                        .filter(|value| value.cache.read_reported)
                        .map(|value| value.tokens.cache_read.get() as f64),
                    cache_write: diagnostics
                        .filter(|value| value.cache.write_reported)
                        .map(|value| value.tokens.cache_write.get() as f64),
                })
            })
            .collect::<Result<_, Failure>>()
    })
    .await
    .map_err(|_| target::error(10, "Session diagnostics unavailable"))??;
    Ok(v5::SessionTeamEconomicsResult {
        data: v5::SessionTeamEconomicsResultData { items },
    })
}

pub async fn side_list(
    invocation: Invocation,
    request: v5::SessionSideChatListRequest,
) -> Result<v5::SessionSideChatListResult, Failure> {
    let root = target::root_async(&invocation).await?;
    let query = match request.payload.cursor {
        Some(cursor) => cursor::decode_list(&convert::readable(&convert::domain(&cursor)?), 1024)?,
        None => Query {
            parent: Some(Parent::Child(root.id.clone())),
            ..Default::default()
        },
    };
    if query.parent != Some(Parent::Child(root.id.clone()))
        || query.workspace.is_some()
        || query.search.is_some()
        || query.scope != ycoding_core::session::list::Scope::All
    {
        return Err(target::error(1, "Child cursor belongs to another query"));
    }
    let index = invocation
        .core()?
        .sessions
        .index_snapshot()
        .map_err(|_| target::error(10, "Child Session list unavailable"))?;
    let backward = query
        .anchor
        .as_ref()
        .is_some_and(|anchor| anchor.direction.as_str() == Some("previous"));
    let ascending = (query.order == Order::Ascending) != backward;
    let anchor = query.anchor.as_ref().map(|anchor| {
        (
            anchor.time.get(),
            convert::readable(anchor.id.as_lossless()),
        )
    });
    let mut rows = Vec::with_capacity(50);
    if let Some(scope) = index.scope_orders_for_parent(Some(root.id.as_lossless())) {
        let bound = match &anchor {
            Some((time, id)) if time.abs() <= 9_007_199_254_740_991.0 => {
                let id = if time.fract() == 0.0 { id.as_str() } else { "" };
                let key = UpdatedKey::lower_bound(time.ceil() as i64, id);
                if ascending {
                    Bound::Included(key)
                } else {
                    Bound::Excluded(key)
                }
            }
            _ => Bound::Unbounded,
        };
        let bounds = if ascending {
            (bound, Bound::Unbounded)
        } else {
            (Bound::Unbounded, bound)
        };
        let matches_side = |key: &UpdatedKey| {
            if let Some((time, id)) = &anchor {
                let position = (key.updated as f64)
                    .partial_cmp(time)
                    .unwrap_or(Ordering::Equal)
                    .then_with(|| key.id_text().cmp(id.as_str()));
                if position
                    != (if ascending {
                        Ordering::Greater
                    } else {
                        Ordering::Less
                    })
                {
                    return None;
                }
            }
            let entry = index.get(key.id())?;
            (entry.info.parent_id.as_ref() == Some(&root.id)
                && entry
                    .info
                    .agent
                    .as_ref()
                    .is_some_and(|agent| agent.as_str() == Some("btw"))
                && (query.background == Background::Include || !entry.is_dots_unattributed))
                .then_some(entry)
        };
        let keys = scope.by_updated.range(bounds);
        if ascending {
            rows.extend(keys.filter_map(matches_side).take(50));
        } else {
            rows.extend(keys.rev().filter_map(matches_side).take(50));
        }
    }
    if backward {
        rows.reverse();
    }
    let link = |row: &session::Info, direction: &str| -> Result<v5::LosslessString, Failure> {
        Ok(convert::text(&cursor::encode_list(
            &query,
            &session::ListAnchor {
                id: row.id.clone(),
                time: ycoding_core::ycoding_schema::schema::Finite::new(
                    row.time.updated.epoch_millis() as f64,
                )
                .map_err(|_| target::error(15, "Child cursor is unrepresentable"))?,
                direction: direction.into(),
            },
        )))
    };
    Ok(v5::SessionSideChatListResult {
        data: v5::SessionSideChatListResultData {
            items: rows
                .iter()
                .map(|entry| v5::SessionSideChatListResultDataItem {
                    id: convert::wire(entry.info.id.as_lossless()),
                    title: convert::wire(&entry.info.title),
                    updated_at: entry.info.time.updated.epoch_millis() as f64,
                })
                .collect(),
        },
        cursor: v5::ConnectorCursor {
            previous: rows
                .first()
                .map(|entry| link(&entry.info, "previous"))
                .transpose()?,
            next: rows
                .last()
                .map(|entry| link(&entry.info, "next"))
                .transpose()?,
        },
    })
}

pub async fn side_create(
    invocation: Invocation,
    request: v5::SessionSideChatCreateRequest,
) -> Result<v5::SessionSideChatCreateResult, Failure> {
    let root = target::root_async(&invocation).await?;
    let core = invocation.core()?;
    let id = convert::identifier::<session::Id>(&request.payload.id)?;
    let existing = core
        .sessions
        .get_async(&id)
        .await
        .map_err(|_| target::error(10, "Session store unavailable"))?;
    if existing.as_ref().is_some_and(|info| {
        info.parent_id.as_ref() != Some(&root.id)
            || info
                .agent
                .as_ref()
                .is_none_or(|agent| agent.as_str() != Some("btw"))
    }) {
        return Err(target::error(1, "Session ID belongs to another Session"));
    }
    let binding = if root
        .model
        .as_ref()
        .is_some_and(|model| model.profile.is_some())
    {
        Some(
            core.sessions
                .profile_binding(&root.id)
                .map_err(|_| target::error(10, "Profile binding unavailable"))?
                .ok_or_else(|| target::error(10, "Parent profile is not bound"))?,
        )
    } else {
        None
    };
    let now = ids::now_millis();
    let info = match existing {
        Some(info) => info,
        None => core
            .sessions
            .create(NewEvent {
                id: ids::event_id()
                    .map_err(|_| target::error(15, "Event ID unavailable"))?
                    .as_lossless()
                    .clone(),
                aggregate_id: id.as_lossless().clone(),
                created: now,
                type_: "session.created.2".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", &id)
                    .field("parentID", &root.id)
                    .field("projectID", &root.project_id)
                    .field("scope", &session::Scope::Bound)
                    .field("location", &root.location)
                    .field("agent", "btw")
                    .optional("model", &root.model)
                    .optional("subpath", &root.subpath)
                    .optional("permissionCeiling", &root.permission_ceiling)
                    .field(
                        "title",
                        format!("New session - {}", crate::session_create::iso(now)).as_str(),
                    )
                    .field("created", &(now as f64))
                    .finish(),
            })
            .await
            .map_err(|_| target::error(15, "Side chat creation failed"))?,
    };
    if info.parent_id.as_ref() != Some(&root.id)
        || info
            .agent
            .as_ref()
            .is_none_or(|agent| agent.as_str() != Some("btw"))
        || info.location != root.location
        || info.project_id != root.project_id
    {
        return Err(target::error(1, "Session ID belongs to another Session"));
    }
    if info
        .model
        .as_ref()
        .is_some_and(|model| model.profile.is_some())
        && core
            .sessions
            .profile_binding(&id)
            .map_err(|_| target::error(10, "Profile binding unavailable"))?
            .is_none()
    {
        if root.model != info.model {
            return Err(target::error(
                10,
                "Side chat profile cannot be resolved from this parent selection",
            ));
        }
        let binding = binding.ok_or_else(|| target::error(10, "Parent profile is not bound"))?;
        core.sessions
            .publish(NewEvent {
                id: ids::event_id()
                    .map_err(|_| target::error(15, "Event ID unavailable"))?
                    .as_lossless()
                    .clone(),
                aggregate_id: id.as_lossless().clone(),
                created: ids::now_millis(),
                type_: "session.profile.bound.1".into(),
                data: ObjectEncoder::new()
                    .field("sessionID", &id)
                    .field("binding", &binding)
                    .finish(),
            })
            .await
            .map_err(|_| target::error(15, "Side chat profile binding failed"))?;
    }
    let snapshot = core
        .sessions
        .snapshot(&root.id, 20, None, &core.generation)
        .map_err(|_| target::error(10, "Parent snapshot unavailable"))?;
    let recent = snapshot
        .messages
        .iter()
        .flat_map(|message| match message.as_ref() {
            session_message::Info::User(message) => {
                vec![format!("User:\n{}", convert::readable(&message.text))]
            }
            session_message::Info::Synthetic(message) => {
                vec![format!("Context:\n{}", convert::readable(&message.text))]
            }
            session_message::Info::Assistant(message) => message
                .content
                .iter()
                .filter_map(|part| match part {
                    session_message::AssistantContent::Text(part) => {
                        Some(format!("Assistant:\n{}", convert::readable(&part.text)))
                    }
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        })
        .collect::<Vec<_>>();
    let recent = &recent[recent.len().saturating_sub(12)..];
    let child = Invocation {
        environment: invocation.environment.clone(),
        connection_id: invocation.connection_id.clone(),
        scope: v5::Scope {
            target: Some(v5::scope::Target::Session(convert::readable(
                id.as_lossless(),
            ))),
        },
        request_id: invocation.request_id.clone(),
        remote: invocation.remote,
        older_peer: invocation.older_peer,
        mcp: None,
        external: invocation.external.clone(),
        cancelled: invocation.cancelled.clone(),
    };
    crate::session_services::synthetic(
        child,
        v5::SessionSyntheticRequest {
            params: v5::SessionSyntheticRequestParams {
                session_id: convert::wire(id.as_lossless()),
            },
            payload: v5::SessionSyntheticRequestPayload {
                id: Some(convert::text(&format!(
                    "msg_{}",
                    sha256(&format!(
                        "ycoding.btw.context.v1\0{}",
                        convert::readable(id.as_lossless())
                    ))
                ))),
                text: convert::text(
                    &["Recent parent session history:".into(), recent.join("\n\n")].join("\n\n"),
                ),
                description: Some(convert::text("Parent session history snapshot")),
                metadata: None,
                delivery: None,
                resume: Some(false),
            },
        },
    )
    .await?;
    let info = target::verify_async(core, &id).await?.0;
    Ok(v5::SessionSideChatCreateResult {
        data: convert::session_info(&info)
            .map_err(|_| target::error(15, "Side chat is unrepresentable"))?,
    })
}

const SHELL_LOCATION_LIMIT: usize = 16;

const LOGGED_LIMIT: usize = 256;

type Logged = BTreeSet<(String, &'static str)>;

fn remember(logged: &mut Logged, entry: (String, &'static str)) -> bool {
    if logged.contains(&entry) {
        return false;
    }
    if logged.len() == LOGGED_LIMIT {
        logged.pop_first();
    }
    logged.insert(entry)
}

fn leave_out(location: &location::Ref, cause: &'static str) {
    static LOGGED: Mutex<Logged> = Mutex::new(BTreeSet::new());
    let key = sha256(&format!(
        "{}\0{}",
        convert::readable(location.directory.as_lossless()),
        location
            .workspace_id
            .as_ref()
            .map(|workspace| convert::readable(workspace.as_lossless()))
            .unwrap_or_default()
    ));
    let mut logged = LOGGED.lock().unwrap_or_else(PoisonError::into_inner);
    if remember(&mut logged, (key, cause)) {
        tracing::warn!(cause, "shell list left out a Location");
    }
}

struct FamilyPlatforms {
    locations: Vec<(location::Ref, Arc<crate::PlatformServices>)>,
    partial: bool,
}

async fn platforms(
    invocation: &Invocation,
    root: &session::Info,
) -> Result<FamilyPlatforms, Failure> {
    let core = invocation.core()?;
    let resolver = core
        .platform
        .clone()
        .ok_or_else(|| target::error(10, "Location platform services are not composed"))?;
    let selection = core.clone();
    let ancestor = root.clone();
    let (locations, mut partial) = ycoding_core::exec::spawn_read_blocking(
        move || -> Result<(Vec<location::Ref>, bool), Failure> {
            let index = selection
                .sessions
                .index_snapshot()
                .map_err(|_| target::error(10, "Family inventory unavailable"))?;
            let mut members = index.family_of(ancestor.id.as_lossless());
            members.retain(|member| {
                member.info.location != ancestor.location
                    && target::descends(&index, &ancestor, &member.info)
            });
            members.sort_by_key(|member| Reverse(member.active));
            let mut placements = distinct_placements(members.iter()).collect::<Vec<_>>();
            placements.sort_by_cached_key(|member| {
                let location = &member.info.location;
                Reverse(
                    selection
                        .locations
                        .loaded_location(
                            location.directory.as_lossless(),
                            location
                                .workspace_id
                                .as_ref()
                                .map(|workspace| workspace.as_lossless()),
                        )
                        .is_ok(),
                )
            });
            let mut locations = vec![ancestor.location.clone()];
            let mut partial = false;
            for member in placements {
                if target::verify_recorded_entry(&selection, &member).is_err() {
                    leave_out(&member.info.location, "placement unavailable");
                    partial = true;
                    continue;
                }
                if locations.len() == SHELL_LOCATION_LIMIT {
                    return Ok((locations, true));
                }
                locations.push(member.info.location.clone());
            }
            Ok((locations, partial))
        },
    )
    .await
    .map_err(|_| target::error(10, "Family inventory unavailable"))??;

    let mut resolved = stream::iter(locations)
        .map(|location| {
            let resolver = resolver.clone();
            async move {
                let loaded = core
                    .locations
                    .loaded_location(
                        location.directory.as_lossless(),
                        location
                            .workspace_id
                            .as_ref()
                            .map(|workspace| workspace.as_lossless()),
                    )
                    .ok()
                    .filter(|services| target::reference(&services.info) == location)
                    .and_then(|services| {
                        services
                            .production
                            .as_ref()
                            .map(|composed| composed.platform.clone())
                    });
                let services = match loaded {
                    Some(platform) => Some(platform),
                    None => {
                        let target_location = location.clone();
                        ycoding_core::exec::spawn_read_blocking(move || resolver(&target_location))
                            .await
                            .ok()
                            .and_then(Result::ok)
                    }
                };
                let services = match services {
                    Some(services)
                        if services.shell.directory()
                            == std::path::Path::new(&convert::readable(
                                location.directory.as_lossless(),
                            )) =>
                    {
                        Ok(services)
                    }
                    Some(_) => Err("Shell resolver returned another Location"),
                    None => Err("Location shell services unavailable"),
                };
                (location, services)
            }
        })
        .buffered(FAMILY_CONCURRENCY)
        .collect::<Vec<_>>()
        .await
        .into_iter();
    let mut locations = Vec::new();
    if let Some((location, services)) = resolved.next() {
        locations.push((
            location,
            services.map_err(|cause| target::error(10, cause))?,
        ));
    }
    for (location, services) in resolved {
        match services {
            Ok(services) => locations.push((location, services)),
            Err(cause) => {
                leave_out(&location, cause);
                partial = true;
            }
        }
    }
    Ok(FamilyPlatforms { locations, partial })
}

fn owner(info: &shell::Info) -> Option<session::Id> {
    match info.metadata.get(&"sessionID".into()) {
        Some(JsonValue::String(id)) => session::Id::new(id.clone()).ok(),
        _ => None,
    }
}

pub async fn shell_list(
    invocation: Invocation,
    request: v5::SessionTeamShellListRequest,
) -> Result<v5::SessionTeamShellListResult, Failure> {
    let root = target::root_async(&invocation).await?;
    let FamilyPlatforms {
        locations,
        mut partial,
    } = platforms(&invocation, &root).await?;
    let core = invocation.core()?.clone();
    let additions = invocation.additions(request.additions);
    ycoding_core::exec::spawn_read_blocking(move || {
        let mut items = Vec::new();
        let mut history = Vec::new();
        let mut unlisted_running = false;
        for (location, platform) in locations {
            let jobs = platform.shell.retained();
            if jobs.is_empty() {
                continue;
            }
            let index = core
                .sessions
                .index_snapshot()
                .map_err(|_| target::error(10, "Family inventory unavailable"))?;
            let Some(current) = index.get(root.id.as_lossless()) else {
                return Err(target::error(5, "Session is deleted"));
            };
            let mut projects = BTreeMap::new();
            for shell in jobs {
                let Some(id) = owner(&shell) else {
                    continue;
                };
                let Some(member) = index.get(id.as_lossless()) else {
                    continue;
                };
                if member.info.location != location
                    || !target::descends(&index, &current.info, &member.info)
                {
                    continue;
                }
                if !*projects
                    .entry(&member.info.project_id)
                    .or_insert_with(|| target::verify_recorded_entry(&core, member).is_ok())
                {
                    partial = true;
                    continue;
                }
                let running = shell.status == shell::Status::Running;
                if running && items.len() == SHELL_LIMIT {
                    unlisted_running = true;
                    continue;
                }
                let destination = if running { &mut items } else { &mut history };
                destination.push(v5::SessionTeamShellListResultDataItem {
                    cwd: Some(convert::wire(&shell.cwd)),
                    shell: Some(convert::wire(&shell.shell)),
                    pid: shell.pid.map(|value| value.get() as u64),
                    exit: shell.exit.map(|value| value.get()),
                    owner_agent: member
                        .info
                        .agent
                        .as_ref()
                        .map(convert::identity)
                        .transpose()?,
                    owner_title: Some(convert::wire(&member.info.title)),
                    project_id: Some(convert::identity(&member.info.project_id)?),
                    id: convert::identity(&shell.id)?,
                    owner_id: convert::wire(id.as_lossless()),
                    command: convert::wire(&LosslessString::from_utf16(
                        shell.command.code_units().take(256).collect(),
                    )),
                    status: convert::text(shell.status.as_str()),
                    started_at: shell.time.started.get(),
                    completed_at: shell.time.completed.map(|value| value.get()),
                });
            }
        }
        history.sort_by(|left, right| right.started_at.total_cmp(&left.started_at));
        let running_truncated = partial || unlisted_running;
        let room = SHELL_LIMIT - items.len();
        let truncated = running_truncated || history.len() > room;
        items.extend(history.into_iter().take(room));
        Ok(v5::SessionTeamShellListResult {
            data: v5::SessionTeamShellListResultData { items },
            truncated,
            running_truncated: additions.then_some(running_truncated),
        })
    })
    .await
    .map_err(|_| target::error(10, "Location shell services unavailable"))?
}

pub async fn shell_kill(
    invocation: Invocation,
    request: v5::SessionTeamShellKillRequest,
) -> Result<v5::SessionTeamShellKillResult, Failure> {
    let id = convert::identifier::<shell::Id>(&request.payload.shell_id)?;
    let (platform, _, _) = owned_shell(&invocation, &id).await?;
    platform
        .shell
        .revoke(&id)
        .await
        .map_err(|_| target::error(11, "Shell removal outcome is unknown"))?;
    Ok(v5::SessionTeamShellKillResult { data: v5::Empty {} })
}

async fn owned_shell(
    invocation: &Invocation,
    id: &shell::Id,
) -> Result<(Arc<crate::PlatformServices>, session::Info, shell::Info), Failure> {
    let scoped = target::session_recorded_async(invocation).await?;
    let core = invocation.core()?;
    for (location, platform) in platforms(invocation, &scoped).await?.locations {
        let shell = match platform.shell.get(id).await {
            Ok(shell) => shell,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err(target::error(10, "Shell service unavailable")),
        };
        let owner =
            owner(&shell).ok_or_else(|| target::error(12, "Shell has no verified family owner"))?;
        let member = target::verify_recorded_async(core, &owner).await?;
        if scoped.parent_id.is_some() {
            if member.id != scoped.id {
                return Err(target::error(12, "Shell is not owned by this Session"));
            }
        } else if !target::descends(
            &*core
                .sessions
                .index_snapshot()
                .map_err(|_| target::error(10, "Family inventory unavailable"))?,
            &scoped,
            &member,
        ) {
            return Err(target::error(12, "Session is not a family member"));
        }
        if member.location != location {
            return Err(target::error(12, "Shell Location does not match its owner"));
        }

        return Ok((platform, member, shell));
    }
    Err(target::error(7, "Shell is unavailable in this family"))
}

pub async fn shell_control(
    invocation: Invocation,
    request: v5::SessionTeamShellControlRequest,
) -> Result<v5::SessionTeamShellControlResult, Failure> {
    let id = convert::identifier::<shell::Id>(&request.payload.shell_id)?;
    let (platform, member, job) = owned_shell(&invocation, &id).await?;
    let action = convert::domain(&request.payload.action)?;
    let mut result = v5::SessionTeamShellControlResult { shell_id: None };
    match action.as_str() {
        Some("stop") => platform
            .shell
            .stop(&id)
            .await
            .map_err(|_| target::error(11, "Shell stop outcome is unknown"))?,
        Some("remove" | "restore") => platform
            .shell
            .set_hidden(&id, action.as_str() == Some("remove"))
            .map_err(|_| {
                target::error(
                    7,
                    "Only retained terminal shells can be removed or restored",
                )
            })?,
        Some("restart") => {
            let core = invocation.core()?;
            let (_, location) = core.locations.session_async(&member.id).await?;
            let (_, services) = core.session_services(&location).await?;
            if services.runner.location() != &member.location {
                return Err(target::error(12, "Shell owner moved"));
            }
            let shell = platform.shell.clone();
            let cancelled = invocation.cancelled.clone();
            let source = ycoding_core::ycoding_schema::tool_invocation::Source::External(
                ycoding_core::ycoding_schema::tool_invocation::ExternalSource {
                    invocation_id: ids::prefixed("restart_")
                        .map_err(|_| target::error(10, "Could not allocate a new execution"))?,
                },
            );
            let check_id = id.clone();
            let scope = ycoding_core::exec::spawn_read_blocking(move || {
                services.runner.external_scope(
                    &member,
                    source,
                    Arc::new(move || {
                        let current = !cancelled.load(std::sync::atomic::Ordering::Acquire)
                            && shell.restart_current(&check_id);
                        Box::pin(async move {
                            current
                                .then_some(())
                                .ok_or(ycoding_core::tools::registry::Failure::Cancelled)
                        })
                    }),
                    Default::default(),
                )
            })
            .await
            .map_err(|_| target::error(10, "Session tools unavailable"))?
            .map_err(|_| target::error(12, "Session tools unavailable"))?;
            let (timeout, memory) = platform.shell.claim_restart(&id).map_err(|_| {
                target::error(7, "Select a stopped shell that has not already restarted")
            })?;
            let input = ObjectEncoder::new()
                .field("command", &job.command)
                .field("workdir", &job.cwd)
                .field("background", &true)
                .field("timeout", &(timeout as f64))
                .optional("memory_limit_mb", &memory.map(|n| n as f64))
                .finish();
            let settlement = scope
                .materialization
                .invoke("shell", input, scope.context)
                .await
                .map_err(|_| target::error(11, "Check the shell inventory before retrying"))?;
            let Some(output) = settlement.output else {
                return Err(target::error(
                    12,
                    "Shell restart not admitted; check the Session policy and permissions",
                ));
            };
            let JsonValue::Object(fields) = output.structured else {
                return Err(target::error(11, "Missing shell execution receipt"));
            };
            let Some(JsonValue::String(new_id)) = fields.get(&"shellID".into()) else {
                return Err(target::error(11, "Missing shell execution identity"));
            };
            result.shell_id = Some(convert::wire(new_id));
        }
        _ => return Err(target::error(1, "Unknown shell action")),
    }
    Ok(result)
}

pub async fn activity(
    invocation: Invocation,
    request: v5::SessionFamilyActivityRequest,
) -> Result<v5::SessionFamilyActivityResult, Failure> {
    let root = target::session_recorded_async(&invocation).await?;
    if root.parent_id.is_some() {
        return Err(target::error(5, "Family activity requires a root Session"));
    }
    let core = invocation.core()?;
    let ids = selected(&invocation, &request.payload.session_i_ds.items)?;
    if ids.contains(&root.id) {
        return Err(target::error(
            5,
            "Family activity accepts direct children only",
        ));
    }
    for member in selected_members(core, &ids).await? {
        if member.info.parent_id.as_ref() != Some(&root.id) {
            return Err(target::error(5, "Session is not a direct family member"));
        }
    }

    let epoch = &invocation.environment.services.identity.source_epoch;
    let root_id = &root.id;
    let items = stream::iter(std::iter::once(root.id.clone()).chain(ids))
        .map(|id| async move {
            let active = core.execution.is_active(&id);
            let execution_id = if active && &id == root_id && !invocation.older_peer {
                core.execution
                    .coordinator()
                    .interruptible_generation(&id)
                    .map(|generation| convert::text(&ids::execution_id(epoch, &id, generation)))
            } else {
                None
            };
            let activity = if active {
                let snapshot = core
                    .sessions
                    .snapshot_staged_async(&id, 8, None, &core.generation)
                    .await
                    .map_err(|_| target::error(10, "Family snapshot unavailable"))?;
                Some(summarize(&snapshot.messages)?)
            } else {
                None
            };
            Ok::<_, Failure>(v5::SessionFamilyActivityResultDataItem {
                session_id: convert::wire(id.as_lossless()),
                executing: active,
                activity,
                execution_id,
            })
        })
        .buffered(FAMILY_CONCURRENCY)
        .try_collect()
        .await?;
    Ok(v5::SessionFamilyActivityResult {
        data: v5::SessionFamilyActivityResultData { items },
    })
}

fn bounded(value: &str, maximum: usize) -> String {
    let clean = value
        .chars()
        .map(|ch| {
            if ch <= '\u{1f}'
                || ('\u{7f}'..='\u{9f}').contains(&ch)
                || ('\u{202a}'..='\u{202e}').contains(&ch)
                || ('\u{2066}'..='\u{2069}').contains(&ch)
            {
                ' '
            } else {
                ch
            }
        })
        .collect::<String>();
    let clean = clean
        .split(|ch: char| ch.is_whitespace() || ch == '\u{feff}')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if clean.chars().count() <= maximum {
        return clean;
    }
    format!("{}…", clean.chars().take(maximum - 1).collect::<String>())
}

fn capture(pattern: &str, flags: &str, value: &str) -> Result<Option<String>, Failure> {
    let mut regexp = RegExp::new(&pattern.encode_utf16().collect::<Vec<_>>(), flags)
        .map_err(|_| target::error(15, "Activity matcher unavailable"))?;
    let matched = regexp
        .exec(
            &value.encode_utf16().collect::<Vec<_>>(),
            &mut Budget {
                remaining: Some(1_000_000),
                cancelled: None,
            },
        )
        .map_err(|_| target::error(15, "Activity matcher failed"))?;
    Ok(matched
        .and_then(|matched| matched.captures.into_iter().next().flatten())
        .map(|units| String::from_utf16_lossy(&units)))
}

fn summarize(
    messages: &[std::sync::Arc<session_message::Info>],
) -> Result<v5::SessionFamilyActivityResultDataItemActivity, Failure> {
    let assistant = messages
        .iter()
        .rev()
        .find_map(|message| match message.as_ref() {
            session_message::Info::Assistant(message) if message.time.completed.is_none() => {
                Some(message)
            }
            _ => None,
        });
    let part = assistant.and_then(|message| message.content.last());
    let action = |kind, room, text: String| v5::SessionFamilyActivityResultDataItemActivity {
        kind,
        room,
        text: convert::text(&bounded(&text, 80)),
    };
    if matches!(part, Some(session_message::AssistantContent::Reasoning(reasoning)) if reasoning.time.as_ref().is_none_or(|time| time.completed.is_none()))
    {
        return Ok(action(2, 5, "Thinking".into()));
    }
    let Some(session_message::AssistantContent::Tool(tool)) = part else {
        return Ok(action(
            3,
            4,
            if part.is_none() {
                "Preparing next step"
            } else {
                "Replying"
            }
            .into(),
        ));
    };
    let input = match &tool.state {
        session_message::ToolState::Running(state) => Some(&state.input),
        session_message::ToolState::Streaming(_) => None,
        _ => return Ok(action(3, 4, "Replying".into())),
    };
    let value = |key: &str| {
        input
            .and_then(|input| input.get(&key.into()))
            .and_then(|value| match value {
                JsonValue::String(value) => Some(convert::readable(value)),
                _ => None,
            })
            .unwrap_or_default()
    };
    let tool = convert::readable(&tool.name);
    let leaf = |path: String| {
        path.rsplit(['/', '\\'])
            .next()
            .unwrap_or("")
            .chars()
            .filter(|ch| ch.is_alphanumeric() || matches!(ch, '.' | '_' | '-'))
            .collect::<String>()
    };
    let label = |label: &str, subject: String| {
        if subject.is_empty() {
            label.into()
        } else {
            format!("{label} {subject}")
        }
    };
    Ok(match tool.as_str() {
        "read" | "glob" => action(
            1,
            1,
            label(
                if tool == "read" {
                    "Reading"
                } else {
                    "Finding files"
                },
                leaf(if value("path").is_empty() {
                    value("pattern")
                } else {
                    value("path")
                }),
            ),
        ),
        "lsp" => action(1, 1, label("Inspecting code", leaf(value("path")))),
        "grep" | "websearch" => {
            let query = if value("query").is_empty() {
                value("pattern")
            } else {
                value("query")
            };
            let safe = capture(
                r"\b(?:api[_-]?key|token|secret|password|bearer)\b|sk-|[A-Za-z0-9_-]{32,}|@|:\/\/",
                "i",
                &query,
            )?
            .is_none();
            action(
                1,
                1,
                if safe && !query.is_empty() {
                    label("Searching:", bounded(&query, 42))
                } else {
                    "Searching".into()
                },
            )
        }
        "webfetch" => action(
            1,
            1,
            label(
                "Fetching",
                url::Url::parse(&value("url"))
                    .ok()
                    .and_then(|url| url.host_str().map(String::from))
                    .unwrap_or_default(),
            ),
        ),
        "subagent" | "subagent_control" | "subagent_report" | "todowrite" => action(
            1,
            3,
            if tool == "todowrite" {
                "Planning tasks"
            } else {
                "Dispatching a subagent"
            }
            .into(),
        ),
        "patch" | "write" | "edit_image" => {
            let path = if value("path").is_empty() {
                capture(
                    r"^\*\*\* (?:Update|Add) File: [^\r\n]+",
                    "m",
                    &value("patchText"),
                )?
                .and_then(|line| line.split_once(": ").map(|(_, path)| path.into()))
                .unwrap_or_default()
            } else {
                value("path")
            };
            action(1, 4, label("Editing", leaf(path)))
        }
        "shell" => {
            let command = value("command");
            if let Some(check) = capture(
                r"\b(?:bun|npm|pnpm|yarn) (?:test|run (?:typecheck|lint))\b(?: [./\w-]+)?",
                "i",
                &command,
            )? {
                action(1, 2, label("Running", check))
            } else if capture(
                r"\b(?:pytest|vitest|jest|tsc|eslint|oxlint)\b",
                "i",
                &command,
            )?
            .is_some()
            {
                action(1, 2, "Running checks".into())
            } else if capture(r"\b(?:rg|grep|find|ls|cat)\b", "", &command)?.is_some() {
                action(1, 1, "Searching files".into())
            } else {
                action(1, 4, "Running a command".into())
            }
        }
        _ => action(
            1,
            4,
            label(
                "Using",
                tool.chars()
                    .filter(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '-'))
                    .collect(),
            ),
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_left_out_location_is_logged_once_and_the_memory_of_it_is_bounded() {
        let mut logged = Logged::new();
        assert!(remember(&mut logged, ("a".into(), "gone")));
        assert!(!remember(&mut logged, ("a".into(), "gone")));
        assert!(remember(&mut logged, ("a".into(), "closed")));
        for n in 0..LOGGED_LIMIT * 2 {
            remember(&mut logged, (format!("place{n}"), "gone"));
        }
        assert_eq!(logged.len(), LOGGED_LIMIT);
    }
}
