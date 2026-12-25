use crate::{
    convert,
    dispatch::{Failure, Invocation},
    ids,
};
use ycoding_core::session::{execution, revert, store};
use ycoding_core::ycoding_schema::{DomainEncode, LosslessString, session, session_message};
use ycoding_protocol::v5;

pub async fn stage(
    invocation: Invocation,
    request: v5::SessionRevertStageRequest,
) -> Result<v5::SessionRevertStageResult, Failure> {
    let core = invocation.core()?;
    let id = invocation.session(&request.params.session_id)?;
    let (info, services) = core.locations.session_async(&id).await?;
    let message = convert::identifier::<session_message::Id>(&request.payload.message_id)?;
    let files = request.payload.files.unwrap_or(true);
    let checked = request
        .payload
        .staged
        .as_ref()
        .map(convert::domain)
        .transpose()?;
    let sessions = core.sessions.clone();
    let execution = core.execution;
    let staged = {
        let id = id.clone();
        ycoding_core::exec::spawn_blocking(
            move || -> std::io::Result<Result<_, Option<revert::Error>>> {
                if !unchanged(&sessions, execution, &id, checked.as_ref())? {
                    return Ok(Err(None));
                }
                let snapshots = services.snapshots(&info);
                let runtime = ycoding_core::exec::build_runtime()?;
                Ok(runtime
                    .block_on(revert::stage_idle(
                        &sessions,
                        execution,
                        &snapshots,
                        &id,
                        &message,
                        files,
                        ids::now_millis(),
                    ))
                    .map_err(Some))
            },
        )
        .await
        .map_err(|_| Failure::Unavailable("Session revert unavailable".into()))?
        .map_err(|_| Failure::Unavailable("Session revert unavailable".into()))?
    };
    let staged = staged.map_err(|error| refusal(error, &id))?;
    Ok(v5::SessionRevertStageResult {
        data: convert::revert(&staged.encode()).map_err(|_| {
            Failure::Unavailable("staged revert is not representable on the wire".into())
        })?,
    })
}

pub async fn clear(
    invocation: Invocation,
    request: v5::SessionRevertClearRequest,
) -> Result<v5::SessionRevertClearResult, Failure> {
    let core = invocation.core()?;
    let id = invocation.session(&request.params.session_id)?;
    let (info, services) = core.locations.session_async(&id).await?;
    let checked = request
        .payload
        .and_then(|payload| payload.staged)
        .as_ref()
        .map(convert::domain)
        .transpose()?;
    let sessions = core.sessions.clone();
    let execution = core.execution;
    let cleared = {
        let id = id.clone();
        ycoding_core::exec::spawn_blocking(
            move || -> std::io::Result<Result<_, Option<revert::Error>>> {
                if !unchanged(&sessions, execution, &id, checked.as_ref())? {
                    return Ok(Err(None));
                }
                let snapshots = services.snapshots(&info);
                let runtime = ycoding_core::exec::build_runtime()?;
                Ok(runtime
                    .block_on(revert::clear_idle(
                        &sessions,
                        execution,
                        &snapshots,
                        &id,
                        ids::now_millis(),
                    ))
                    .map_err(Some))
            },
        )
        .await
        .map_err(|_| Failure::Unavailable("Session revert unavailable".into()))?
        .map_err(|_| Failure::Unavailable("Session revert unavailable".into()))?
    };
    let cleared = cleared.map_err(|error| refusal(error, &id))?;
    Ok(v5::SessionRevertClearResult {
        data: v5::Empty {},
        report: cleared
            .map(|report| convert::revert(&report.encode()))
            .transpose()
            .map_err(|_| {
                Failure::Unavailable("redo report is not representable on the wire".into())
            })?,
    })
}

fn unchanged(
    sessions: &store::Service,
    execution: &execution::Execution,
    id: &session::Id,
    checked: Option<&LosslessString>,
) -> std::io::Result<bool> {
    let Some(checked) = checked else {
        return Ok(true);
    };
    if execution.active().contains(id) {
        return Ok(true);
    }
    let Some(info) = sessions.get(id).map_err(std::io::Error::other)? else {
        return Ok(true);
    };
    let staged = info
        .revert
        .as_ref()
        .map(|revert| revert.message_id.as_lossless().clone())
        .unwrap_or_else(|| LosslessString::from(""));
    Ok(&staged == checked)
}

fn refusal(error: Option<revert::Error>, id: &session::Id) -> Failure {
    error.map_or_else(
        || Failure::Conflict("The staged revert changed. Refresh before restoring.".into()),
        |error| failure(error, id),
    )
}

pub fn failure(error: revert::Error, id: &session::Id) -> Failure {
    match error {
        revert::Error::SessionNotFound { .. } => {
            Failure::SessionNotFound(convert::readable(id.as_lossless()))
        }
        revert::Error::MessageNotFound { message_id, .. } => Failure::MessageNotFound {
            session: convert::readable(id.as_lossless()),
            message: convert::readable(message_id.as_lossless()),
        },
        revert::Error::HistoryPruned { message_id, .. } => Failure::HistoryPruned {
            session: id.as_lossless().clone(),
            message: message_id.as_lossless().clone(),
        },
        revert::Error::Busy { .. } => Failure::SessionBusy(convert::readable(id.as_lossless())),
        refused @ (revert::Error::Changed { .. }
        | revert::Error::Unrestorable { .. }
        | revert::Error::NoSnapshot { .. }) => Failure::Conflict(refused.to_string()),
        revert::Error::Store(ycoding_core::ycoding_store::Error::Domain {
            kind: "fork_copying" | "revert_finishing",
            message,
        }) => Failure::Conflict(message.into()),
        _ => Failure::Unavailable("Session revert unavailable".into()),
    }
}
