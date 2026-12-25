use crate::{
    Core, convert,
    dispatch::{Failure, Invocation},
    ids,
    locations::LocationServices,
};
use arc_swap::ArcSwapOption;
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};
use ycoding_core::{
    exec::spawn_read_blocking,
    platform::filesystem::collation::compare,
    session::index::{SessionEntry, SessionIndexSnapshot},
    ycoding_schema::{
        JsonObject, JsonValue, LosslessString, agent, location, permission, schema::AbsolutePath,
        session, workspace_id::WorkspaceId,
    },
    ycoding_store::workspace_view::View,
};
use ycoding_protocol::v5;

pub fn error(code: i32, message: &'static str) -> Failure {
    Failure::Connector { code, message }
}

pub async fn authorize_outside_read(
    invocation: &Invocation,
    session: &session::Id,
    agent: Option<agent::Id>,
    path: &Path,
    directory: &Path,
    requested_directory: &Path,
) -> Result<(), Failure> {
    let resource = directory.join("*").to_string_lossy().into_owned();
    let mut resources = vec![resource.as_str().into()];
    if requested_directory != directory {
        resources.push(
            requested_directory
                .join("*")
                .to_string_lossy()
                .as_ref()
                .into(),
        );
    }
    let mut metadata = JsonObject::new();
    metadata.insert(
        "filepath".into(),
        JsonValue::String(path.to_string_lossy().as_ref().into()),
    );
    metadata.insert(
        "parentDir".into(),
        JsonValue::String(directory.to_string_lossy().as_ref().into()),
    );
    let (_, services) = invocation.core()?.locations.session_async(session).await?;
    let request = permission::Request {
        id: ids::prefixed("per_")
            .and_then(permission::Id::new)
            .map_err(|_| Failure::Unavailable("permission ID generation failed".into()))?,
        session_id: session.clone(),
        action: "external_directory".into(),
        resources,
        save: Some(vec![resource.as_str().into()]),
        metadata: Some(metadata),
        source: None,
        escalation: None,
        coordination_escalation: None,
        root_session_id: None,
        created: None,
    };
    services
        .permissions
        .assert(request, agent)
        .await
        .map_err(|_| error(12, "Access outside the Session directory was denied"))
}

pub async fn verify_async(
    core: &Core,
    id: &session::Id,
) -> Result<(session::Info, Arc<LocationServices>), Failure> {
    if core
        .sessions
        .get_cached_async(id)
        .await
        .map_err(|_| error(10, "Session lifecycle unavailable"))?
        .is_none()
    {
        return Err(error(5, "Session is deleted"));
    }
    let (info, services) =
        core.locations
            .session_async(id)
            .await
            .map_err(|failure| match failure {
                Failure::SessionNotFound(_) => {
                    error(5, "Session is not available at its recorded Location")
                }
                _ => error(10, "Session Location is unavailable"),
            })?;
    spawn_read_blocking(move || {
        assert_session_placement(&info, &services)?;
        Ok((info, services))
    })
    .await
    .map_err(|_| error(10, "Session placement check failed"))?
}

pub(crate) async fn verify_loaded(
    core: &Core,
    id: &session::Id,
) -> Result<(session::Info, Arc<LocationServices>), Failure> {
    let core = core.clone();
    let id = id.clone();
    spawn_read_blocking(move || verify_placement(&core, &id))
        .await
        .map_err(|_| error(10, "Session placement check failed"))?
}

pub(crate) async fn prepare_session_usage(
    core: &Core,
    id: &session::Id,
    refresh: bool,
) -> Result<Option<Arc<LocationServices>>, Failure> {
    let info = verify_recorded_async(core, id).await?;
    match core.locations.prepare_usage_location(
        info.location.directory.as_lossless(),
        info.location
            .workspace_id
            .as_ref()
            .map(|id| id.as_lossless()),
        refresh,
    )? {
        Some(_) => verify_loaded(core, id)
            .await
            .map(|(_, services)| Some(services)),
        None => Ok(None),
    }
}

pub(crate) async fn lifecycle_target(
    core: &Core,
    id: &session::Id,
) -> Result<Option<session::Info>, Failure> {
    let Some(entry) = core
        .sessions
        .get_cached_async(id)
        .await
        .map_err(|_| error(10, "Session lifecycle unavailable"))?
    else {
        return Ok(None);
    };
    if entry.normalized_directory.is_none() {
        return Err(error(1, "Invalid recorded directory"));
    }
    recorded_project_async(core, entry.info.project_id.as_lossless()).await?;
    Ok(Some(entry.info.clone()))
}

pub(crate) async fn verify_recorded_async(
    core: &Core,
    id: &session::Id,
) -> Result<session::Info, Failure> {
    let entry = core
        .sessions
        .get_cached_async(id)
        .await
        .map_err(|_| error(10, "Session lifecycle unavailable"))?
        .ok_or_else(|| error(5, "Session is deleted"))?;
    let core = core.clone();
    spawn_read_blocking(move || {
        verify_recorded_entry(&core, &entry)?;
        Ok(entry.info.clone())
    })
    .await
    .map_err(|_| error(10, "Session placement check failed"))?
}

pub(super) fn verify_recorded_entry(core: &Core, entry: &SessionEntry) -> Result<(), Failure> {
    let info = &entry.info;
    recorded_project(core, info.project_id.as_lossless())?;
    if entry.normalized_directory.is_none() {
        return Err(error(1, "Invalid recorded directory"));
    }
    if let Some(services) = usage_loaded(
        core,
        info.location.directory.as_lossless(),
        info.location
            .workspace_id
            .as_ref()
            .map(WorkspaceId::as_lossless),
    )? {
        return assert_session_placement(info, &services);
    }
    if !directory_exists(info.location.directory.as_lossless()) {
        return Err(error(5, "Session placement is unavailable"));
    }
    Ok(())
}

pub(crate) async fn recorded_location_async(
    core: &Core,
    scope: &v5::Scope,
) -> Result<location::Ref, Failure> {
    match &scope.target {
        Some(v5::scope::Target::Session(id) | v5::scope::Target::Form(id)) => {
            let id = session::Id::new(id.as_str())
                .map_err(|_| error(5, "Session identity is invalid"))?;
            Ok(verify_recorded_async(core, &id).await?.location)
        }
        Some(v5::scope::Target::Workspace(id)) => {
            let target = workspace_async(core, &id.as_str().into()).await?;
            let core = core.clone();
            spawn_read_blocking(move || workspace_location(&core, target))
                .await
                .map_err(|_| error(10, "Workspace placement check failed"))?
        }
        Some(v5::scope::Target::Machine(_)) => {
            let directory = std::env::current_dir()
                .map_err(|_| error(10, "Default machine placement unavailable"))?;
            Ok(location::Ref {
                directory: AbsolutePath::new(
                    directory
                        .to_str()
                        .ok_or_else(|| error(10, "Default machine placement unavailable"))?,
                )
                .map_err(|_| error(10, "Default machine placement unavailable"))?,
                workspace_id: None,
            })
        }
        _ => Err(error(5, "Remote placement scope is unavailable")),
    }
}

fn workspace_location(core: &Core, target: Workspace) -> Result<location::Ref, Failure> {
    if let Some(services) = usage_loaded(core, &target.directory, target.workspace.as_ref())? {
        assert_workspace_placement(&target, &services)?;
    }
    Ok(location::Ref {
        directory: AbsolutePath::new(target.directory)
            .map_err(|_| error(5, "Workspace directory is invalid"))?,
        workspace_id: target
            .workspace
            .map(WorkspaceId::new)
            .transpose()
            .map_err(|_| error(5, "Workspace identity is invalid"))?,
    })
}

fn recorded_session(core: &Core, id: &session::Id) -> Result<session::Info, Failure> {
    core.sessions
        .get_cached(id)
        .map_err(|_| error(10, "Session lifecycle unavailable"))?
        .map(|entry| entry.info.clone())
        .ok_or_else(|| error(5, "Session is deleted"))
}

pub(crate) fn verify_live_entry(core: &Core, entry: &SessionEntry) -> Result<(), Failure> {
    let info = &entry.info;
    recorded_project(core, info.project_id.as_lossless())?;
    if entry.normalized_directory.is_none() {
        return Err(error(1, "Invalid recorded directory"));
    }
    match usage_loaded(
        core,
        info.location.directory.as_lossless(),
        info.location
            .workspace_id
            .as_ref()
            .map(WorkspaceId::as_lossless),
    )? {
        Some(services)
            if info.project_id.as_lossless() != services.info.project.id.as_lossless() =>
        {
            Err(error(5, "Session placement is unavailable"))
        }
        _ => Ok(()),
    }
}

fn recorded_project(core: &Core, id: &LosslessString) -> Result<(), Failure> {
    if !core
        .sessions
        .project_recorded(id)
        .map_err(|_| error(10, "Project inventory unavailable"))?
    {
        return Err(error(5, "Recorded Project is unavailable"));
    }
    Ok(())
}

async fn recorded_project_async(core: &Core, id: &LosslessString) -> Result<(), Failure> {
    if !core
        .sessions
        .project_recorded_staged_async(id)
        .await
        .map_err(|_| error(10, "Project inventory unavailable"))?
    {
        return Err(error(5, "Recorded Project is unavailable"));
    }
    Ok(())
}

fn directory_exists(directory: &LosslessString) -> bool {
    directory
        .as_str()
        .is_some_and(|path| Path::new(path).is_dir())
}

fn usage_loaded(
    core: &Core,
    directory: &LosslessString,
    workspace: Option<&LosslessString>,
) -> Result<Option<Arc<LocationServices>>, Failure> {
    match core.locations.loaded_location(directory, workspace) {
        Ok(services) => Ok(Some(services)),
        Err(Failure::Unavailable(_)) => Ok(None),
        Err(error) => Err(error),
    }
}

fn verify_placement(
    core: &Core,
    id: &session::Id,
) -> Result<(session::Info, Arc<LocationServices>), Failure> {
    if !living(core, id)? {
        return Err(error(5, "Session is deleted"));
    }
    let placement = || -> Result<(session::Info, Arc<LocationServices>), Failure> {
        let info = recorded_session(core, id)?;
        let services = core.locations.loaded_location(
            info.location.directory.as_lossless(),
            info.location
                .workspace_id
                .as_ref()
                .map(|id| id.as_lossless()),
        )?;
        Ok((info, services))
    };
    let (info, services) = placement().map_err(|failure| match failure {
        Failure::SessionNotFound(_) => {
            error(5, "Session is not available at its recorded Location")
        }
        _ => error(10, "Session Location is unavailable"),
    })?;
    assert_session_placement(&info, &services)?;
    Ok((info, services))
}

fn assert_session_placement(
    info: &session::Info,
    services: &LocationServices,
) -> Result<(), Failure> {
    if info.project_id.as_lossless() != services.info.project.id.as_lossless()
        || (info.location.directory != services.info.directory
            && normalized(info.location.directory.as_lossless())?
                != normalized(services.info.directory.as_lossless())?)
        || info.location.workspace_id != services.info.workspace_id
        || !directory_exists(info.location.directory.as_lossless())
    {
        return Err(error(5, "Session placement is unavailable"));
    }
    Ok(())
}

pub fn living(core: &Core, id: &session::Id) -> Result<bool, Failure> {
    core.sessions
        .get_cached(id)
        .map(|row| row.is_some())
        .map_err(|_| error(10, "Session lifecycle unavailable"))
}

pub async fn session_async(
    invocation: &Invocation,
) -> Result<(session::Info, Arc<LocationServices>), Failure> {
    let Some(v5::scope::Target::Session(id)) = &invocation.scope.target else {
        return Err(error(4, "Session scope required"));
    };
    verify_async(
        invocation.core()?,
        &session::Id::new(id.as_str()).map_err(|_| error(1, "Invalid Session ID"))?,
    )
    .await
}

pub async fn root_async(invocation: &Invocation) -> Result<session::Info, Failure> {
    let info = session_recorded_async(invocation).await?;
    if info.parent_id.is_some() {
        return Err(error(12, "Operation requires a root Session"));
    }
    Ok(info)
}

pub async fn session_recorded_async(invocation: &Invocation) -> Result<session::Info, Failure> {
    let Some(v5::scope::Target::Session(id)) = &invocation.scope.target else {
        return Err(error(4, "Session scope required"));
    };
    verify_recorded_async(
        invocation.core()?,
        &session::Id::new(id.as_str()).map_err(|_| error(1, "Invalid Session ID"))?,
    )
    .await
}

pub(super) fn check_member(root: &session::Info, info: &session::Info) -> Result<(), Failure> {
    if root.parent_id.is_some() {
        return Err(error(12, "Operation requires a root Session"));
    }
    if info.id != root.id
        && (info.parent_id.as_ref() != Some(&root.id)
            || info
                .agent
                .as_ref()
                .is_some_and(|agent| agent.as_str() == Some("btw")))
    {
        return Err(error(12, "Session is not a direct family member"));
    }
    Ok(())
}

const FAMILY_DEPTH_LIMIT: usize = 64;

pub(crate) fn descends(
    index: &SessionIndexSnapshot,
    ancestor: &session::Info,
    info: &session::Info,
) -> bool {
    if info.id == ancestor.id {
        return true;
    }
    let mut seen = BTreeSet::new();
    let mut current = info;
    while seen.len() < FAMILY_DEPTH_LIMIT
        && seen.insert(current.id.as_lossless())
        && current.project_id == ancestor.project_id
    {
        let Some(parent) = &current.parent_id else {
            return false;
        };
        if *parent == ancestor.id {
            return true;
        }
        let Some(entry) = index.get(parent.as_lossless()) else {
            return false;
        };
        current = &entry.info;
    }
    false
}

pub fn reference(info: &location::Info) -> location::Ref {
    location::Ref {
        directory: info.directory.clone(),
        workspace_id: info.workspace_id.clone(),
    }
}

pub struct Workspace {
    pub project: LosslessString,
    pub directory: LosslessString,
    pub workspace: Option<LosslessString>,
}

fn normalized(directory: &LosslessString) -> Result<LosslessString, Failure> {
    ycoding_core::ycoding_store::workspace_view::normalize(directory)
        .ok_or_else(|| error(1, "Invalid recorded directory"))
}

fn canonical_temp_dir() -> &'static PathBuf {
    static TEMP: OnceLock<PathBuf> = OnceLock::new();
    TEMP.get_or_init(|| {
        std::fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir())
    })
}

fn permitted(state: &Path, directory: &LosslessString, sessions_only: bool) -> bool {
    crate::session_placement::standalone_root(state)
        .is_ok_and(|root| permitted_in(state, &root, directory, sessions_only))
}

fn permitted_in(
    state: &Path,
    root: &Path,
    directory: &LosslessString,
    sessions_only: bool,
) -> bool {
    let Ok(candidate) = crate::session_placement::path(directory) else {
        return false;
    };
    if crate::session_placement::reserved(state, &candidate).is_err() {
        return false;
    }
    if !candidate.is_dir() && !(sessions_only && matches!(candidate.try_exists(), Ok(false))) {
        return false;
    }
    let Ok(path) = crate::session_placement::physical(&candidate) else {
        return false;
    };
    let Some(raw) = directory.as_str() else {
        return false;
    };
    if Path::new(raw) != candidate && std::fs::canonicalize(raw).ok().as_ref() != Some(&path) {
        return false;
    }
    if path.starts_with(root) {
        return false;
    }
    if path.starts_with(canonical_temp_dir())
        || ["/tmp", "/private/tmp", "/var/tmp", "/private/var/tmp"]
            .iter()
            .any(|root| path.starts_with(root))
    {
        return false;
    }
    !path
        .strip_prefix("/private/var/folders")
        .or_else(|_| path.strip_prefix("/var/folders"))
        .is_ok_and(|rest| rest.iter().nth(2).is_some_and(|part| part == "T"))
}

fn placement(view: View) -> Workspace {
    Workspace {
        project: view.project_id,
        directory: view.directory,
        workspace: view.workspace_id,
    }
}

fn wire(view: &View, branch: Option<LosslessString>) -> v5::ConnectorWorkspace {
    let encode = |value: &LosslessString| {
        value
            .as_str()
            .map(convert::text)
            .unwrap_or_else(|| convert::wire(value))
    };
    v5::ConnectorWorkspace {
        id: encode(&view.id),
        project_id: encode(&view.project_id),
        directory: encode(&view.directory),
        workspace_id: view.workspace_id.as_ref().map(encode),
        name: view.name.as_ref().map(encode),
        branch: branch.as_ref().map(encode),
    }
}

fn readiness_failure(readiness: ycoding_core::session::workspace_view::Readiness) -> Failure {
    Failure::Unavailable(
        readiness
            .reason()
            .unwrap_or_else(|| "Workspace view unavailable".into()),
    )
}

struct WorkspaceOrder {
    ids: Vec<LosslessString>,
    positions: Vec<usize>,
}

fn workspace_order(views: &[View], sessions_only: bool) -> Arc<WorkspaceOrder> {
    static ORDERS: [ArcSwapOption<WorkspaceOrder>; 2] = [const { ArcSwapOption::const_empty() }; 2];
    let slot = &ORDERS[usize::from(sessions_only)];
    if let Some(previous) = slot.load_full()
        && previous.ids.len() == views.len()
        && previous
            .ids
            .iter()
            .zip(views)
            .all(|(id, view)| id.as_str().is_some_and(|id| Some(id) == view.id.as_str()))
    {
        return previous;
    }
    let units = |value: &LosslessString| value.code_units().collect::<Vec<_>>();
    let keys = views
        .iter()
        .map(|view| {
            (
                units(&view.project_id),
                units(&view.directory),
                view.workspace_id.as_ref().map(units).unwrap_or_default(),
            )
        })
        .collect::<Vec<_>>();
    let mut positions = (0..views.len()).collect::<Vec<_>>();
    positions.sort_by(|&a, &b| {
        compare(&keys[a].0, &keys[b].0)
            .then_with(|| compare(&keys[a].1, &keys[b].1))
            .then_with(|| compare(&keys[a].2, &keys[b].2))
    });
    const MAX_CACHED_WORKSPACES: usize = 8192;
    let cacheable = views.len() <= MAX_CACHED_WORKSPACES;
    let order = Arc::new(WorkspaceOrder {
        ids: if cacheable {
            views.iter().map(|view| view.id.clone()).collect()
        } else {
            Vec::new()
        },
        positions,
    });
    if cacheable {
        slot.store(Some(order.clone()));
    }
    order
}

async fn inventory(
    core: &Core,
    sessions_only: bool,
) -> Result<Vec<v5::ConnectorWorkspace>, Failure> {
    let views = core
        .sessions
        .workspaces_when_ready_staged_async(sessions_only)
        .await
        .map_err(|_| error(10, "Workspace view unavailable"))?
        .map_err(readiness_failure)?;
    if views.is_empty() {
        return Ok(Vec::new());
    }
    let state = core.state.clone();
    let branches = (!sessions_only)
        .then(|| core.sessions.directory_branches_snapshot())
        .transpose()
        .ok()
        .flatten();
    spawn_read_blocking(move || {
        let Ok(root) = crate::session_placement::standalone_root(&state) else {
            return Vec::new();
        };
        let order = workspace_order(&views, sessions_only);
        let mut allowed = HashMap::new();
        order
            .positions
            .iter()
            .filter_map(|&position| {
                let view = &views[position];
                let directory = view.directory.as_str()?;
                let permitted = *allowed
                    .entry(directory)
                    .or_insert_with(|| permitted_in(&state, &root, &view.directory, sessions_only));
                permitted.then(|| {
                    let branch = branches
                        .as_ref()
                        .and_then(|branches| branches.get(&view.directory));
                    wire(view, branch)
                })
            })
            .collect()
    })
    .await
    .map_err(|_| error(10, "Workspace placement check failed"))
}

pub(crate) async fn workspace_lookup_async(
    core: &Core,
    id: &LosslessString,
    sessions_only: bool,
) -> Result<Option<Workspace>, Failure> {
    let Some(view) = core
        .sessions
        .workspace_when_ready_staged_async(id)
        .await
        .map_err(|_| error(10, "Workspace view unavailable"))?
        .map_err(readiness_failure)?
    else {
        return Ok(None);
    };
    if sessions_only && view.sessions <= 0 {
        return Ok(None);
    }
    let state = core.state.clone();
    spawn_read_blocking(move || {
        permitted(&state, &view.directory, sessions_only).then(|| placement(view))
    })
    .await
    .map_err(|_| error(10, "Workspace placement check failed"))
}

pub async fn workspace_async(core: &Core, id: &LosslessString) -> Result<Workspace, Failure> {
    let candidate = workspace_lookup_async(core, id, false)
        .await?
        .ok_or_else(|| error(1, "Workspace is unavailable"))?;
    recorded_project_async(core, &candidate.project).await?;
    Ok(candidate)
}

pub async fn activate_workspace_async(
    core: &Core,
    id: &LosslessString,
) -> Result<Arc<LocationServices>, Failure> {
    let candidate = workspace_async(core, id).await?;
    let services = core
        .locations
        .location_async(&candidate.directory, candidate.workspace.as_ref())
        .await
        .map_err(|_| error(1, "Workspace is unavailable"))?;
    assert_workspace_placement(&candidate, &services)?;
    Ok(services)
}

pub(crate) fn prepare_workspace_usage(
    core: &Core,
    id: &LosslessString,
    refresh: bool,
) -> Result<Option<Arc<LocationServices>>, Failure> {
    let candidate = workspace_reference(core, id)?;
    recorded_project(core, &candidate.project)?;
    if let Some(services) = usage_loaded(core, &candidate.directory, candidate.workspace.as_ref())?
    {
        assert_workspace_placement(&candidate, &services)?;
    }
    match core.locations.prepare_usage_location(
        &candidate.directory,
        candidate.workspace.as_ref(),
        refresh,
    )? {
        Some(_) => workspace_loaded(core, id).map(Some),
        None => Ok(None),
    }
}

fn workspace_reference(core: &Core, id: &LosslessString) -> Result<Workspace, Failure> {
    core.sessions
        .workspace_when_ready(id)
        .map_err(|_| error(10, "Workspace view unavailable"))?
        .map_err(readiness_failure)?
        .filter(|view| permitted(&core.state, &view.directory, false))
        .map(placement)
        .ok_or_else(|| error(1, "Workspace is unavailable"))
}

pub(crate) fn workspace_loaded(
    core: &Core,
    id: &LosslessString,
) -> Result<Arc<LocationServices>, Failure> {
    let candidate = workspace_reference(core, id)?;
    let services = core
        .locations
        .loaded_location(&candidate.directory, candidate.workspace.as_ref())
        .map_err(|_| error(1, "Workspace is unavailable"))?;
    assert_workspace_placement(&candidate, &services)?;
    Ok(services)
}

fn assert_workspace_placement(
    candidate: &Workspace,
    services: &LocationServices,
) -> Result<(), Failure> {
    if services.info.project.id.as_lossless() != &candidate.project
        || normalized(services.info.directory.as_lossless())? != candidate.directory
    {
        return Err(error(1, "Workspace project changed"));
    }
    Ok(())
}

pub async fn scoped_async(invocation: &Invocation) -> Result<Arc<LocationServices>, Failure> {
    match &invocation.scope.target {
        Some(v5::scope::Target::Session(_)) => Ok(session_async(invocation).await?.1),
        Some(v5::scope::Target::Workspace(id)) => {
            activate_workspace_async(invocation.core()?, &id.as_str().into()).await
        }
        _ => Err(error(
            12,
            "Catalog requires a backend Session or advertised workspace",
        )),
    }
}

pub async fn auth_async(
    invocation: &Invocation,
    target: &v5::ConnectorAuthTarget,
) -> Result<Arc<LocationServices>, Failure> {
    match &target.kind {
        Some(v5::connector_auth_target::Kind::Value1(target)) => Ok(verify_async(
            invocation.core()?,
            &convert::identifier::<session::Id>(&target.session_id)?,
        )
        .await?
        .1),
        Some(v5::connector_auth_target::Kind::Value2(target)) => {
            activate_workspace_async(invocation.core()?, &convert::domain(&target.workspace)?).await
        }
        None => Err(error(1, "Invalid authentication target")),
    }
}

pub async fn list(
    invocation: Invocation,
    request: v5::WorkspaceListRequest,
) -> Result<v5::WorkspaceListResult, Failure> {
    let sessions_only = request.payload.sessions_only.unwrap_or(false);
    let items = inventory(invocation.core()?, sessions_only).await?;
    Ok(v5::WorkspaceListResult {
        data: v5::WorkspaceListResultData { items },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_maps_optional_staged_branch() {
        let view = View {
            id: LosslessString::from("wsp_1"),
            project_id: LosslessString::from("prj_1"),
            directory: LosslessString::from("/repo"),
            workspace_id: None,
            name: Some(LosslessString::from("repo")),
            sessions: 1,
            declared: 0,
        };
        let with_branch = wire(&view, Some(LosslessString::from("feat/shared")));
        assert_eq!(with_branch.branch, Some(convert::text("feat/shared")));
        let without_branch = wire(&view, None);
        assert_eq!(without_branch.branch, None);
    }
}
