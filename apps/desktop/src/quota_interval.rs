use serde_json::{Value, json};

use crate::{
    ui::{Mode, Read},
    workspace::{
        INVALID_DATA, Lease, Revision, Workspace, WorkspaceError, field, machine, not_confirmed,
    },
};

pub const DEFAULT_INTERVAL_SECONDS: u32 = 300;
pub const MIN_INTERVAL_SECONDS: u32 = 1;
pub const MAX_INTERVAL_SECONDS: u32 = 86_400;

pub const GET_OPERATION: &str = "providerUsage.refreshInterval.get";
pub const SET_OPERATION: &str = "providerUsage.refreshInterval.set";

pub const PRESETS: &[(u32, &str)] = &[
    (60, "1 minute"),
    (300, "5 minutes"),
    (600, "10 minutes"),
    (1_800, "30 minutes"),
];

pub const OUT_OF_RANGE_MESSAGE: &str = "Refresh interval must be between 1 and 86400 seconds.";
pub const UNCONFIRMED_MESSAGE: &str =
    "The backend did not confirm the requested quota refresh interval.";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Interval {
    pub refresh_interval_seconds: u32,
    pub configured: bool,
}

impl Interval {
    pub fn label(self) -> String {
        format_interval(self.refresh_interval_seconds)
    }

    pub fn status_label(self) -> &'static str {
        if self.configured {
            "Configured interval"
        } else {
            "Default interval"
        }
    }
}

pub fn validate_seconds(seconds: u32) -> Result<u32, WorkspaceError> {
    if !(MIN_INTERVAL_SECONDS..=MAX_INTERVAL_SECONDS).contains(&seconds) {
        return Err(WorkspaceError::NotSent(OUT_OF_RANGE_MESSAGE));
    }
    Ok(seconds)
}

pub fn format_interval(seconds: u32) -> String {
    match seconds {
        1 => "1 second".into(),
        60 => "1 minute".into(),
        s if s > 60 && s % 60 == 0 && s >= 300 => format!("{} minutes", s / 60),
        s => format!("{s} seconds"),
    }
}

pub fn parse_interval_seconds(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let value = trimmed.parse::<u32>().ok()?;
    validate_seconds(value).ok()
}

pub fn decode_interval(data: &Value) -> Result<Interval, WorkspaceError> {
    let seconds = data
        .get("refresh_interval_seconds")
        .and_then(Value::as_u64)
        .ok_or(INVALID_DATA)?;
    let seconds = u32::try_from(seconds).map_err(|_| INVALID_DATA)?;
    if !(MIN_INTERVAL_SECONDS..=MAX_INTERVAL_SECONDS).contains(&seconds) {
        return Err(INVALID_DATA);
    }
    let configured = data
        .get("configured")
        .and_then(Value::as_bool)
        .ok_or(INVALID_DATA)?;
    Ok(Interval {
        refresh_interval_seconds: seconds,
        configured,
    })
}

pub fn allows_local_change(mode: Option<Mode>, current: &Read<Interval>, seconds: u32) -> bool {
    if !matches!(mode, Some(Mode::Own | Mode::Shared)) {
        return false;
    }
    if validate_seconds(seconds).is_err() {
        return false;
    }
    matches!(current, Read::Ready(interval) if interval.refresh_interval_seconds != seconds)
}

pub(crate) async fn read(workspace: &Workspace, lease: &Lease) -> Result<Interval, WorkspaceError> {
    let response = workspace
        .read(lease, GET_OPERATION, machine(), json!({}))
        .await?;
    decode_interval(field(&response, "data")?)
}

pub async fn write(
    workspace: &Workspace,
    revision: Revision,
    seconds: u32,
) -> Result<Interval, WorkspaceError> {
    let seconds = validate_seconds(seconds)?;
    let lease = workspace.lease(Some(revision), true)?;
    let response = workspace
        .mutate(
            &lease,
            SET_OPERATION,
            machine(),
            json!({ "payload": { "refresh_interval_seconds": seconds } }),
        )
        .await?;
    let confirmed =
        decode_interval(field(&response, "data").map_err(not_confirmed)?).map_err(not_confirmed)?;
    if confirmed.refresh_interval_seconds != seconds {
        return Err(WorkspaceError::NotConfirmed(UNCONFIRMED_MESSAGE));
    }
    Ok(confirmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    mod workspace_support {
        use crate as ycoding_desktop;
        include!("../tests/workspace_support/mod.rs");
    }

    #[test]
    fn validates_formats_and_guards_local_changes() {
        assert_eq!(DEFAULT_INTERVAL_SECONDS, 300);
        assert_eq!(
            PRESETS.iter().map(|&(s, _)| s).collect::<Vec<_>>(),
            vec![60, 300, 600, 1_800]
        );
        assert_eq!(format_interval(1), "1 second");
        assert_eq!(format_interval(60), "1 minute");
        assert_eq!(format_interval(120), "120 seconds");
        assert_eq!(format_interval(300), "5 minutes");
        assert_eq!(format_interval(600), "10 minutes");
        assert_eq!(format_interval(1_800), "30 minutes");

        assert_eq!(parse_interval_seconds("1"), Some(1));
        assert_eq!(parse_interval_seconds("300"), Some(300));
        assert_eq!(parse_interval_seconds("86400"), Some(86_400));
        assert_eq!(parse_interval_seconds("0"), None);
        assert_eq!(parse_interval_seconds("86401"), None);
        assert_eq!(parse_interval_seconds("-5"), None);
        assert_eq!(parse_interval_seconds("12.5"), None);
        assert_eq!(parse_interval_seconds("abc"), None);
        assert_eq!(parse_interval_seconds(""), None);

        let ready = Read::Ready(Interval {
            refresh_interval_seconds: 300,
            configured: false,
        });
        assert!(!allows_local_change(None, &ready, 600));
        assert!(!allows_local_change(
            Some(Mode::Own),
            &Read::Unavailable,
            600
        ));
        assert!(!allows_local_change(Some(Mode::Own), &Read::Loading, 600));
        assert!(!allows_local_change(Some(Mode::Own), &ready, 300));
        assert!(!allows_local_change(Some(Mode::Own), &ready, 0));
        assert!(!allows_local_change(Some(Mode::Own), &ready, 86_401));
        assert!(allows_local_change(Some(Mode::Own), &ready, 600));
        assert!(allows_local_change(Some(Mode::Shared), &ready, 60));
    }

    #[test]
    fn decodes_only_valid_bounded_interval_payloads() {
        assert_eq!(
            decode_interval(&json!({"refresh_interval_seconds": 600, "configured": true})).unwrap(),
            Interval {
                refresh_interval_seconds: 600,
                configured: true,
            }
        );
        assert_eq!(
            decode_interval(&json!({"refresh_interval_seconds": 300, "configured": false}))
                .unwrap()
                .status_label(),
            "Default interval"
        );
        for bad in [
            json!({}),
            json!({"refresh_interval_seconds": 0, "configured": true}),
            json!({"refresh_interval_seconds": 86_401, "configured": true}),
            json!({"refresh_interval_seconds": 300.5, "configured": true}),
            json!({"refresh_interval_seconds": "300", "configured": true}),
            json!({"refresh_interval_seconds": 300}),
        ] {
            assert!(decode_interval(&bad).is_err(), "expected error for {bad}");
        }
    }

    #[compio::test]
    async fn read_write_reload_and_rejection_with_scoped_client() {
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                let op = &workspace_support::operation(&request).diagnostic_name;
                assert_eq!(request.scope.target, Some(machine()));
                match op.as_str() {
                    GET_OPERATION => Ok(workspace_support::success(
                        request,
                        json!({"data": {"refresh_interval_seconds": 300, "configured": false}}),
                    )),
                    SET_OPERATION => {
                        let body = workspace_support::request_data(&request);
                        assert_eq!(
                            workspace_support::get(&body, "payload"),
                            &workspace_support::json_domain(
                                json!({"refresh_interval_seconds": 600})
                            )
                        );
                        Ok(workspace_support::success(
                            request,
                            json!({"data": {"refresh_interval_seconds": 600, "configured": true}}),
                        ))
                    }
                    other => panic!("unexpected operation: {other}"),
                }
            })
        });
        let workspace = Workspace::default();
        workspace.connect(1, client.clone()).unwrap();
        let lease = workspace.lease(Some(1), false).unwrap();

        let initial = read(&workspace, &lease).await.unwrap();
        assert_eq!(
            initial,
            Interval {
                refresh_interval_seconds: 300,
                configured: false,
            }
        );

        let rejected = write(&workspace, 1, 0).await;
        assert!(matches!(rejected, Err(WorkspaceError::NotSent(_))));
        assert_eq!(client.calls().len(), 1);

        let updated = write(&workspace, 1, 600).await.unwrap();
        assert_eq!(
            updated,
            Interval {
                refresh_interval_seconds: 600,
                configured: true,
            }
        );
        assert_eq!(client.calls().len(), 2);

        let mismatch_client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                Ok(workspace_support::success(
                    request,
                    json!({"data": {"refresh_interval_seconds": 300, "configured": true}}),
                ))
            })
        });
        let mismatch_workspace = Workspace::default();
        mismatch_workspace.connect(2, mismatch_client).unwrap();
        let mismatch = write(&mismatch_workspace, 2, 600).await;
        assert!(matches!(mismatch, Err(WorkspaceError::NotConfirmed(_))));
    }
}
