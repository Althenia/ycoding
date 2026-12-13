use crate::{
    Core, convert,
    dispatch::{Failure, Invocation},
    locations::LocationServices,
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};
use ycoding_core::{
    exec::spawn_read_blocking,
    ycoding_schema::{
        LosslessString, location, schema::AbsolutePath, session, workspace_id::WorkspaceId,
    },
};
use ycoding_protocol::v5;

pub fn error(code: i32, message: &'static str) -> Failure {
    Failure::Connector { code, message }
}

pub fn verify(
    core: &Core,
    id: &session::Id,
) -> Result<(session::Info, Arc<LocationServices>), Failure> {
    verify_placement(core, id, false)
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
    spawn_read_blocking(move || verify_placement(&core, &id, true))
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

pub(crate) async fn verify_recorded_async(
    core: &Core,
    id: &session::Id,
) -> Result<session::Info, Failure> {
    let info = core
        .sessions
        .get_async(id)
        .await
        .map_err(|_| error(10, "Session lifecycle unavailable"))?
        .ok_or_else(|| error(5, "Session is deleted"))?;
    recorded_project_async(core, info.project_id.as_lossless()).await?;
    let core = core.clone();
    spawn_read_blocking(move || verify_recorded_directory(&core, info))
        .await
        .map_err(|_| error(10, "Session placement check failed"))?
}

fn verify_recorded_directory(core: &Core, info: session::Info) -> Result<session::Info, Failure> {
    if let Some(services) = usage_loaded(
        core,
        info.location.directory.as_lossless(),
        info.location
            .workspace_id
            .as_ref()
            .map(|id| id.as_lossless()),
    )? {
        assert_session_placement(&info, &services)?;
    } else {
        normalized(info.location.directory.as_lossless())?;
        if !directory_exists(info.location.directory.as_lossless()) {
            return Err(error(5, "Session placement is unavailable"));
        }
    }
    Ok(info)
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
    std::fs::metadata(convert::readable(directory)).is_ok_and(|metadata| metadata.is_dir())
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
    loaded: bool,
) -> Result<(session::Info, Arc<LocationServices>), Failure> {
    if !living(core, id)? {
        return Err(error(5, "Session is deleted"));
    }
    let placement = || {
        if !loaded {
            return core.locations.session(id);
        }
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
        || normalized(info.location.directory.as_lossless())?
            != normalized(services.info.directory.as_lossless())?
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

pub async fn member_async(
    core: &Core,
    root: &session::Info,
    id: &session::Id,
    managed: bool,
) -> Result<session::Info, Failure> {
    if root.parent_id.is_some() {
        return Err(error(12, "Operation requires a root Session"));
    }
    let info = verify_recorded_async(core, id).await?;
    if info.id != root.id
        && (info.parent_id.as_ref() != Some(&root.id)
            || managed
                && info
                    .agent
                    .as_ref()
                    .is_some_and(|agent| agent.as_str() == Some("btw")))
    {
        return Err(error(12, "Session is not a direct family member"));
    }
    Ok(info)
}

pub fn reference(info: &location::Info) -> location::Ref {
    location::Ref {
        directory: info.directory.clone(),
        workspace_id: info.workspace_id.clone(),
    }
}

pub struct Workspace {
    pub wire: v5::ConnectorWorkspace,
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

fn permitted(state: &Path, directory: &LosslessString) -> bool {
    crate::session_placement::standalone_root(state)
        .is_ok_and(|root| permitted_in(state, &root, directory))
}

fn permitted_in(state: &Path, root: &Path, directory: &LosslessString) -> bool {
    let Ok(candidate) = crate::session_placement::path(directory) else {
        return false;
    };
    if crate::session_placement::reserved(state, &candidate).is_err() {
        return false;
    }
    let Ok(path) = std::fs::canonicalize(&candidate) else {
        return false;
    };
    let Ok(raw) = directory.to_utf8() else {
        return false;
    };
    if Path::new(&raw) != candidate && std::fs::canonicalize(raw).ok().as_ref() != Some(&path) {
        return false;
    }
    if path.starts_with(root) || !path.is_dir() {
        return false;
    }
    if path.starts_with(canonical_temp_dir())
        || ["/tmp", "/private/tmp", "/var/tmp", "/private/var/tmp"]
            .iter()
            .any(|root| path.starts_with(root))
    {
        return false;
    }
    let parts = path
        .to_string_lossy()
        .split('/')
        .filter(|part| !part.is_empty())
        .map(String::from)
        .collect::<Vec<_>>();
    let parts = if parts.first().is_some_and(|part| part == "private") {
        &parts[1..]
    } else {
        &parts[..]
    };
    !(parts.len() >= 5 && parts[0] == "var" && parts[1] == "folders" && parts[4] == "T")
}

fn wire(view: ycoding_core::ycoding_store::workspace_view::View) -> Workspace {
    Workspace {
        wire: v5::ConnectorWorkspace {
            id: convert::text(&convert::readable(&view.id)),
            project_id: convert::wire(&view.project_id),
            directory: convert::wire(&view.directory),
            workspace_id: view.workspace_id.as_ref().map(convert::wire),
            name: view.name.as_ref().map(convert::wire),
        },
        project: view.project_id,
        directory: view.directory,
        workspace: view.workspace_id,
    }
}

fn readiness_failure(readiness: ycoding_core::session::workspace_view::Readiness) -> Failure {
    Failure::Unavailable(
        readiness
            .reason()
            .unwrap_or_else(|| "Workspace view unavailable".into()),
    )
}

async fn inventory(core: &Core, sessions_only: bool) -> Result<Vec<Workspace>, Failure> {
    let views = core
        .sessions
        .workspaces_when_ready_staged_async(sessions_only)
        .await
        .map_err(|_| error(10, "Workspace view unavailable"))?
        .map_err(readiness_failure)?;
    let state = core.state.clone();
    spawn_read_blocking(move || {
        let Ok(root) = crate::session_placement::standalone_root(&state) else {
            return Vec::new();
        };
        let mut allowed = BTreeMap::new();
        let mut entries = views
            .into_iter()
            .filter(|view| {
                *allowed
                    .entry(view.directory.clone())
                    .or_insert_with(|| permitted_in(&state, &root, &view.directory))
            })
            .map(wire)
            .collect::<Vec<_>>();
        entries.sort_by(|a, b| {
            compare(&a.project, &b.project)
                .then_with(|| compare(&a.directory, &b.directory))
                .then_with(|| {
                    compare(
                        a.workspace.as_ref().unwrap_or(&LosslessString::default()),
                        b.workspace.as_ref().unwrap_or(&LosslessString::default()),
                    )
                })
        });
        entries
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
    let directory = view.directory.clone();
    let allowed = spawn_read_blocking(move || permitted(&state, &directory))
        .await
        .map_err(|_| error(10, "Workspace placement check failed"))?;
    Ok(allowed.then(|| wire(view)))
}

fn compare(a: &LosslessString, b: &LosslessString) -> std::cmp::Ordering {
    ycoding_core::platform::filesystem::collation::compare(
        &a.code_units().collect::<Vec<_>>(),
        &b.code_units().collect::<Vec<_>>(),
    )
}

pub fn workspace(core: &Core, id: &LosslessString) -> Result<Arc<LocationServices>, Failure> {
    workspace_placement(core, id, false)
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

pub(crate) fn workspace_loaded(
    core: &Core,
    id: &LosslessString,
) -> Result<Arc<LocationServices>, Failure> {
    workspace_placement(core, id, true)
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
        .filter(|view| permitted(&core.state, &view.directory))
        .map(wire)
        .ok_or_else(|| error(1, "Workspace is unavailable"))
}

fn workspace_placement(
    core: &Core,
    id: &LosslessString,
    loaded: bool,
) -> Result<Arc<LocationServices>, Failure> {
    let candidate = workspace_reference(core, id)?;
    let services = if loaded {
        core.locations
            .loaded_location(&candidate.directory, candidate.workspace.as_ref())
    } else {
        core.locations
            .location(&candidate.directory, candidate.workspace.as_ref())
    }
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
    let core = invocation.core()?.clone();
    let sessions_only = request.payload.sessions_only.unwrap_or(false);
    let entries = inventory(&core, sessions_only).await?;
    Ok(v5::WorkspaceListResult {
        data: v5::WorkspaceListResultData {
            items: entries.into_iter().map(|entry| entry.wire).collect(),
        },
    })
}
