use crate::{convert, dispatch::Failure};
use ycoding_core::{
    resources::auth::integration::Revocation,
    ycoding_schema::{DomainDecode, JsonValue, credential, integration},
};
use ycoding_protocol::v5;

pub async fn update(
    invocation: crate::Invocation,
    request: v5::CredentialUpdateRequest,
) -> Result<v5::CredentialUpdateResult, Failure> {
    let core = invocation.core()?;
    let id = credential_id(&request.params.credential_id)?;
    core.credentials
        .update(
            id,
            Some(convert::domain(&request.payload.label)?),
            None,
            crate::ids::now_millis(),
        )
        .await
        .map_err(credential_unavailable)?;
    core.locations.credentials_changed().await?;
    Ok(v5::CredentialUpdateResult { data: v5::Empty {} })
}

pub async fn activate(
    invocation: crate::Invocation,
    request: v5::CredentialActivateRequest,
) -> Result<v5::CredentialActivateResult, Failure> {
    let core = invocation.core()?;
    core.credentials
        .activate(
            credential_id(&request.params.credential_id)?,
            crate::ids::now_millis(),
        )
        .await
        .map_err(credential_unavailable)?;
    core.locations.credentials_changed().await?;
    Ok(v5::CredentialActivateResult { data: v5::Empty {} })
}

pub async fn remove(
    invocation: crate::Invocation,
    request: v5::CredentialRemoveRequest,
) -> Result<v5::CredentialRemoveResult, Failure> {
    let id = credential_id(&request.params.credential_id)?;
    let core = invocation.core()?;
    let revocation = if core.integrations.is_some() {
        let (_, services) = crate::integration::resolve(&invocation, &request.query).await?;
        services
            .registry
            .remove(id, crate::ids::now_millis())
            .await
            .map_err(credential_unavailable)?
    } else {
        core.credentials
            .remove(id, crate::ids::now_millis())
            .await
            .map_err(credential_unavailable)?;
        Revocation::NotApplicable
    };
    core.locations.credentials_changed().await?;
    Ok(v5::CredentialRemoveResult {
        data: v5::CredentialRemoveResultData {
            revocation: match revocation {
                Revocation::NotApplicable => None,
                Revocation::Revoked => {
                    Some(v5::CredentialRemoveResultDataRevocation::Revoked as i32)
                }
                Revocation::Unconfirmed => {
                    Some(v5::CredentialRemoveResultDataRevocation::Unconfirmed as i32)
                }
            },
        },
    })
}

pub async fn refresh(
    invocation: crate::Invocation,
    request: v5::CredentialRefreshRequest,
) -> Result<v5::CredentialRefreshResult, Failure> {
    let (location, services) = crate::integration::resolve(&invocation, &request.query).await?;
    let result = services
        .registry
        .refresh(
            &credential_id(&request.params.credential_id)?,
            crate::ids::now_millis(),
        )
        .await
        .map_err(credential_unavailable)?;
    if matches!(result, integration::RefreshResult::Refreshed { .. }) {
        invocation.core()?.locations.credentials_changed().await?;
    }
    Ok(v5::CredentialRefreshResult {
        location,
        data: crate::integration_convert::refresh(&result),
    })
}

fn credential_id(
    value: &v5::LosslessString,
) -> Result<ycoding_core::ycoding_schema::LosslessString, Failure> {
    let value = convert::domain(value)?;
    credential::Id::decode(&JsonValue::String(value.clone()))
        .map(|_| value)
        .map_err(|_| Failure::Invalid("invalid credential ID".into()))
}

fn credential_unavailable(_: ycoding_core::resources::credential::Error) -> Failure {
    Failure::Unavailable("credential store unavailable".into())
}
