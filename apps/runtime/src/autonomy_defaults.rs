use crate::{
    convert,
    dispatch::{Failure, Invocation},
    services::Core,
};
use std::sync::Arc;
use ycoding_core::{
    resources::config::Configuration,
    session::autonomy::{DecisionMode, Defaults, DefaultsChange, ExecutionMode, Refusal},
    ycoding_schema::session,
};
use ycoding_protocol::v5;

fn configuration(core: &Core) -> Result<Arc<Configuration>, Failure> {
    core.global_configuration
        .clone()
        .ok_or_else(|| Failure::Unavailable("Autonomy defaults are unavailable".into()))
}

fn wire_mode(mode: DecisionMode) -> i32 {
    match mode {
        DecisionMode::Manual => 1,
        DecisionMode::Auto => 3,
        DecisionMode::ApproveForMe => 4,
    }
}

fn wire_execution(mode: ExecutionMode) -> i32 {
    match mode {
        ExecutionMode::Sandboxed => {
            v5::AutonomyDefaultsExecution::AutonomydefaultsExecutionSandboxed as i32
        }
        ExecutionMode::FullAccess => {
            v5::AutonomyDefaultsExecution::AutonomydefaultsExecutionFullAccess as i32
        }
    }
}

fn execution(value: i32) -> Result<ExecutionMode, Failure> {
    match v5::AutonomyDefaultsExecution::try_from(value) {
        Ok(v5::AutonomyDefaultsExecution::AutonomydefaultsExecutionSandboxed) => {
            Ok(ExecutionMode::Sandboxed)
        }
        Ok(v5::AutonomyDefaultsExecution::AutonomydefaultsExecutionFullAccess) => {
            Ok(ExecutionMode::FullAccess)
        }
        Err(_) => Err(Failure::InvalidField {
            message: "Unknown execution mode".into(),
            field: "execution",
        }),
    }
}

fn view(defaults: &Defaults, include_execution: bool) -> v5::AutonomyDefaultsInfo {
    v5::AutonomyDefaultsInfo {
        permissions: wire_mode(defaults.permissions),
        guardrails: wire_mode(defaults.guardrails),
        answers: wire_mode(defaults.answers),
        execution: include_execution.then(|| wire_execution(defaults.execution)),
    }
}

async fn read(core: &Core) -> Result<Defaults, Failure> {
    let configuration = configuration(core)?;
    ycoding_core::exec::spawn_blocking(move || configuration.autonomy_defaults())
        .await
        .map_err(|_| Failure::Unavailable("Autonomy defaults are unavailable".into()))?
        .map_err(|_| Failure::Unavailable("Global configuration is unavailable".into()))
}

pub async fn get(
    invocation: Invocation,
    request: v5::AutonomyDefaultsGetRequest,
) -> Result<v5::AutonomyDefaultsGetResult, Failure> {
    let defaults = read(invocation.core()?).await?;
    Ok(v5::AutonomyDefaultsGetResult {
        data: view(
            &defaults,
            request
                .query
                .and_then(|query| query.include_execution)
                .unwrap_or(false),
        ),
    })
}

pub async fn set(
    invocation: Invocation,
    request: v5::AutonomyDefaultsSetRequest,
) -> Result<v5::AutonomyDefaultsSetResult, Failure> {
    let payload = request.payload;
    let include_execution =
        payload.include_execution.unwrap_or(false) || payload.execution.is_some();
    let mode = |value: Option<i32>| value.map(convert::decision_mode).transpose();
    let change = DefaultsChange {
        permissions: mode(payload.permissions)?,
        guardrails: mode(payload.guardrails)?,
        answers: mode(payload.answers)?,
        execution: payload.execution.map(execution).transpose()?,
    };
    let configuration = configuration(invocation.core()?)?;
    let written =
        ycoding_core::exec::spawn_blocking(move || configuration.write_autonomy_defaults(change))
            .await
            .map_err(|_| Failure::Unavailable("Autonomy defaults are unavailable".into()))?
            .map_err(Failure::ConfigurationWrite)?;
    match written {
        Ok(defaults) => Ok(v5::AutonomyDefaultsSetResult {
            data: view(&defaults, include_execution),
        }),
        Err(Refusal::NoCategory) => Err(Failure::InvalidField {
            message: "Select at least one autonomy category".into(),
            field: "permissions",
        }),
    }
}

pub(crate) async fn apply_to_new_root(core: &Core, id: &session::Id) {
    if core.repair {
        return;
    }
    let Ok(defaults) = read(core).await else {
        return;
    };
    if defaults.execution == ExecutionMode::FullAccess
        && core
            .autonomy
            .set_execution(id, defaults.execution)
            .await
            .is_err()
    {
        tracing::warn!("The execution default could not be applied to a new Session");
    }
    let Some(change) = defaults.initial_decisions() else {
        return;
    };
    if core.autonomy.set_decisions(id, change).await.is_err() {
        tracing::warn!("Autonomy defaults could not be applied to a new Session");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_view_maps_manual_approve_for_me_and_auto() {
        let defaults = Defaults {
            permissions: DecisionMode::Manual,
            guardrails: DecisionMode::ApproveForMe,
            answers: DecisionMode::Auto,
            execution: ExecutionMode::FullAccess,
        };
        assert_eq!(view(&defaults, false).execution, None);
        let info = view(&defaults, true);
        assert_eq!(
            (info.permissions, info.guardrails, info.answers),
            (
                v5::AutonomyDefaultsMode::AutonomydefaultsModeManual as i32,
                v5::AutonomyDefaultsMode::AutonomydefaultsModeApproveForMe as i32,
                v5::AutonomyDefaultsMode::AutonomydefaultsModeAuto as i32,
            )
        );
    }
}
