use crate::{
    convert,
    dispatch::{Failure, Invocation},
    session_read_models,
};
use ycoding_core::ycoding_store::Error;
use ycoding_protocol::v5;

pub async fn get(
    invocation: Invocation,
    _request: v5::UsageGetRequest,
) -> Result<v5::UsageGetResult, Failure> {
    let core = invocation.core()?;
    let sessions = core.sessions.clone();
    let summary = ycoding_core::exec::spawn_read_blocking(move || {
        ycoding_core::session::usage_read::prepared_or_reason(&sessions, || sessions.usage_all())
    })
    .await
    .map_err(|_| Failure::Unavailable("Usage read worker unavailable".into()))?
    .map_err(failure)?
    .map_err(Failure::Unavailable)?;
    Ok(v5::UsageGetResult {
        data: convert::provider_summary(&summary).map_err(|_| {
            Failure::Unavailable("stored Session state is not representable on the wire".into())
        })?,
    })
}

pub async fn report(
    invocation: Invocation,
    request: v5::UsageReportRequest,
) -> Result<v5::UsageReportResult, Failure> {
    let core = invocation.core()?;
    if request.query.scope.is_some() {
        return Err(Failure::InvalidField {
            message: "scope applies only to Session usage".into(),
            field: "scope",
        });
    }
    let input = session_read_models::report_input(&request.query)?;
    let sessions = core.sessions.clone();
    let report = ycoding_core::exec::spawn_read_blocking(move || {
        ycoding_core::session::usage_read::prepared_or_request(
            &sessions,
            None,
            None,
            Some(&input),
            || sessions.usage_report_all(&input),
        )
    })
    .await
    .map_err(|_| Failure::Unavailable("Usage read worker unavailable".into()))?
    .map_err(failure)?
    .map_err(Failure::Unavailable)?;
    Ok(v5::UsageReportResult {
        data: session_read_models::wire_report(&report, invocation.additions(request.additions))?,
    })
}

fn failure(error: Error) -> Failure {
    match error {
        Error::Rejected(message @ ("Invalid IANA time zone" | "invalid calendar time zone")) => {
            Failure::InvalidField {
                message: message.into(),
                field: "timeZone",
            }
        }
        Error::Rejected(
            message @ ("Invalid Usage grouping"
            | "invalid calendar key"
            | "invalid calendar date"
            | "invalid calendar boundary"
            | "calendar overflow"
            | "Usage calendar overflow"
            | "Usage identity is not representable"),
        ) => Failure::Invalid(message.into()),
        Error::Rejected(message) => Failure::Unavailable(message.into()),
        Error::StorageBudgetExceeded => Failure::Unavailable("Storage budget exceeded".into()),
        _ => Failure::Unavailable("Usage store unavailable".into()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn failure_maps_only_timezone_errors_to_timezone_field() {
        assert!(matches!(
            super::failure(ycoding_core::ycoding_store::Error::Rejected(
                "Invalid IANA time zone"
            )),
            crate::dispatch::Failure::InvalidField {
                field: "timeZone",
                ..
            }
        ));
        assert!(matches!(
            super::failure(ycoding_core::ycoding_store::Error::Rejected(
                "Invalid Usage grouping"
            )),
            crate::dispatch::Failure::Invalid(_)
        ));
        assert!(matches!(
            super::failure(ycoding_core::ycoding_store::Error::Rejected(
                "Usage count overflow"
            )),
            crate::dispatch::Failure::Unavailable(_)
        ));
    }
}
