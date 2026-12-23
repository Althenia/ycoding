use crate::{
    convert,
    dispatch::{Failure, Invocation},
};
use std::path::Path;
use ycoding_protocol::v5;

pub async fn get(
    invocation: Invocation,
    request: v5::LocationGetRequest,
) -> Result<v5::LocationGetResult, Failure> {
    let requested = request.query.location.as_ref();
    let machine_default = !invocation.remote
        && matches!(invocation.scope.target, Some(v5::scope::Target::Machine(_)))
        && requested.is_none_or(|query| query.directory.is_none() && query.workspace.is_none());
    let location = if machine_default {
        invocation.default_location_info_async().await?
    } else {
        invocation.location_info_async(requested).await?
    };
    let roots = invocation
        .core()?
        .roots
        .as_ref()
        .ok_or_else(|| Failure::Unavailable("Backend paths are not composed".into()))?;
    if matches!(
        invocation.scope.target,
        Some(v5::scope::Target::Location(_))
    ) {
        invocation.core()?.locations.record(&location, true).await?;
    }
    Ok(v5::LocationGetResult {
        data: v5::LocationInfo {
            backend_paths: Some(v5::BackendPaths {
                home: backend_path(&roots.home)?,
                state: backend_path(&roots.state)?,
                worktree: backend_path(&roots.data.join("worktree"))?,
                config: backend_path(&roots.config)?,
            }),
            ..convert::location_info(&location)
        },
    })
}

pub async fn list(
    invocation: Invocation,
    _: v5::DebugLocationRequest,
) -> Result<v5::DebugLocationResult, Failure> {
    Ok(v5::DebugLocationResult {
        items: invocation
            .core()?
            .locations
            .cached()
            .iter()
            .map(|(directory, workspace)| v5::LocationRef {
                directory: convert::wire(directory),
                workspace_id: workspace.as_ref().map(convert::wire),
            })
            .collect(),
    })
}

pub async fn evict(
    invocation: Invocation,
    request: v5::DebugLocationEvictRequest,
) -> Result<v5::DebugLocationEvictResult, Failure> {
    let core = invocation.core()?;
    let (directory, workspace) = invocation
        .location_key_async(request.query.location.as_ref())
        .await?;
    let locations = core.locations.clone();
    ycoding_core::exec::spawn_blocking(move || locations.evict(&directory, workspace.as_ref()))
        .await
        .map_err(|_| Failure::Unavailable("Location eviction worker failed".into()))??;
    Ok(v5::DebugLocationEvictResult { data: v5::Empty {} })
}

fn backend_path(path: &Path) -> Result<v5::LosslessString, Failure> {
    path.to_str()
        .map(convert::text)
        .ok_or_else(|| Failure::Unavailable("Backend path is not representable".into()))
}
