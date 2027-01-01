mod connector_support;
mod remote_derived_support;
mod support;

use connector_support::{Command, Opening, Relay};
use prost::{Message, Name};
use remote_derived_support::{Access, Fixture, Saved, activate, create, message, stop, world};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    collections::BTreeSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use support::{machine, operation, session_scope, text, units};
use ycoding_core::{
    remote::Device,
    resources::auth::integration,
    ycoding_schema::{
        DomainDecode, DomainEncode, JsonValue, ObjectEncoder, form, parse_json, session, shell,
    },
    ycoding_store::{
        KeyPart,
        resources::{Shell, ShellTable},
        session as tables, tuple_key,
    },
};
use ycoding_protocol::{connection::Budgets, decode_strict, v5};
use ycoding_runtime::{
    Dispatcher, Environment, Settled,
    connector::{Connector, Control, Credential, Enrolled, Peer, Settings},
    standard,
};

const NAMES: [&str; 16] = [
    "provider.auth.list",
    "provider.auth.key",
    "provider.auth.begin",
    "provider.auth.status",
    "provider.auth.complete",
    "provider.auth.cancel",
    "workspace.list",
    "catalog.get",
    "session.status",
    "session.capturedChanges.list",
    "session.family.activity",
    "session.side-chat.create",
    "session.side-chat.list",
    "session.team.economics",
    "session.team.shell.list",
    "session.team.shell.kill",
];

fn global() -> v5::Scope {
    v5::Scope {
        target: Some(v5::scope::Target::Global(v5::Empty {})),
    }
}
fn workspace(id: &str) -> v5::Scope {
    v5::Scope {
        target: Some(v5::scope::Target::Workspace(id.into())),
    }
}
fn target(id: &str) -> v5::ConnectorAuthTarget {
    v5::ConnectorAuthTarget {
        kind: Some(v5::connector_auth_target::Kind::Value1(
            v5::ConnectorAuthTargetValue1 {
                session_id: text(id),
            },
        )),
    }
}
fn workspace_target(id: &v5::LosslessString) -> v5::ConnectorAuthTarget {
    v5::ConnectorAuthTarget {
        kind: Some(v5::connector_auth_target::Kind::Value2(
            v5::ConnectorAuthTargetValue2 {
                workspace: id.clone(),
            },
        )),
    }
}
fn auth_begin(fixture: &Fixture, method: &str) -> v5::ProviderAuthBeginRequest {
    v5::ProviderAuthBeginRequest {
        payload: v5::ProviderAuthBeginRequestPayload {
            target: target(&fixture.root),
            integration_id: text(&fixture.integration),
            method_id: text(method),
            label: text("Work"),
            inputs: v5::ProviderAuthBeginRequestPayloadInputs { entries: vec![] },
        },
    }
}
fn auth_status(fixture: &Fixture, id: &v5::LosslessString) -> v5::ProviderAuthStatusRequest {
    v5::ProviderAuthStatusRequest {
        payload: v5::ProviderAuthStatusRequestPayload {
            target: target(&fixture.root),
            integration_id: text(&fixture.integration),
            attempt_id: id.clone(),
        },
    }
}

fn requests(fixture: &Fixture) -> Vec<(&'static str, v5::Scope, Vec<u8>)> {
    let scope = session_scope(&fixture.root);
    vec![
        (
            NAMES[0],
            global(),
            v5::ProviderAuthListRequest {
                payload: v5::ProviderAuthListRequestPayload {
                    target: target(&fixture.root),
                },
            }
            .encode_to_vec(),
        ),
        (
            NAMES[1],
            global(),
            v5::ProviderAuthKeyRequest {
                payload: v5::ProviderAuthKeyRequestPayload {
                    target: target(&fixture.root),
                    integration_id: text(&fixture.integration),
                    label: text("Work"),
                    key: text("synthetic-key-secret"),
                },
            }
            .encode_to_vec(),
        ),
        (
            NAMES[2],
            global(),
            auth_begin(fixture, "code").encode_to_vec(),
        ),
        (
            NAMES[3],
            global(),
            auth_status(fixture, &text("con_missing")).encode_to_vec(),
        ),
        (
            NAMES[4],
            global(),
            v5::ProviderAuthCompleteRequest {
                payload: v5::ProviderAuthCompleteRequestPayload {
                    target: target(&fixture.root),
                    integration_id: text(&fixture.integration),
                    attempt_id: text("con_missing"),
                    code: text("finish"),
                },
            }
            .encode_to_vec(),
        ),
        (
            NAMES[5],
            global(),
            v5::ProviderAuthCancelRequest {
                payload: v5::ProviderAuthCancelRequestPayload {
                    target: target(&fixture.root),
                    integration_id: text(&fixture.integration),
                    attempt_id: text("con_missing"),
                },
            }
            .encode_to_vec(),
        ),
        (
            NAMES[6],
            machine(),
            v5::WorkspaceListRequest {
                payload: v5::WorkspaceListRequestPayload {
                    sessions_only: None,
                },
            }
            .encode_to_vec(),
        ),
        (
            NAMES[7],
            scope.clone(),
            v5::CatalogGetRequest::default().encode_to_vec(),
        ),
        (
            NAMES[8],
            machine(),
            v5::SessionStatusRequest {}.encode_to_vec(),
        ),
        (
            NAMES[9],
            scope.clone(),
            v5::SessionCapturedChangesListRequest {
                payload: v5::SessionCapturedChangesListRequestPayload { cursor: None },
            }
            .encode_to_vec(),
        ),
        (
            NAMES[10],
            scope.clone(),
            v5::SessionFamilyActivityRequest {
                payload: v5::SessionFamilyActivityRequestPayload {
                    session_i_ds: v5::SessionFamilyActivityRequestPayloadSessionIDs {
                        items: vec![text(&fixture.child)],
                    },
                },
            }
            .encode_to_vec(),
        ),
        (
            NAMES[11],
            scope.clone(),
            v5::SessionSideChatCreateRequest {
                payload: v5::SessionSideChatCreateRequestPayload {
                    id: text(&format!("{}_btw", fixture.root)),
                },
            }
            .encode_to_vec(),
        ),
        (
            NAMES[12],
            scope.clone(),
            v5::SessionSideChatListRequest {
                payload: v5::SessionSideChatListRequestPayload { cursor: None },
            }
            .encode_to_vec(),
        ),
        (
            NAMES[13],
            scope.clone(),
            v5::SessionTeamEconomicsRequest {
                payload: v5::SessionTeamEconomicsRequestPayload {
                    session_i_ds: v5::SessionTeamEconomicsRequestPayloadSessionIDs {
                        items: vec![text(&fixture.child)],
                    },
                },
            }
            .encode_to_vec(),
        ),
        (
            NAMES[14],
            scope.clone(),
            v5::SessionTeamShellListRequest { additions: None }.encode_to_vec(),
        ),
        (
            NAMES[15],
            scope,
            v5::SessionTeamShellKillRequest {
                payload: v5::SessionTeamShellKillRequestPayload {
                    shell_id: text("sh_missing"),
                },
            }
            .encode_to_vec(),
        ),
    ]
}

struct Harness {
    relay: Relay,
    opening: Opening,
    connector: Connector,
    dispatcher: Arc<Dispatcher>,
    environment: Arc<Environment>,
    seen: BTreeSet<String>,
}
impl Harness {
    async fn new(environment: Arc<Environment>) -> Self {
        let mut relay = Relay::start(5, false, Budgets::default()).await;
        let control = Control::load(
            Arc::new(Saved(AtomicBool::new(false))),
            Device::new(&std::env::temp_dir().join("ycoding-remote-derived-unenrolled")).unwrap(),
        )
        .await;
        let settings = Settings::new(Arc::new(Access(relay.origin())));
        let dispatcher = Arc::new(standard().unwrap());
        let connector = Connector::start(
            control.clone(),
            settings,
            environment.clone(),
            dispatcher.clone(),
        )
        .unwrap();
        control.set(true).await.unwrap();
        let opening = relay.opening().await;
        let mut observe = control.observe();
        ycoding_core::exec::timeout(
            connector_support::WAIT,
            observe.wait_for(|(_, state)| state.state == ycoding_runtime::connector::State::On),
        )
        .await
        .unwrap()
        .unwrap();
        Self {
            relay,
            opening,
            connector,
            dispatcher,
            environment,
            seen: BTreeSet::new(),
        }
    }
    async fn payload(
        &mut self,
        name: &str,
        scope: v5::Scope,
        payload: Vec<u8>,
    ) -> v5::TypedPayload {
        static WORKSPACE_CONSUMER: maitake_sync::Mutex<()> = maitake_sync::Mutex::new(());
        {
            let _consumer = WORKSPACE_CONSUMER.lock().await;
            remote_derived_support::settle_views().await;
        }
        let id = self
            .opening
            .request(operation(name).operation_id, scope, payload)
            .await;
        let frame = self.relay.matching(self.opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == id) || matches!(&frame.body, Some(v5::frame::Body::BulkStart(start)) if start.request_id == id)).await;
        match frame.body.unwrap() {
            v5::frame::Body::Result(result) => match result.outcome.unwrap() {
                v5::result::Outcome::Success(value) => {
                    self.seen.insert(name.into());
                    value
                }
                v5::result::Outcome::Error(value) => value,
                v5::result::Outcome::AssetMetadata(_) => {
                    panic!("remote-derived operation must return typed data")
                }
            },
            v5::frame::Body::BulkStart(start) => {
                let mut body = Vec::new();
                loop {
                    let frame = self.relay.matching(self.opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::BulkPiece(chunk)) if chunk.transfer_id == start.transfer_id) || matches!(&frame.body, Some(v5::frame::Body::BulkEnd(end)) if end.transfer_id == start.transfer_id)).await;
                    match frame.body.unwrap() {
                        v5::frame::Body::BulkPiece(chunk) => {
                            assert_eq!(chunk.offset as usize, body.len());
                            body.extend(chunk.data);
                        }
                        v5::frame::Body::BulkEnd(_) => break,
                        _ => unreachable!(),
                    }
                }
                self.seen.insert(name.into());
                v5::TypedPayload {
                    type_name: start.type_name,
                    payload: body,
                }
            }
            _ => panic!("expected settlement"),
        }
    }
    async fn ask<Q: Message, T: Message + Name + Default>(
        &mut self,
        name: &str,
        scope: v5::Scope,
        request: Q,
    ) -> T {
        let payload = self.payload(name, scope, request.encode_to_vec()).await;
        if payload.type_name == v5::ConnectorError::full_name() {
            let error = decode_strict::<v5::ConnectorError>(&payload.payload).unwrap();
            panic!("{name} rejected: {} {}", error.code, units(&error.message));
        }
        assert_eq!(payload.type_name, T::full_name(), "{name}");
        ycoding_protocol::validate_binary(&payload.type_name, &payload.payload).unwrap();
        decode_strict(&payload.payload).unwrap()
    }
    async fn refuse<Q: Message>(&mut self, name: &str, scope: v5::Scope, request: Q, code: i32) {
        let payload = self.payload(name, scope, request.encode_to_vec()).await;
        assert!(operation(name).error_types.contains(&payload.type_name));
        assert_eq!(payload.type_name, v5::ConnectorError::full_name());
        assert_eq!(
            decode_strict::<v5::ConnectorError>(&payload.payload)
                .unwrap()
                .code,
            code,
            "{name}"
        );
    }
    async fn close(self) {
        self.connector.shutdown().await.unwrap();
        self.relay.shutdown().await;
    }
}

fn no_private(bytes: &[u8]) {
    for private in [
        "synthetic-key-secret",
        "synthetic-env-secret",
        "synthetic-provider-secret",
        "synthetic-access-secret",
        "synthetic-refresh-secret",
        "credentialID",
        "accountEmail",
        "Authorization",
    ] {
        assert!(
            !bytes
                .windows(private.len())
                .any(|window| window == private.as_bytes()),
            "leaked {private}"
        );
    }
}

#[compio::test]
async fn command_projection_is_scoped_and_independent_of_discovery() {
    use ycoding_core::resources::{command, config::Entry, domain_state::DomainState};
    let mut fixture = Fixture::new().await;
    fixture.catalogs.commands = DomainState::new(command::Service::from_documents(&[
        Entry::Document {
            path: None,
            info: parse_json(r#"{"commands":{"dev:xxxx":{"description":"Build","template":"private-template $ARGUMENTS"}}}"#).unwrap(),
        },
    ]).unwrap());
    fixture.catalogs.ready = Arc::new(|| Box::pin(async { Err("offline".into()) }));
    let _skills = fixture.catalogs.skills.lock().await;
    let mut harness = Harness::new(fixture.environment(true)).await;
    let scope = session_scope(&fixture.root);
    let request = v5::CatalogGetRequest {
        commands_only: Some(true),
    };
    let projection: v5::CatalogGetResult = harness.ask(NAMES[7], scope.clone(), request).await;
    assert_eq!(
        projection.data,
        v5::ConnectorCatalog {
            commands: v5::ConnectorCatalogCommands {
                items: vec![v5::ConnectorCatalogCommandsItem {
                    name: text("dev:xxxx"),
                    description: Some(text("Build")),
                }]
            },
            ..Default::default()
        }
    );
    harness
        .refuse(NAMES[7], workspace(&fixture.directory), request, 1)
        .await;
    harness
        .refuse(
            NAMES[7],
            scope.clone(),
            v5::CatalogGetRequest::default(),
            v5::ConnectorErrorCode::InternalError as i32,
        )
        .await;
    let mut many = command::Service::default();
    for index in 0..201 {
        many.update(format!("cmd{index}").as_str().into(), |_| {});
    }
    fixture.catalogs.commands.publish(many);
    harness.refuse(NAMES[7], scope, request, 2).await;
    harness.close().await;
}

#[compio::test]
async fn all_16_successes_cross_real_connector_and_reject_expired_owner_authority() {
    let fixture = Fixture::new().await;
    let mut harness = Harness::new(fixture.environment(true)).await;
    for (name, scope, payload) in requests(&fixture) {
        let result = harness
            .dispatcher
            .invoke_remote(
                harness.environment.clone(),
                "expired-owner".into(),
                &remote_derived_support::expired_peer(),
                v5::Request {
                    request_id: "expired".into(),
                    operation_id: operation(name).operation_id,
                    scope,
                    payload,
                },
            )
            .await;
        let Some(Settled::Result(result)) = result else {
            panic!("missing settlement for {name}");
        };
        let Some(v5::result::Outcome::Error(error)) = result.outcome else {
            panic!("unauthorized success for {name}");
        };
        assert_eq!(error.type_name, v5::ConnectorError::full_name());
        assert_eq!(
            decode_strict::<v5::ConnectorError>(&error.payload)
                .unwrap()
                .code,
            14,
            "{name}"
        );
    }
    let offered: v5::ProviderAuthListResult = harness
        .ask(
            NAMES[0],
            global(),
            v5::ProviderAuthListRequest {
                payload: v5::ProviderAuthListRequestPayload {
                    target: target(&fixture.root),
                },
            },
        )
        .await;
    assert_eq!(offered.data.items.len(), 1);
    assert_eq!(offered.data.items[0].methods.items.len(), 5);
    assert!(
        !offered.data.items[0]
            .methods
            .items
            .iter()
            .find(|method| method.id.as_ref().is_some_and(|id| units(id) == "backend"))
            .unwrap()
            .available
    );
    no_private(&offered.encode_to_vec());
    let key: v5::ProviderAuthKeyResult = harness
        .ask(
            NAMES[1],
            global(),
            v5::ProviderAuthKeyRequest {
                payload: v5::ProviderAuthKeyRequestPayload {
                    target: target(&fixture.root),
                    integration_id: text(&fixture.integration),
                    label: text("Key profile"),
                    key: text("synthetic-key-secret"),
                },
            },
        )
        .await;
    assert_eq!(key.data.status, 1);
    let begin: v5::ProviderAuthBeginResult = harness
        .ask(NAMES[2], global(), auth_begin(&fixture, "code"))
        .await;
    assert_eq!(begin.data.r#type, 1);
    assert_eq!(begin.data.mode, Some(2));
    no_private(&begin.encode_to_vec());
    let status: v5::ProviderAuthStatusResult = harness
        .ask(
            NAMES[3],
            global(),
            auth_status(&fixture, &begin.data.attempt_id),
        )
        .await;
    assert_eq!(status.data.status, 1);
    let complete: v5::ProviderAuthCompleteResult = harness
        .ask(
            NAMES[4],
            global(),
            v5::ProviderAuthCompleteRequest {
                payload: v5::ProviderAuthCompleteRequestPayload {
                    target: target(&fixture.root),
                    integration_id: text(&fixture.integration),
                    attempt_id: begin.data.attempt_id.clone(),
                    code: text("finish"),
                },
            },
        )
        .await;
    assert_eq!(complete.data.status, 1);
    let status: v5::ProviderAuthStatusResult = harness
        .ask(
            NAMES[3],
            global(),
            auth_status(&fixture, &begin.data.attempt_id),
        )
        .await;
    assert_eq!(status.data.status, 2);
    no_private(&status.encode_to_vec());
    let cancel: v5::ProviderAuthCancelResult = harness
        .ask(
            NAMES[5],
            global(),
            v5::ProviderAuthCancelRequest {
                payload: v5::ProviderAuthCancelRequestPayload {
                    target: target(&fixture.root),
                    integration_id: text(&fixture.integration),
                    attempt_id: begin.data.attempt_id,
                },
            },
        )
        .await;
    assert_eq!(cancel.data.status, 1);
    let workspaces: v5::WorkspaceListResult = harness
        .ask(
            NAMES[6],
            machine(),
            v5::WorkspaceListRequest {
                payload: v5::WorkspaceListRequestPayload {
                    sessions_only: None,
                },
            },
        )
        .await;
    let entry = workspaces
        .data
        .items
        .iter()
        .find(|workspace| units(&workspace.directory) == fixture.directory)
        .unwrap();
    assert!(units(&entry.id).starts_with("wsp_"));
    let catalog: v5::CatalogGetResult = harness
        .ask(
            NAMES[7],
            session_scope(&fixture.root),
            v5::CatalogGetRequest::default(),
        )
        .await;
    assert_eq!(catalog.data.models.items.len(), 1);
    let model = &catalog.data.models.items[0];
    assert_eq!(units(&model.id), "code");
    assert_eq!(model.enabled, Some(false));
    let profiles = &model.profiles.as_ref().unwrap().items;
    assert_eq!(
        profiles
            .iter()
            .map(|profile| units(&profile.name))
            .collect::<Vec<_>>(),
        ["Key profile"]
    );
    no_private(&catalog.encode_to_vec());
    let by_workspace: v5::CatalogGetResult = harness
        .ask(
            NAMES[7],
            workspace(&units(&entry.id)),
            v5::CatalogGetRequest::default(),
        )
        .await;
    assert_eq!(by_workspace, catalog);
    let projected: v5::CatalogGetResult = harness
        .ask(
            NAMES[7],
            workspace(&units(&entry.id)),
            v5::CatalogGetRequest {
                commands_only: Some(true),
            },
        )
        .await;
    assert_eq!(projected.data.commands, catalog.data.commands);
    assert!(projected.data.models.items.is_empty());
    let _: v5::SessionStatusResult = harness
        .ask(NAMES[8], machine(), v5::SessionStatusRequest {})
        .await;
    let captured: v5::SessionCapturedChangesListResult = harness
        .ask(
            NAMES[9],
            session_scope(&fixture.root),
            v5::SessionCapturedChangesListRequest {
                payload: v5::SessionCapturedChangesListRequestPayload { cursor: None },
            },
        )
        .await;
    assert!(captured.data.items.is_empty());
    let activity: v5::SessionFamilyActivityResult = harness
        .ask(
            NAMES[10],
            session_scope(&fixture.root),
            v5::SessionFamilyActivityRequest {
                payload: v5::SessionFamilyActivityRequestPayload {
                    session_i_ds: v5::SessionFamilyActivityRequestPayloadSessionIDs {
                        items: vec![text(&fixture.child)],
                    },
                },
            },
        )
        .await;
    assert_eq!(activity.data.items.len(), 2);
    assert!(
        activity
            .data
            .items
            .iter()
            .all(|member| !member.executing && member.activity.is_none())
    );
    let btw = format!("{}_btw", fixture.root);
    let created: v5::SessionSideChatCreateResult = harness
        .ask(
            NAMES[11],
            session_scope(&fixture.root),
            v5::SessionSideChatCreateRequest {
                payload: v5::SessionSideChatCreateRequestPayload { id: text(&btw) },
            },
        )
        .await;
    assert_eq!(units(created.data.agent.as_ref().unwrap()), "btw");
    assert_eq!(
        units(created.data.parent_id.as_ref().unwrap()),
        fixture.root
    );
    let chats: v5::SessionSideChatListResult = harness
        .ask(
            NAMES[12],
            session_scope(&fixture.root),
            v5::SessionSideChatListRequest {
                payload: v5::SessionSideChatListRequestPayload { cursor: None },
            },
        )
        .await;
    assert_eq!(chats.data.items.len(), 1);
    assert_eq!(units(&chats.data.items[0].id), btw);
    let economics: v5::SessionTeamEconomicsResult = harness
        .ask(
            NAMES[13],
            session_scope(&fixture.root),
            v5::SessionTeamEconomicsRequest {
                payload: v5::SessionTeamEconomicsRequestPayload {
                    session_i_ds: v5::SessionTeamEconomicsRequestPayloadSessionIDs {
                        items: vec![text(&fixture.child)],
                    },
                },
            },
        )
        .await;
    assert_eq!(economics.data.items.len(), 1);
    assert!(economics.data.items[0].cache_read.is_none());
    assert!(economics.data.items[0].cache_write.is_none());
    let shell = remote_derived_support::owned_shell(
        &fixture.child_platform,
        Some(&fixture.child),
        "sleep 30",
    )
    .await;
    let list: v5::SessionTeamShellListResult = harness
        .ask(
            NAMES[14],
            session_scope(&fixture.root),
            v5::SessionTeamShellListRequest { additions: None },
        )
        .await;
    assert!(!list.truncated);
    assert_eq!(list.data.items.len(), 1);
    assert_eq!(units(&list.data.items[0].owner_id), fixture.child);
    let id = match shell.id.encode() {
        JsonValue::String(id) => id,
        _ => unreachable!(),
    };
    let _: v5::SessionTeamShellKillResult = harness
        .ask(
            NAMES[15],
            session_scope(&fixture.root),
            v5::SessionTeamShellKillRequest {
                payload: v5::SessionTeamShellKillRequestPayload {
                    shell_id: text(id.as_str().unwrap()),
                },
            },
        )
        .await;
    assert!(fixture.child_platform.shell.get(&shell.id).await.is_err());
    assert_eq!(harness.seen, NAMES.into_iter().map(String::from).collect());
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn all_16_missing_backend_failures_are_descriptor_typed_over_the_connector() {
    let fixture = Fixture::new().await;
    let store = ycoding_core::ycoding_store::Store::disposable(
        ycoding_core::ycoding_store::Options::core(),
        ycoding_core::ycoding_store::native::catalog(
            ycoding_core::ycoding_store::native::DatabaseKind::Core,
        ),
        ycoding_core::ycoding_store::Metadata::new([39; 16], 1),
    )
    .unwrap();
    let mut environment = fixture.environment(true);
    Arc::get_mut(&mut environment)
        .unwrap()
        .services
        .core
        .as_mut()
        .unwrap()
        .sessions = ycoding_core::session::store::Service::new(store.client());
    let mut harness = Harness::new(environment).await;
    store.shutdown().unwrap();
    for (name, scope, payload) in requests(&fixture) {
        let error = harness.payload(name, scope, payload).await;
        let descriptor = operation(name);
        assert!(descriptor.error_types.contains(&error.type_name));
        let expected = if descriptor.mutation == v5::MutationClass::Read as i32 {
            v5::ConnectorErrorCode::InternalError
        } else {
            v5::ConnectorErrorCode::AgentUnavailable
        };
        assert_eq!(
            decode_strict::<v5::ConnectorError>(&error.payload)
                .unwrap()
                .code,
            expected as i32,
            "{name}"
        );
        no_private(&error.payload);
    }
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn authentication_validates_offers_prompts_links_attempt_binding_and_capacity() {
    let mut fixture = Fixture::new().await;
    fixture.oauth(
        "prompt",
        true,
        "https://auth.invalid/authorize",
        Some(vec![
            ycoding_core::ycoding_schema::integration::Prompt::Select(
                ycoding_core::ycoding_schema::integration::SelectPrompt {
                    key: "choice".into(),
                    message: "Choose".into(),
                    options: vec![ycoding_core::ycoding_schema::integration::SelectOption {
                        label: "Work".into(),
                        value: "work".into(),
                        hint: None,
                    }],
                    when: None,
                },
            ),
        ]),
        false,
    );
    let mut harness = Harness::new(fixture.environment(true)).await;
    harness
        .refuse(NAMES[2], global(), auth_begin(&fixture, "backend"), 1)
        .await;
    harness
        .refuse(NAMES[2], global(), auth_begin(&fixture, "missing"), 1)
        .await;
    harness
        .refuse(NAMES[2], global(), auth_begin(&fixture, "prompt"), 1)
        .await;
    assert_eq!(fixture.calls.load(Ordering::Acquire), 0);
    let mut unknown = auth_begin(&fixture, "code");
    unknown
        .payload
        .inputs
        .entries
        .push(v5::ProviderAuthBeginRequestPayloadInputsEntry {
            key: text("unknown"),
            value: text("value"),
        });
    harness.refuse(NAMES[2], global(), unknown, 1).await;
    assert_eq!(fixture.calls.load(Ordering::Acquire), 0);
    harness
        .refuse(NAMES[2], global(), auth_begin(&fixture, "unsafe"), 1)
        .await;
    let mut choice = auth_begin(&fixture, "prompt");
    choice
        .payload
        .inputs
        .entries
        .push(v5::ProviderAuthBeginRequestPayloadInputsEntry {
            key: text("choice"),
            value: text("wrong"),
        });
    harness.refuse(NAMES[2], global(), choice.clone(), 1).await;
    choice.payload.inputs.entries[0].value = text("work");
    let valid: v5::ProviderAuthBeginResult = harness.ask(NAMES[2], global(), choice).await;
    let mut wrong_target = auth_status(&fixture, &valid.data.attempt_id);
    wrong_target.payload.target = target(&fixture.other);
    harness.refuse(NAMES[3], global(), wrong_target, 1).await;
    let mut wrong_integration = auth_status(&fixture, &valid.data.attempt_id);
    wrong_integration.payload.integration_id = text("not-offered");
    harness
        .refuse(NAMES[3], global(), wrong_integration, 1)
        .await;
    let mut second = Harness::new(fixture.environment(true)).await;
    second
        .refuse(
            NAMES[3],
            global(),
            auth_status(&fixture, &valid.data.attempt_id),
            1,
        )
        .await;
    second.close().await;
    let _: v5::ProviderAuthCancelResult = harness
        .ask(
            NAMES[5],
            global(),
            v5::ProviderAuthCancelRequest {
                payload: v5::ProviderAuthCancelRequestPayload {
                    target: target(&fixture.root),
                    integration_id: text(&fixture.integration),
                    attempt_id: valid.data.attempt_id.clone(),
                },
            },
        )
        .await;
    harness
        .refuse(
            NAMES[3],
            global(),
            auth_status(&fixture, &valid.data.attempt_id),
            1,
        )
        .await;
    let failed: v5::ProviderAuthBeginResult = harness
        .ask(NAMES[2], global(), auth_begin(&fixture, "failed"))
        .await;
    harness
        .refuse(
            NAMES[4],
            global(),
            v5::ProviderAuthCompleteRequest {
                payload: v5::ProviderAuthCompleteRequestPayload {
                    target: target(&fixture.root),
                    integration_id: text(&fixture.integration),
                    attempt_id: failed.data.attempt_id.clone(),
                    code: text("finish"),
                },
            },
            1,
        )
        .await;
    let failure: v5::ProviderAuthStatusResult = harness
        .ask(
            NAMES[3],
            global(),
            auth_status(&fixture, &failed.data.attempt_id),
        )
        .await;
    assert_eq!(failure.data.status, 3);
    assert_eq!(
        units(failure.data.message.as_ref().unwrap()),
        "Authentication failed. Try connecting again."
    );
    no_private(&failure.encode_to_vec());
    let _: v5::ProviderAuthCancelResult = harness
        .ask(
            NAMES[5],
            global(),
            v5::ProviderAuthCancelRequest {
                payload: v5::ProviderAuthCancelRequestPayload {
                    target: target(&fixture.root),
                    integration_id: text(&fixture.integration),
                    attempt_id: failed.data.attempt_id,
                },
            },
        )
        .await;
    let mut ids = Vec::new();
    for _ in 0..32 {
        let attempt: v5::ProviderAuthBeginResult = harness
            .ask(NAMES[2], global(), auth_begin(&fixture, "code"))
            .await;
        ids.push(attempt.data.attempt_id);
    }
    harness
        .refuse(NAMES[2], global(), auth_begin(&fixture, "code"), 1)
        .await;
    let _: v5::ProviderAuthCancelResult = harness
        .ask(
            NAMES[5],
            global(),
            v5::ProviderAuthCancelRequest {
                payload: v5::ProviderAuthCancelRequestPayload {
                    target: target(&fixture.root),
                    integration_id: text(&fixture.integration),
                    attempt_id: ids.pop().unwrap(),
                },
            },
        )
        .await;
    let _: v5::ProviderAuthBeginResult = harness
        .ask(NAMES[2], global(), auth_begin(&fixture, "code"))
        .await;
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn advertised_workspaces_are_backend_derived_and_revalidated_before_catalog_or_auth() {
    let fixture = Fixture::new().await;
    let mut harness = Harness::new(fixture.environment(true)).await;
    let full: v5::WorkspaceListResult = harness
        .ask(
            NAMES[6],
            machine(),
            v5::WorkspaceListRequest {
                payload: v5::WorkspaceListRequestPayload {
                    sessions_only: None,
                },
            },
        )
        .await;
    let entry = full
        .data
        .items
        .iter()
        .find(|entry| units(&entry.directory) == fixture.directory)
        .unwrap();
    let expected = format!(
        "wsp_{}",
        ycoding_core::session::prompt_cache::sha256(&format!(
            "ycoding.remote.workspace.v1\0{}",
            ycoding_core::ycoding_schema::stringify_json(&JsonValue::Array(vec![
                JsonValue::String(fixture.project.as_str().into()),
                JsonValue::String(fixture.directory.as_str().into()),
                JsonValue::Null
            ]))
        ))
    );
    assert_eq!(units(&entry.id), expected);
    let auth: v5::ProviderAuthListResult = harness
        .ask(
            NAMES[0],
            global(),
            v5::ProviderAuthListRequest {
                payload: v5::ProviderAuthListRequestPayload {
                    target: workspace_target(&entry.id),
                },
            },
        )
        .await;
    assert_eq!(auth.data.items.len(), 1);
    harness
        .refuse(
            NAMES[7],
            workspace(&fixture.directory),
            v5::CatalogGetRequest::default(),
            1,
        )
        .await;
    harness
        .refuse(
            NAMES[0],
            global(),
            v5::ProviderAuthListRequest {
                payload: v5::ProviderAuthListRequestPayload {
                    target: workspace_target(&text(&fixture.directory)),
                },
            },
            1,
        )
        .await;
    let isolated = Fixture::new().await;
    let id = isolated.root.clone();
    let directory = std::env::temp_dir().to_str().unwrap().to_owned();
    world()
        .store
        .submit(move |tx| {
            let mut row = tx
                .get::<tables::SessionTable>(&ycoding_core::ycoding_store::tuple_key(&[
                    ycoding_core::ycoding_store::KeyPart::String(&id.as_str().into()),
                ]))?
                .unwrap();
            row.directory = directory.as_str().into();
            tx.put::<tables::SessionTable>(&row)
        })
        .unwrap()
        .await
        .unwrap();
    let groups: v5::WorkspaceListResult = harness
        .ask(
            NAMES[6],
            machine(),
            v5::WorkspaceListRequest {
                payload: v5::WorkspaceListRequestPayload {
                    sessions_only: Some(true),
                },
            },
        )
        .await;
    assert!(
        !groups
            .data
            .items
            .iter()
            .any(|entry| units(&entry.directory) == std::env::temp_dir().to_str().unwrap())
    );
    std::fs::rename(&fixture.path, fixture.path.with_extension("moved")).unwrap();
    harness
        .refuse(
            NAMES[7],
            workspace(&expected),
            v5::CatalogGetRequest::default(),
            1,
        )
        .await;
    harness
        .refuse(
            NAMES[0],
            global(),
            v5::ProviderAuthListRequest {
                payload: v5::ProviderAuthListRequestPayload {
                    target: target(&fixture.root),
                },
            },
            5,
        )
        .await;
    std::fs::rename(fixture.path.with_extension("moved"), &fixture.path).unwrap();
    harness.close().await;
    isolated.close().await;
    fixture.close().await;
}

#[compio::test]
async fn direct_family_side_chats_reuse_ids_admit_context_and_reject_foreign_or_deleted_members() {
    let fixture = Fixture::new().await;
    let mut harness = Harness::new(fixture.environment(true)).await;
    message(
        &fixture.root,
        "parent",
        "user",
        2,
        r#"{"text":"Parent task","time":{"created":2,"consumed":2}}"#,
    )
    .await;
    let btw = format!("{}_btw", fixture.root);
    let first: v5::SessionSideChatCreateResult = harness
        .ask(
            NAMES[11],
            session_scope(&fixture.root),
            v5::SessionSideChatCreateRequest {
                payload: v5::SessionSideChatCreateRequestPayload { id: text(&btw) },
            },
        )
        .await;
    let second: v5::SessionSideChatCreateResult = harness
        .ask(
            NAMES[11],
            session_scope(&fixture.root),
            v5::SessionSideChatCreateRequest {
                payload: v5::SessionSideChatCreateRequestPayload { id: text(&btw) },
            },
        )
        .await;
    assert_eq!(first.data.id, second.data.id);
    let created_row = world()
        .store
        .snapshot()
        .unwrap()
        .index_range::<tables::EventTable>(
            "event_aggregate_seq_idx",
            ycoding_core::ycoding_store::IndexQuery {
                lower: std::ops::Bound::Unbounded,
                upper: std::ops::Bound::Unbounded,
                prefix: Some(&tuple_key(&[KeyPart::String(&btw.as_str().into())])),
                order: ycoding_core::ycoding_store::IndexOrder::Ascending,
                after: None,
                limit: 16,
            },
        )
        .unwrap()
        .into_iter()
        .find(|row| row.record.type_.as_str() == Some("session.created.2"))
        .expect("stored btw session.created.2 event");
    let JsonValue::Object(created_data) = &created_row.record.data else {
        panic!("expected object data on session.created.2");
    };
    assert_eq!(
        created_data.get(&"scope".into()),
        Some(&JsonValue::String("bound".into()))
    );
    let pending = world()
        .core
        .sessions
        .pending_list(&session::Id::new(btw.as_str()).unwrap())
        .unwrap();
    assert_eq!(pending.len(), 1);
    let encoded =
        ycoding_core::ycoding_schema::stringify_json(&pending[0].info().unwrap().encode());
    assert!(encoded.contains("Parent task"));
    assert!(
        !world()
            .core
            .execution
            .active()
            .contains(&session::Id::new(btw.as_str()).unwrap())
    );
    harness
        .refuse(
            NAMES[11],
            session_scope(&fixture.root),
            v5::SessionSideChatCreateRequest {
                payload: v5::SessionSideChatCreateRequestPayload {
                    id: text(&fixture.other),
                },
            },
            1,
        )
        .await;
    harness
        .refuse(
            NAMES[11],
            session_scope(&fixture.child),
            v5::SessionSideChatCreateRequest {
                payload: v5::SessionSideChatCreateRequestPayload {
                    id: text(&format!("{}_bad", fixture.root)),
                },
            },
            12,
        )
        .await;
    harness
        .refuse(
            NAMES[12],
            session_scope(&fixture.child),
            v5::SessionSideChatListRequest {
                payload: v5::SessionSideChatListRequestPayload { cursor: None },
            },
            12,
        )
        .await;
    for id in [&fixture.other, &btw] {
        harness
            .refuse(
                NAMES[13],
                session_scope(&fixture.root),
                v5::SessionTeamEconomicsRequest {
                    payload: v5::SessionTeamEconomicsRequestPayload {
                        session_i_ds: v5::SessionTeamEconomicsRequestPayloadSessionIDs {
                            items: vec![text(id)],
                        },
                    },
                },
                12,
            )
            .await;
    }
    harness
        .refuse(
            NAMES[10],
            session_scope(&fixture.root),
            v5::SessionFamilyActivityRequest {
                payload: v5::SessionFamilyActivityRequestPayload {
                    session_i_ds: v5::SessionFamilyActivityRequestPayloadSessionIDs {
                        items: vec![text(&fixture.other)],
                    },
                },
            },
            5,
        )
        .await;
    let other = format!("{}_another", fixture.root);
    create(&other, &fixture.project, &fixture.directory, None, "build").await;
    let chats: v5::SessionSideChatListResult = harness
        .ask(
            NAMES[12],
            session_scope(&fixture.root),
            v5::SessionSideChatListRequest {
                payload: v5::SessionSideChatListRequestPayload { cursor: None },
            },
        )
        .await;
    harness
        .refuse(
            NAMES[12],
            session_scope(&other),
            v5::SessionSideChatListRequest {
                payload: v5::SessionSideChatListRequestPayload {
                    cursor: chats.cursor.next,
                },
            },
            1,
        )
        .await;
    world()
        .core
        .sessions
        .remove(&session::Id::new(fixture.child.as_str()).unwrap())
        .await
        .unwrap();
    harness
        .refuse(
            NAMES[13],
            session_scope(&fixture.root),
            v5::SessionTeamEconomicsRequest {
                payload: v5::SessionTeamEconomicsRequestPayload {
                    session_i_ds: v5::SessionTeamEconomicsRequestPayloadSessionIDs {
                        items: vec![text(&fixture.child)],
                    },
                },
            },
            5,
        )
        .await;
    harness
        .refuse(
            NAMES[9],
            session_scope(&fixture.child),
            v5::SessionCapturedChangesListRequest {
                payload: v5::SessionCapturedChangesListRequestPayload { cursor: None },
            },
            5,
        )
        .await;
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn family_shells_use_recorded_locations_filter_foreign_owners_and_fail_closed_before_kill() {
    let fixture = Fixture::new().await;
    let mut harness = Harness::new(fixture.environment(true)).await;
    let owned =
        remote_derived_support::owned_shell(&fixture.platform, Some(&fixture.root), "sleep 30")
            .await;
    let foreign =
        remote_derived_support::owned_shell(&fixture.platform, Some(&fixture.other), "sleep 30")
            .await;
    let ownerless = remote_derived_support::owned_shell(&fixture.platform, None, "sleep 30").await;
    let misplaced =
        remote_derived_support::owned_shell(&fixture.platform, Some(&fixture.child), "sleep 30")
            .await;
    let list: v5::SessionTeamShellListResult = harness
        .ask(
            NAMES[14],
            session_scope(&fixture.root),
            v5::SessionTeamShellListRequest { additions: None },
        )
        .await;
    assert_eq!(list.data.items.len(), 1);
    assert_eq!(units(&list.data.items[0].owner_id), fixture.root);
    for shell in [&foreign, &ownerless, &misplaced] {
        let JsonValue::String(id) = shell.id.encode() else {
            unreachable!()
        };
        harness
            .refuse(
                NAMES[15],
                session_scope(&fixture.root),
                v5::SessionTeamShellKillRequest {
                    payload: v5::SessionTeamShellKillRequestPayload {
                        shell_id: text(id.as_str().unwrap()),
                    },
                },
                12,
            )
            .await;
        assert!(fixture.platform.shell.get(&shell.id).await.is_ok());
    }
    harness
        .refuse(
            NAMES[14],
            session_scope(&fixture.child),
            v5::SessionTeamShellListRequest { additions: None },
            12,
        )
        .await;
    harness
        .refuse(
            NAMES[15],
            session_scope(&fixture.root),
            v5::SessionTeamShellKillRequest {
                payload: v5::SessionTeamShellKillRequestPayload {
                    shell_id: text("sh_missing"),
                },
            },
            7,
        )
        .await;
    let JsonValue::String(id) = owned.id.encode() else {
        unreachable!()
    };
    let kill = || v5::SessionTeamShellKillRequest {
        payload: v5::SessionTeamShellKillRequestPayload {
            shell_id: text(id.as_str().unwrap()),
        },
    };
    harness
        .refuse(NAMES[15], session_scope(&fixture.child), kill(), 7)
        .await;
    assert!(fixture.platform.shell.get(&owned.id).await.is_ok());
    let _: v5::SessionTeamShellKillResult = harness
        .ask(NAMES[15], session_scope(&fixture.root), kill())
        .await;
    assert!(fixture.platform.shell.get(&owned.id).await.is_err());
    harness
        .refuse(NAMES[15], session_scope(&fixture.root), kill(), 7)
        .await;
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn family_shell_stop_retains_output_and_undo_does_not_launch_another_process() {
    let fixture = Fixture::new().await;
    let mut harness = Harness::new(fixture.environment(true)).await;
    let owned = remote_derived_support::owned_shell(
        &fixture.platform,
        Some(&fixture.root),
        "printf before; sleep 30",
    )
    .await;
    let JsonValue::String(id) = owned.id.encode() else {
        unreachable!()
    };
    let command = |action: &str| v5::SessionTeamShellControlRequest {
        payload: v5::SessionTeamShellControlRequestPayload {
            shell_id: text(id.as_str().unwrap()),
            action: text(action),
        },
    };
    let operation = "session.team.shell.control";
    harness
        .refuse(
            operation,
            session_scope(&fixture.root),
            command("remove"),
            7,
        )
        .await;
    harness
        .refuse(operation, session_scope(&fixture.child), command("stop"), 7)
        .await;
    let _: v5::SessionTeamShellControlResult = harness
        .ask(operation, session_scope(&fixture.root), command("stop"))
        .await;
    let stopped = fixture.platform.shell.get(&owned.id).await.unwrap();
    assert_eq!(stopped.status, shell::Status::Killed);
    assert!(stopped.time.completed.is_some());
    let output = fixture
        .platform
        .shell
        .output(&owned.id, 0, 1024)
        .await
        .unwrap();
    for (action, count) in [("remove", 0), ("restore", 1)] {
        let _: v5::SessionTeamShellControlResult = harness
            .ask(operation, session_scope(&fixture.root), command(action))
            .await;
        let list: v5::SessionTeamShellListResult = harness
            .ask(
                NAMES[14],
                session_scope(&fixture.root),
                v5::SessionTeamShellListRequest { additions: None },
            )
            .await;
        assert_eq!(list.data.items.len(), count);
        assert!(fixture.platform.shell.list().is_empty());
    }
    assert_eq!(
        fixture.platform.shell.get(&owned.id).await.unwrap(),
        stopped
    );
    let restored = fixture
        .platform
        .shell
        .output(&owned.id, 0, 1024)
        .await
        .unwrap();
    assert_eq!(restored.output, output.output);
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn family_shell_list_keeps_completed_output_scoped_to_each_parallel_owner() {
    let fixture = Fixture::new().await;
    let mut harness = Harness::new(fixture.environment(true)).await;
    let running =
        remote_derived_support::owned_shell(&fixture.platform, Some(&fixture.root), "sleep 60")
            .await;
    let first = remote_derived_support::owned_shell(
        &fixture.platform,
        Some(&fixture.root),
        "while [ ! -f release-shell ]; do sleep 0.05; done; printf first",
    )
    .await;
    let second = remote_derived_support::owned_shell(
        &fixture.child_platform,
        Some(&fixture.child),
        "while [ ! -f release-shell ]; do sleep 0.05; done; printf second",
    )
    .await;
    let list: v5::SessionTeamShellListResult = harness
        .ask(
            NAMES[14],
            session_scope(&fixture.root),
            v5::SessionTeamShellListRequest { additions: None },
        )
        .await;
    assert!(!list.truncated);
    assert_eq!(list.data.items.len(), 3);
    for (shell, owner) in [
        (&running, &fixture.root),
        (&first, &fixture.root),
        (&second, &fixture.child),
    ] {
        assert_eq!(shell.status, shell::Status::Running);
        let JsonValue::String(id) = shell.id.encode() else {
            unreachable!()
        };
        let item = list
            .data
            .items
            .iter()
            .find(|item| units(&item.id) == id.as_str().unwrap())
            .unwrap();
        assert_eq!(units(&item.owner_id), *owner);
        assert_eq!(units(&item.status), "running");
    }
    fixture.platform.shell.remove(&running.id).await.unwrap();
    std::fs::write(fixture.path.join("release-shell"), "").unwrap();
    std::fs::write(fixture.path.join("child/release-shell"), "").unwrap();
    for (platform, shell) in [
        (&fixture.platform, &first),
        (&fixture.child_platform, &second),
    ] {
        let completed =
            ycoding_core::exec::timeout(connector_support::WAIT, platform.shell.wait(&shell.id))
                .await
                .unwrap()
                .unwrap();
        assert_eq!(completed.status, shell::Status::Exited);
        assert_eq!(completed.exit.unwrap().get(), 0.0);
        assert!(completed.time.completed.is_some());
        assert_eq!(platform.shell.get(&shell.id).await.unwrap(), completed);
    }
    let completed: v5::SessionTeamShellListResult = harness
        .ask(
            NAMES[14],
            session_scope(&fixture.root),
            v5::SessionTeamShellListRequest {
                additions: Some(true),
            },
        )
        .await;
    assert!(!completed.truncated);
    assert_eq!(completed.running_truncated, Some(false));
    assert_eq!(completed.data.items.len(), 2);
    for (job, owner) in [(&first, &fixture.root), (&second, &fixture.child)] {
        let JsonValue::String(id) = job.id.encode() else {
            unreachable!()
        };
        let entry = completed
            .data
            .items
            .iter()
            .find(|entry| units(&entry.id) == id.as_str().unwrap())
            .unwrap();
        assert_eq!(units(&entry.owner_id), *owner);
        assert_eq!(units(&entry.status), "exited");
        assert_eq!(entry.exit, Some(0.0));
        assert_eq!(entry.pid, job.pid.map(|value| value.get() as u64));
        assert_eq!(
            units(entry.cwd.as_ref().unwrap()),
            job.cwd.as_str().unwrap()
        );
        assert_eq!(
            units(entry.shell.as_ref().unwrap()),
            job.shell.as_str().unwrap()
        );
        assert!(entry.completed_at.is_some());
    }
    harness.close().await;
    fixture.close().await;
}

fn assistant(content: JsonValue, completed: bool) -> String {
    ycoding_core::ycoding_schema::stringify_json(
        &ObjectEncoder::new()
            .field("agent", "build")
            .field(
                "model",
                &parse_json(r#"{"providerID":"fixture","id":"code"}"#).unwrap(),
            )
            .field("content", &content)
            .field(
                "time",
                &if completed {
                    parse_json(r#"{"created":2,"completed":2}"#).unwrap()
                } else {
                    parse_json(r#"{"created":2}"#).unwrap()
                },
            )
            .finish(),
    )
}
fn patch_tool(path: &str) -> JsonValue {
    parse_json(&format!(r#"{{"type":"tool","id":"patch_call","name":"patch","state":{{"status":"completed","input":{{}},"content":[],"structured":{{"files":[{{"file":"{path}","patch":"--- /dev/null\n+++ b/{path}\n@@ -0,0 +1 @@\n+new\n"}}]}}}},"time":{{"created":1,"completed":2}}}}"#)).unwrap()
}

#[compio::test]
async fn captured_changes_list_every_file_written_or_edited_and_no_failed_write() {
    let fixture = Fixture::new().await;
    let mut harness = Harness::new(fixture.environment(true)).await;
    let user = r#"{"text":"Task","time":{"created":1,"consumed":1}}"#;
    let file_tool = |name: &str, path: &str, state: &str, change: &str| {
        parse_json(&format!(r#"{{"type":"tool","id":"call_{path}","name":"{name}","state":{{"status":"{state}","input":{{}},"content":[],"structured":{{"files":[{{"file":"{path}","patch":"@@ -0,0 +1 @@\n+new","additions":1,"deletions":0,"status":"{change}"}}]}}}},"time":{{"created":1,"completed":2}}}}"#)).unwrap()
    };
    message(&fixture.root, "input", "user", 1, user).await;
    let mixed = vec![
        file_tool("edit", "edited.py", "completed", "modified"),
        file_tool("write", "replaced.py", "completed", "modified"),
        file_tool("write", "created.py", "completed", "added"),
        file_tool("write", "refused.py", "error", "added"),
    ];
    message(
        &fixture.root,
        "mixed",
        "assistant",
        2,
        &assistant(JsonValue::Array(mixed), true),
    )
    .await;
    message(&fixture.root, "again", "user", 3, user).await;
    let only = vec![file_tool("write", "only.py", "completed", "added")];
    message(
        &fixture.root,
        "only",
        "assistant",
        4,
        &assistant(JsonValue::Array(only), true),
    )
    .await;
    let mut listed = Vec::new();
    for later in [None, Some("later.py")] {
        if let Some(path) = later {
            message(&fixture.root, "third", "user", 5, user).await;
            let written = vec![file_tool("write", path, "completed", "added")];
            message(
                &fixture.root,
                "later",
                "assistant",
                6,
                &assistant(JsonValue::Array(written), true),
            )
            .await;
        }
        let groups: v5::SessionCapturedChangesListResult = harness
            .ask(
                NAMES[9],
                session_scope(&fixture.root),
                v5::SessionCapturedChangesListRequest {
                    payload: v5::SessionCapturedChangesListRequestPayload { cursor: None },
                },
            )
            .await;
        let mut files = groups
            .data
            .items
            .iter()
            .map(|group| {
                (
                    units(&group.path),
                    group.status,
                    units(&group.placement_message_id),
                )
            })
            .collect::<Vec<_>>();
        files.sort();
        listed.push(files);
    }
    let file = |path: &str, status: i32, turn: &str| {
        (
            path.to_owned(),
            status,
            format!("msg_{}_{turn}", fixture.root),
        )
    };
    assert_eq!(
        listed[0],
        [
            file("created.py", 1, "mixed"),
            file("edited.py", 3, "mixed"),
            file("only.py", 1, "only"),
            file("replaced.py", 3, "mixed"),
        ]
    );
    assert_eq!(
        listed[1],
        [
            file("created.py", 1, "mixed"),
            file("edited.py", 3, "mixed"),
            file("later.py", 1, "later"),
            file("only.py", 1, "only"),
            file("replaced.py", 3, "mixed"),
        ]
    );
    harness.close().await;
    fixture.close().await;
}

#[derive(Clone, Default)]
struct CapturedTrace(
    Arc<std::sync::Mutex<Vec<u8>>>,
    Arc<std::sync::Mutex<Option<Arc<CapturedGate>>>>,
    Arc<maitake_sync::WaitQueue>,
);
struct CapturedGate {
    session: String,
    started: std::sync::Mutex<Option<futures_channel::oneshot::Sender<()>>>,
    released: std::sync::Mutex<bool>,
    changed: std::sync::Condvar,
}
impl CapturedGate {
    fn release(&self) {
        *self.released.lock().unwrap() = true;
        self.changed.notify_all();
    }
}
struct CapturedRelease(Arc<CapturedGate>);
impl Drop for CapturedRelease {
    fn drop(&mut self) {
        self.0.release();
    }
}
impl std::io::Write for CapturedTrace {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        self.2.wake_all();
        let gate = self.1.lock().unwrap().clone();
        if let Some(gate) = gate
            && String::from_utf8_lossy(bytes).contains("captured input page read")
            && String::from_utf8_lossy(bytes).contains(&gate.session)
            && let Some(started) = gate.started.lock().unwrap().take()
        {
            let _ = started.send(());
            let mut released = gate.released.lock().unwrap();
            while !*released {
                released = gate.changed.wait(released).unwrap();
            }
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for CapturedTrace {
    type Writer = Self;
    fn make_writer(&'a self) -> Self {
        self.clone()
    }
}

#[compio::test]
async fn captured_native_relay_reuses_unchanged_inputs_and_rejects_moved_ownership() {
    let trace = CapturedTrace::default();
    tracing_subscriber::fmt()
        .with_ansi(false)
        .without_time()
        .with_max_level(tracing::Level::DEBUG)
        .with_writer(trace.clone())
        .try_init()
        .unwrap();
    let fixture = Fixture::new().await;
    message(
        &fixture.root,
        "input",
        "user",
        1,
        r#"{"text":"Task","time":{"created":1,"consumed":1}}"#,
    )
    .await;
    let launch = parse_json(&format!(r#"{{"type":"tool","id":"launch","name":"subagent","state":{{"status":"completed","input":{{}},"content":[],"structured":{{"sessionID":"{}"}}}},"time":{{"created":1,"completed":2}}}}"#, fixture.child)).unwrap();
    message(
        &fixture.root,
        "launch",
        "assistant",
        2,
        &assistant(JsonValue::Array(vec![launch]), true),
    )
    .await;
    message(
        &fixture.child,
        "input",
        "user",
        1,
        r#"{"text":"Task","time":{"created":1,"consumed":1}}"#,
    )
    .await;
    message(
        &fixture.child,
        "edit",
        "assistant",
        2,
        &assistant(JsonValue::Array(vec![patch_tool("child.txt")]), true),
    )
    .await;
    let mut harness = Harness::new(fixture.environment(true)).await;
    let request = || v5::SessionCapturedChangesListRequest {
        payload: v5::SessionCapturedChangesListRequestPayload { cursor: None },
    };
    let reads = || {
        String::from_utf8(trace.0.lock().unwrap().clone())
            .unwrap()
            .lines()
            .filter(|line| {
                line.contains("captured input page read")
                    && (line.contains(&fixture.root) || line.contains(&fixture.child))
            })
            .count()
    };
    let cold: v5::SessionCapturedChangesListResult = harness
        .ask(NAMES[9], session_scope(&fixture.root), request())
        .await;
    assert_eq!(cold.data.items.len(), 1);
    assert_eq!(units(&cold.data.items[0].path), "child.txt");
    assert_eq!(reads(), 2);
    let warm: v5::SessionCapturedChangesListResult = harness
        .ask(NAMES[9], session_scope(&fixture.root), request())
        .await;
    assert_eq!(cold, warm);
    assert_eq!(
        reads(),
        2,
        "warm captured read must not scan either transcript again"
    );
    harness
        .opening
        .commands
        .send(Command::Body(v5::frame::Body::Control(v5::Control {
            kind: Some(v5::control::Kind::SubscriptionSnapshot(
                v5::SubscriptionSnapshot {
                    client_id: "captured-client".into(),
                    session_ids: vec![fixture.root.clone()],
                },
            )),
        })))
        .await
        .unwrap();
    harness
        .relay
        .matching(harness.opening.generation, |frame| {
            matches!(
                &frame.body,
                Some(v5::frame::Body::Control(v5::Control {
                    kind: Some(v5::control::Kind::ResyncRequired(_))
                }))
            )
        })
        .await;
    let _: v5::EventSubscribeResult = harness
        .ask(
            "event.subscribe",
            session_scope(&fixture.root),
            v5::EventSubscribeRequest {
                scope: session_scope(&fixture.root),
            },
        )
        .await;
    let log: v5::SessionLogResult = harness
        .ask(
            "session.log",
            session_scope(&fixture.root),
            v5::SessionLogRequest {
                params: v5::SessionLogRequestParams {
                    session_id: text(&fixture.root),
                },
                query: v5::SessionLogRequestQuery {
                    after: None,
                    follow: Some(false),
                },
            },
        )
        .await;
    let log_id = units(&log.subscription_id);
    let mut logged = 0;
    loop {
        let frame = harness.relay.matching(harness.opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::EventBatch(batch)) if batch.subscription_id == log_id)).await;
        let Some(v5::frame::Body::EventBatch(batch)) = frame.body else {
            unreachable!()
        };
        assert_eq!(
            batch.source_epoch,
            harness.environment.services.identity.source_epoch
        );
        let mut synced = false;
        for record in batch.events {
            let item = decode_strict::<v5::SessionLogItem>(&record.event.payload).unwrap();
            if let Some(v5::session_log_item::Kind::Value52(mark)) = item.kind {
                assert!(mark.seq.is_some());
                synced = true;
            } else {
                logged += 1;
            }
        }
        if synced {
            break;
        }
    }
    assert!(logged > 0);
    let followed: v5::SessionLogResult = harness
        .ask(
            "session.log",
            session_scope(&fixture.root),
            v5::SessionLogRequest {
                params: v5::SessionLogRequestParams {
                    session_id: text(&fixture.root),
                },
                query: v5::SessionLogRequestQuery {
                    after: Some(2),
                    follow: Some(true),
                },
            },
        )
        .await;
    let followed_id = units(&followed.subscription_id);
    harness.relay.matching(harness.opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::EventBatch(batch)) if batch.subscription_id == followed_id)).await;
    world()
        .core
        .sessions
        .change(
            &session::Id::new(fixture.root.as_str()).unwrap(),
            ycoding_core::session::lifecycle::Change::Rename("Followed log".into()),
        )
        .await
        .unwrap();
    let frame = harness.relay.matching(harness.opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::EventBatch(batch)) if batch.subscription_id == followed_id)).await;
    let Some(v5::frame::Body::EventBatch(batch)) = frame.body else {
        unreachable!()
    };
    assert!(batch.events.iter().any(|record| {
        matches!(
            decode_strict::<v5::SessionLogItem>(&record.event.payload)
                .unwrap()
                .kind,
            Some(v5::session_log_item::Kind::Value7(_))
        )
    }));
    let _: v5::EventUnsubscribeResult = harness
        .ask(
            "event.unsubscribe",
            session_scope(&fixture.root),
            v5::EventUnsubscribeRequest {
                subscription_id: followed_id.clone(),
            },
        )
        .await;
    harness.relay.matching(harness.opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::StreamEnd(end)) if end.subscription_id == followed_id)).await;
    harness.close().await;
    let mut environment = fixture.environment(true);
    Arc::get_mut(&mut environment)
        .unwrap()
        .services
        .identity
        .source_epoch = "derived-reset".into();
    let mut harness = Harness::new(environment).await;
    let (started, waiting) = futures_channel::oneshot::channel();
    let gate = Arc::new(CapturedGate {
        session: fixture.root.clone(),
        started: std::sync::Mutex::new(Some(started)),
        released: std::sync::Mutex::new(false),
        changed: std::sync::Condvar::new(),
    });
    *trace.1.lock().unwrap() = Some(gate.clone());
    let _release = CapturedRelease(gate.clone());
    let first = harness
        .opening
        .request(
            operation(NAMES[9]).operation_id,
            session_scope(&fixture.root),
            request().encode_to_vec(),
        )
        .await;
    ycoding_core::exec::timeout(connector_support::WAIT, waiting)
        .await
        .unwrap()
        .unwrap();
    let second = harness
        .opening
        .request(
            operation(NAMES[9]).operation_id,
            session_scope(&fixture.root),
            request().encode_to_vec(),
        )
        .await;
    ycoding_core::exec::timeout(connector_support::WAIT, async {
        loop {
            let mut changed = std::pin::pin!(trace.2.wait());
            let _ = changed.as_mut().subscribe();
            let requests = String::from_utf8(trace.0.lock().unwrap().clone())
                .unwrap()
                .lines()
                .filter(|line| {
                    line.contains("captured read requested") && line.contains(&fixture.root)
                })
                .count();
            if requests >= 4 {
                break;
            }
            let _ = changed.await;
        }
    })
    .await
    .unwrap();
    harness.opening.cancel(first).await;
    gate.release();
    let delivered = harness.relay.matching(harness.opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == second)).await;
    let Some(v5::frame::Body::Result(result)) = delivered.body else {
        unreachable!()
    };
    let Some(v5::result::Outcome::Success(payload)) = result.outcome else {
        panic!("remaining captured waiter must succeed");
    };
    assert_eq!(
        decode_strict::<v5::SessionCapturedChangesListResult>(&payload.payload).unwrap(),
        cold
    );
    assert_eq!(
        reads(),
        4,
        "epoch reset rereads both inputs once, shared by independently cancelled callers"
    );
    message(
        &fixture.child,
        "changed",
        "assistant",
        3,
        &assistant(JsonValue::Array(vec![patch_tool("changed.txt")]), true),
    )
    .await;
    world()
        .core
        .sessions
        .publish(tables::NewEvent {
            id: format!("evt_changed_{}", fixture.child).into(),
            aggregate_id: fixture.child.as_str().into(),
            created: 4,
            type_: "session.renamed.1".into(),
            data: ObjectEncoder::new()
                .field("sessionID", fixture.child.as_str())
                .field("title", "Changed")
                .finish(),
        })
        .await
        .unwrap();
    let changed: v5::SessionCapturedChangesListResult = harness
        .ask(NAMES[9], session_scope(&fixture.root), request())
        .await;
    assert_eq!(
        changed
            .data
            .items
            .iter()
            .map(|group| units(&group.path))
            .collect::<Vec<_>>(),
        ["child.txt", "changed.txt"]
    );
    assert_eq!(reads(), 5, "only changed child inputs are reread");
    for index in 0..32 {
        let id = format!("ses_eviction_{}_{index}", std::process::id());
        create(
            &id,
            &fixture.project,
            fixture.path.to_str().unwrap(),
            None,
            "build",
        )
        .await;
        let empty: v5::SessionCapturedChangesListResult =
            harness.ask(NAMES[9], session_scope(&id), request()).await;
        assert!(empty.data.items.is_empty());
    }
    let evicted: v5::SessionCapturedChangesListResult = harness
        .ask(NAMES[9], session_scope(&fixture.root), request())
        .await;
    assert_eq!(evicted, changed);
    assert_eq!(
        reads(),
        7,
        "the 32-entry cache evicts the oldest family without changing its output"
    );
    let child = fixture.child.clone();
    world()
        .store
        .submit(move |tx| {
            let mut row = tx
                .get::<tables::SessionTable>(&ycoding_core::ycoding_store::tuple_key(&[
                    ycoding_core::ycoding_store::KeyPart::String(&child.into()),
                ]))?
                .unwrap();
            row.parent_id = None;
            tables::SessionTable::put(tx, &row)
        })
        .unwrap()
        .await
        .unwrap();
    harness
        .refuse(NAMES[9], session_scope(&fixture.root), request(), 15)
        .await;
    let child = fixture.child.clone();
    let root = fixture.root.clone();
    world()
        .store
        .submit(move |tx| {
            let mut row = tx
                .get::<tables::SessionTable>(&ycoding_core::ycoding_store::tuple_key(&[
                    ycoding_core::ycoding_store::KeyPart::String(&child.into()),
                ]))?
                .unwrap();
            row.parent_id = Some(root.into());
            tables::SessionTable::put(tx, &row)
        })
        .unwrap()
        .await
        .unwrap();
    let restored: v5::SessionCapturedChangesListResult = harness
        .ask(NAMES[9], session_scope(&fixture.root), request())
        .await;
    assert_eq!(restored, changed);
    world()
        .core
        .sessions
        .remove(&session::Id::new(fixture.child.as_str()).unwrap())
        .await
        .unwrap();
    harness
        .refuse(NAMES[9], session_scope(&fixture.root), request(), 5)
        .await;
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn captured_changes_attribute_parent_launch_send_and_answer_and_bind_stable_pages() {
    let fixture = Fixture::new().await;
    let mut harness = Harness::new(fixture.environment(true)).await;
    message(
        &fixture.root,
        "input",
        "user",
        1,
        r#"{"text":"Task","time":{"created":1,"consumed":1}}"#,
    )
    .await;
    let launch = parse_json(&format!(r#"{{"type":"tool","id":"launch","name":"subagent","state":{{"status":"completed","input":{{}},"content":[],"structured":{{"sessionID":"{}"}}}},"time":{{"created":1,"completed":2}}}}"#, fixture.child)).unwrap();
    message(
        &fixture.root,
        "launch",
        "assistant",
        2,
        &assistant(
            JsonValue::Array(vec![patch_tool("parent.txt"), launch]),
            true,
        ),
    )
    .await;
    message(
        &fixture.child,
        "input",
        "user",
        1,
        r#"{"text":"Child task","time":{"created":1,"consumed":1}}"#,
    )
    .await;
    message(
        &fixture.child,
        "launch",
        "assistant",
        2,
        &assistant(JsonValue::Array(vec![patch_tool("child.txt")]), true),
    )
    .await;
    message(
        &fixture.child,
        "next",
        "user",
        3,
        r#"{"text":"Another task","time":{"created":3,"consumed":3}}"#,
    )
    .await;
    message(
        &fixture.child,
        "unclaimed",
        "assistant",
        4,
        &assistant(JsonValue::Array(vec![patch_tool("not-claimed.txt")]), true),
    )
    .await;
    let send = parse_json(&format!(r#"{{"type":"tool","id":"send_call","name":"subagent_control","state":{{"status":"completed","input":{{}},"content":[],"structured":{{"action":"send","task":{{"sessionID":"{}"}}}}}},"time":{{"created":1,"completed":2}}}}"#, fixture.child)).unwrap();
    message(
        &fixture.root,
        "send",
        "assistant",
        3,
        &assistant(JsonValue::Array(vec![send]), true),
    )
    .await;
    let send_id = ycoding_core::session::orchestration::send_message_id(
        &fixture.root,
        &format!("msg_{}_send", fixture.root),
        "send_call",
    );
    let child = fixture.child.clone();
    let send = tables::Message {
        id: send_id.as_lossless().clone(),
        session_id: child.as_str().into(),
        type_: "user".into(),
        seq: 5,
        time_created: 5,
        time_updated: 5,
        data: parse_json(r#"{"text":"Send","time":{"created":5,"consumed":5}}"#).unwrap(),
    };
    world()
        .store
        .submit(move |tx| tables::MessageTable::insert(tx, &send))
        .unwrap()
        .await
        .unwrap();
    message(
        &fixture.child,
        "send",
        "assistant",
        6,
        &assistant(JsonValue::Array(vec![patch_tool("send.txt")]), true),
    )
    .await;
    let answer = parse_json(&format!(r#"{{"type":"tool","id":"answer_call","name":"subagent_control","state":{{"status":"completed","input":{{"questionID":"q_one"}},"content":[],"structured":{{"action":"answer","task":{{"sessionID":"{}"}}}}}},"time":{{"created":1,"completed":2}}}}"#, fixture.child)).unwrap();
    message(
        &fixture.root,
        "answer",
        "assistant",
        4,
        &assistant(JsonValue::Array(vec![answer]), true),
    )
    .await;
    message(&fixture.child, "answer", "synthetic", 7, r#"{"text":"Answer","metadata":{"kind":"answer","questionID":"q_one"},"time":{"created":7}}"#).await;
    message(
        &fixture.child,
        "answer_patch",
        "assistant",
        8,
        &assistant(JsonValue::Array(vec![patch_tool("answer.txt")]), true),
    )
    .await;
    let groups: v5::SessionCapturedChangesListResult = harness
        .ask(
            NAMES[9],
            session_scope(&fixture.root),
            v5::SessionCapturedChangesListRequest {
                payload: v5::SessionCapturedChangesListRequestPayload { cursor: None },
            },
        )
        .await;
    assert_eq!(
        groups
            .data
            .items
            .iter()
            .map(|group| units(&group.path))
            .collect::<Vec<_>>(),
        ["parent.txt", "child.txt", "send.txt", "answer.txt"]
    );
    assert!(groups.data.items.iter().all(|group| group.additions == 1
        && group.deletions == 0
        && group.status == 1
        && units(&group.placement_message_id) == format!("msg_{}_answer", fixture.root)));
    let many = (0..101)
        .map(|index| patch_tool(&format!("file{index}.txt")))
        .collect();
    message(
        &fixture.root,
        "many",
        "assistant",
        5,
        &assistant(JsonValue::Array(many), true),
    )
    .await;
    let page: v5::SessionCapturedChangesListResult = harness
        .ask(
            NAMES[9],
            session_scope(&fixture.root),
            v5::SessionCapturedChangesListRequest {
                payload: v5::SessionCapturedChangesListRequestPayload { cursor: None },
            },
        )
        .await;
    assert_eq!(page.data.items.len(), 100);
    let cursor = page.cursor.unwrap().next.unwrap();
    let next: v5::SessionCapturedChangesListResult = harness
        .ask(
            NAMES[9],
            session_scope(&fixture.root),
            v5::SessionCapturedChangesListRequest {
                payload: v5::SessionCapturedChangesListRequestPayload {
                    cursor: Some(cursor.clone()),
                },
            },
        )
        .await;
    assert_eq!(next.data.items.len(), 5);
    assert!(next.cursor.is_none());
    message(
        &fixture.root,
        "changed",
        "assistant",
        6,
        &assistant(JsonValue::Array(vec![patch_tool("changed.txt")]), true),
    )
    .await;
    harness
        .refuse(
            NAMES[9],
            session_scope(&fixture.root),
            v5::SessionCapturedChangesListRequest {
                payload: v5::SessionCapturedChangesListRequestPayload {
                    cursor: Some(cursor),
                },
            },
            1,
        )
        .await;
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn active_family_summaries_are_sanitized_and_status_projects_roots() {
    let fixture = Fixture::new().await;
    let mut harness = Harness::new(fixture.environment(true)).await;
    activate(&fixture.child).await;
    for (index, name, input, room, expected) in [
        (
            1,
            "read",
            r#"{"path":"/private/path/code.ts"}"#,
            1,
            "Reading code.ts",
        ),
        (
            2,
            "grep",
            r#"{"query":"api_key synthetic-private"}"#,
            1,
            "Searching",
        ),
        (
            3,
            "webfetch",
            r#"{"url":"https://person:password@example.invalid/private?q=secret"}"#,
            1,
            "Fetching example.invalid",
        ),
        (
            4,
            "shell",
            r#"{"command":"bun test ./test"}"#,
            2,
            "Running bun test ./test",
        ),
        (5, "subagent", "{}", 3, "Dispatching a subagent"),
        (
            6,
            "patch",
            r#"{"patchText":"*** Update File: /private/path/code.ts\n+safe"}"#,
            4,
            "Editing code.ts",
        ),
    ] {
        let tool = parse_json(&format!(r#"{{"type":"tool","id":"call_{index}","name":"{name}","state":{{"status":"running","input":{input},"structured":{{}},"content":[]}},"time":{{"created":1}}}}"#)).unwrap();
        message(
            &fixture.child,
            &format!("live_{index}"),
            "assistant",
            index + 1,
            &assistant(JsonValue::Array(vec![tool]), false),
        )
        .await;
        let activity: v5::SessionFamilyActivityResult = harness
            .ask(
                NAMES[10],
                session_scope(&fixture.root),
                v5::SessionFamilyActivityRequest {
                    payload: v5::SessionFamilyActivityRequestPayload {
                        session_i_ds: v5::SessionFamilyActivityRequestPayloadSessionIDs {
                            items: vec![text(&fixture.child)],
                        },
                    },
                },
            )
            .await;
        assert!(!activity.data.items[0].executing);
        let child = &activity.data.items[1];
        assert!(child.executing);
        let activity = child.activity.as_ref().unwrap();
        assert_eq!(activity.room, room);
        assert_eq!(units(&activity.text), expected);
    }
    let status: v5::SessionStatusResult = harness
        .ask(NAMES[8], machine(), v5::SessionStatusRequest {})
        .await;
    assert!(
        status
            .running
            .items
            .iter()
            .any(|id| units(id) == fixture.root)
    );
    assert!(
        !status
            .running
            .items
            .iter()
            .any(|id| units(id) == fixture.child)
    );
    stop(&fixture.child).await;
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn root_only_family_activity_crosses_the_real_connector_socket() {
    let fixture = Fixture::new().await;
    let mut harness = Harness::new(fixture.environment(true)).await;
    let activity: v5::SessionFamilyActivityResult = harness
        .ask(
            NAMES[10],
            session_scope(&fixture.root),
            v5::SessionFamilyActivityRequest {
                payload: v5::SessionFamilyActivityRequestPayload {
                    session_i_ds: v5::SessionFamilyActivityRequestPayloadSessionIDs {
                        items: vec![],
                    },
                },
            },
        )
        .await;
    assert_eq!(activity.data.items.len(), 1);
    assert_eq!(units(&activity.data.items[0].session_id), fixture.root);
    assert!(!activity.data.items[0].executing);
    assert!(activity.data.items[0].activity.is_none());
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn remote_family_selections_beyond_fifteen_members_are_refused_before_member_reads() {
    let fixture = Fixture::new().await;
    let mut harness = Harness::new(fixture.environment(true)).await;
    let members: Vec<_> = (0..16)
        .map(|index| text(&format!("{}_member{index}", fixture.root)))
        .collect();
    harness
        .refuse(
            NAMES[10],
            session_scope(&fixture.root),
            v5::SessionFamilyActivityRequest {
                payload: v5::SessionFamilyActivityRequestPayload {
                    session_i_ds: v5::SessionFamilyActivityRequestPayloadSessionIDs {
                        items: members.clone(),
                    },
                },
            },
            1,
        )
        .await;
    harness
        .refuse(
            NAMES[13],
            session_scope(&fixture.root),
            v5::SessionTeamEconomicsRequest {
                payload: v5::SessionTeamEconomicsRequestPayload {
                    session_i_ds: v5::SessionTeamEconomicsRequestPayloadSessionIDs {
                        items: members,
                    },
                },
            },
            1,
        )
        .await;
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn command_auth_cancels_and_expired_oauth_attempts_cannot_be_polled() {
    let mut fixture = Fixture::new().await;
    let id = fixture.integration.clone();
    fixture.registrations.push(
        fixture
            .registry
            .transform(move |draft| {
                draft.method(
                    id.as_str().into(),
                    ycoding_core::ycoding_schema::integration::Method::Command(
                        ycoding_core::ycoding_schema::integration::CommandMethod {
                            id: ycoding_core::ycoding_schema::integration::MethodId::new("command")
                                .unwrap(),
                            label: "Command".into(),
                            command: vec!["/bin/sh".into(), "-c".into(), "sleep 30".into()],
                        },
                    ),
                )
            })
            .unwrap(),
    );
    let implementation = integration::OAuthImplementation {
        integration: fixture.integration.as_str().into(),
        method: ycoding_core::ycoding_schema::integration::OAuthMethod {
            id: ycoding_core::ycoding_schema::integration::MethodId::new("expired").unwrap(),
            label: "Expired".into(),
            prompts: None,
            remote: Some(true),
        },
        authorize: Arc::new(|_, _| {
            Box::pin(async {
                Ok(integration::Authorization::automatic(
                    "https://auth.invalid".into(),
                    "Sign in".into(),
                    Box::pin(std::future::pending()),
                    None,
                    Some(0),
                ))
            })
        }),
        refresh: None,
        revoke: None,
        label: None,
    };
    fixture.registrations.push(
        fixture
            .registry
            .transform(move |draft| draft.oauth(implementation.clone()))
            .unwrap(),
    );
    let mut harness = Harness::new(fixture.environment(true)).await;
    let command: v5::ProviderAuthBeginResult = harness
        .ask(NAMES[2], global(), auth_begin(&fixture, "command"))
        .await;
    assert_eq!(command.data.r#type, 2);
    assert!(command.data.url.is_none());
    let status: v5::ProviderAuthStatusResult = harness
        .ask(
            NAMES[3],
            global(),
            auth_status(&fixture, &command.data.attempt_id),
        )
        .await;
    assert_eq!(status.data.status, 1);
    assert!(status.data.message.is_none());
    harness
        .refuse(
            NAMES[4],
            global(),
            v5::ProviderAuthCompleteRequest {
                payload: v5::ProviderAuthCompleteRequestPayload {
                    target: target(&fixture.root),
                    integration_id: text(&fixture.integration),
                    attempt_id: command.data.attempt_id.clone(),
                    code: text("finish"),
                },
            },
            1,
        )
        .await;
    let _: v5::ProviderAuthCancelResult = harness
        .ask(
            NAMES[5],
            global(),
            v5::ProviderAuthCancelRequest {
                payload: v5::ProviderAuthCancelRequestPayload {
                    target: target(&fixture.root),
                    integration_id: text(&fixture.integration),
                    attempt_id: command.data.attempt_id,
                },
            },
        )
        .await;
    let expired: v5::ProviderAuthBeginResult = harness
        .ask(NAMES[2], global(), auth_begin(&fixture, "expired"))
        .await;
    harness
        .refuse(
            NAMES[3],
            global(),
            auth_status(&fixture, &expired.data.attempt_id),
            1,
        )
        .await;
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn uncertain_auth_begin_keeps_its_reservation_without_replaying_provider_work() {
    let mut fixture = Fixture::new().await;
    let calls = fixture.calls.clone();
    let implementation = integration::OAuthImplementation {
        integration: fixture.integration.as_str().into(),
        method: ycoding_core::ycoding_schema::integration::OAuthMethod {
            id: ycoding_core::ycoding_schema::integration::MethodId::new("unknown").unwrap(),
            label: "Unknown".into(),
            prompts: None,
            remote: Some(true),
        },
        authorize: Arc::new(move |_, _| {
            calls.fetch_add(1, Ordering::AcqRel);
            Box::pin(async { Err(ycoding_core::resources::credential::Error::UnknownOutcome) })
        }),
        refresh: None,
        revoke: None,
        label: None,
    };
    fixture.registrations.push(
        fixture
            .registry
            .transform(move |draft| draft.oauth(implementation.clone()))
            .unwrap(),
    );
    let mut harness = Harness::new(fixture.environment(true)).await;
    for _ in 0..32 {
        harness
            .refuse(NAMES[2], global(), auth_begin(&fixture, "unknown"), 11)
            .await;
    }
    assert_eq!(fixture.calls.load(Ordering::Acquire), 32);
    harness
        .refuse(NAMES[2], global(), auth_begin(&fixture, "unknown"), 1)
        .await;
    assert_eq!(fixture.calls.load(Ordering::Acquire), 32);
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn status_separates_pending_attention_and_failed_roots() {
    let fixture = Fixture::new().await;
    let mut harness = Harness::new(fixture.environment(true)).await;
    activate(&fixture.child).await;
    let child = session::Id::new(fixture.child.as_str()).unwrap();
    let permissions = world()
        .core
        .locations
        .session(&child)
        .unwrap()
        .1
        .permissions
        .clone();
    let id =
        ycoding_core::ycoding_schema::permission::Id::new(format!("per_{}", fixture.root)).unwrap();
    let admission = permissions
        .ask(
            ycoding_core::ycoding_schema::permission::Request {
                id: id.clone(),
                session_id: child.clone(),
                action: "shell".into(),
                resources: vec!["safe".into()],
                save: None,
                metadata: None,
                source: None,
                escalation: None,
                coordination_escalation: None,
                root_session_id: None,
                created: None,
            },
            None,
        )
        .unwrap();
    assert!(admission.wait.is_some());
    let btw = format!("{}_pending", fixture.root);
    let _: v5::SessionSideChatCreateResult = harness
        .ask(
            NAMES[11],
            session_scope(&fixture.other),
            v5::SessionSideChatCreateRequest {
                payload: v5::SessionSideChatCreateRequestPayload { id: text(&btw) },
            },
        )
        .await;
    let failed = format!("{}_failed", fixture.root);
    create(&failed, &fixture.project, &fixture.directory, None, "build").await;
    world().core.sessions.publish(tables::NewEvent { id: format!("evt_failure_{failed}").into(), aggregate_id: failed.as_str().into(), created: remote_derived_support::now(), type_: "session.execution.failed.1".into(), data: parse_json(&format!(r#"{{"sessionID":"{failed}","error":{{"type":"unknown","message":"Synthetic failure"}}}}"#)).unwrap() }).await.unwrap();
    let status: v5::SessionStatusResult = harness
        .ask(NAMES[8], machine(), v5::SessionStatusRequest {})
        .await;
    assert!(
        status
            .running
            .items
            .iter()
            .any(|id| units(id) == fixture.root)
    );
    assert!(
        status
            .attention
            .items
            .iter()
            .any(|id| units(id) == fixture.root)
    );
    assert!(status.attention.items.iter().any(|id| units(id) == failed));
    assert!(
        status
            .outstanding
            .as_ref()
            .unwrap()
            .items
            .iter()
            .any(|id| units(id) == fixture.other)
    );
    assert!(
        status
            .failed
            .as_ref()
            .unwrap()
            .items
            .iter()
            .any(|id| units(id) == failed)
    );
    assert!(
        !status
            .failed
            .as_ref()
            .unwrap()
            .items
            .iter()
            .any(|id| units(id) == fixture.root)
    );
    permissions.cancel(&id);
    stop(&fixture.child).await;
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn status_reports_loss_only_roots_and_preserves_inactive_pending_attention() {
    let fixture = Fixture::new().await;
    let failed = format!("{}_lost_failed", fixture.root);
    create(&failed, &fixture.project, &fixture.directory, None, "build").await;
    world()
        .core
        .sessions
        .publish(tables::NewEvent {
            id: format!("evt_failure_{failed}").into(),
            aggregate_id: failed.as_str().into(),
            created: remote_derived_support::now(),
            type_: "session.execution.failed.1".into(),
            data: parse_json(&format!(
                r#"{{"sessionID":"{failed}","error":{{"type":"unknown","message":"Synthetic failure"}}}}"#
            ))
            .unwrap(),
        })
        .await
        .unwrap();
    for owner in [&fixture.child, &fixture.other, &failed] {
        let row = Shell {
            id: format!("shl_derived_{owner}").into(),
            session_id: Some(owner.as_str().into()),
            pid: 1,
            process_started: None,
            owner_pid: 1,
            owner_started: "Mon Jan  1 00:00:00 2024".into(),
            notice_pending: 1,
            time_created: 1,
            time_lost: Some(2),
            start_seq: -1,
        };
        world()
            .store
            .submit(move |tx| ShellTable::insert(tx, &row))
            .unwrap()
            .await
            .unwrap();
    }
    let location = world()
        .core
        .locations
        .session(&session::Id::new(fixture.other.as_str()).unwrap())
        .unwrap()
        .1;
    let request = form::Info::decode(
        &parse_json(&format!(
            r#"{{"id":"frm_{}","sessionID":"{}","title":"Lost with request","fields":[{{"key":"approve","type":"boolean"}}]}}"#,
            fixture.other, fixture.other
        ))
        .unwrap(),
    )
    .unwrap();
    location.forms.create(request.clone()).unwrap();
    let mut harness = Harness::new(fixture.environment(true)).await;
    let status: v5::SessionStatusResult = harness
        .ask(NAMES[8], machine(), v5::SessionStatusRequest {})
        .await;
    for id in [&fixture.root, &fixture.other, &failed] {
        assert!(status.attention.items.iter().any(|item| units(item) == *id));
        assert!(!status.running.items.iter().any(|item| units(item) == *id));
        assert!(status.outstanding.as_ref().is_none_or(|outstanding| {
            !outstanding.items.iter().any(|item| units(item) == *id)
        }));
        assert!(
            status
                .failed
                .as_ref()
                .is_none_or(|failed| !failed.items.iter().any(|item| units(item) == *id))
        );
    }
    let lost = &status.lost.as_ref().unwrap().items;
    assert!(lost.iter().any(|item| units(item) == fixture.root));
    assert!(lost.iter().any(|item| units(item) == failed));
    assert!(!lost.iter().any(|item| units(item) == fixture.child));
    assert!(!lost.iter().any(|item| units(item) == fixture.other));
    location.forms.cancel(&request.id).unwrap();
    let cleared: v5::SessionStatusResult = harness
        .ask(NAMES[8], machine(), v5::SessionStatusRequest {})
        .await;
    assert!(
        cleared
            .lost
            .as_ref()
            .unwrap()
            .items
            .iter()
            .any(|item| units(item) == fixture.other)
    );
    for owner in [&fixture.child, &fixture.other, &failed] {
        let key = tuple_key(&[KeyPart::String(&format!("shl_derived_{owner}").into())]);
        world()
            .store
            .submit(move |tx| tx.delete::<ShellTable>(&key))
            .unwrap()
            .await
            .unwrap();
    }
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn provider_auth_refresh_crosses_the_real_connector_and_reports_the_refresh_outcome_for_a_named_profile()
 {
    let fixture = Fixture::new().await;
    let mut harness = Harness::new(fixture.environment(true)).await;
    let refresh = |integration: &str, label: &str| v5::ProviderAuthRefreshRequest {
        payload: v5::ProviderAuthRefreshRequestPayload {
            target: target(&fixture.root),
            integration_id: text(integration),
            label: text(label),
        },
    };
    harness
        .refuse(
            "provider.auth.refresh",
            global(),
            refresh(&fixture.integration, "Work"),
            1,
        )
        .await;
    let stored: v5::ProviderAuthKeyResult = harness
        .ask(
            NAMES[1],
            global(),
            v5::ProviderAuthKeyRequest {
                payload: v5::ProviderAuthKeyRequestPayload {
                    target: target(&fixture.root),
                    integration_id: text(&fixture.integration),
                    label: text("Work"),
                    key: text("synthetic-key-secret"),
                },
            },
        )
        .await;
    assert_eq!(stored.data.status, 1);
    let result: v5::ProviderAuthRefreshResult = harness
        .ask(
            "provider.auth.refresh",
            global(),
            refresh(&fixture.integration, "Work"),
        )
        .await;
    let Some(v5::provider_auth_refresh_result_data::Kind::Value2(failed)) = &result.data.kind
    else {
        panic!("a key profile cannot be refreshed")
    };
    assert_eq!(failed.status, 1);
    assert_eq!(
        units(&failed.message),
        "API keys do not refresh; replace the key instead"
    );
    no_private(&result.encode_to_vec());
    for request in [
        refresh(&fixture.integration, "Missing"),
        refresh("not-offered", "Work"),
    ] {
        harness
            .refuse("provider.auth.refresh", global(), request, 1)
            .await;
    }
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn provider_auth_list_reports_exact_profile_kinds_statuses_and_bounded_refresh_messages_without_leaks()
 {
    use ycoding_core::{
        resources::{
            auth::integration::{Authorization, OAuthImplementation},
            credential,
        },
        ycoding_schema::{
            credential as credential_schema, integration as integration_schema,
            schema::NonNegativeInt,
        },
        ycoding_store::resources::Secret,
    };
    use ycoding_protocol::domain_json::{self, Domain};

    const RAW_FAILURE: &str = concat!(
        "  token\r\nrevoked\x00by\x1bissuer ",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
    );
    fn field<'a>(entries: &'a [(Vec<u16>, Domain)], name: &str) -> Option<&'a Domain> {
        let key: Vec<u16> = name.encode_utf16().collect();
        entries
            .iter()
            .find(|(candidate, _)| *candidate == key)
            .map(|(_, value)| value)
    }
    fn domain_text(value: &Domain) -> String {
        match value {
            Domain::Text(units) => String::from_utf16(units).unwrap(),
            other => panic!("expected domain text, got {other:?}"),
        }
    }

    let mut fixture = Fixture::new().await;
    let register_oauth =
        |fixture: &mut Fixture, method: &str, expires: i64, failure: Option<&'static str>| {
            let method_id = method.to_owned();
            let mut implementation = OAuthImplementation {
                integration: fixture.integration.clone().into(),
                method: integration_schema::OAuthMethod {
                    id: integration_schema::MethodId::new(method).unwrap(),
                    label: method.into(),
                    prompts: None,
                    remote: Some(true),
                },
                authorize: Arc::new(move |_, _| {
                    let method = method_id.clone();
                    Box::pin(async move {
                        Ok(Authorization::code(
                            "https://auth.invalid/authorize".into(),
                            "Use the provider link".into(),
                            Arc::new(move |code| {
                                assert_eq!(code, "finish");
                                let method = method.clone();
                                Box::pin(async move {
                                    Ok(Secret::new(
                                        credential_schema::Value::OAuth(credential_schema::OAuth {
                                            method_id: integration_schema::MethodId::new(method)
                                                .unwrap(),
                                            access: "synthetic-access-secret".into(),
                                            refresh: "synthetic-refresh-secret".into(),
                                            expires: NonNegativeInt::new(expires).unwrap(),
                                            metadata: None,
                                        })
                                        .encode(),
                                    )
                                    .unwrap())
                                })
                            }),
                        ))
                    })
                }),
                refresh: None,
                revoke: None,
                label: None,
            };
            if let Some(message) = failure {
                implementation.refresh = Some(Arc::new(move |_| {
                    Box::pin(async move { Err(credential::Error::ClaudeAgent(message)) })
                }));
            }
            fixture.registrations.push(
                fixture
                    .registry
                    .transform(move |draft| draft.oauth(implementation.clone()))
                    .unwrap(),
            );
        };
    register_oauth(&mut fixture, "expired-oauth", 1, None);
    register_oauth(
        &mut fixture,
        "refresh-fail-oauth",
        9_000_000_000_000,
        Some(RAW_FAILURE),
    );
    register_oauth(
        &mut fixture,
        "blank-fail-oauth",
        9_000_000_000_000,
        Some(" \r\n\t\x00\x1b "),
    );

    let mut harness = Harness::new(fixture.environment(true)).await;
    let stored: v5::ProviderAuthKeyResult = harness
        .ask(
            NAMES[1],
            global(),
            v5::ProviderAuthKeyRequest {
                payload: v5::ProviderAuthKeyRequestPayload {
                    target: target(&fixture.root),
                    integration_id: text(&fixture.integration),
                    label: text("KeyWork"),
                    key: text("synthetic-key-secret"),
                },
            },
        )
        .await;
    assert_eq!(stored.data.status, 1);

    for (method, label) in [
        ("code", "OAuthLive"),
        ("expired-oauth", "OAuthExpired"),
        ("refresh-fail-oauth", "OAuthRefreshFail"),
        ("blank-fail-oauth", "OAuthBlankFail"),
    ] {
        let begin: v5::ProviderAuthBeginResult = harness
            .ask(
                NAMES[2],
                global(),
                v5::ProviderAuthBeginRequest {
                    payload: v5::ProviderAuthBeginRequestPayload {
                        target: target(&fixture.root),
                        integration_id: text(&fixture.integration),
                        method_id: text(method),
                        label: text(label),
                        inputs: v5::ProviderAuthBeginRequestPayloadInputs { entries: vec![] },
                    },
                },
            )
            .await;
        let complete: v5::ProviderAuthCompleteResult = harness
            .ask(
                NAMES[4],
                global(),
                v5::ProviderAuthCompleteRequest {
                    payload: v5::ProviderAuthCompleteRequestPayload {
                        target: target(&fixture.root),
                        integration_id: text(&fixture.integration),
                        attempt_id: begin.data.attempt_id,
                        code: text("finish"),
                    },
                },
            )
            .await;
        assert_eq!(complete.data.status, 1);
    }

    let expected_message = format!("token revoked by issuer {}", "x".repeat(2024));
    assert_eq!(expected_message.encode_utf16().count(), 2048);

    let failed_refresh: v5::ProviderAuthRefreshResult = harness
        .ask(
            "provider.auth.refresh",
            global(),
            v5::ProviderAuthRefreshRequest {
                payload: v5::ProviderAuthRefreshRequestPayload {
                    target: target(&fixture.root),
                    integration_id: text(&fixture.integration),
                    label: text("OAuthRefreshFail"),
                },
            },
        )
        .await;
    let Some(v5::provider_auth_refresh_result_data::Kind::Value2(failed)) =
        &failed_refresh.data.kind
    else {
        panic!("expected failed refresh for OAuthRefreshFail");
    };
    assert_eq!(units(&failed.message), expected_message);

    let blank_refresh: v5::ProviderAuthRefreshResult = harness
        .ask(
            "provider.auth.refresh",
            global(),
            v5::ProviderAuthRefreshRequest {
                payload: v5::ProviderAuthRefreshRequestPayload {
                    target: target(&fixture.root),
                    integration_id: text(&fixture.integration),
                    label: text("OAuthBlankFail"),
                },
            },
        )
        .await;
    assert!(matches!(
        blank_refresh.data.kind,
        Some(v5::provider_auth_refresh_result_data::Kind::Value2(_))
    ));

    let listed: v5::ProviderAuthListResult = harness
        .ask(
            NAMES[0],
            global(),
            v5::ProviderAuthListRequest {
                payload: v5::ProviderAuthListRequestPayload {
                    target: target(&fixture.root),
                },
            },
        )
        .await;
    let bytes = listed.encode_to_vec();
    no_private(&bytes);
    assert!(!bytes.windows(4).any(|window| window == b"crd_"));
    assert!(!bytes.windows(9).any(|window| window == b"SYNTH_KEY"));

    let domain = domain_json::decode(&v5::ProviderAuthListResult::full_name(), &bytes).unwrap();
    let Domain::Object(root) = &domain else {
        panic!("expected result object");
    };
    let Some(Domain::List(integrations)) = field(root, "data") else {
        panic!("expected data list");
    };
    assert_eq!(integrations.len(), 1);
    let Domain::Object(item) = &integrations[0] else {
        panic!("expected integration object");
    };
    let Some(Domain::List(profiles)) = field(item, "profiles") else {
        panic!("expected profiles list");
    };
    assert_eq!(profiles.len(), 5);

    let allowed_keys: BTreeSet<&str> = ["name", "active", "kind", "status", "message"]
        .into_iter()
        .collect();
    let mut observed = std::collections::BTreeMap::new();
    for profile in profiles {
        let Domain::Object(entries) = profile else {
            panic!("expected profile object");
        };
        for (raw_key, _) in entries {
            let key = String::from_utf16(raw_key).unwrap();
            assert!(
                allowed_keys.contains(key.as_str()),
                "unexpected profile key: {key}"
            );
        }
        let name = domain_text(field(entries, "name").expect("profile.name"));
        let active = match field(entries, "active") {
            Some(Domain::Bool(active)) => *active,
            other => panic!("expected bool active for {name}, got {other:?}"),
        };
        let kind = field(entries, "kind").map(domain_text);
        let status = field(entries, "status").map(domain_text);
        let message = field(entries, "message").map(domain_text);
        if let Some(message) = &message {
            assert!(message.encode_utf16().count() <= 2048);
            assert!(
                !message
                    .encode_utf16()
                    .any(|unit| unit <= 0x1f || (0x7f..=0x9f).contains(&unit))
            );
        }
        observed.insert(name, (active, kind, status, message));
    }

    assert_eq!(
        observed.get("KeyWork"),
        Some(&(
            false,
            Some("key".to_owned()),
            Some("connected".to_owned()),
            None,
        ))
    );
    assert_eq!(
        observed.get("OAuthLive"),
        Some(&(
            false,
            Some("oauth".to_owned()),
            Some("connected".to_owned()),
            None,
        ))
    );
    assert_eq!(
        observed.get("OAuthExpired"),
        Some(&(
            false,
            Some("oauth".to_owned()),
            Some("expired".to_owned()),
            None,
        ))
    );
    assert_eq!(
        observed.get("OAuthRefreshFail"),
        Some(&(
            false,
            Some("oauth".to_owned()),
            Some("refresh_failed".to_owned()),
            Some(expected_message),
        ))
    );
    assert_eq!(
        observed.get("OAuthBlankFail"),
        Some(&(
            true,
            Some("oauth".to_owned()),
            Some("refresh_failed".to_owned()),
            None,
        ))
    );

    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn dots_computer_operations_are_served_to_relay_callers_and_reach_the_service_boundary() {
    let fixture = Fixture::new().await;
    let mut harness = Harness::new(fixture.environment(true)).await;
    let requests = [
        (
            "dots.attach",
            v5::DotsAttachRequest {
                payload: v5::DotsComputerAttach {
                    replace_others: false,
                    expected_target: None,
                },
            }
            .encode_to_vec(),
        ),
        (
            "dots.detach",
            v5::DotsDetachRequest {
                payload: v5::DotsComputerDetach {
                    expected_target: None,
                },
            }
            .encode_to_vec(),
        ),
        (
            "dots.remove",
            v5::DotsRemoveRequest {
                payload: v5::DotsComputerRemove {
                    expected_target: None,
                },
            }
            .encode_to_vec(),
        ),
    ];
    for (name, payload) in requests {
        let outcome = harness.payload(name, machine(), payload).await;
        assert!(
            operation(name).error_types.contains(&outcome.type_name),
            "{name} answered {}",
            outcome.type_name
        );
        if outcome.type_name == v5::ConnectorError::full_name() {
            let error = decode_strict::<v5::ConnectorError>(&outcome.payload).unwrap();
            assert!(
                ![3, 12, 14].contains(&error.code),
                "{name} was refused by the role or scope gate with code {}",
                error.code
            );
        }
    }
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn workspace_order_preserves_collation_and_rechecks_directories() {
    let fixture = Fixture::new().await;
    let mut harness = Harness::new(fixture.environment(true)).await;
    let extra = fixture.path.join("Zulu");
    std::fs::create_dir(&extra).unwrap();
    create(
        &format!("{}_extra", fixture.root),
        &fixture.project,
        extra.to_str().unwrap(),
        None,
        "build",
    )
    .await;
    let mut list = async |sessions_only| {
        let result: v5::WorkspaceListResult = harness
            .ask(
                NAMES[6],
                machine(),
                v5::WorkspaceListRequest {
                    payload: v5::WorkspaceListRequestPayload {
                        sessions_only: Some(sessions_only),
                    },
                },
            )
            .await;
        result
            .data
            .items
            .into_iter()
            .filter(|entry| units(&entry.project_id) == fixture.project)
            .map(|entry| units(&entry.directory))
            .collect::<Vec<_>>()
    };
    let paths = [
        fixture.directory.as_str(),
        fixture.child_directory.as_str(),
        extra.to_str().unwrap(),
    ];
    for (sessions_only, after_removal) in [(false, &paths[..2]), (true, &paths[..])] {
        assert_eq!(list(sessions_only).await, paths);
        std::fs::remove_dir(&extra).unwrap();
        assert_eq!(list(sessions_only).await, after_removal);
        std::fs::create_dir(&extra).unwrap();
        assert_eq!(list(sessions_only).await, paths);
    }
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn family_shell_list_rechecks_live_owners_after_platform_resolution() {
    let fixture = Fixture::new().await;
    let job = remote_derived_support::owned_shell(
        &fixture.child_platform,
        Some(&fixture.child),
        "sleep 30",
    )
    .await;
    let mut environment = fixture.environment(true);
    let core = Arc::get_mut(&mut environment)
        .unwrap()
        .services
        .core
        .as_mut()
        .unwrap();
    let resolve = core.platform.take().unwrap();
    let directory = fixture.child_directory.clone();
    let child = fixture.child.clone();
    core.platform = Some(Arc::new(move |location| {
        if location.directory.as_lossless().as_str() == Some(directory.as_str()) {
            let id = child.clone();
            world()
                .store
                .submit(move |tx| {
                    let mut row = tx
                        .get::<tables::SessionTable>(&tuple_key(&[KeyPart::String(&id.into())]))?
                        .unwrap();
                    row.parent_id = None;
                    tx.put::<tables::SessionTable>(&row)
                })
                .unwrap()
                .wait()
                .unwrap();
        }
        resolve(location)
    }));
    let mut harness = Harness::new(environment).await;
    let list: v5::SessionTeamShellListResult = harness
        .ask(
            NAMES[14],
            session_scope(&fixture.root),
            v5::SessionTeamShellListRequest { additions: None },
        )
        .await;
    assert!(list.data.items.is_empty() && !list.truncated);
    assert_eq!(
        fixture
            .child_platform
            .shell
            .get(&job.id)
            .await
            .unwrap()
            .status,
        shell::Status::Running
    );
    harness.close().await;
    fixture.close().await;
}

fn raw_shell_id(shell: &shell::Info) -> String {
    let JsonValue::String(id) = shell.id.encode() else {
        unreachable!()
    };
    id.as_str().unwrap().to_owned()
}

fn shell_kill(shell: &shell::Info) -> v5::SessionTeamShellKillRequest {
    v5::SessionTeamShellKillRequest {
        payload: v5::SessionTeamShellKillRequestPayload {
            shell_id: text(&raw_shell_id(shell)),
        },
    }
}

async fn listed_owners(harness: &mut Harness, root: &str) -> (BTreeSet<String>, bool) {
    let list: v5::SessionTeamShellListResult = harness
        .ask(
            NAMES[14],
            session_scope(root),
            v5::SessionTeamShellListRequest { additions: None },
        )
        .await;
    (
        list.data
            .items
            .iter()
            .map(|item| units(&item.owner_id))
            .collect(),
        list.truncated,
    )
}

struct Listed {
    running: BTreeSet<String>,
    rows: usize,
    truncated: bool,
    running_truncated: Option<bool>,
}

async fn listed_commands(harness: &mut Harness, root: &str, additions: Option<bool>) -> Listed {
    let list: v5::SessionTeamShellListResult = harness
        .ask(
            NAMES[14],
            session_scope(root),
            v5::SessionTeamShellListRequest { additions },
        )
        .await;
    Listed {
        running: list
            .data
            .items
            .iter()
            .filter(|item| units(&item.status) == "running")
            .map(|item| units(&item.id))
            .collect(),
        rows: list.data.items.len(),
        truncated: list.truncated,
        running_truncated: list.running_truncated,
    }
}

#[compio::test]
async fn fifty_running_commands_are_all_listed_whatever_finished_ones_surround_them() {
    #[derive(Clone, Copy)]
    enum Order {
        FinishedFirst,
        FinishedLast,
        Alternating,
    }
    for order in [
        Order::FinishedFirst,
        Order::FinishedLast,
        Order::Alternating,
    ] {
        let finished = |index: usize| match order {
            Order::FinishedFirst => index < 25,
            Order::FinishedLast => index >= 50,
            Order::Alternating => index % 3 == 1,
        };
        let fixture = Fixture::new().await;
        let mut harness = Harness::new(fixture.environment(true)).await;
        let mut running = BTreeSet::new();
        for index in 0..75 {
            let done = finished(index);
            let job = remote_derived_support::owned_shell(
                &fixture.child_platform,
                Some(&fixture.child),
                if done { "true" } else { "sleep 60" },
            )
            .await;
            if done {
                ycoding_core::exec::timeout(
                    connector_support::WAIT,
                    fixture.child_platform.shell.wait(&job.id),
                )
                .await
                .unwrap()
                .unwrap();
            } else {
                running.insert(raw_shell_id(&job));
            }
        }
        let listed = listed_commands(&mut harness, &fixture.root, Some(true)).await;
        assert_eq!(listed.running, running);
        assert_eq!(listed.running.len(), 50);
        assert_eq!(listed.rows, 50);
        assert!(listed.truncated);
        assert_eq!(listed.running_truncated, Some(false));
        remote_derived_support::owned_shell(
            &fixture.child_platform,
            Some(&fixture.child),
            "sleep 60",
        )
        .await;
        let over = listed_commands(&mut harness, &fixture.root, Some(true)).await;
        assert_eq!((over.running.len(), over.rows), (50, 50));
        assert!(over.truncated);
        assert_eq!(over.running_truncated, Some(true));
        let unasked = listed_commands(&mut harness, &fixture.root, None).await;
        assert_eq!(unasked.running_truncated, None);
        assert!(unasked.truncated);
        harness.close().await;
        fixture.close().await;
    }
}

#[compio::test]
async fn a_member_whose_commands_cannot_be_read_leaves_the_running_list_incomplete() {
    let fixture = Fixture::new().await;
    remote_derived_support::owned_shell(&fixture.platform, Some(&fixture.root), "sleep 60").await;
    let mut environment = fixture.environment(true);
    let core = Arc::get_mut(&mut environment)
        .unwrap()
        .services
        .core
        .as_mut()
        .unwrap();
    let resolve = core.platform.take().unwrap();
    let directory = fixture.child_directory.clone();
    core.platform = Some(Arc::new(move |location| {
        if location.directory.as_lossless().as_str() == Some(directory.as_str()) {
            return Err("unreadable".into());
        }
        resolve(location)
    }));
    let mut harness = Harness::new(environment).await;
    let listed = listed_commands(&mut harness, &fixture.root, Some(true)).await;
    assert_eq!(listed.rows, 1);
    assert!(listed.truncated);
    assert_eq!(listed.running_truncated, Some(true));
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn nested_subagent_commands_are_listed_and_stopped_from_the_root_only_within_its_family() {
    let fixture = Fixture::new().await;
    let grandchild = format!("{}_grandchild", fixture.child);
    let great = format!("{}_great", fixture.child);
    let stranger = format!("{}_stranger", fixture.other);
    for (id, parent, agent) in [
        (&grandchild, &fixture.child, "explore"),
        (&great, &grandchild, "build"),
        (&stranger, &fixture.other, "build"),
    ] {
        create(
            id,
            &fixture.project,
            &fixture.child_directory,
            Some(parent),
            agent,
        )
        .await;
    }
    let mut shells = Vec::new();
    for owner in [&grandchild, &great, &stranger] {
        shells.push(
            remote_derived_support::owned_shell(&fixture.child_platform, Some(owner), "sleep 30")
                .await,
        );
    }
    let mut harness = Harness::new(fixture.environment(true)).await;
    let list: v5::SessionTeamShellListResult = harness
        .ask(
            NAMES[14],
            session_scope(&fixture.root),
            v5::SessionTeamShellListRequest { additions: None },
        )
        .await;
    assert!(!list.truncated);
    assert_eq!(list.data.items.len(), 2);
    for (owner, agent) in [(&grandchild, "explore"), (&great, "build")] {
        let item = list
            .data
            .items
            .iter()
            .find(|item| units(&item.owner_id) == *owner)
            .unwrap();
        assert_eq!(item.owner_title.as_ref().map(units), Some(owner.clone()));
        assert_eq!(item.owner_agent.as_ref().map(units), Some(agent.into()));
    }
    harness
        .refuse(
            NAMES[14],
            session_scope(&fixture.child),
            v5::SessionTeamShellListRequest { additions: None },
            12,
        )
        .await;
    harness
        .refuse(
            NAMES[15],
            session_scope(&fixture.child),
            shell_kill(&shells[0]),
            12,
        )
        .await;
    harness
        .refuse(
            NAMES[15],
            session_scope(&fixture.root),
            shell_kill(&shells[2]),
            12,
        )
        .await;
    for shell in &shells {
        assert!(fixture.child_platform.shell.get(&shell.id).await.is_ok());
    }
    let _: v5::SessionTeamShellKillResult = harness
        .ask(
            NAMES[15],
            session_scope(&fixture.root),
            shell_kill(&shells[0]),
        )
        .await;
    assert!(
        fixture
            .child_platform
            .shell
            .get(&shells[0].id)
            .await
            .is_err()
    );
    let _: v5::SessionTeamShellControlResult = harness
        .ask(
            "session.team.shell.control",
            session_scope(&fixture.root),
            v5::SessionTeamShellControlRequest {
                payload: v5::SessionTeamShellControlRequestPayload {
                    shell_id: text(&raw_shell_id(&shells[1])),
                    action: text("stop"),
                },
            },
        )
        .await;
    assert_eq!(
        fixture
            .child_platform
            .shell
            .get(&shells[1].id)
            .await
            .unwrap()
            .status,
        shell::Status::Killed
    );
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn commands_below_a_deleted_member_or_in_another_project_are_neither_listed_nor_stopped() {
    let fixture = Fixture::new().await;
    let middle = format!("{}_middle", fixture.child);
    let orphan = format!("{}_orphan", fixture.child);
    let foreign = format!("{}_foreign", fixture.child);
    let foreign_project = format!("{}_foreign", fixture.project);
    let p = foreign_project.clone();
    let d = fixture.child_directory.clone();
    world()
        .store
        .submit(move |tx| {
            ycoding_core::ycoding_store::project::ProjectTable::insert(
                tx,
                &ycoding_core::ycoding_store::project::Project {
                    id: p.into(),
                    worktree: d.into(),
                    vcs: None,
                    name: Some("Other project".into()),
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    time_created: 1,
                    time_updated: 1,
                    time_initialized: None,
                    sandboxes: vec![],
                    commands: None,
                },
            )
        })
        .unwrap()
        .await
        .unwrap();
    for (id, project, parent) in [
        (&middle, &fixture.project, &fixture.child),
        (&orphan, &fixture.project, &middle),
        (&foreign, &foreign_project, &fixture.root),
    ] {
        create(id, project, &fixture.child_directory, Some(parent), "build").await;
    }
    world()
        .core
        .sessions
        .publish(ycoding_core::ycoding_store::session::NewEvent {
            id: format!("evt_delete_{middle}").into(),
            aggregate_id: middle.as_str().into(),
            created: remote_derived_support::now(),
            type_: "session.deleted.2".into(),
            data: parse_json(&format!(r#"{{"sessionID":"{middle}"}}"#)).unwrap(),
        })
        .await
        .unwrap();
    let mut shells = Vec::new();
    for owner in [&orphan, &foreign] {
        shells.push(
            remote_derived_support::owned_shell(&fixture.child_platform, Some(owner), "sleep 30")
                .await,
        );
    }
    let mut harness = Harness::new(fixture.environment(true)).await;
    assert_eq!(
        listed_owners(&mut harness, &fixture.root).await,
        (BTreeSet::new(), false)
    );
    for shell in &shells {
        harness
            .refuse(
                NAMES[15],
                session_scope(&fixture.root),
                shell_kill(shell),
                12,
            )
            .await;
        assert!(fixture.child_platform.shell.get(&shell.id).await.is_ok());
    }
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn a_missing_or_unopenable_folder_leaves_the_other_commands_listed() {
    let fixture = Fixture::new().await;
    for name in ["gone", "closed"] {
        let directory = fixture.path.join(name);
        std::fs::create_dir(&directory).unwrap();
        create(
            &format!("{}_{name}", fixture.child),
            &fixture.project,
            directory.to_str().unwrap(),
            Some(&fixture.root),
            "build",
        )
        .await;
    }
    std::fs::remove_dir(fixture.path.join("gone")).unwrap();
    remote_derived_support::owned_shell(&fixture.platform, Some(&fixture.root), "sleep 30").await;
    remote_derived_support::owned_shell(&fixture.child_platform, Some(&fixture.child), "sleep 30")
        .await;
    let mut harness = Harness::new(fixture.environment(true)).await;
    assert_eq!(
        listed_owners(&mut harness, &fixture.root).await,
        (
            BTreeSet::from([fixture.root.clone(), fixture.child.clone()]),
            true
        )
    );
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn a_family_in_sixteen_locations_lists_all_of_them_as_complete() {
    let mut fixture = Fixture::new().await;
    for n in 0..14 {
        let directory = fixture.add_platform(&format!("place{n}")).await;
        create(
            &format!("{}_place{n}", fixture.child),
            &fixture.project,
            &directory,
            Some(&fixture.child),
            "build",
        )
        .await;
    }
    remote_derived_support::owned_shell(&fixture.platform, Some(&fixture.root), "sleep 30").await;
    remote_derived_support::owned_shell(&fixture.child_platform, Some(&fixture.child), "sleep 30")
        .await;
    let mut harness = Harness::new(fixture.environment(true)).await;
    assert_eq!(
        listed_owners(&mut harness, &fixture.root).await,
        (
            BTreeSet::from([fixture.root.clone(), fixture.child.clone()]),
            false
        )
    );
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn with_every_folder_but_the_root_missing_the_list_is_partial_and_not_a_zero() {
    let fixture = Fixture::new().await;
    let directory = fixture.path.join("gone");
    std::fs::create_dir(&directory).unwrap();
    create(
        &format!("{}_gone", fixture.child),
        &fixture.project,
        directory.to_str().unwrap(),
        Some(&fixture.root),
        "build",
    )
    .await;
    std::fs::remove_dir(&directory).unwrap();
    std::fs::remove_dir_all(&fixture.child_directory).unwrap();
    let mut harness = Harness::new(fixture.environment(true)).await;
    assert_eq!(
        listed_owners(&mut harness, &fixture.root).await,
        (BTreeSet::new(), true)
    );
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn a_family_in_seventeen_locations_lists_the_most_recent_and_reports_truncation() {
    let fixture = Fixture::new().await;
    let pause = || ycoding_core::exec::sleep(std::time::Duration::from_millis(5));
    pause().await;
    for n in 0..15 {
        let directory = fixture.path.join(format!("place{n}"));
        std::fs::create_dir(&directory).unwrap();
        create(
            &format!("{}_place{n}", fixture.child),
            &fixture.project,
            directory.to_str().unwrap(),
            Some(&fixture.child),
            "build",
        )
        .await;
    }
    remote_derived_support::owned_shell(&fixture.platform, Some(&fixture.root), "sleep 30").await;
    remote_derived_support::owned_shell(&fixture.child_platform, Some(&fixture.child), "sleep 30")
        .await;
    let mut harness = Harness::new(fixture.environment(true)).await;
    assert_eq!(
        listed_owners(&mut harness, &fixture.root).await,
        (BTreeSet::from([fixture.root.clone()]), true)
    );
    pause().await;
    create(
        &format!("{}_recent", fixture.child),
        &fixture.project,
        &fixture.child_directory,
        Some(&fixture.root),
        "build",
    )
    .await;
    assert_eq!(
        listed_owners(&mut harness, &fixture.root).await,
        (
            BTreeSet::from([fixture.root.clone(), fixture.child.clone()]),
            true
        )
    );
    harness.close().await;
    fixture.close().await;
}

struct DispatchAllocator;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for DispatchAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.set(ALLOCATIONS.get().wrapping_add(1));
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: DispatchAllocator = DispatchAllocator;

#[compio::test]
async fn family_shell_dispatch_work_scales_with_locations_not_siblings() {
    let fixture = Fixture::new().await;
    let environment = fixture.environment(true);
    let dispatcher = standard().unwrap();
    let now = remote_derived_support::now();
    let peer = Peer::authenticate(
        &Enrolled::new("https://relay.invalid", "device-a".into()).unwrap(),
        &Credential::new(
            "stand-in-token".into(),
            now + 60_000,
            "https://relay.invalid".into(),
            "device-a".into(),
        ),
        now,
    )
    .unwrap();
    let measure = || async {
        let mut request = std::pin::pin!(dispatcher.invoke_remote(
            environment.clone(),
            "family".into(),
            &peer,
            v5::Request {
                request_id: "list".into(),
                operation_id: operation(NAMES[14]).operation_id,
                scope: session_scope(&fixture.root),
                payload: v5::SessionTeamShellListRequest { additions: None }.encode_to_vec(),
            }
        ));
        let mut allocations = 0;
        let result = std::future::poll_fn(|cx| {
            let before = ALLOCATIONS.get();
            let poll = request.as_mut().poll(cx);
            allocations += ALLOCATIONS.get().wrapping_sub(before);
            poll
        })
        .await;
        let Some(Settled::Result(result)) = result else {
            panic!("missing shell list");
        };
        let Some(v5::result::Outcome::Success(payload)) = result.outcome else {
            panic!("shell list failed");
        };
        let list = decode_strict::<v5::SessionTeamShellListResult>(&payload.payload).unwrap();
        assert!(list.data.items.is_empty() && !list.truncated);
        allocations
    };
    measure().await;
    let one = measure().await;
    for n in 0..64 {
        create(
            &format!("{}_sibling{n}", fixture.root),
            &fixture.project,
            &fixture.child_directory,
            Some(&fixture.root),
            "build",
        )
        .await;
    }
    let many = measure().await;
    fixture.close().await;
    eprintln!("two Locations, shell dispatcher allocations: 1 child={one}, 65 children={many}");
    assert!(
        many <= one + 32,
        "duplicate placements amplified dispatch work"
    );
}

#[compio::test]
async fn family_shell_list_resolves_independent_locations_concurrently() {
    use std::{
        sync::{Condvar, Mutex},
        time::Duration,
    };
    let fixture = Fixture::new().await;
    let mut environment = fixture.environment(true);
    let core = Arc::get_mut(&mut environment)
        .unwrap()
        .services
        .core
        .as_mut()
        .unwrap();
    let resolve = core.platform.take().unwrap();
    let gate = Arc::new((Mutex::new(BTreeSet::new()), Condvar::new()));
    let paired = Arc::new(AtomicBool::new(true));
    let observed = paired.clone();
    core.platform = Some(Arc::new(move |location| {
        let (seen, ready) = &*gate;
        let mut ids = seen.lock().unwrap();
        ids.insert(location.directory.as_lossless().clone());
        ready.notify_all();
        let (ids, _) = ready
            .wait_timeout_while(ids, Duration::from_secs(2), |ids| ids.len() < 2)
            .unwrap();
        observed.fetch_and(ids.len() == 2, Ordering::SeqCst);
        drop(ids);
        resolve(location)
    }));
    let mut harness = Harness::new(environment).await;
    let list: v5::SessionTeamShellListResult = harness
        .ask(
            NAMES[14],
            session_scope(&fixture.root),
            v5::SessionTeamShellListRequest { additions: None },
        )
        .await;
    harness.close().await;
    fixture.close().await;
    assert!(list.data.items.is_empty());
    assert!(
        paired.load(Ordering::SeqCst),
        "one Location held up resolution of its sibling"
    );
}

#[compio::test]
async fn fs_browse_and_workspace_open_manage_arbitrary_directories() {
    let fixture = Fixture::new().await;
    let temp = std::env::temp_dir().join(format!("ycoding-browse-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&temp);
    std::fs::create_dir_all(temp.join("alpha")).unwrap();
    std::fs::create_dir_all(temp.join(".secret")).unwrap();
    std::fs::write(temp.join("readme.md"), "hello").unwrap();

    let utf8 = |value: &v5::LosslessString| match value.encoding.as_ref() {
        Some(v5::lossless_string::Encoding::Utf8(text)) => text.clone(),
        other => panic!("expected utf8 lossless string, got {other:?}"),
    };

    let environment = fixture.environment(true);
    let mut harness = Harness::new(environment).await;

    let browse: v5::FsBrowseResult = harness
        .ask(
            "fs.browse",
            machine(),
            v5::FsBrowseRequest {
                payload: v5::FsBrowseRequestPayload {
                    directory: Some(text(temp.to_str().unwrap())),
                    show_hidden: Some(false),
                    include_files: Some(true),
                },
            },
        )
        .await;
    let names: Vec<String> = browse
        .data
        .entries
        .iter()
        .map(|entry| utf8(&entry.name))
        .collect();
    assert_eq!(names, vec!["alpha".to_string(), "readme.md".to_string()]);

    let hidden: v5::FsBrowseResult = harness
        .ask(
            "fs.browse",
            machine(),
            v5::FsBrowseRequest {
                payload: v5::FsBrowseRequestPayload {
                    directory: Some(text(temp.to_str().unwrap())),
                    show_hidden: Some(true),
                    include_files: Some(false),
                },
            },
        )
        .await;
    let hidden_names: Vec<String> = hidden
        .data
        .entries
        .iter()
        .map(|entry| utf8(&entry.name))
        .collect();
    assert_eq!(
        hidden_names,
        vec![".secret".to_string(), "alpha".to_string()]
    );

    let created: v5::WorkspaceOpenResult = harness
        .ask(
            "workspace.open",
            machine(),
            v5::WorkspaceOpenRequest {
                payload: v5::WorkspaceOpenRequestPayload {
                    directory: None,
                    parent: Some(text(temp.to_str().unwrap())),
                    name: Some(text("beta")),
                    create: None,
                },
            },
        )
        .await;
    assert!(temp.join("beta").is_dir());
    let opened_dir = utf8(&created.data.workspace.directory);
    assert!(opened_dir.ends_with("beta"));

    let registered: v5::WorkspaceOpenResult = harness
        .ask(
            "workspace.open",
            machine(),
            v5::WorkspaceOpenRequest {
                payload: v5::WorkspaceOpenRequestPayload {
                    directory: None,
                    parent: Some(text(&fixture.directory)),
                    name: Some(text("screen-review")),
                    create: None,
                },
            },
        )
        .await;
    let listed: v5::WorkspaceListResult = harness
        .ask(
            "workspace.list",
            machine(),
            v5::WorkspaceListRequest::default(),
        )
        .await;
    assert!(
        listed
            .data
            .items
            .iter()
            .any(|row| row.id == registered.data.workspace.id
                && row.directory == registered.data.workspace.directory)
    );
    assert!(
        !listed
            .data
            .items
            .iter()
            .any(|row| row.id == created.data.workspace.id)
    );
    let _: v5::CatalogGetResult = harness
        .ask(
            "catalog.get",
            workspace(&utf8(&registered.data.workspace.id)),
            v5::CatalogGetRequest::default(),
        )
        .await;

    let bad = harness
        .payload(
            "workspace.open",
            machine(),
            v5::WorkspaceOpenRequest {
                payload: v5::WorkspaceOpenRequestPayload {
                    directory: None,
                    parent: Some(text(temp.to_str().unwrap())),
                    name: Some(text("../escape")),
                    create: None,
                },
            }
            .encode_to_vec(),
        )
        .await;
    assert_eq!(bad.type_name, v5::ConnectorError::full_name());

    harness.close().await;
    fixture.close().await;
    let _ = std::fs::remove_dir_all(&temp);
}

#[compio::test]
async fn managing_a_root_over_the_connector_keeps_forks_idle_and_requires_an_advertised_workspace()
{
    let fixture = Fixture::new().await;
    let mut harness = Harness::new(fixture.environment(true)).await;
    let id = session::Id::new(fixture.root.as_str()).unwrap();
    let rename = |target: &str| v5::SessionRenameRequest {
        params: v5::SessionRenameRequestParams {
            session_id: text(target),
        },
        payload: v5::SessionRenameRequestPayload {
            title: text("Release notes"),
        },
    };
    let _: v5::SessionRenameResult = harness
        .ask(
            "session.rename",
            session_scope(&fixture.root),
            rename(&fixture.root),
        )
        .await;
    assert_eq!(
        world()
            .core
            .sessions
            .get_async(&id)
            .await
            .unwrap()
            .unwrap()
            .title
            .as_str(),
        Some("Release notes")
    );
    let denied = harness
        .payload(
            "session.rename",
            session_scope(&fixture.child),
            rename(&fixture.child).encode_to_vec(),
        )
        .await;
    assert_ne!(denied.type_name, v5::SessionRenameResult::full_name());
    let fork: v5::SessionForkResult = harness
        .ask(
            "session.fork",
            session_scope(&fixture.root),
            v5::SessionForkRequest {
                params: v5::SessionForkRequestParams {
                    session_id: text(&fixture.root),
                },
                payload: v5::SessionForkRequestPayload { message_id: None },
            },
        )
        .await;
    let fork_id = session::Id::new(units(&fork.data.id).as_str()).unwrap();
    assert_ne!(fork_id, id);
    assert!(!world().core.execution.is_active(&fork_id));
    let relocate = |workspace_id| v5::SessionRelocateRequest {
        params: v5::SessionRelocateRequestParams {
            session_id: text(&fixture.root),
        },
        payload: v5::SessionRelocateRequestPayload { workspace_id },
    };
    let path = relocate(text(&fixture.child_directory));
    let path = if fixture.child_directory.encode_utf16().count() <= 128 {
        path
    } else {
        assert!(
            ycoding_protocol::validate_binary(
                &v5::SessionRelocateRequest::full_name(),
                &path.encode_to_vec(),
            )
            .is_err()
        );
        relocate(text(&format!("/{}/child", fixture.root)))
    };
    ycoding_protocol::validate_binary(
        &v5::SessionRelocateRequest::full_name(),
        &path.encode_to_vec(),
    )
    .unwrap();
    harness
        .refuse("session.relocate", session_scope(&fixture.root), path, 1)
        .await;
    let list: v5::WorkspaceListResult = harness
        .ask(
            "workspace.list",
            machine(),
            v5::WorkspaceListRequest::default(),
        )
        .await;
    let current = list
        .data
        .items
        .into_iter()
        .find(|row| units(&row.directory) == fixture.directory)
        .unwrap();
    let _: v5::SessionRelocateResult = harness
        .ask(
            "session.relocate",
            session_scope(&fixture.root),
            relocate(current.id),
        )
        .await;
    let info = world().core.sessions.get_async(&id).await.unwrap().unwrap();
    assert_eq!(
        info.location.directory.as_lossless().as_str(),
        Some(fixture.directory.as_str())
    );
    assert!(!world().core.execution.is_active(&id));
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn catalog_get_projects_skill_metadata_and_sanitized_bounded_plugins_without_paths_or_secrets()
 {
    use ycoding_core::ycoding_schema::{plugin, skill};

    for local_only in ["skill.list", "plugin.list"] {
        assert_eq!(
            operation(local_only).roles,
            vec![v5::PeerRole::LocalClient as i32],
            "{local_only} must remain local-only"
        );
    }

    let mut fixture = Fixture::new().await;
    fixture.catalogs.roots = ycoding_core::resources::config::Roots::development(
        std::path::Path::new("/isolated-global-roots"),
    )
    .unwrap();
    let global_skill_path = fixture
        .catalogs
        .roots
        .config
        .join("skills/global-one/SKILL.md");
    let project_skill_path =
        std::path::Path::new(&fixture.directory).join(".ycoding/skills/project-one/SKILL.md");
    {
        let mut skills = fixture.catalogs.skills.lock().await;
        for (id, location, autoinvoke, explicit_source) in [
            (
                "builtin-one",
                "/builtin/report/SKILL.md".to_owned(),
                Some(false),
                None,
            ),
            (
                "project-one",
                project_skill_path.to_string_lossy().into_owned(),
                Some(true),
                None,
            ),
            (
                "global-one",
                global_skill_path.to_string_lossy().into_owned(),
                None,
                None,
            ),
            (
                "dir-one",
                "/opt/private-dir/dir-one/SKILL.md".to_owned(),
                Some(true),
                None,
            ),
            (
                "url-one",
                fixture
                    .catalogs
                    .roots
                    .cache
                    .join("skills/url-one/SKILL.md")
                    .to_string_lossy()
                    .into_owned(),
                Some(false),
                Some(skill::SourceKind::Url),
            ),
        ] {
            let mut info = skill::Info::decode(
                &parse_json(&format!(
                    r#"{{"id":"{id}","name":"{id}","description":"desc","slash":true,"location":"{location}","content":"PRIVATE_ENV_SECRET"}}"#
                ))
                .unwrap(),
            )
            .unwrap();
            info.autoinvoke = autoinvoke;
            info.source = explicit_source;
            skills.source(skill::Source::Embedded(skill::EmbeddedSource {
                skill: info,
            }));
        }
    }
    fixture.catalogs.plugins = vec![
        plugin::Info {
            id: "ycoding.tool.read".into(),
            kind: Some(plugin::Kind::Builtin),
            tools: Some(vec!["read".into()]),
        },
        plugin::Info {
            id: "company.policy".into(),
            kind: Some(plugin::Kind::Extension),
            tools: Some(vec![
                "company_lookup".into(),
                "/private/tool/path".into(),
                "company_lookup".into(),
            ]),
        },
        plugin::Info {
            id: "ext.pending".into(),
            kind: Some(plugin::Kind::Extension),
            tools: None,
        },
        plugin::Info {
            id: "/Users/alice/bin/plugin".into(),
            kind: Some(plugin::Kind::Extension),
            tools: Some(vec!["leaked_tool".into()]),
        },
        plugin::Info {
            id: "https://user:pass@host/p?token=synthetic-key-secret".into(),
            kind: Some(plugin::Kind::Extension),
            tools: Some(vec![]),
        },
    ];

    let mut harness = Harness::new(fixture.environment(true)).await;
    let scope = session_scope(&fixture.root);
    let raw = harness
        .payload(
            NAMES[7],
            scope.clone(),
            v5::CatalogGetRequest::default().encode_to_vec(),
        )
        .await;
    no_private(&raw.payload);
    for forbidden in [
        "/opt/private-dir",
        "/Users/alice",
        "/private/tool/path",
        "PRIVATE_ENV_SECRET",
        "SKILL.md",
        "https://user:pass",
    ] {
        assert!(
            !raw.payload
                .windows(forbidden.len())
                .any(|window| window == forbidden.as_bytes()),
            "catalog.get leaked {forbidden}"
        );
    }
    let catalog: v5::CatalogGetResult = decode_strict(&raw.payload).unwrap();
    let skills = catalog
        .data
        .skills
        .items
        .iter()
        .map(|item| (units(&item.id), item.source, item.scope, item.autoinvoke))
        .collect::<Vec<_>>();
    assert_eq!(
        skills,
        vec![
            (
                "builtin-one".into(),
                Some(v5::SkillSource::Builtin as i32),
                None,
                Some(false),
            ),
            (
                "project-one".into(),
                Some(v5::SkillSource::Project as i32),
                Some(v5::ConfigurationScope::ConfigurationscopeProject as i32),
                Some(true),
            ),
            (
                "global-one".into(),
                Some(v5::SkillSource::Global as i32),
                Some(v5::ConfigurationScope::ConfigurationscopeGlobal as i32),
                None,
            ),
            (
                "dir-one".into(),
                Some(v5::SkillSource::Directory as i32),
                None,
                Some(true),
            ),
            (
                "url-one".into(),
                Some(v5::SkillSource::Url as i32),
                None,
                Some(false),
            ),
        ]
    );
    let plugins = catalog
        .data
        .plugins
        .as_ref()
        .expect("plugins present on full catalog.get")
        .items
        .iter()
        .map(|item| {
            (
                units(&item.id),
                item.kind,
                item.tools
                    .as_ref()
                    .map(|list| list.items.iter().map(units).collect::<Vec<_>>()),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        plugins,
        vec![
            (
                "ycoding.tool.read".into(),
                Some(v5::PluginKind::Builtin as i32),
                Some(vec!["read".into()]),
            ),
            (
                "company.policy".into(),
                Some(v5::PluginKind::Extension as i32),
                Some(vec!["company_lookup".into()]),
            ),
            (
                "ext.pending".into(),
                Some(v5::PluginKind::Extension as i32),
                None,
            ),
        ]
    );
    let commands_only: v5::CatalogGetResult = harness
        .ask(
            NAMES[7],
            scope.clone(),
            v5::CatalogGetRequest {
                commands_only: Some(true),
            },
        )
        .await;
    assert!(commands_only.data.plugins.is_none());
    harness.close().await;

    fixture.catalogs.plugins = (0..201)
        .map(|index| plugin::Info {
            id: format!("ext.{index}").into(),
            kind: Some(plugin::Kind::Extension),
            tools: Some(vec![]),
        })
        .collect();
    let mut harness = Harness::new(fixture.environment(true)).await;
    harness
        .refuse(NAMES[7], scope.clone(), v5::CatalogGetRequest::default(), 2)
        .await;
    harness.close().await;

    fixture.catalogs.plugins = vec![plugin::Info {
        id: "ext.many".into(),
        kind: Some(plugin::Kind::Extension),
        tools: Some(
            (0..257)
                .map(|index| format!("tool_{index}").into())
                .collect(),
        ),
    }];
    let mut harness = Harness::new(fixture.environment(true)).await;
    harness
        .refuse(NAMES[7], scope, v5::CatalogGetRequest::default(), 2)
        .await;
    harness.close().await;
    fixture.close().await;
}

fn mcp_add(config: v5::mcp_add_request_payload_config::Kind) -> v5::McpAddRequest {
    v5::McpAddRequest {
        params: v5::McpAddRequestParams {
            server: text("row104"),
        },
        query: Default::default(),
        payload: v5::McpAddRequestPayload {
            config: v5::McpAddRequestPayloadConfig { kind: Some(config) },
        },
    }
}

fn failing_local() -> v5::mcp_add_request_payload_config::Kind {
    v5::mcp_add_request_payload_config::Kind::Value1(v5::McpLocalConfig {
        r#type: v5::McpLocalConfigType::McpLocalconfigTypeLocal as i32,
        command: v5::McpLocalConfigCommand {
            items: vec![text("/usr/bin/false")],
        },
        cwd: None,
        environment: Some(v5::McpLocalConfigEnvironment {
            entries: vec![v5::McpLocalConfigEnvironmentEntry {
                key: text("TOKEN"),
                value: text("synthetic-key-secret"),
            }],
        }),
        disabled: None,
        codemode: None,
        timeout: None,
    })
}

fn remote_server() -> v5::mcp_add_request_payload_config::Kind {
    v5::mcp_add_request_payload_config::Kind::Value2(v5::McpRemoteConfig {
        r#type: 1,
        url: text("https://127.0.0.1:1/mcp"),
        headers: Some(v5::McpRemoteConfigHeaders {
            entries: vec![v5::McpRemoteConfigHeadersEntry {
                key: text("x-fixture"),
                value: text("synthetic-key-secret"),
            }],
        }),
        oauth: None,
        disabled: None,
        codemode: None,
        timeout: None,
    })
}

fn mcp_connect() -> v5::McpConnectRequest {
    v5::McpConnectRequest {
        params: v5::McpConnectRequestParams {
            server: text("row104"),
        },
        query: Default::default(),
    }
}

#[compio::test]
async fn owner_adds_one_mcp_server_twice_and_no_secret_comes_back() {
    let fixture = Fixture::new().await;
    let mut harness = Harness::new(fixture.environment(true)).await;
    let scope = session_scope(&fixture.root);
    for _ in 0..2 {
        let added = harness
            .payload(
                "mcp.add",
                scope.clone(),
                mcp_add(remote_server()).encode_to_vec(),
            )
            .await;
        assert_eq!(added.type_name, v5::McpAddResult::full_name());
        no_private(&added.payload);
    }
    assert_eq!(fixture.mcp.servers().unwrap().len(), 1);
    let listed = harness
        .payload(
            "mcp.list",
            scope,
            v5::McpListRequest {
                query: Default::default(),
            }
            .encode_to_vec(),
        )
        .await;
    assert_eq!(listed.type_name, v5::McpListResult::full_name());
    no_private(&listed.payload);
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn a_remote_owner_reads_the_sessions_resource_templates_and_names_no_folder() {
    let fixture = Fixture::new().await;
    let mut harness = Harness::new(fixture.environment(true)).await;
    let scope = session_scope(&fixture.root);
    let read = harness
        .payload(
            "mcp.resource.catalog",
            scope.clone(),
            v5::McpResourceCatalogRequest {
                query: Default::default(),
            }
            .encode_to_vec(),
        )
        .await;
    assert_eq!(read.type_name, v5::McpResourceCatalogResult::full_name());
    no_private(&read.payload);
    let refused = harness
        .payload(
            "mcp.resource.catalog",
            scope,
            v5::McpResourceCatalogRequest {
                query: v5::LocationQuery {
                    location: Some(v5::LocationQueryLocation {
                        directory: Some(text("/synthetic/elsewhere")),
                        workspace: None,
                    }),
                },
            }
            .encode_to_vec(),
        )
        .await;
    assert_ne!(refused.type_name, v5::McpResourceCatalogResult::full_name());
    no_private(&refused.payload);
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn a_remote_caller_cannot_add_or_change_a_command_server() {
    let fixture = Fixture::new().await;
    let mut harness = Harness::new(fixture.environment(true)).await;
    let scope = session_scope(&fixture.root);
    let refused = harness
        .payload(
            "mcp.add",
            scope.clone(),
            mcp_add(failing_local()).encode_to_vec(),
        )
        .await;
    assert_eq!(refused.type_name, v5::InvalidRequestError::full_name());
    no_private(&refused.payload);
    assert!(fixture.mcp.servers().unwrap().is_empty());
    fixture
        .mcp
        .add(
            "row104",
            ycoding_core::ycoding_schema::mcp::ServerConfig::decode(
                &parse_json(r#"{"type":"local","command":["/usr/bin/false"]}"#).unwrap(),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    for config in [failing_local(), remote_server()] {
        let refused = harness
            .payload("mcp.add", scope.clone(), mcp_add(config).encode_to_vec())
            .await;
        assert_eq!(refused.type_name, v5::InvalidRequestError::full_name());
        assert!(fixture.mcp.runs_command("row104").await.unwrap());
    }
    harness.close().await;
    fixture.close().await;
}

#[compio::test]
async fn expired_or_foreign_authority_cannot_add_an_mcp_server() {
    let fixture = Fixture::new().await;
    let harness = Harness::new(fixture.environment(true)).await;
    let result = harness
        .dispatcher
        .invoke_remote(
            harness.environment.clone(),
            "expired-owner".into(),
            &remote_derived_support::expired_peer(),
            v5::Request {
                request_id: "expired-mcp".into(),
                operation_id: operation("mcp.add").operation_id,
                scope: session_scope(&fixture.root),
                payload: mcp_add(remote_server()).encode_to_vec(),
            },
        )
        .await;
    let Some(Settled::Result(result)) = result else {
        panic!("missing settlement");
    };
    assert!(matches!(
        result.outcome,
        Some(v5::result::Outcome::Error(_))
    ));
    assert!(fixture.mcp.servers().unwrap().is_empty());
    harness.close().await;
    fixture.close().await;
}

async fn refused_add_and_connect(environment: Arc<Environment>, fixture: &Fixture) {
    let mut harness = Harness::new(environment).await;
    for (name, payload) in [
        ("mcp.add", mcp_add(remote_server()).encode_to_vec()),
        ("mcp.connect", mcp_connect().encode_to_vec()),
    ] {
        let refused = harness
            .payload(name, session_scope(&fixture.root), payload)
            .await;
        assert_eq!(
            refused.type_name,
            v5::InvalidRequestError::full_name(),
            "{name}"
        );
        no_private(&refused.payload);
    }
    assert!(fixture.mcp.servers().unwrap().is_empty());
    harness.close().await;
}

#[compio::test]
async fn mcp_switch_off_refuses_add_and_connect() {
    let fixture = Fixture::new().await;
    let mut environment = fixture.environment(true);
    let switches = Arc::new(ycoding_core::resources::switches::Switches::default());
    switches.change(None, Some(false)).unwrap();
    Arc::get_mut(&mut environment)
        .unwrap()
        .services
        .core
        .as_mut()
        .unwrap()
        .switches = switches;
    refused_add_and_connect(environment, &fixture).await;
    fixture.close().await;
}

#[compio::test]
async fn configured_mcp_deny_keeps_a_remote_server_from_starting() {
    let mut fixture = Fixture::new().await;
    fixture.mcp = Arc::new(
        ycoding_core::resources::mcp::Service::new(
            &[ycoding_core::resources::config::Entry::Document {
                path: None,
                info: parse_json(r#"{"capabilities":{"mcp":{"deny":["row104"]}}}"#).unwrap(),
            }],
            fixture.path.clone(),
            fixture.project.clone(),
            Default::default(),
            Default::default(),
        )
        .unwrap(),
    );
    let mut harness = Harness::new(fixture.environment(true)).await;
    for (name, payload) in [
        ("mcp.add", mcp_add(remote_server()).encode_to_vec()),
        ("mcp.connect", mcp_connect().encode_to_vec()),
    ] {
        harness
            .payload(name, session_scope(&fixture.root), payload)
            .await;
    }
    assert_eq!(
        fixture.mcp.servers().unwrap()[0].status,
        ycoding_core::ycoding_schema::mcp::Status::Disabled
    );
    harness.close().await;
    fixture.close().await;
}
