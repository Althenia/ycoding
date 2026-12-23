mod support;

use std::time::Duration;
use support::{wire::*, *};
use ycoding_core::session::autonomy::{DecisionMode, ExecutionMode};
use ycoding_core::ycoding_schema::session;
use ycoding_protocol::v5;

const MANUAL: i32 = 1;
const AUTO: i32 = 3;

fn change(
    permissions: Option<i32>,
    guardrails: Option<i32>,
    answers: Option<i32>,
) -> v5::AutonomyDefaultsSetRequest {
    v5::AutonomyDefaultsSetRequest {
        payload: v5::AutonomyDefaultsSetRequestPayload {
            permissions,
            guardrails,
            answers,
            execution: None,
            include_execution: None,
        },
    }
}

fn create(parent: Option<&str>, directory: &str) -> v5::SessionCreateRequest {
    v5::SessionCreateRequest {
        payload: v5::SessionCreateRequestPayload {
            id: None,
            parent_id: parent.map(text),
            agent: None,
            model: None,
            location: parent.is_none().then(|| v5::LocationRef {
                directory: text(directory),
                workspace_id: None,
            }),
            title: None,
            scope: None,
        },
    }
}

fn modes(id: &str) -> (DecisionMode, DecisionMode, DecisionMode) {
    let state = world()
        .core
        .autonomy
        .get(&session::Id::new(id).unwrap())
        .unwrap();
    (state.permissions, state.guardrails, state.answers)
}

#[compio::test]
async fn saved_defaults_apply_to_new_root_sessions_only() {
    ycoding_core::exec::timeout(Duration::from_secs(60), async {
        let root = std::env::temp_dir().join(format!("ycoding-defaults-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        let directory = root.to_str().unwrap();
        insert_project("prj_defaults", directory).await;
        insert_session_of("prj_defaults", "ses_defaults_seed", directory, None).await;
        let (server, mut client) = open().await;

        let initial: v5::AutonomyDefaultsGetResult = ask(
            &mut client,
            "autonomyDefaults.get",
            machine(),
            v5::AutonomyDefaultsGetRequest { query: None },
        )
        .await;
        assert_eq!(
            (
                initial.data.permissions,
                initial.data.guardrails,
                initial.data.answers
            ),
            (MANUAL, MANUAL, MANUAL)
        );
        let before: v5::SessionCreateResult = ask(
            &mut client,
            "session.create",
            location_scope(directory),
            create(None, directory),
        )
        .await;
        assert_eq!(
            modes(&units(&before.data.id)),
            (
                DecisionMode::Manual,
                DecisionMode::Manual,
                DecisionMode::Manual
            )
        );

        let refused: v5::InvalidRequestError = refuse(
            &mut client,
            "autonomyDefaults.set",
            machine(),
            change(None, None, None),
        )
        .await;
        assert_eq!(
            refused.field.as_ref().map(units).as_deref(),
            Some("permissions")
        );
        let unchanged: v5::AutonomyDefaultsGetResult = ask(
            &mut client,
            "autonomyDefaults.get",
            machine(),
            v5::AutonomyDefaultsGetRequest { query: None },
        )
        .await;
        assert_eq!(unchanged.data.permissions, MANUAL);

        let saved: v5::AutonomyDefaultsSetResult = ask(
            &mut client,
            "autonomyDefaults.set",
            machine(),
            change(Some(AUTO), None, Some(AUTO)),
        )
        .await;
        assert_eq!(
            (
                saved.data.permissions,
                saved.data.guardrails,
                saved.data.answers
            ),
            (AUTO, MANUAL, AUTO)
        );
        let config_path = ["ycoding.jsonc", "ycoding.json"]
            .into_iter()
            .map(|name| world().global_config.join(name))
            .find(|path| path.exists())
            .expect("global config file exists");
        assert!(
            !std::fs::read_to_string(config_path)
                .unwrap()
                .contains("yolo")
        );

        let root_session: v5::SessionCreateResult = ask(
            &mut client,
            "session.create",
            location_scope(directory),
            create(None, directory),
        )
        .await;
        let root_id = units(&root_session.data.id);
        assert_eq!(
            modes(&root_id),
            (DecisionMode::Auto, DecisionMode::Manual, DecisionMode::Auto)
        );
        assert_eq!(
            modes(&units(&before.data.id)),
            (
                DecisionMode::Manual,
                DecisionMode::Manual,
                DecisionMode::Manual
            ),
            "existing sessions keep their own mode"
        );
        let child: v5::SessionCreateResult = ask(
            &mut client,
            "session.create",
            location_scope(directory),
            create(Some(&root_id), directory),
        )
        .await;
        assert_eq!(
            modes(&units(&child.data.id)),
            (
                DecisionMode::Manual,
                DecisionMode::Manual,
                DecisionMode::Manual
            )
        );

        let reset: v5::AutonomyDefaultsSetResult = ask(
            &mut client,
            "autonomyDefaults.set",
            machine(),
            change(Some(MANUAL), Some(MANUAL), Some(MANUAL)),
        )
        .await;
        assert_eq!(
            (
                reset.data.permissions,
                reset.data.guardrails,
                reset.data.answers
            ),
            (MANUAL, MANUAL, MANUAL)
        );
        let after: v5::SessionCreateResult = ask(
            &mut client,
            "session.create",
            location_scope(directory),
            create(None, directory),
        )
        .await;
        assert_eq!(
            modes(&units(&after.data.id)),
            (
                DecisionMode::Manual,
                DecisionMode::Manual,
                DecisionMode::Manual
            )
        );
        let mut full_access = change(None, None, None);
        full_access.payload.execution =
            Some(v5::AutonomyDefaultsExecution::AutonomydefaultsExecutionFullAccess as i32);
        let _: v5::AutonomyDefaultsSetResult =
            ask(&mut client, "autonomyDefaults.set", machine(), full_access).await;
        let unconfined: v5::SessionCreateResult = ask(
            &mut client,
            "session.create",
            location_scope(directory),
            create(None, directory),
        )
        .await;
        let execution = |id: &str| {
            world()
                .core
                .autonomy
                .execution(&session::Id::new(id).unwrap())
                .unwrap()
        };
        assert_eq!(
            execution(&units(&unconfined.data.id)),
            ExecutionMode::FullAccess
        );
        assert_eq!(execution(&units(&after.data.id)), ExecutionMode::Sandboxed);
        let plain: v5::AutonomyDefaultsGetResult = ask(
            &mut client,
            "autonomyDefaults.get",
            machine(),
            v5::AutonomyDefaultsGetRequest { query: None },
        )
        .await;
        assert_eq!(plain.data.execution, None);
        let asked: v5::AutonomyDefaultsGetResult = ask(
            &mut client,
            "autonomyDefaults.get",
            machine(),
            v5::AutonomyDefaultsGetRequest {
                query: Some(v5::AutonomyDefaultsGetRequestQuery {
                    include_execution: Some(true),
                }),
            },
        )
        .await;
        assert_eq!(
            asked.data.execution,
            Some(v5::AutonomyDefaultsExecution::AutonomydefaultsExecutionFullAccess as i32)
        );
        server.shutdown().await.unwrap();
    })
    .await
    .expect("test exceeded its time bound");
}
