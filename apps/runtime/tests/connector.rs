mod connector_support;
mod support;

use connector_support::{Command, FirstConnection, Relay};
use maitake_sync::WaitQueue;
use prost::{Message, Name};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use support::{machine, operation, services, session_scope, text, units, world};
use ycoding_core::remote::Device;
use ycoding_protocol::{OPERATIONS, connection::Budgets, decode_strict, v5};
use ycoding_runtime::{
    Dispatcher, Environment, LocalAuth, Settled, Subscriptions,
    connector::{
        Connector, Control, Credential, Credentials, Enrolled, Error, Peer, Preference,
        PreferenceFile, Settings, State,
    },
    standard,
};

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

struct Saved(Arc<AtomicBool>);

impl Preference for Saved {
    fn load(&self) -> ycoding_runtime::Boxed<Result<bool, Error>> {
        let value = self.0.load(Ordering::Acquire);
        Box::pin(async move { Ok(value) })
    }
    fn save(&self, value: bool) -> ycoding_runtime::Boxed<Result<(), Error>> {
        self.0.store(value, Ordering::Release);
        Box::pin(async { Ok(()) })
    }
}

struct Access {
    enrolled: String,
    origin: String,
    device: String,
    calls: Arc<AtomicUsize>,
    entered: Arc<WaitQueue>,
    held: Option<Arc<WaitQueue>>,
}

impl Credentials for Access {
    fn enrolled(&self) -> ycoding_runtime::Boxed<Result<Enrolled, Error>> {
        let enrolled = Enrolled::new(&self.enrolled, "device-a".into());
        Box::pin(async move { enrolled })
    }
    fn access(&self) -> ycoding_runtime::Boxed<Result<Credential, Error>> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        self.entered.wake();
        let origin = self.origin.clone();
        let device = self.device.clone();
        let held = self.held.clone();
        Box::pin(async move {
            if let Some(held) = held {
                let _ = held.wait().await;
            }
            Ok(Credential::new(
                "stand-in-token".into(),
                now() + 60_000,
                origin,
                device,
            ))
        })
    }
}

fn access(relay: &Relay, held: Option<Arc<WaitQueue>>) -> Arc<Access> {
    minted(relay, &relay.origin(), "device-a", held)
}

fn minted(relay: &Relay, origin: &str, device: &str, held: Option<Arc<WaitQueue>>) -> Arc<Access> {
    Arc::new(Access {
        enrolled: relay.origin(),
        origin: origin.into(),
        device: device.into(),
        calls: Arc::new(AtomicUsize::new(0)),
        entered: Arc::new(WaitQueue::new()),
        held,
    })
}

fn unenrolled() -> Device {
    Device::new(&std::env::temp_dir().join("ycoding-connector-unenrolled")).unwrap()
}

fn environment(control: Option<Control>) -> Arc<Environment> {
    let mut services = services(LocalAuth::disabled(), true);
    services.core.as_mut().unwrap().remote = control;
    Arc::new(Environment {
        services,
        urls: Vec::new(),
        subscriptions: Subscriptions::default(),
        uploads: Default::default(),
    })
}

fn peer() -> Peer {
    Peer::authenticate(
        &Enrolled::new("https://relay.invalid", "device-a".into()).unwrap(),
        &Credential::new(
            "stand-in-token".into(),
            now() + 60_000,
            "https://relay.invalid".into(),
            "device-a".into(),
        ),
        now(),
    )
    .unwrap()
}

fn request(name: &str, scope: v5::Scope, payload: Vec<u8>) -> v5::Request {
    v5::Request {
        request_id: "request-a".into(),
        operation_id: operation(name).operation_id,
        scope,
        payload,
    }
}

fn result<T: Message + Name + Default>(settled: Option<Settled>) -> T {
    let Some(Settled::Result(result)) = settled else {
        panic!("expected inline result");
    };
    let Some(v5::result::Outcome::Success(payload)) = result.outcome else {
        panic!("expected successful settlement");
    };
    assert_eq!(payload.type_name, T::full_name());
    decode_strict(&payload.payload).unwrap()
}

fn failure(settled: Option<Settled>) -> v5::TypedPayload {
    let Some(Settled::Result(result)) = settled else {
        panic!("expected inline result");
    };
    let Some(v5::result::Outcome::Error(error)) = result.outcome else {
        panic!("expected rejection");
    };
    error
}

fn listing() -> v5::WorkspaceListResult {
    v5::WorkspaceListResult {
        data: v5::WorkspaceListResultData { items: Vec::new() },
    }
}

fn test_dispatcher() -> Dispatcher {
    let mut dispatcher = Dispatcher::new(OPERATIONS.clone());
    dispatcher
        .handle("workspace.list", |_, _: v5::WorkspaceListRequest| async {
            Ok(listing())
        })
        .unwrap();
    dispatcher
}

async fn setup(
    dispatcher: Dispatcher,
    access: Arc<Access>,
) -> (Control, Connector, Arc<AtomicBool>) {
    setup_with_budgets(dispatcher, access, Budgets::default()).await
}

async fn setup_with_budgets(
    dispatcher: Dispatcher,
    access: Arc<Access>,
    budgets: Budgets,
) -> (Control, Connector, Arc<AtomicBool>) {
    let saved = Arc::new(AtomicBool::new(false));
    let control = Control::load(Arc::new(Saved(saved.clone())), unenrolled()).await;
    let mut settings = Settings::new(access);
    settings.reconnect_initial = Duration::from_millis(30);
    settings.reconnect_max = Duration::from_millis(100);
    settings.conflict_delay = Duration::from_millis(100);
    let mut environment = environment(Some(control.clone()));
    Arc::get_mut(&mut environment).unwrap().services.budgets = budgets;
    let connector =
        Connector::start(control.clone(), settings, environment, Arc::new(dispatcher)).unwrap();
    control.set(true).await.unwrap();
    (control, connector, saved)
}

async fn wait_state(control: &Control, state: State) {
    let mut observer = control.observe();
    ycoding_core::exec::timeout(
        connector_support::WAIT,
        observer.wait_for(|(_, value)| value.state == state),
    )
    .await
    .unwrap()
    .unwrap();
}

#[test]
fn relay_origin_and_authenticated_device_fail_closed_before_transport() {
    let enrolled = Enrolled::new("https://RELAY.invalid:443/", "device-a".into()).unwrap();
    assert_eq!(enrolled.url(), "wss://relay.invalid/moq/v5/agent");
    assert_eq!(
        Enrolled::new("http://127.0.0.1:8787", "device-a".into())
            .unwrap()
            .url(),
        "ws://127.0.0.1:8787/moq/v5/agent"
    );
    assert!(Enrolled::new("https://relay.invalid", String::new()).is_err());
    for origin in [
        "http://relay.invalid",
        "https://user:pass@relay.invalid",
        "https://relay.invalid/path",
        "https://relay.invalid/?token=x",
        "https://relay.invalid/#token",
    ] {
        assert!(Enrolled::new(origin, "device-a".into()).is_err());
    }
    for (origin, device, expires, expected) in [
        (
            "https://other.invalid",
            "device-a",
            now() + 60_000,
            Error::Forbidden,
        ),
        (
            "http://relay.invalid",
            "device-a",
            now() + 60_000,
            Error::Forbidden,
        ),
        (
            "https://relay.invalid",
            "device-b",
            now() + 60_000,
            Error::Forbidden,
        ),
        (
            "https://relay.invalid",
            "device-a",
            now() - 1,
            Error::Unauthorized,
        ),
    ] {
        assert!(
            matches!(Peer::authenticate(&enrolled, &Credential::new("synthetic".into(), expires, origin.into(), device.into()), now()), Err(error) if error == expected)
        );
    }
    assert!(
        Peer::authenticate(
            &enrolled,
            &Credential::new(
                "synthetic".into(),
                now() + 60_000,
                "https://relay.invalid:443".into(),
                "device-a".into()
            ),
            now()
        )
        .is_ok()
    );
}

#[compio::test]
async fn remote_global_form_selection_is_rejected_before_backend_resolution() {
    let mut settings = services(LocalAuth::disabled(), false);
    settings.core = None;
    let environment = Arc::new(Environment {
        services: settings,
        urls: vec![],
        subscriptions: Subscriptions::default(),
        uploads: Default::default(),
    });
    let error = failure(
        standard()
            .unwrap()
            .invoke_remote(
                environment,
                "remote-global-form".into(),
                &peer(),
                request(
                    "session.form.list",
                    v5::Scope {
                        target: Some(v5::scope::Target::GlobalForm(v5::GlobalFormScope {
                            directory: text("/unadvertised"),
                            workspace_id: None,
                        })),
                    },
                    v5::SessionFormListRequest {
                        params: v5::SessionFormListRequestParams {
                            session_id: text("global"),
                        },
                    }
                    .encode_to_vec(),
                ),
            )
            .await,
    );
    assert_eq!(error.type_name, v5::InvalidRequestError::full_name());
}

#[compio::test]
async fn remote_event_target_must_match_the_authorized_outer_session() {
    let rejected = failure(
        standard()
            .unwrap()
            .invoke_remote(
                environment(None),
                "scope-mismatch".into(),
                &peer(),
                request(
                    "event.subscribe",
                    session_scope("ses_rich"),
                    v5::EventSubscribeRequest {
                        scope: session_scope("ses_other"),
                    }
                    .encode_to_vec(),
                ),
            )
            .await,
    );
    assert_eq!(rejected.type_name, v5::InvalidRequestError::full_name());
    let rejected = decode_strict::<v5::InvalidRequestError>(&rejected.payload).unwrap();
    assert_eq!(units(rejected.kind.as_ref().unwrap()), "forbidden");
    assert_eq!(
        units(&rejected.message),
        "Remote event target must match its Session scope"
    );
}

#[compio::test]
async fn connector_assets_deliver_metadata_then_exact_raw_bytes_and_empty_body() {
    let directory = std::env::temp_dir().join(format!("connector-assets-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    support::insert_project("prj_connector_assets", directory.to_str().unwrap()).await;
    support::insert_session_of(
        "prj_connector_assets",
        "ses_connector_assets",
        directory.to_str().unwrap(),
        None,
    )
    .await;
    let mut dispatcher = Dispatcher::new(OPERATIONS.clone());
    dispatcher
        .handle_asset(
            "session.attachment.read",
            |_, request: v5::SessionAttachmentReadRequest| async move {
                let bytes = if units(&request.params.digest) == "0".repeat(64) {
                    vec![]
                } else {
                    vec![255; 65537]
                };
                ycoding_protocol::Asset::new(
                    v5::SessionAttachmentReadResult {
                        data: v5::SessionAssetMetadata {
                            mime: text("application/octet-stream"),
                            bytes: bytes.len() as u64,
                        },
                    },
                    bytes,
                )
                .map_err(|error| ycoding_runtime::Failure::Invalid(error.to_string()))
            },
        )
        .unwrap();
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let (control, connector, _) = setup(dispatcher, access(&relay, None)).await;
    let opening = relay.opening().await;
    wait_state(&control, State::On).await;
    for (digest, length) in [("0".repeat(64), 0), ("1".repeat(64), 65537)] {
        let id = opening
            .request(
                operation("session.attachment.read").operation_id,
                session_scope("ses_connector_assets"),
                v5::SessionAttachmentReadRequest {
                    params: v5::SessionAttachmentReadRequestParams {
                        session_id: text("ses_connector_assets"),
                        digest: text(&digest),
                    },
                }
                .encode_to_vec(),
            )
            .await;
        let metadata = relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == id)).await;
        let Some(v5::frame::Body::Result(result)) = metadata.body else {
            unreachable!()
        };
        let Some(v5::result::Outcome::AssetMetadata(metadata)) = result.outcome else {
            panic!("asset metadata expected")
        };
        assert_eq!(metadata.byte_count, length as u64);
        assert_eq!(units(&metadata.mime), "application/octet-stream");
        let started = relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::BulkStart(start)) if start.request_id == id)).await;
        let Some(v5::frame::Body::BulkStart(start)) = started.body else {
            unreachable!()
        };
        assert_eq!(start.content_kind, v5::ContentKind::Asset as i32);
        assert_eq!(start.byte_count, length as u64);
        let mut bytes = vec![];
        loop {
            let frame = relay
                .matching(opening.generation, |frame| {
                    matches!(
                        &frame.body,
                        Some(v5::frame::Body::BulkPiece(_) | v5::frame::Body::BulkEnd(_))
                    )
                })
                .await;
            match frame.body.unwrap() {
                v5::frame::Body::BulkPiece(piece) => {
                    assert_eq!(piece.transfer_id, start.transfer_id);
                    assert_eq!(piece.offset as usize, bytes.len());
                    bytes.extend(piece.data);
                }
                v5::frame::Body::BulkEnd(end) => {
                    assert_eq!(end.transfer_id, start.transfer_id);
                    assert_eq!(end.byte_count, length as u64);
                    assert!(matches!(
                        end.outcome,
                        Some(v5::bulk_end::Outcome::Success(_))
                    ));
                    break;
                }
                _ => unreachable!(),
            }
        }
        assert_eq!(bytes, vec![255; length]);
    }
    connector.shutdown().await.unwrap();
    relay.shutdown().await;
    std::fs::remove_dir(directory).unwrap();
}

#[compio::test]
async fn aggregate_bulk_overflow_settles_only_the_overflowing_request_and_keeps_the_connection() {
    const ASSET_BYTES: usize = 33 << 20;
    let directory = std::env::temp_dir().join(format!("connector-overflow-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    support::insert_project("prj_connector_overflow", directory.to_str().unwrap()).await;
    support::insert_session_of(
        "prj_connector_overflow",
        "ses_connector_overflow",
        directory.to_str().unwrap(),
        None,
    )
    .await;
    let mut dispatcher = test_dispatcher();
    dispatcher
        .handle_asset(
            "session.attachment.read",
            |_, _: v5::SessionAttachmentReadRequest| async move {
                ycoding_protocol::Asset::new(
                    v5::SessionAttachmentReadResult {
                        data: v5::SessionAssetMetadata {
                            mime: text("application/octet-stream"),
                            bytes: ASSET_BYTES as u64,
                        },
                    },
                    vec![255; ASSET_BYTES],
                )
                .map_err(|error| ycoding_runtime::Failure::Invalid(error.to_string()))
            },
        )
        .unwrap();
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let (control, connector, _) = setup(dispatcher, access(&relay, None)).await;
    let opening = relay.opening().await;
    wait_state(&control, State::On).await;
    let read = |digest: &str| {
        opening.request(
            operation("session.attachment.read").operation_id,
            session_scope("ses_connector_overflow"),
            v5::SessionAttachmentReadRequest {
                params: v5::SessionAttachmentReadRequestParams {
                    session_id: text("ses_connector_overflow"),
                    digest: text(&digest.repeat(64)),
                },
            }
            .encode_to_vec(),
        )
    };
    let first = read("1").await;
    let started = relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::BulkStart(start)) if start.request_id == first)).await;
    let Some(v5::frame::Body::BulkStart(start)) = started.body else {
        unreachable!()
    };
    assert_eq!(start.byte_count as usize, ASSET_BYTES);
    let second = read("2").await;
    let sibling = opening
        .request(
            operation("workspace.list").operation_id,
            machine(),
            v5::WorkspaceListRequest {
                payload: Default::default(),
            }
            .encode_to_vec(),
        )
        .await;
    let (mut refused, mut served, mut transferred) = (false, false, false);
    let mut bytes = 0;
    let credit_window = Duration::from_millis(Budgets::default().rate_window_ms);
    let deadline = std::time::Instant::now() + 2 * credit_window + connector_support::WAIT;
    while !refused || !served || !transferred {
        let seen = ycoding_core::exec::timeout(
            deadline.saturating_duration_since(std::time::Instant::now()),
            relay.frames.recv(),
        )
        .await
        .unwrap_or_else(|_| {
            panic!("transfer stalled at {bytes} bytes (refused={refused}, served={served}, transferred={transferred})")
        })
        .unwrap();
        assert_eq!(seen.generation, opening.generation);
        match seen.frame.expect("the relay connection stays open").body {
            Some(v5::frame::Body::Result(result)) if result.request_id == second => {
                assert!(
                    matches!(result.outcome, Some(v5::result::Outcome::Error(_))),
                    "the overflowing request settles with a typed failure, never asset metadata"
                );
                refused = true;
            }
            Some(v5::frame::Body::Result(result)) if result.request_id == sibling => {
                assert!(matches!(
                    result.outcome,
                    Some(v5::result::Outcome::Success(_))
                ));
                served = true;
            }
            Some(v5::frame::Body::BulkStart(other)) => {
                panic!("unexpected transfer for {}", other.request_id)
            }
            Some(v5::frame::Body::BulkPiece(piece)) => {
                assert_eq!(piece.transfer_id, start.transfer_id);
                assert_eq!(piece.offset as usize, bytes);
                assert_eq!(piece.index as usize, bytes / 65_536);
                assert_eq!(piece.data.len(), 65_536);
                assert!(piece.data.iter().all(|byte| *byte == 255));
                bytes += piece.data.len();
            }
            Some(v5::frame::Body::BulkEnd(end)) => {
                assert_eq!(end.transfer_id, start.transfer_id);
                assert_eq!(end.byte_count as usize, ASSET_BYTES);
                assert!(matches!(
                    end.outcome,
                    Some(v5::bulk_end::Outcome::Success(_))
                ));
                transferred = true;
            }
            _ => {}
        }
    }
    assert_eq!(bytes, ASSET_BYTES);
    assert_eq!(relay.upgrades(), 1);
    assert!(relay.openings.try_recv().is_err());
    wait_state(&control, State::On).await;
    connector.shutdown().await.unwrap();
    relay.shutdown().await;
    std::fs::remove_dir(directory).unwrap();
}

#[compio::test]
async fn descriptor_roles_close_local_and_remote_dispatch_in_both_directions() {
    let dispatcher = test_dispatcher();
    let request = request(
        "workspace.list",
        machine(),
        v5::WorkspaceListRequest {
            payload: Default::default(),
        }
        .encode_to_vec(),
    );
    assert!(
        dispatcher
            .invoke(environment(None), "local-test".into(), request.clone())
            .await
            .is_none()
    );
    let response: v5::WorkspaceListResult = result(
        dispatcher
            .invoke_remote(environment(None), "remote-test".into(), &peer(), request)
            .await,
    );
    assert!(response.data.items.is_empty());
    for descriptor in OPERATIONS.iter() {
        let remote = descriptor
            .roles
            .contains(&(v5::PeerRole::RemoteClient as i32))
            && descriptor.roles.contains(&(v5::PeerRole::Relay as i32));
        let settled = dispatcher
            .invoke_remote(
                environment(None),
                "remote-test".into(),
                &peer(),
                v5::Request {
                    request_id: "membership".into(),
                    operation_id: descriptor.operation_id,
                    scope: machine(),
                    payload: Vec::new(),
                },
            )
            .await;
        assert_eq!(settled.is_some(), remote, "{}", descriptor.diagnostic_name);
    }
}

#[compio::test]
async fn remote_removal_after_directory_loss_reconciles_tombstones_but_not_unknown_ids() {
    let root =
        std::env::temp_dir().join(format!("ycoding-connector-remove-{}", std::process::id()));
    let directory = root.join("gone");
    std::fs::create_dir_all(&root).unwrap();
    let id = "ses_connector_remove";
    support::insert_project("prj_connector_remove", root.to_str().unwrap()).await;
    support::insert_session_of(
        "prj_connector_remove",
        id,
        directory.to_str().unwrap(),
        None,
    )
    .await;
    let dispatcher = standard().unwrap();
    let remove = async |id: &str, command: &str| {
        dispatcher
            .invoke_remote(
                environment(None),
                "remote-test".into(),
                &peer(),
                request(
                    "session.remove",
                    session_scope(id),
                    v5::SessionRemoveRequest {
                        params: v5::SessionRemoveRequestParams {
                            command_id: Some(text(command)),
                            session_id: text(id),
                        },
                    }
                    .encode_to_vec(),
                ),
            )
            .await
    };
    for command in ["remove-missing", "remove-missing", "reconcile-missing"] {
        let _: v5::SessionRemoveResult = result(remove(id, command).await);
        assert!(!directory.exists());
    }
    assert_eq!(
        failure(remove("ses_connector_never_created", "unrelated").await).type_name,
        v5::SessionNotFoundError::full_name()
    );
    std::fs::remove_dir(root).unwrap();
}

#[compio::test]
async fn scoped_shared_reads_follow_backend_movement_and_reject_unknown_or_deleted_placement() {
    let root = std::env::temp_dir().join(format!("ycoding-connector-scope-{}", std::process::id()));
    let first = root.join("first");
    let second = root.join("second");
    std::fs::create_dir_all(&first).unwrap();
    std::fs::create_dir_all(&second).unwrap();
    support::insert_project("prj_connector", first.to_str().unwrap()).await;
    support::insert_session_of(
        "prj_connector",
        "ses_connector_move",
        first.to_str().unwrap(),
        None,
    )
    .await;
    let dispatcher = standard().unwrap();
    let get = || {
        request(
            "session.get",
            session_scope("ses_connector_move"),
            v5::SessionGetRequest {
                params: v5::SessionGetRequestParams {
                    session_id: text("ses_connector_move"),
                },
            }
            .encode_to_vec(),
        )
    };
    let first_result: v5::SessionGetResult = result(
        dispatcher
            .invoke_remote(environment(None), "remote-test".into(), &peer(), get())
            .await,
    );
    assert_eq!(
        units(&first_result.data.location.directory),
        first.to_str().unwrap()
    );
    let directory = second.to_str().unwrap().to_string();
    world()
        .store
        .submit(move |tx| {
            let key = ycoding_core::ycoding_store::tuple_key(&[
                ycoding_core::ycoding_store::KeyPart::String(&"ses_connector_move".into()),
            ]);
            let mut row = tx
                .get::<ycoding_core::ycoding_store::session::SessionTable>(&key)?
                .unwrap();
            row.directory = directory.into();
            ycoding_core::ycoding_store::session::SessionTable::put(tx, &row)
        })
        .unwrap()
        .await
        .unwrap();
    let moved: v5::SessionGetResult = result(
        dispatcher
            .invoke_remote(environment(None), "remote-test".into(), &peer(), get())
            .await,
    );
    assert_eq!(
        units(&moved.data.location.directory),
        second.to_str().unwrap()
    );
    std::fs::remove_dir(&second).unwrap();
    let rejected = failure(
        dispatcher
            .invoke_remote(environment(None), "remote-test".into(), &peer(), get())
            .await,
    );
    assert_eq!(rejected.type_name, v5::SessionNotFoundError::full_name());
    let id = "ses_connector_move";
    for archived in [true, false] {
        let change = if archived {
            request(
                "session.archive",
                session_scope(id),
                v5::SessionArchiveRequest {
                    params: v5::SessionArchiveRequestParams {
                        session_id: text(id),
                    },
                    payload: None,
                }
                .encode_to_vec(),
            )
        } else {
            request(
                "session.unarchive",
                session_scope(id),
                v5::SessionUnarchiveRequest {
                    params: v5::SessionUnarchiveRequestParams {
                        session_id: text(id),
                    },
                }
                .encode_to_vec(),
            )
        };
        let outcome = dispatcher
            .invoke_remote(environment(None), "remote-test".into(), &peer(), change)
            .await;
        if archived {
            let _: v5::SessionArchiveResult = result(outcome);
        } else {
            let _: v5::SessionUnarchiveResult = result(outcome);
        }
        assert!(!second.exists());
        std::fs::create_dir(&second).unwrap();
        let read: v5::SessionGetResult = result(
            dispatcher
                .invoke_remote(environment(None), "remote-test".into(), &peer(), get())
                .await,
        );
        assert_eq!(read.data.time.archived.is_some(), archived);
        std::fs::remove_dir(&second).unwrap();
    }
    let missing = failure(
        dispatcher
            .invoke_remote(
                environment(None),
                "remote-test".into(),
                &peer(),
                request(
                    "session.get",
                    session_scope("ses_connector_unknown"),
                    v5::SessionGetRequest {
                        params: v5::SessionGetRequestParams {
                            session_id: text("ses_connector_unknown"),
                        },
                    }
                    .encode_to_vec(),
                ),
            )
            .await,
    );
    assert_eq!(missing.type_name, v5::SessionNotFoundError::full_name());
}

#[compio::test]
async fn video_status_is_a_revision_pinned_private_session_artifact_not_a_path() {
    use ycoding_core::{
        ycoding_schema::{JsonValue, parse_json},
        ycoding_store::{resources, session},
    };
    const OWNER: &str = "ses_video_artifact";
    const OTHER: &str = "ses_video_other";
    const ID: &str = "vid_11111111111111111111111111111111";
    const HANDLE: &str = "video:vid_11111111111111111111111111111111:status";
    let root = std::env::temp_dir().join("video-status-test");
    std::fs::create_dir_all(&root).unwrap();
    let directory = root.to_str().unwrap();
    support::insert_project("prj_video_artifact", directory).await;
    for id in [OWNER, OTHER] {
        support::insert_session_of("prj_video_artifact", id, directory, None).await;
    }
    let set = |revision: u64| async move {
        world().store.submit(move |tx| {
            let record=format!(r#"{{"owner":"{OWNER}","id":"{ID}","revision":{revision},"stage":"generating","submitted":true,"remote_done":false,"started":1234,"updated":1337,"source_ms":0,"inputs":[],"account":"{}","project":"{}","item":"{}","estimate":13,"settings":{{"operation":"generate","model":"omni_flash_1_2","resolution":"720p","duration":6,"aspectRatio":"16:9","outputs":1}}}}"#,"a".repeat(64),"b".repeat(64),"c".repeat(64));
            resources::set_kv(tx,&format!("{}{ID}",session::video_job_prefix(&OWNER.into())).into(),&session::Document::new(parse_json(&record).unwrap())?,1337)
        }).unwrap().await.unwrap();
    };
    set(7).await;
    let dispatcher = standard().unwrap();
    let device = peer();
    let resolve = |scope: &str, owner: &str, id: &str| {
        let req = request(
            "session.artifact.resolve",
            session_scope(scope),
            v5::SessionArtifactResolveRequest {
                params: v5::SessionArtifactResolveRequestParams {
                    session_id: text(owner),
                    artifact_id: Some(text(id)),
                    path: None,
                    subpath: None,
                },
            }
            .encode_to_vec(),
        );
        dispatcher.invoke_remote(environment(None), "remote-artifact".into(), &device, req)
    };
    let read = |owner: &str, path: &str, revision: Option<&str>, offset, length| {
        let req = request(
            "session.artifact.read",
            session_scope(owner),
            v5::SessionArtifactReadRequest {
                params: v5::SessionArtifactReadRequestParams {
                    session_id: text(owner),
                    artifact_id: Some(text(HANDLE)),
                    path: text(path),
                    resource: None,
                    expected_revision: revision.map(text),
                    offset,
                    length,
                },
            }
            .encode_to_vec(),
        );
        dispatcher.invoke_remote(environment(None), "remote-artifact".into(), &device, req)
    };
    let found: v5::SessionArtifactResolveResult = result(resolve(OWNER, OWNER, HANDLE).await);
    assert_eq!(units(&found.owner_session_id), OWNER);
    assert_eq!(units(&found.artifact_id), HANDLE);
    assert_eq!(units(&found.resolved_path), HANDLE);
    assert_eq!(units(&found.mime), "application/json");
    assert!(found.size > 0 && found.size <= 8192);
    let revision = units(&found.revision);
    let pinned = Some(revision.as_str());
    let body: v5::SessionArtifactReadResult = result(read(OWNER, HANDLE, pinned, 0, 8192).await);
    assert_eq!(body.data.len() as u64, found.size);
    let JsonValue::Object(status) = parse_json(std::str::from_utf8(&body.data).unwrap()).unwrap()
    else {
        panic!("expected status")
    };
    let field = |name: &str| status.get(&name.into());
    assert_eq!(field("revision"), Some(&JsonValue::Number(7.0)));
    assert_eq!(field("jobID"), Some(&JsonValue::String(ID.into())));
    assert_eq!(field("estimatedCredits"), Some(&JsonValue::Number(13.0)));
    assert_eq!(
        field("stage"),
        Some(&JsonValue::String("generating".into()))
    );
    for private in [
        "account",
        "project",
        "item",
        "inputs",
        "submitted",
        "generation",
        "transfer",
    ] {
        assert!(field(private).is_none());
    }
    let slice: v5::SessionArtifactReadResult = result(read(OWNER, HANDLE, pinned, 2, 7).await);
    assert_eq!(slice.data, body.data[2..9]);
    failure(resolve(OTHER, OWNER, HANDLE).await);
    failure(resolve(OTHER, OTHER, HANDLE).await);
    failure(resolve(OWNER, OWNER, &format!("video:{ID}:original")).await);
    failure(read(OTHER, HANDLE, pinned, 0, 3).await);
    failure(read(OWNER, "other.mp4", pinned, 0, 3).await);
    failure(read(OWNER, HANDLE, None, 0, 3).await);
    failure(read(OWNER, HANDLE, pinned, 0, 524289).await);
    set(8).await;
    failure(read(OWNER, HANDLE, pinned, 0, 3).await);
    let changed: v5::SessionArtifactResolveResult = result(resolve(OWNER, OWNER, HANDLE).await);
    assert_ne!(found.revision, changed.revision);
    std::fs::remove_dir(root).unwrap();
}

#[cfg(unix)]
mod video_artifacts {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt, symlink},
        path::PathBuf,
    };
    use ycoding_core::{
        resources::config::Roots,
        ycoding_schema::parse_json,
        ycoding_store::{resources, session},
    };

    const JOB: &str = "vid_22222222222222222222222222222222";
    const POSTER: &[u8] = include_bytes!("../../core/src/resources/image/noise.jpg");
    const PUBLIC: &str = "public/generated-video/poster.jpg";
    const SIZE: u64 = 20 * 1024 * 1024 + 3;

    struct Fixture {
        owner: &'static str,
        root: PathBuf,
        media: PathBuf,
        environment: Arc<Environment>,
        dispatcher: Dispatcher,
        device: Peer,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.root).unwrap();
        }
    }

    impl Fixture {
        async fn new(owner: &'static str) -> Self {
            let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
                "{owner}-{}-{}",
                std::process::id(),
                now()
            ));
            fs::create_dir(&root).unwrap();
            let roots = Roots::development(&root).unwrap();
            let media = roots.data.join("generated-video").join(JOB);
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&media)
                .unwrap();
            private_file(&media.join("poster.jpg"))
                .write_all_at(POSTER, 0)
                .unwrap();
            symlink(media.join("poster.jpg"), root.join("alias.jpg")).unwrap();
            fs::create_dir_all(roots.data.join("public/generated-video")).unwrap();
            fs::write(roots.data.join(PUBLIC), b"public").unwrap();
            let project = format!("prj_{owner}");
            let directory = roots.data.to_str().unwrap();
            support::insert_project(&project, directory).await;
            support::insert_session_of(&project, owner, directory, None).await;
            let mut environment = environment(None);
            Arc::get_mut(&mut environment)
                .unwrap()
                .services
                .core
                .as_mut()
                .unwrap()
                .roots = Some(roots);
            Self {
                owner,
                root,
                media,
                environment,
                dispatcher: standard().unwrap(),
                device: peer(),
            }
        }

        async fn call(
            &self,
            remote: bool,
            owner: &str,
            name: &str,
            params: impl Message,
        ) -> Option<Settled> {
            let request = request(name, session_scope(owner), params.encode_to_vec());
            let env = self.environment.clone();
            ycoding_core::exec::timeout(connector_support::WAIT, async {
                if remote {
                    self.dispatcher
                        .invoke_remote(env, "remote-video".into(), &self.device, request)
                        .await
                } else {
                    self.dispatcher
                        .invoke(env, "local-video".into(), request)
                        .await
                }
            })
            .await
            .expect("a private read must not wait for an external directory decision")
        }

        fn private_paths(&self) -> [String; 3] {
            [
                format!("generated-video/{JOB}/poster.jpg"),
                self.media.join("poster.jpg").display().to_string(),
                self.root.join("alias.jpg").display().to_string(),
            ]
        }

        async fn resolve(
            &self,
            remote: bool,
            id: Option<&str>,
            path: Option<&str>,
            subpath: Option<&str>,
        ) -> Option<Settled> {
            self.call(
                remote,
                self.owner,
                "session.artifact.resolve",
                v5::SessionArtifactResolveRequest {
                    params: v5::SessionArtifactResolveRequestParams {
                        session_id: text(self.owner),
                        artifact_id: id.map(text),
                        path: path.map(text),
                        subpath: subpath.map(text),
                    },
                },
            )
            .await
        }

        async fn read(
            &self,
            remote: bool,
            params: v5::SessionArtifactReadRequestParams,
        ) -> Option<Settled> {
            self.call(
                remote,
                &units(&params.session_id),
                "session.artifact.read",
                v5::SessionArtifactReadRequest { params },
            )
            .await
        }

        async fn list(
            &self,
            remote: bool,
            id: Option<&str>,
            path: Option<&str>,
        ) -> Option<Settled> {
            self.call(
                remote,
                self.owner,
                "session.artifact.list",
                v5::SessionArtifactListRequest {
                    params: v5::SessionArtifactListRequestParams {
                        session_id: text(self.owner),
                        artifact_id: id.map(text),
                        path: path.map(text),
                        ..Default::default()
                    },
                },
            )
            .await
        }

        async fn seed_completed(&self) {
            let file = private_file(&self.media.join("original.mp4"));
            file.write_all_at(b"\0\0\0\x14ftypisom", 0).unwrap();
            file.write_all_at(b"end", SIZE - 3).unwrap();
            let media = format!(
                r#"{{
                "original":{{"artifactID":"video:{JOB}:original","mime":"video/mp4","bytes":{SIZE},"digest":"2c5c4e9e5e21d5a6e6538ec4b8641f6b50cc155eea0daa3d31b6800e7405828f","width":1280,"height":720,"durationMs":6000,"audio":false}},
                "poster":{{"artifactID":"video:{JOB}:poster","mime":"image/jpeg","bytes":{},"digest":"aebd7dc1c1c5034dcb011af213a7556a76afb6c62d7f25ee7e600fd485671215"}}
            }}"#,
                POSTER.len()
            );
            self.record_completed(&media, "720p", 6, false).await;
        }

        async fn record_completed(
            &self,
            media: &str,
            resolution: &str,
            duration: u64,
            audio: bool,
        ) {
            let marker = format!(
                r#"{{"transfer":"{}","createdMs":1337,"media":{media}}}"#,
                "d".repeat(32)
            );
            private_file(&self.media.join(".verified.json"))
                .write_all_at(marker.as_bytes(), 0)
                .unwrap();
            let owner = self.owner;
            let record = format!(
                r#"{{"owner":"{owner}","id":"{JOB}","revision":9,"stage":"completed","submitted":true,"remote_done":true,"started":1234,"updated":1337,"source_ms":0,"inputs":[],"account":"{}","project":"{}","item":"{}","estimate":13,"credits":5,"media":{media},"settings":{{"operation":"generate","model":"omni_flash_1_2","resolution":"{resolution}","duration":{duration},"aspectRatio":"16:9","outputs":1,"audio":{audio}}}}}"#,
                "a".repeat(64),
                "b".repeat(64),
                "c".repeat(64)
            );
            world()
                .store
                .submit(move |tx| {
                    resources::set_kv(
                        tx,
                        &format!("{}{JOB}", session::video_job_prefix(&owner.into())).into(),
                        &session::Document::new(parse_json(&record).unwrap())?,
                        1337,
                    )
                })
                .unwrap()
                .await
                .unwrap();
        }
    }

    fn private_file(path: &std::path::Path) -> fs::File {
        fs::File::options()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .unwrap()
    }

    fn rejected(reply: Option<Settled>) -> v5::ConnectorError {
        let payload = failure(reply);
        assert_eq!(payload.type_name, v5::ConnectorError::full_name());
        let error: v5::ConnectorError = decode_strict(&payload.payload).unwrap();
        let message = units(&error.message);
        for secret in [
            JOB,
            "generated-video",
            "alias.jpg",
            "poster.jpg",
            "original.mp4",
            "video:",
        ] {
            assert!(!message.contains(secret));
        }
        error
    }

    #[compio::test]
    #[ignore = "local client journey: set YCODING_TEST_VIDEO_CLIP, YCODING_TEST_VIDEO_POSTER and YCODING_TEST_VIDEO_TUI"]
    async fn generated_video_reopens_in_the_terminal_and_saves_the_original() {
        use ycoding_core::resources::memory::format::sha256;
        let fixture = Fixture::new("ses_video_journey").await;
        let media_dir = fixture.media.clone();
        let (clip, expected, media) = ycoding_core::exec::spawn_blocking(move || {
            let clip = PathBuf::from(std::env::var_os("YCODING_TEST_VIDEO_CLIP").unwrap());
            let poster = PathBuf::from(std::env::var_os("YCODING_TEST_VIDEO_POSTER").unwrap());
            assert!(clip.is_absolute() && poster.is_absolute());
            let expected = match clip.metadata().unwrap().len() {
                213_341 => "6ea4f107f6bb75e9060004325fee1724a4cfd19f371e00101674558fc13a006c",
                214_659 => "a4df4e64ed736b6a02404ee2f7401e59a8283237a9c6b229f9ae5d982b6e996d",
                size => panic!("unrecognized video fixture size: {size}"),
            };
            assert!((1..=524_288).contains(&poster.metadata().unwrap().len()));
            let original = fs::read(&clip).unwrap();
            let jpeg = fs::read(poster).unwrap();
            assert_eq!(sha256(&original), expected);
            if original.len() == 214_659 {
                assert_eq!(sha256(&jpeg), "71e501043464b7cd73eb4ba4a6f35431df2e984e325f894eb7bec683ad20814f");
            }
            private_file(&media_dir.join("original.mp4")).write_all_at(&original, 0).unwrap();
            fs::remove_file(media_dir.join("poster.jpg")).unwrap();
            private_file(&media_dir.join("poster.jpg")).write_all_at(&jpeg, 0).unwrap();
            let media = format!(r#"{{
                "original":{{"artifactID":"video:{JOB}:original","mime":"video/mp4","bytes":{},"digest":"{}","width":640,"height":360,"durationMs":3000,"audio":true}},
                "poster":{{"artifactID":"video:{JOB}:poster","mime":"image/jpeg","bytes":{},"digest":"{}"}}
            }}"#,original.len(),sha256(&original),jpeg.len(),sha256(&jpeg));
            (clip, expected, media)
        }).await.unwrap();
        fixture.record_completed(&media, "360p", 3, true).await;
        let owner = fixture.owner;
        support::insert_message(
            owner,
            "msg_user",
            "user",
            1,
            r#"{"text":"Make a short clip","time":{"created":1,"consumed":2}}"#,
        )
        .await;
        support::insert_message(owner,"msg_result","assistant",2, &format!(r#"{{
            "agent":"build","model":{{"providerID":"fixture","id":"model"}},"content":[{{
                "type":"tool","id":"call_video","name":"video_gen","executed":false,"time":{{"created":3,"ran":4,"completed":5}},
                "state":{{"status":"completed","input":{{"operation":"generate"}},"content":[],"structured":{{"video":{{
                    "jobID":"{JOB}","revision":1,"route":"flow","operation":"generate","stage":"generating","model":"omni_flash_1_2",
                    "duration":3,"resolution":"360p","aspectRatio":"16:9","audio":true
                }}}}}}
            }}],"cost":0,"tokens":{{"input":0,"output":0,"reasoning":0,"cache":{{"read":0,"write":0}}}},"time":{{"created":3,"completed":5}}
        }}"#)).await;
        world()
            .store
            .submit(move |tx| session::reserve_sequence(tx, &owner.into(), 5))
            .unwrap()
            .await
            .unwrap();
        let server =
            support::start(fixture.environment.services.clone(), standard().unwrap()).await;
        let address = server.address();
        let client_root = fixture.root.join("tui");
        let result = ycoding_core::exec::spawn_blocking(move || {
            let binary = PathBuf::from(std::env::var_os("YCODING_TEST_VIDEO_TUI").unwrap());
            assert!(binary.is_absolute() && binary.is_file());
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&client_root)
                .unwrap();
            std::process::Command::new(binary)
                .args([
                    "--exact",
                    "--ignored",
                    "session::tests::generated_video_event_to_player_and_saved_original",
                ])
                .env_clear()
                .env("YCODING_TEST_VIDEO_ORIGIN", format!("http://{address}"))
                .env("YCODING_TEST_VIDEO_CLIP", clip)
                .env("YCODING_TEST_VIDEO_SHA256", expected)
                .env("TMPDIR", &client_root)
                .env("HOME", &client_root)
                .env("PATH", client_root.join("player"))
                .current_dir(&client_root)
                .output()
        })
        .await;
        server.shutdown().await.unwrap();
        let output = result.unwrap().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success()
                && stdout.contains("test result: ok. 1 passed; 0 failed; 0 ignored;"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[compio::test]
    async fn video_private_storage_is_not_a_session_file() {
        let f = Fixture::new("ses_video_files").await;
        for remote in [false, true] {
            let read = |path: &str| {
                f.call(
                    remote,
                    f.owner,
                    "session.file.read",
                    v5::SessionFileReadRequest {
                        params: v5::SessionFileReadRequestParams {
                            session_id: text(f.owner),
                            path: text(path),
                        },
                    },
                )
            };
            let public: v5::SessionFileReadResult = result(read(PUBLIC).await);
            assert_eq!(public.data, b"public");
            for path in f.private_paths() {
                assert_eq!(
                    rejected(read(&path).await).code,
                    v5::ConnectorErrorCode::Forbidden as i32
                );
            }
        }
    }

    #[compio::test]
    async fn video_private_storage_is_not_a_path_artifact() {
        let f = Fixture::new("ses_video_paths").await;
        let read = |path: &str| v5::SessionArtifactReadRequestParams {
            session_id: text(f.owner),
            path: text(path),
            length: 6,
            ..Default::default()
        };
        for remote in [false, true] {
            let public: v5::SessionArtifactReadResult = result(f.read(remote, read(PUBLIC)).await);
            assert_eq!(public.data, b"public");
            for path in f.private_paths() {
                assert_eq!(
                    rejected(f.read(remote, read(&path)).await).code,
                    v5::ConnectorErrorCode::Forbidden as i32
                );
                rejected(f.resolve(remote, None, Some(&path), None).await);
            }
            let id = format!("session:{}:generated-video/{JOB}/poster.jpg", f.owner);
            rejected(f.resolve(remote, Some(&id), None, None).await);
            let id = format!("outside:{}", f.media.join("poster.jpg").display());
            rejected(f.resolve(remote, Some(&id), None, None).await);
            rejected(f.list(remote, None, Some("generated-video")).await);
            rejected(
                f.list(remote, None, Some(&format!("generated-video/{JOB}")))
                    .await,
            );
        }
    }

    #[compio::test]
    async fn video_media_ranges_are_pinned_to_the_recorded_session() {
        let f = Fixture::new("ses_video_ranges").await;
        f.seed_completed().await;
        let original = format!("video:{JOB}:original");
        let poster = format!("video:{JOB}:poster");
        let status = format!("video:{JOB}:status");
        let other = "ses_video_ranges_other";
        support::insert_session_of(
            "prj_ses_video_ranges",
            other,
            f.media
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .to_str()
                .unwrap(),
            None,
        )
        .await;
        let mut last = None;
        for remote in [false, true] {
            let clip: v5::SessionArtifactResolveResult =
                result(f.resolve(remote, Some(&original), None, None).await);
            let jpeg: v5::SessionArtifactResolveResult =
                result(f.resolve(remote, Some(&poster), None, None).await);
            let json: v5::SessionArtifactResolveResult =
                result(f.resolve(remote, Some(&status), None, None).await);
            assert_eq!(clip.size, SIZE);
            assert_eq!(jpeg.size, POSTER.len() as u64);
            assert!((1..=8192).contains(&json.size));
            for (asset, handle, mime, kind) in [
                (&clip, &original, "video/mp4", "video"),
                (&jpeg, &poster, "image/jpeg", "image"),
                (&json, &status, "application/json", "json"),
            ] {
                assert_eq!(units(&asset.owner_session_id), f.owner);
                assert_eq!(&units(&asset.artifact_id), handle);
                assert_eq!(asset.resolved_path, asset.artifact_id);
                assert_eq!(units(&asset.status), "ready");
                assert_eq!(units(&asset.kind), kind);
                assert_eq!(units(&asset.mime), mime);
                assert!(!units(&asset.revision).is_empty());
                assert_eq!(asset.modified_ms, 1337);
                assert!(asset.report_entry.is_none() && asset.entry_count.is_none());
            }
            let range = |asset: &v5::SessionArtifactResolveResult, offset, length| {
                v5::SessionArtifactReadRequestParams {
                    session_id: text(f.owner),
                    artifact_id: Some(asset.artifact_id.clone()),
                    path: asset.resolved_path.clone(),
                    resource: None,
                    expected_revision: Some(asset.revision.clone()),
                    offset,
                    length,
                }
            };
            let jpeg_read: v5::SessionArtifactReadResult =
                result(f.read(remote, range(&jpeg, 0, 524_288)).await);
            assert_eq!(jpeg_read.data, POSTER);
            assert_eq!(jpeg_read.mime.as_ref(), Some(&jpeg.mime));
            assert_eq!(jpeg_read.revision.as_ref(), Some(&jpeg.revision));
            let Some(Settled::Bulk(bulk)) = f.read(remote, range(&clip, 0, 524_288)).await else {
                panic!("expected a typed bulk range")
            };
            assert_eq!(bulk.type_name, v5::SessionArtifactReadResult::full_name());
            assert_eq!(bulk.content_kind, v5::ContentKind::TypedMessage);
            let first: v5::SessionArtifactReadResult = decode_strict(&bulk.body).unwrap();
            assert_eq!(first.size, SIZE);
            assert_eq!(first.data.len(), 524_288);
            assert_eq!(&first.data[..12], b"\0\0\0\x14ftypisom");
            assert!(first.data[12..].iter().all(|b| *b == 0));
            assert_eq!(first.mime.as_ref(), Some(&clip.mime));
            assert_eq!(first.revision.as_ref(), Some(&clip.revision));
            for (offset, length, want) in [(SIZE - 3, 17, "end"), (SIZE, 1, ""), (0, 0, "")] {
                let slice: v5::SessionArtifactReadResult =
                    result(f.read(remote, range(&clip, offset, length)).await);
                assert_eq!(slice.size, SIZE);
                assert_eq!(slice.data, want.as_bytes());
                assert_eq!(slice.revision.as_ref(), Some(&clip.revision));
            }
            let valid = range(&clip, 0, 4);
            for invalid in [
                v5::SessionArtifactReadRequestParams {
                    session_id: text(other),
                    ..valid.clone()
                },
                v5::SessionArtifactReadRequestParams {
                    expected_revision: Some(jpeg.revision.clone()),
                    ..valid.clone()
                },
                v5::SessionArtifactReadRequestParams {
                    artifact_id: None,
                    ..valid.clone()
                },
                v5::SessionArtifactReadRequestParams {
                    path: jpeg.resolved_path.clone(),
                    ..valid.clone()
                },
                v5::SessionArtifactReadRequestParams {
                    resource: Some(text("poster.jpg")),
                    ..valid.clone()
                },
                range(&clip, SIZE + 1, 1),
                range(&clip, 0, 524_289),
            ] {
                rejected(f.read(remote, invalid).await);
            }
            rejected(
                f.resolve(remote, Some(&original), Some(&original), None)
                    .await,
            );
            rejected(
                f.resolve(remote, Some(&original), None, Some("poster.jpg"))
                    .await,
            );
            rejected(
                f.resolve(
                    remote,
                    Some(&format!("video:{JOB}:original/..")),
                    None,
                    None,
                )
                .await,
            );
            rejected(f.list(remote, Some(&original), None).await);
            last = Some(valid);
        }
        let range = last.unwrap();
        fs::File::options()
            .write(true)
            .open(f.media.join("original.mp4"))
            .unwrap()
            .write_all_at(b"bad", SIZE - 3)
            .unwrap();
        rejected(f.read(true, range).await);
        rejected(f.resolve(false, Some(&original), None, None).await);
        fs::remove_dir_all(&f.media).unwrap();
        rejected(f.resolve(true, Some(&poster), None, None).await);
    }
}

#[cfg(unix)]
#[compio::test]
async fn artifact_ranges_and_html_companions_are_confined_to_the_recorded_session() {
    use std::{fs, os::unix::fs::symlink};
    use ycoding_core::{event_feed::Scope, ycoding_schema::session};

    let fixture =
        std::env::temp_dir().join(format!("ycoding-artifact-read-{}", std::process::id()));
    let directory = fixture.join("session");
    let report = directory.join("report");
    fs::create_dir_all(report.join("assets")).unwrap();
    let html = b"<!doctype html><title>Report</title>";
    for path in ["index.html", "report/index.HTML", "report/.hidden.html"] {
        fs::write(directory.join(path), html).unwrap();
    }
    let media = fs::File::create(report.join("assets/movie.mp4")).unwrap();
    use std::os::unix::fs::FileExt;
    let size = 5 * 1024 * 1024 + 4;
    media.set_len(size).unwrap();
    media.write_all_at(&[1, 2, 3, 4], size - 4).unwrap();
    fs::write(report.join("assets/data.json"), b"[]").unwrap();
    fs::write(report.join("assets/.secret.json"), b"[]").unwrap();
    fs::write(report.join("assets/script.sh"), b"data").unwrap();
    fs::write(fixture.join("outside.json"), b"[]").unwrap();
    fs::create_dir(report.join("assets/directory.js")).unwrap();
    symlink(
        fixture.join("outside.json"),
        report.join("assets/link.json"),
    )
    .unwrap();
    symlink(&fixture, report.join("assets/link")).unwrap();
    symlink(report.join("index.HTML"), report.join("link.html")).unwrap();
    support::insert_project("prj_artifact_range", directory.to_str().unwrap()).await;
    let session = "ses_artifact_range";
    support::insert_session_of(
        "prj_artifact_range",
        session,
        directory.to_str().unwrap(),
        None,
    )
    .await;

    let dispatcher = standard().unwrap();
    let peer = peer();
    let call = |scoped, session, path: &str, resource: Option<&str>, offset, length| {
        let request = request(
            "session.artifact.read",
            session_scope(scoped),
            v5::SessionArtifactReadRequest {
                params: v5::SessionArtifactReadRequestParams {
                    session_id: text(session),
                    path: text(path),
                    resource: resource.map(text),
                    offset,
                    length,
                    artifact_id: None,
                    expected_revision: None,
                },
            }
            .encode_to_vec(),
        );
        dispatcher.invoke_remote(environment(None), "remote-artifact".into(), &peer, request)
    };
    assert!(
        dispatcher.wired().contains(&"session.artifact.read"),
        "the range handler is registered"
    );
    let read =
        |path, resource, offset, length| call(session, session, path, resource, offset, length);
    let entry_path = report.join("index.HTML");
    let entry: v5::SessionArtifactReadResult =
        result(read(entry_path.to_str().unwrap(), None, 0, 1024).await);
    assert_eq!(
        (entry.data.as_slice(), entry.size),
        (html.as_slice(), html.len() as u64)
    );
    let tail: v5::SessionArtifactReadResult =
        result(read("report/index.HTML", Some("assets/movie.mp4"), size - 3, 32).await);
    assert_eq!((tail.data, tail.size), (vec![2, 3, 4], size));
    for (offset, length) in [(0, 0), (size, 1), (9_007_199_254_740_991, 1)] {
        let empty: v5::SessionArtifactReadResult =
            result(read("report/assets/movie.mp4", None, offset, length).await);
        assert!(empty.data.is_empty());
        assert_eq!(empty.size, size);
    }
    for (path, resource) in [
        ("index.html", Some("report/assets/data.json")),
        ("report/missing.html", Some("assets/data.json")),
        ("report/.hidden.html", Some("assets/data.json")),
        ("report/link.html", Some("assets/data.json")),
        ("report/assets/movie.mp4", Some("data.json")),
        ("report/index.HTML", Some("../index.html")),
        ("report/index.HTML", Some("assets/./data.json")),
        ("report/index.HTML", Some("assets/.secret.json")),
        ("report/index.HTML", Some("assets/script.sh")),
        ("report/index.HTML", Some("assets/directory.js")),
        ("report/index.HTML", Some("assets/link.json")),
        ("report/index.HTML", Some("assets/link/outside.json")),
        ("report/index.HTML", Some("/assets/data.json")),
        ("../outside.json", None),
        ("report/assets/link.json", None),
    ] {
        assert_eq!(
            failure(read(path, resource, 0, 10).await).type_name,
            v5::ConnectorError::full_name(),
            "{path}: {resource:?}"
        );
    }
    let outside_path = fixture.join("outside.json");
    let id = session::Id::new(session).unwrap();
    let asked = Arc::new(WaitQueue::new());
    let wake = asked.clone();
    let _subscription = world()
        .core
        .events
        .subscribe_types(
            Scope::Session(id.clone()),
            &["permission.asked"],
            move || wake.wake(),
        )
        .unwrap();
    let reject = async {
        asked.wait().await.unwrap();
        let (_, location) = world().core.locations.session_async(&id).await.unwrap();
        let pending = location.permissions.for_session(&id);
        let [request] = pending.as_slice() else {
            panic!("expected one outside-directory request");
        };
        assert_eq!(request.action.as_str(), Some("external_directory"));
        assert!(
            request
                .resources
                .contains(&fixture.join("*").to_str().unwrap().into())
        );
        location.permissions.reject(&request.id, None).unwrap();
        assert!(location.permissions.for_session(&id).is_empty());
    };
    let (denied, ()) = ycoding_core::exec::timeout(
        connector_support::WAIT,
        futures_util::future::join(read(outside_path.to_str().unwrap(), None, 0, 10), reject),
    )
    .await
    .expect("outside artifact read did not ask and settle after rejection");
    let error = failure(denied);
    assert_eq!(error.type_name, v5::ConnectorError::full_name());
    assert_eq!(
        decode_strict::<v5::ConnectorError>(&error.payload)
            .unwrap()
            .code,
        v5::ConnectorErrorCode::Forbidden as i32
    );
    failure(read("report/index.HTML", None, 9_007_199_254_740_992, 1).await);
    failure(read("report/index.HTML", None, 0, 1_048_577).await);
    failure(
        call(
            session,
            "ses_other_artifact",
            "report/index.HTML",
            None,
            0,
            1,
        )
        .await,
    );
    fs::remove_dir_all(fixture).unwrap();
}

#[compio::test]
async fn local_remote_controls_validate_boolean_and_persist_last_intent() {
    let saved = Arc::new(AtomicBool::new(false));
    let control = Control::load(Arc::new(Saved(saved.clone())), unenrolled()).await;
    let environment = environment(Some(control.clone()));
    let dispatcher = standard().unwrap();
    let off: v5::RemoteGetResult = result(
        dispatcher
            .invoke(
                environment.clone(),
                "local-test".into(),
                request("remote.get", machine(), Vec::new()),
            )
            .await,
    );
    assert_eq!(off.data.state, 1);
    assert_eq!(off.data.device, None);
    let invalid = failure(
        dispatcher
            .invoke(
                environment.clone(),
                "local-test".into(),
                request("remote.set", machine(), vec![10, 2, 8, 2]),
            )
            .await,
    );
    assert_eq!(invalid.type_name, v5::InvalidRequestError::full_name());
    assert!(!saved.load(Ordering::Acquire));
    let enabled: v5::RemoteSetResult = result(
        dispatcher
            .invoke(
                environment.clone(),
                "local-test".into(),
                request(
                    "remote.set",
                    machine(),
                    v5::RemoteSetRequest {
                        payload: v5::RemoteSetRequestPayload { enabled: true },
                    }
                    .encode_to_vec(),
                ),
            )
            .await,
    );
    assert_eq!(enabled.data.state, 2);
    assert!(saved.load(Ordering::Acquire));
    let previous = control.observe().borrow().0.generation;
    control.set(true).await.unwrap();
    assert_eq!(control.observe().borrow().0.generation, previous);
    let disabled: v5::RemoteSetResult = result(
        dispatcher
            .invoke(
                environment,
                "local-test".into(),
                request(
                    "remote.set",
                    machine(),
                    v5::RemoteSetRequest {
                        payload: v5::RemoteSetRequestPayload { enabled: false },
                    }
                    .encode_to_vec(),
                ),
            )
            .await,
    );
    assert_eq!(disabled.data.state, 1);
    assert_eq!(
        Control::load(Arc::new(Saved(saved)), unenrolled())
            .await
            .status()
            .state,
        State::Off
    );
}

#[compio::test]
async fn preference_file_is_atomic_private_and_preserves_malformed_data() {
    let directory = std::env::temp_dir().join(format!(
        "ycoding-connector-preference-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("remote-preference.json");
    let preference = PreferenceFile(path.clone());
    preference.save(true).await.unwrap();
    assert!(preference.load().await.unwrap());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    std::fs::write(&path, "not JSON").unwrap();
    let control = Control::load(Arc::new(preference), unenrolled()).await;
    assert_eq!(control.status().state, State::Error);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "not JSON");
    control.set(false).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "{\"enabled\":false}"
    );
    assert_eq!(std::fs::read_dir(directory).unwrap().count(), 1);
}

#[compio::test]
async fn outbound_connector_authenticates_negotiates_and_dispatches_without_a_local_socket() {
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let access = access(&relay, None);
    let (control, connector, saved) = setup(test_dispatcher(), access.clone()).await;
    let opening = relay.opening().await;
    wait_state(&control, State::On).await;
    let id = opening
        .request(
            operation("workspace.list").operation_id,
            machine(),
            v5::WorkspaceListRequest {
                payload: Default::default(),
            }
            .encode_to_vec(),
        )
        .await;
    let frame = relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == id)).await;
    let Some(v5::frame::Body::Result(result)) = frame.body else {
        unreachable!()
    };
    let Some(v5::result::Outcome::Success(payload)) = result.outcome else {
        panic!("request failed");
    };
    assert_eq!(
        decode_strict::<v5::WorkspaceListResult>(&payload.payload).unwrap(),
        listing()
    );
    assert_eq!(
        frame.connection_epoch.as_deref(),
        Some("relay-connection-1")
    );
    assert_eq!(access.calls.load(Ordering::Acquire), 1);
    connector.shutdown().await.unwrap();
    relay.closed(opening.generation).await;
    assert!(saved.load(Ordering::Acquire));
    relay.shutdown().await;
}

#[compio::test]
async fn remote_version_gate_rejects_wrong_ready_revision_but_accepts_digest_skew() {
    for (revision, corrupt, expected) in [(4, false, State::Error), (5, true, State::On)] {
        let mut relay = Relay::start(revision, corrupt, Budgets::default()).await;
        let access = access(&relay, None);
        let (control, connector, saved) = setup(test_dispatcher(), access.clone()).await;
        let opening = relay.opening().await;
        wait_state(&control, expected).await;
        assert_eq!(access.calls.load(Ordering::Acquire), 1);
        assert!(saved.load(Ordering::Acquire));
        connector.shutdown().await.unwrap();
        relay.closed(opening.generation).await;
        relay.shutdown().await;
    }
}

#[compio::test]
async fn mismatched_device_or_origin_never_reaches_the_relay_and_late_credentials_cannot_reenable()
{
    let relay = Relay::start(5, false, Budgets::default()).await;
    for wrong in [
        minted(&relay, &relay.origin(), "device-b", None),
        minted(&relay, "https://other.invalid", "device-a", None),
    ] {
        let (control, connector, _) = setup(test_dispatcher(), wrong).await;
        wait_state(&control, State::Error).await;
        assert_eq!(relay.upgrades(), 0);
        connector.shutdown().await.unwrap();
    }
    let held = Arc::new(WaitQueue::new());
    let late = access(&relay, Some(held.clone()));
    let (control, connector, saved) = setup(test_dispatcher(), late.clone()).await;
    ycoding_core::exec::timeout(connector_support::WAIT, late.entered.wait())
        .await
        .unwrap()
        .unwrap();
    control.set(false).await.unwrap();
    held.wake();
    connector.shutdown().await.unwrap();
    assert_eq!(relay.upgrades(), 0);
    assert_eq!(control.status().state, State::Off);
    assert!(!saved.load(Ordering::Acquire));
    relay.shutdown().await;
}

#[compio::test]
async fn relay_credential_expiry_reconnects_but_device_revocation_stops() {
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let access = access(&relay, None);
    let (control, connector, saved) = setup(test_dispatcher(), access.clone()).await;
    let first = relay.opening().await;
    wait_state(&control, State::On).await;
    let mut status = control.observe();

    first.commands.send(Command::Close(4401)).await.unwrap();
    let second = {
        use futures_util::FutureExt;
        futures_util::select! {
            opening = relay.opening().fuse() => opening,
            failed = status.wait_for(|(_, value)| value.state == State::Error).fuse() => {
                panic!("relay credential expiry stopped the connector: {:?}", failed.unwrap().1);
            }
        }
    };
    wait_state(&control, State::On).await;
    assert_ne!(first.generation, second.generation);
    assert_eq!(access.calls.load(Ordering::Acquire), 2);

    second.commands.send(Command::Close(4403)).await.unwrap();
    wait_state(&control, State::Error).await;
    assert!(
        ycoding_core::exec::timeout(Duration::from_millis(300), relay.openings.recv())
            .await
            .is_err()
    );
    assert_eq!(access.calls.load(Ordering::Acquire), 2);
    assert!(saved.load(Ordering::Acquire));
    connector.shutdown().await.unwrap();
    relay.shutdown().await;
}

#[compio::test]
async fn relay_close_before_ready_reports_handshake_failure_and_reconnects() {
    assert_eq!(
        relay_retry_message(FirstConnection::CloseBeforeReady(1012)).await,
        "The relay closed the connection before Remote became ready; retrying."
    );
}

#[compio::test]
async fn relay_silent_before_ready_reports_handshake_timeout_and_reconnects() {
    assert_eq!(
        relay_retry_message(FirstConnection::WithholdReady).await,
        "The relay did not complete the Remote handshake in time; retrying."
    );
}

#[compio::test]
async fn relay_upgrade_refusal_reports_unavailable_and_reconnects() {
    assert_eq!(
        relay_retry_message(FirstConnection::RefuseUpgrade).await,
        "The relay declined the WebSocket upgrade; retrying."
    );
}

#[compio::test]
async fn recovery_default_connector_detects_a_silent_leg_while_local_reads_continue() {
    use compio::net::{TcpListener, TcpStream};
    use futures_channel::oneshot;
    use ycoding_client::{Client, Endpoint, Scope, from_json};
    use ycoding_core::{exec::timeout, ycoding_schema::parse_json};

    const SESSION: &str = "ses_silent_connector";
    async fn read(relay: &mut Relay, opening: &connector_support::Opening) {
        relay
            .matching(opening.generation, |frame| {
                matches!(
                    frame.body,
                    Some(v5::frame::Body::Control(v5::Control {
                        kind: Some(v5::control::Kind::Ping(_))
                    }))
                )
            })
            .await;
        let request = opening
            .request(
                operation("session.get").operation_id,
                session_scope(SESSION),
                v5::SessionGetRequest {
                    params: v5::SessionGetRequestParams {
                        session_id: text(SESSION),
                    },
                }
                .encode_to_vec(),
            )
            .await;
        let frame = relay.matching(opening.generation, |frame| {
            matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == request)
        }).await;
        let Some(v5::frame::Body::Result(result)) = frame.body else {
            unreachable!()
        };
        assert_eq!(result.operation_id, operation("session.get").operation_id);
        let Some(v5::result::Outcome::Success(payload)) = result.outcome else {
            panic!("session.get was not successful")
        };
        let result = decode_strict::<v5::SessionGetResult>(&payload.payload).unwrap();
        assert_eq!(units(&result.data.id), SESSION);
    }

    let directory = world().global_config.join("silent-connector");
    std::fs::create_dir_all(&directory).unwrap();
    support::insert_session(SESSION, directory.to_str().unwrap(), None).await;
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let target = relay.address;
    let (cut, pause) = oneshot::channel();
    let (restored, reachability) = oneshot::channel();
    let proxy = ycoding_core::exec::spawn_local(async move {
        let (agent, _) = listener.accept().await.unwrap();
        let upstream = TcpStream::connect(target).await.unwrap();
        {
            let traffic = compio::io::util::copy_bidirectional(&agent, &upstream);
            assert!(matches!(
                futures_util::future::select(pause, std::pin::pin!(traffic)).await,
                futures_util::future::Either::Left((Ok(()), _))
            ));
        }
        restored.send(Instant::now()).unwrap();
        let (next, _) = listener.accept().await.unwrap();
        drop((agent, upstream));
        let replacement = TcpStream::connect(target).await.unwrap();
        let _ = compio::io::util::copy_bidirectional(next, replacement).await;
    });
    let mut access = minted(&relay, &origin, "device-a", None);
    Arc::get_mut(&mut access).unwrap().enrolled = origin;
    let control = Control::open(&directory).await.unwrap();
    let environment = environment(Some(control.clone()));
    let server = support::start(environment.services.clone(), standard().unwrap()).await;
    let local =
        Client::connect(Endpoint::explicit(&format!("http://{}", server.address()), None).unwrap())
            .await
            .unwrap();
    let mut settings = Settings::new(access.clone());
    settings.link_silence = Duration::from_millis(1_500);
    let connector = Connector::start(
        control.clone(),
        settings,
        environment,
        Arc::new(standard().unwrap()),
    )
    .unwrap();
    control.set(true).await.unwrap();
    let first = relay.opening().await;
    wait_state(&control, State::On).await;
    read(&mut relay, &first).await;
    let mut status = control.observe();
    cut.send(()).unwrap();
    let restored = timeout(connector_support::WAIT, reachability)
        .await
        .unwrap()
        .unwrap();
    let local_read = timeout(
        Duration::from_secs(1),
        local.call(
            "health.get",
            Scope::Machine,
            from_json(parse_json("{}").unwrap()),
        ),
    )
    .await;
    timeout(
        connector_support::WAIT,
        status.wait_for(|(_, value)| value.state == State::Connecting),
    )
    .await
    .unwrap()
    .unwrap();
    let detected = restored.elapsed();
    let second = relay.opening().await;
    assert_eq!(second.generation, first.generation + 1);
    wait_state(&control, State::On).await;
    read(&mut relay, &second).await;
    let recovered = restored.elapsed();
    assert_eq!(relay.upgrades(), 2);
    assert_eq!(access.calls.load(Ordering::Acquire), 2);
    connector.shutdown().await.unwrap();
    timeout(connector_support::WAIT, proxy)
        .await
        .unwrap()
        .unwrap();
    relay.shutdown().await;
    local.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
    local_read
        .expect("local health stalled during remote silence")
        .unwrap();
    assert!(
        recovered <= Duration::from_secs(3),
        "silent QMux leg: detected after {detected:?}, first correct read after {recovered:?}"
    );
}

async fn forward(from: &compio::net::TcpStream, to: &compio::net::TcpStream, held: &AtomicBool) {
    use compio::io::{AsyncRead, AsyncWriteExt};
    let (mut from, mut to) = (from, to);
    let mut buffer = Vec::with_capacity(64 * 1024);
    loop {
        let compio::BufResult(read, filled) = from.read(buffer).await;
        if !matches!(read, Ok(count) if count > 0) {
            return;
        }
        while held.load(Ordering::Acquire) {
            ycoding_core::exec::sleep(Duration::from_millis(20)).await;
        }
        let compio::BufResult(written, mut back) = to.write_all(filled).await;
        if written.is_err() {
            return;
        }
        back.clear();
        buffer = back;
    }
}

#[compio::test]
async fn recovery_a_short_stall_keeps_the_leg_and_delivers_what_was_asked_meanwhile() {
    use compio::net::{TcpListener, TcpStream};

    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let target = relay.address;
    let held = Arc::new(AtomicBool::new(false));
    let gate = held.clone();
    let mut proxy = ycoding_core::exec::spawn_local(async move {
        let (agent, _) = listener.accept().await.unwrap();
        let upstream = TcpStream::connect(target).await.unwrap();
        futures_util::future::join(
            forward(&agent, &upstream, &gate),
            forward(&upstream, &agent, &gate),
        )
        .await;
    });
    let mut access = minted(&relay, &origin, "device-a", None);
    Arc::get_mut(&mut access).unwrap().enrolled = origin;
    let saved = Arc::new(AtomicBool::new(false));
    let control = Control::load(Arc::new(Saved(saved)), unenrolled()).await;
    let connector = Connector::start(
        control.clone(),
        Settings::new(access),
        environment(Some(control.clone())),
        Arc::new(standard().unwrap()),
    )
    .unwrap();
    control.set(true).await.unwrap();
    let opening = relay.opening().await;
    wait_state(&control, State::On).await;

    held.store(true, Ordering::Release);
    let asked = opening
        .request(
            operation("workspace.list").operation_id,
            machine(),
            v5::WorkspaceListRequest {
                payload: Default::default(),
            }
            .encode_to_vec(),
        )
        .await;
    ycoding_core::exec::sleep(Duration::from_secs(4)).await;
    held.store(false, Ordering::Release);
    let released = Instant::now();
    relay
        .matching(opening.generation, |frame| {
            matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == asked)
        })
        .await;

    assert!(released.elapsed() < Duration::from_secs(5));
    assert_eq!(relay.upgrades(), 1);
    assert_eq!(control.status().state, State::On);
    connector.shutdown().await.unwrap();
    proxy.abort();
    relay.shutdown().await;
}

async fn unhurried_connector(relay: &Relay) -> (Control, Connector) {
    let saved = Arc::new(AtomicBool::new(false));
    let control = Control::load(Arc::new(Saved(saved)), unenrolled()).await;
    let mut settings = Settings::new(access(relay, None));
    settings.reconnect_initial = Duration::from_millis(30);
    let connector = Connector::start(
        control.clone(),
        settings,
        environment(Some(control.clone())),
        Arc::new(test_dispatcher()),
    )
    .unwrap();
    control.set(true).await.unwrap();
    (control, connector)
}

#[compio::test]
async fn a_connector_refused_while_the_relay_still_holds_its_lost_leg_is_back_within_seconds() {
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let (control, connector) = unhurried_connector(&relay).await;
    let first = relay.opening().await;
    wait_state(&control, State::On).await;
    first.commands.send(Command::Close(1012)).await.unwrap();
    for _ in 0..2 {
        let refused = relay.opening().await;
        refused.commands.send(Command::Close(4409)).await.unwrap();
    }
    relay.opening().await;
    wait_state(&control, State::On).await;
    connector.shutdown().await.unwrap();
    relay.shutdown().await;
}

#[compio::test]
async fn a_second_computer_refused_by_the_relay_stays_held_off() {
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let (_control, connector) = unhurried_connector(&relay).await;
    let refused = relay.opening().await;
    refused.commands.send(Command::Close(4409)).await.unwrap();
    ycoding_core::exec::sleep(Duration::from_secs(5)).await;
    assert!(relay.openings.try_recv().is_err());
    connector.shutdown().await.unwrap();
    relay.shutdown().await;
}

#[compio::test]
async fn short_established_connections_keep_exponential_backoff() {
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let saved = Arc::new(AtomicBool::new(false));
    let control = Control::load(Arc::new(Saved(saved)), unenrolled()).await;
    let mut settings = Settings::new(access(&relay, None));
    settings.reconnect_initial = Duration::from_millis(80);
    settings.reconnect_max = Duration::from_millis(320);
    let connector = Connector::start(
        control.clone(),
        settings,
        environment(Some(control.clone())),
        Arc::new(test_dispatcher()),
    )
    .unwrap();
    control.set(true).await.unwrap();

    let first = relay.opening().await;
    wait_state(&control, State::On).await;
    first.commands.send(Command::Close(1012)).await.unwrap();
    let first_retry = Instant::now();
    let second = relay.opening().await;
    assert!(first_retry.elapsed() >= Duration::from_millis(70));
    wait_state(&control, State::On).await;

    second.commands.send(Command::Close(1012)).await.unwrap();
    let second_retry = Instant::now();
    let third = relay.opening().await;
    assert!(
        second_retry.elapsed() >= Duration::from_millis(150),
        "a short successful handshake reset the reconnect backoff"
    );

    connector.shutdown().await.unwrap();
    relay.closed(third.generation).await;
    relay.shutdown().await;
}

async fn relay_retry_message(first: FirstConnection) -> &'static str {
    let relay = Relay::spawn(5, false, Budgets::default(), first).await;
    let saved = Arc::new(AtomicBool::new(false));
    let control = Control::load(Arc::new(Saved(saved.clone())), unenrolled()).await;
    let mut status = control.observe();
    let mut settings = Settings::new(access(&relay, None));
    settings.reconnect_initial = Duration::from_millis(500);
    let connector = Connector::start(
        control.clone(),
        settings,
        environment(Some(control.clone())),
        Arc::new(test_dispatcher()),
    )
    .unwrap();
    control.set(true).await.unwrap();
    let message = ycoding_core::exec::timeout(
        connector_support::WAIT,
        status.wait_for(|(_, value)| value.state == State::Connecting && value.message.is_some()),
    )
    .await
    .unwrap()
    .unwrap()
    .1
    .message;
    wait_state(&control, State::On).await;
    assert_eq!(relay.upgrades(), 2);
    assert!(saved.load(Ordering::Acquire));
    connector.shutdown().await.unwrap();
    relay.shutdown().await;
    message.unwrap()
}

#[compio::test]
async fn revoked_device_upgrade_stops_without_a_second_dial() {
    let relay = Relay::spawn(5, false, Budgets::default(), FirstConnection::Gone).await;
    let (control, connector, _) = setup(test_dispatcher(), access(&relay, None)).await;
    wait_state(&control, State::Error).await;
    connector.shutdown().await.unwrap();
    assert_eq!(relay.upgrades(), 1);
    relay.shutdown().await;
}

#[compio::test]
async fn initial_relay_4401_stops_before_establishment_without_retrying() {
    let mut relay = Relay::spawn(
        5,
        false,
        Budgets::default(),
        FirstConnection::CloseBeforeReady(4401),
    )
    .await;
    let access = access(&relay, None);
    let (control, connector, saved) = setup(test_dispatcher(), access.clone()).await;
    let first = relay.opening().await;
    wait_state(&control, State::Error).await;
    relay.closed(first.generation).await;
    assert!(
        ycoding_core::exec::timeout(Duration::from_millis(300), relay.openings.recv())
            .await
            .is_err()
    );
    assert_eq!(access.calls.load(Ordering::Acquire), 1);
    assert!(saved.load(Ordering::Acquire));
    connector.shutdown().await.unwrap();
    relay.shutdown().await;
}

#[compio::test]
async fn a_read_deadline_waits_for_normal_queue_room_without_losing_siblings() {
    let status = v5::SessionStatusResult {
        running: v5::SessionStatusResultRunning {
            items: (0..40)
                .map(|index| text(&format!("ses_pressure_{index:04}")))
                .collect(),
        },
        ..Default::default()
    };
    let budgets = Budgets {
        normal_queue_bytes: status.encoded_len() as u64 + 120,
        normal_window_bytes: status.encoded_len() as u64 + 256,
        ..Budgets::default()
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let mut dispatcher = Dispatcher::new(OPERATIONS.clone());
    dispatcher
        .handle("session.status", move |_, _: v5::SessionStatusRequest| {
            let status = status.clone();
            async move { Ok(status) }
        })
        .unwrap();
    dispatcher
        .handle("workspace.list", move |_, _: v5::WorkspaceListRequest| {
            count.fetch_add(1, Ordering::AcqRel);
            std::future::pending::<Result<v5::WorkspaceListResult, ycoding_runtime::Failure>>()
        })
        .unwrap();
    let mut relay = Relay::start(
        5,
        false,
        Budgets {
            credit_delay_ms: 6_000,
            ..budgets.clone()
        },
    )
    .await;
    let (control, connector, _) =
        setup_with_budgets(dispatcher, access(&relay, None), budgets.clone()).await;
    let opening = relay.opening().await;
    wait_state(&control, State::On).await;
    let read_status = || {
        opening.request(
            operation("session.status").operation_id,
            machine(),
            v5::SessionStatusRequest::default().encode_to_vec(),
        )
    };
    let first = read_status().await;
    let first = relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == first && matches!(result.outcome, Some(v5::result::Outcome::Success(_))))).await;
    assert!(2 * first.encoded_len() as u64 > budgets.normal_window_bytes);

    let sibling = read_status().await;
    let slow = opening
        .request(
            operation("workspace.list").operation_id,
            machine(),
            v5::WorkspaceListRequest::default().encode_to_vec(),
        )
        .await;
    relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == sibling && matches!(result.outcome, Some(v5::result::Outcome::Success(_))))).await;
    let frame = relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == slow)).await;
    assert!((first.encoded_len() + frame.encoded_len()) as u64 > budgets.normal_queue_bytes);
    let Some(v5::frame::Body::Result(v5::Result {
        outcome: Some(v5::result::Outcome::Error(error)),
        ..
    })) = frame.body
    else {
        panic!("expected a typed read refusal");
    };
    let error = decode_strict::<v5::ConnectorError>(&error.payload).unwrap();
    assert_eq!(error.code, v5::ConnectorErrorCode::InternalError as i32);
    assert_eq!(
        units(&error.message),
        "The runtime could not complete the read in time"
    );
    assert_eq!(calls.load(Ordering::Acquire), 1);
    connector.shutdown().await.unwrap();
    relay.shutdown().await;
}

#[compio::test]
async fn expired_delivery_credit_reconnects_instead_of_stopping_the_connector() {
    let mut relay = Relay::spawn(
        5,
        false,
        Budgets::default(),
        FirstConnection::WithholdInventoryCredit,
    )
    .await;
    let access = access(&relay, None);
    let (control, connector, _) = setup_with_budgets(
        test_dispatcher(),
        access.clone(),
        Budgets {
            delivery_timeout_ms: 500,
            ..Budgets::default()
        },
    )
    .await;
    let first = relay.opening().await;
    relay.matching(first.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Control(control)) if matches!(control.kind, Some(v5::control::Kind::InventoryInvalidated(_))))).await;
    let mut status = control.observe();
    let outcome = {
        use futures_util::FutureExt;
        futures_util::select! {
            opening = relay.opening().fuse() => Ok(opening),
            failed = status.wait_for(|(_, value)| value.state == State::Error).fuse() => Err(failed.unwrap().1.clone()),
        }
    };
    if outcome.is_ok() {
        wait_state(&control, State::On).await;
    }
    connector.shutdown().await.unwrap();
    relay.shutdown().await;
    assert_eq!(
        outcome
            .expect("delivery credit expiry must be recoverable")
            .generation,
        first.generation + 1
    );
    assert_eq!(access.calls.load(Ordering::Acquire), 2);
}

#[compio::test]
async fn established_disconnect_reconnects_and_unknown_mutations_are_never_replayed() {
    reconnect_without_replay(Some(1001)).await;
}

#[compio::test]
async fn abrupt_tcp_disconnect_reconnects_and_unknown_mutations_are_never_replayed() {
    reconnect_without_replay(None).await;
}

async fn reconnect_without_replay(close_code: Option<u16>) {
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(WaitQueue::new());
    let release = Arc::new(WaitQueue::new());
    let finished = Arc::new(WaitQueue::new());
    let mut dispatcher = test_dispatcher();
    let count = calls.clone();
    let entered = started.clone();
    let resume = release.clone();
    let ended = finished.clone();
    dispatcher
        .handle("keepAwake.set", move |_, _: v5::KeepAwakeSetRequest| {
            let count = count.clone();
            let entered = entered.clone();
            let resume = resume.clone();
            let ended = ended.clone();
            async move {
                count.fetch_add(1, Ordering::AcqRel);
                entered.wake();
                let _ = resume.wait().await;
                ended.wake();
                Ok(v5::KeepAwakeSetResult {
                    data: v5::KeepAwakeStatus {
                        state: 3,
                        message: None,
                        ..Default::default()
                    },
                })
            }
        })
        .unwrap();
    let (control, connector, _) = setup(dispatcher, access(&relay, None)).await;
    let first = relay.opening().await;
    wait_state(&control, State::On).await;
    let id = first
        .request(
            operation("keepAwake.set").operation_id,
            machine(),
            v5::KeepAwakeSetRequest {
                payload: v5::KeepAwakeSetRequestPayload { enabled: true },
            }
            .encode_to_vec(),
        )
        .await;
    ycoding_core::exec::timeout(connector_support::WAIT, started.wait())
        .await
        .unwrap()
        .unwrap();
    let disconnected = std::time::Instant::now();
    if let Some(code) = close_code {
        first.commands.send(Command::Close(code)).await.unwrap();
    }
    drop(first);
    let second = relay.opening().await;
    wait_state(&control, State::On).await;
    eprintln!(
        "reconnect_on_us={} close_code={close_code:?}",
        disconnected.elapsed().as_micros()
    );
    let new_id = second
        .request(
            operation("workspace.list").operation_id,
            machine(),
            v5::WorkspaceListRequest {
                payload: Default::default(),
            }
            .encode_to_vec(),
        )
        .await;
    assert_eq!(id, new_id);
    release.wake();
    ycoding_core::exec::timeout(connector_support::WAIT, finished.wait())
        .await
        .unwrap()
        .unwrap();
    let frame = relay.matching(second.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == new_id)).await;
    let Some(v5::frame::Body::Result(result)) = frame.body else {
        unreachable!()
    };
    assert_eq!(
        result.operation_id,
        operation("workspace.list").operation_id
    );
    assert_eq!(calls.load(Ordering::Acquire), 1);
    connector.shutdown().await.unwrap();
    relay.shutdown().await;
}

#[compio::test]
async fn local_socket_rejects_connector_only_requests_even_when_a_handler_is_wired() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let mut dispatcher = Dispatcher::new(OPERATIONS.clone());
    dispatcher
        .handle("workspace.list", move |_, _: v5::WorkspaceListRequest| {
            count.fetch_add(1, Ordering::AcqRel);
            async { Ok(listing()) }
        })
        .unwrap();
    let server = support::start(services(LocalAuth::disabled(), false), dispatcher).await;
    let mut client = support::Client::open(server.address(), &[]).await.unwrap();
    client.pump().await;
    let frame = v5::Frame {
        revision: 5,
        connection_epoch: Some(client.epoch.clone()),
        ledger: Some(v5::LedgerClass::Normal as i32),
        delivery_ordinal: Some(1),
        tiny_consumed_through: None,
        body: Some(v5::frame::Body::Request(request(
            "workspace.list",
            machine(),
            v5::WorkspaceListRequest {
                payload: Default::default(),
            }
            .encode_to_vec(),
        ))),
    };
    client.socket.send_binary(&frame.encode_to_vec()).await;
    assert_eq!(client.closed().await.0, 1002);
    assert_eq!(calls.load(Ordering::Acquire), 0);
    server.shutdown().await.unwrap();
}

#[compio::test]
async fn queued_cancel_does_not_start_a_mutation_or_block_independent_reads() {
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let entered = Arc::new(WaitQueue::new());
    let release = Arc::new(WaitQueue::new());
    let mut dispatcher = test_dispatcher();
    let count = calls.clone();
    let started = entered.clone();
    let resume = release.clone();
    dispatcher
        .handle("keepAwake.set", move |_, _: v5::KeepAwakeSetRequest| {
            let count = count.clone();
            let started = started.clone();
            let resume = resume.clone();
            async move {
                count.fetch_add(1, Ordering::AcqRel);
                started.wake();
                let _ = resume.wait().await;
                Ok(v5::KeepAwakeSetResult {
                    data: v5::KeepAwakeStatus {
                        state: 3,
                        message: None,
                        ..Default::default()
                    },
                })
            }
        })
        .unwrap();
    let (control, connector, _) = setup(dispatcher, access(&relay, None)).await;
    let opening = relay.opening().await;
    wait_state(&control, State::On).await;
    let payload = v5::KeepAwakeSetRequest {
        payload: v5::KeepAwakeSetRequestPayload { enabled: true },
    }
    .encode_to_vec();
    let first = opening
        .request(
            operation("keepAwake.set").operation_id,
            machine(),
            payload.clone(),
        )
        .await;
    ycoding_core::exec::timeout(connector_support::WAIT, entered.wait())
        .await
        .unwrap()
        .unwrap();
    let second = opening
        .request(operation("keepAwake.set").operation_id, machine(), payload)
        .await;
    let cancelled = opening.cancel(second).await;
    relay
        .matching(opening.generation, |frame| {
            frame
                .tiny_consumed_through
                .is_some_and(|ordinal| ordinal >= cancelled)
        })
        .await;
    let read = opening
        .request(
            operation("workspace.list").operation_id,
            machine(),
            v5::WorkspaceListRequest {
                payload: Default::default(),
            }
            .encode_to_vec(),
        )
        .await;
    relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == read)).await;
    release.wake();
    relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == first)).await;
    connector.shutdown().await.unwrap();
    assert_eq!(calls.load(Ordering::Acquire), 1);
    relay.shutdown().await;
}

#[compio::test]
async fn bulk_bytes_cross_credit_windows_without_truncation_and_small_results_make_progress() {
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let expected = v5::WorkspaceListResult {
        data: v5::WorkspaceListResultData {
            items: (0..1000)
                .map(|index| v5::ConnectorWorkspace {
                    id: text(&format!("wsp_{index}")),
                    project_id: text("prj_fixture"),
                    directory: text("/recorded-fixture"),
                    workspace_id: None,
                    name: Some(text(&"x".repeat(800))),
                    branch: None,
                })
                .collect(),
        },
    };
    let encoded = expected.encode_to_vec();
    assert!(encoded.len() > Budgets::default().bulk_window_bytes as usize);
    let response = expected.clone();
    let mut dispatcher = Dispatcher::new(OPERATIONS.clone());
    dispatcher
        .handle(
            "workspace.list",
            move |_, request: v5::WorkspaceListRequest| {
                let response = if request.payload.sessions_only == Some(true) {
                    listing()
                } else {
                    response.clone()
                };
                async move { Ok(response) }
            },
        )
        .unwrap();
    let (control, connector, _) = setup(dispatcher, access(&relay, None)).await;
    let opening = relay.opening().await;
    wait_state(&control, State::On).await;
    let large = opening
        .request(
            operation("workspace.list").operation_id,
            machine(),
            v5::WorkspaceListRequest {
                payload: Default::default(),
            }
            .encode_to_vec(),
        )
        .await;
    let started = relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::BulkStart(start)) if start.request_id == large)).await;
    let Some(v5::frame::Body::BulkStart(start)) = started.body else {
        unreachable!()
    };
    assert_eq!(start.byte_count as usize, encoded.len());
    let small_started = Instant::now();
    let small = opening
        .request(
            operation("workspace.list").operation_id,
            machine(),
            v5::WorkspaceListRequest {
                payload: v5::WorkspaceListRequestPayload {
                    sessions_only: Some(true),
                },
            }
            .encode_to_vec(),
        )
        .await;
    let mut bytes = Vec::new();
    let mut small_before_end = false;
    loop {
        let frame = relay
            .matching(opening.generation, |frame| {
                matches!(
                    &frame.body,
                    Some(
                        v5::frame::Body::BulkPiece(_)
                            | v5::frame::Body::BulkEnd(_)
                            | v5::frame::Body::Result(_)
                    )
                )
            })
            .await;
        match frame.body.unwrap() {
            v5::frame::Body::Result(result) => {
                assert_eq!(result.request_id, small);
                eprintln!(
                    "qmux_small_during_bulk_us={} bulk_received={} bulk_total={}",
                    small_started.elapsed().as_micros(),
                    bytes.len(),
                    encoded.len()
                );
                small_before_end = true;
            }
            v5::frame::Body::BulkPiece(piece) => {
                assert_eq!(piece.transfer_id, start.transfer_id);
                assert_eq!(piece.offset as usize, bytes.len());
                bytes.extend(piece.data);
            }
            v5::frame::Body::BulkEnd(end) => {
                assert_eq!(end.transfer_id, start.transfer_id);
                assert!(matches!(
                    end.outcome,
                    Some(v5::bulk_end::Outcome::Success(_))
                ));
                break;
            }
            _ => unreachable!(),
        }
    }
    assert!(small_before_end);
    assert_eq!(bytes, encoded);
    assert_eq!(
        decode_strict::<v5::WorkspaceListResult>(&bytes).unwrap(),
        expected
    );
    assert!(relay.bulk_credits() > 0);
    connector.shutdown().await.unwrap();
    relay.shutdown().await;
}

#[compio::test]
async fn connection_epoch_and_input_byte_limits_reject_before_domain_dispatch() {
    for oversized in [false, true] {
        let mut relay = Relay::start(5, false, Budgets::default()).await;
        let (control, connector, _) = setup(test_dispatcher(), access(&relay, None)).await;
        let opening = relay.opening().await;
        wait_state(&control, State::On).await;
        let frame = v5::Frame {
            revision: 5,
            connection_epoch: Some(
                if oversized {
                    "relay-connection-1"
                } else {
                    "obsolete-epoch"
                }
                .into(),
            ),
            ledger: Some(v5::LedgerClass::Normal as i32),
            delivery_ordinal: Some(1),
            tiny_consumed_through: None,
            body: Some(v5::frame::Body::Request(request(
                "workspace.list",
                machine(),
                if oversized {
                    vec![0; ycoding_protocol::limits::CLIENT_FRAME_BYTES as usize + 1]
                } else {
                    v5::WorkspaceListRequest {
                        payload: Default::default(),
                    }
                    .encode_to_vec()
                },
            ))),
        };
        opening.commands.send(Command::Raw(frame)).await.unwrap();
        wait_state(&control, State::Error).await;
        connector.shutdown().await.unwrap();
        relay.shutdown().await;
    }
}

#[compio::test]
async fn a_forged_relay_context_settles_alone_before_dispatch_and_the_connection_keeps_serving() {
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let (control, connector, _) = setup(test_dispatcher(), access(&relay, None)).await;
    let opening = relay.opening().await;
    wait_state(&control, State::On).await;
    let context = v5::McpEventsRequestContext {
        request_id: text("relay-frame-7"),
        principal: v5::McpEventsRequestContextPrincipal {
            owner_id: text("owner-a"),
            device_id: text("device-a"),
            client_id: text("client-a"),
        },
        epoch: text("epoch-forged"),
    }
    .encode_to_vec();
    let mut payload = v5::SessionPromptRequestPayload {
        text: text("hello"),
        ..Default::default()
    }
    .encode_to_vec();
    payload.push(0x42);
    prost::encoding::encode_varint(context.len() as u64, &mut payload);
    payload.extend(context);
    let params = v5::SessionPromptRequestParams {
        session_id: text("ses_forged"),
    }
    .encode_to_vec();
    let mut forged = vec![0x0a];
    prost::encoding::encode_varint(params.len() as u64, &mut forged);
    forged.extend(params);
    forged.push(0x12);
    prost::encoding::encode_varint(payload.len() as u64, &mut forged);
    forged.extend(payload);
    let id = opening
        .request(
            operation("session.prompt").operation_id,
            session_scope("ses_forged"),
            forged,
        )
        .await;
    let frame = relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == id)).await;
    let Some(v5::frame::Body::Result(result)) = frame.body else {
        unreachable!()
    };
    let Some(v5::result::Outcome::Error(error)) = result.outcome else {
        panic!("a forged relay context was admitted");
    };
    assert_eq!(error.type_name, v5::ConnectorError::full_name());
    assert_eq!(
        decode_strict::<v5::ConnectorError>(&error.payload)
            .unwrap()
            .code,
        v5::ConnectorErrorCode::UnknownOperation as i32
    );
    let id = opening
        .request(
            operation("workspace.list").operation_id,
            machine(),
            v5::WorkspaceListRequest {
                payload: Default::default(),
            }
            .encode_to_vec(),
        )
        .await;
    let frame = relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == id)).await;
    let Some(v5::frame::Body::Result(result)) = frame.body else {
        unreachable!()
    };
    assert!(matches!(
        result.outcome,
        Some(v5::result::Outcome::Success(_))
    ));
    connector.shutdown().await.unwrap();
    relay.shutdown().await;
}

#[compio::test]
async fn connector_conflict_has_its_own_backoff_and_disable_cancels_recovery() {
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let (control, connector, _) = setup(test_dispatcher(), access(&relay, None)).await;
    let opening = relay.opening().await;
    wait_state(&control, State::On).await;
    let closed_at = Instant::now();
    opening.commands.send(Command::Close(4409)).await.unwrap();
    let replacement = relay.opening().await;
    assert!(closed_at.elapsed() >= Duration::from_millis(100));
    wait_state(&control, State::On).await;
    replacement
        .commands
        .send(Command::Close(1001))
        .await
        .unwrap();
    wait_state(&control, State::Connecting).await;
    control.set(false).await.unwrap();
    connector.shutdown().await.unwrap();
    assert!(relay.openings.try_recv().is_err());
    assert_eq!(control.status().state, State::Off);
    relay.shutdown().await;
}

#[compio::test]
async fn managed_child_admission_rejects_input_but_preserves_btw_and_owning_scope() {
    let directory =
        std::env::temp_dir().join(format!("ycoding-connector-family-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    support::insert_project("prj_connector_family", directory.to_str().unwrap()).await;
    for id in [
        "ses_connector_root",
        "ses_connector_managed",
        "ses_connector_btw",
    ] {
        support::insert_session_of(
            "prj_connector_family",
            id,
            directory.to_str().unwrap(),
            None,
        )
        .await;
    }
    world()
        .store
        .submit(|tx| {
            for id in ["ses_connector_managed", "ses_connector_btw"] {
                let key = ycoding_core::ycoding_store::tuple_key(&[
                    ycoding_core::ycoding_store::KeyPart::String(&id.into()),
                ]);
                let mut row = tx
                    .get::<ycoding_core::ycoding_store::session::SessionTable>(&key)?
                    .unwrap();
                row.parent_id = Some("ses_connector_root".into());
                row.agent = (id == "ses_connector_btw").then(|| "btw".into());
                ycoding_core::ycoding_store::session::SessionTable::put(tx, &row)?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let mut dispatcher = Dispatcher::new(OPERATIONS.clone());
    dispatcher
        .handle("session.compact", move |_, _: v5::SessionCompactRequest| {
            calls.fetch_add(1, Ordering::AcqRel);
            async {
                Err::<v5::SessionCompactResult, _>(ycoding_runtime::Failure::Unavailable(
                    "outside the admission boundary".into(),
                ))
            }
        })
        .unwrap();
    let input = |id| {
        request(
            "session.compact",
            session_scope(id),
            v5::SessionCompactRequest {
                params: v5::SessionCompactRequestParams {
                    session_id: text(id),
                },
                payload: v5::SessionCompactRequestPayload {
                    id: Some(text("cmp_connector")),
                    return_on_admission: None,
                },
            }
            .encode_to_vec(),
        )
    };
    let rejected = failure(
        dispatcher
            .invoke_remote(
                environment(None),
                "remote-test".into(),
                &peer(),
                input("ses_connector_managed"),
            )
            .await,
    );
    let error: v5::InvalidRequestError = decode_strict(&rejected.payload).unwrap();
    assert_eq!(units(&error.kind.unwrap()), "subagent_read_only");
    assert_eq!(count.load(Ordering::Acquire), 0);
    failure(
        dispatcher
            .invoke_remote(
                environment(None),
                "remote-test".into(),
                &peer(),
                input("ses_connector_btw"),
            )
            .await,
    );
    assert_eq!(count.load(Ordering::Acquire), 1);
    let dispatcher = standard().unwrap();
    let managed = "ses_connector_managed";
    let rejected = failure(
        dispatcher
            .invoke_remote(
                environment(None),
                "remote-test".into(),
                &peer(),
                request(
                    "session.pending.edit",
                    session_scope(managed),
                    v5::SessionPendingEditRequest {
                        params: v5::SessionPendingEditRequestParams {
                            session_id: text(managed),
                            message_id: text("msg_managed"),
                        },
                        payload: v5::SessionPendingEditRequestPayload {
                            expected_revision: 0,
                            text: text("not writable"),
                        },
                    }
                    .encode_to_vec(),
                ),
            )
            .await,
    );
    let error: v5::InvalidRequestError = decode_strict(&rejected.payload).unwrap();
    assert_eq!(units(&error.kind.unwrap()), "subagent_read_only");
    let mismatched = failure(
        dispatcher
            .invoke_remote(
                environment(None),
                "remote-test".into(),
                &peer(),
                request(
                    "session.get",
                    session_scope("ses_connector_root"),
                    v5::SessionGetRequest {
                        params: v5::SessionGetRequestParams {
                            session_id: text("ses_connector_btw"),
                        },
                    }
                    .encode_to_vec(),
                ),
            )
            .await,
    );
    assert_eq!(mismatched.type_name, v5::InvalidRequestError::full_name());

    let delete = |id, message| v5::Request {
        request_id: "delete-message".into(),
        operation_id: 4112,
        scope: session_scope(id),
        payload: v5::SessionDeleteMessageRequest {
            params: v5::SessionDeleteMessageRequestParams {
                session_id: text(id),
                message_id: text(message),
            },
        }
        .encode_to_vec(),
    };
    let environment = environment(None);
    let peer = peer();
    let blocked = failure(
        dispatcher
            .invoke_remote(
                environment.clone(),
                "remote-test".into(),
                &peer,
                delete("ses_connector_managed", "msg_connector_not_found"),
            )
            .await,
    );
    assert_eq!(blocked.type_name, v5::InvalidRequestError::full_name());
    let error: v5::InvalidRequestError = decode_strict(&blocked.payload).unwrap();
    assert_eq!(units(&error.kind.unwrap()), "subagent_read_only");
    let regenerated = failure(
        dispatcher
            .invoke_remote(
                environment.clone(),
                "remote-test".into(),
                &peer,
                request(
                    "session.regenerate",
                    session_scope("ses_connector_managed"),
                    v5::SessionRegenerateRequest {
                        params: v5::SessionRegenerateRequestParams {
                            session_id: text("ses_connector_managed"),
                        },
                        payload: v5::SessionRegenerateRequestPayload {
                            message_id: text("msg_connector_not_found"),
                        },
                    }
                    .encode_to_vec(),
                ),
            )
            .await,
    );
    assert_eq!(regenerated.type_name, v5::InvalidRequestError::full_name());
    let error: v5::InvalidRequestError = decode_strict(&regenerated.payload).unwrap();
    assert_eq!(units(&error.kind.unwrap()), "subagent_read_only");
    let staged = failure(
        dispatcher
            .invoke_remote(
                environment.clone(),
                "remote-test".into(),
                &peer,
                request(
                    "session.attachment.upload",
                    session_scope("ses_connector_managed"),
                    v5::SessionAttachmentUploadRequest {
                        payload: v5::SessionAttachmentUploadRequestPayload {
                            upload_id: text("1b4e28ba-2fa1-4d3b-9b5a-3f2b8f6c9d10"),
                            index: 0,
                            offset: 0,
                            last: true,
                            data: b"\x89PNG".to_vec(),
                        },
                    }
                    .encode_to_vec(),
                ),
            )
            .await,
    );
    assert_eq!(staged.type_name, v5::ConnectorError::full_name());
    let error: v5::ConnectorError = decode_strict(&staged.payload).unwrap();
    assert_eq!(
        (error.code, units(&error.message).as_str()),
        (6, "Managed subagents are read-only")
    );
    assert_eq!(
        environment.uploads.retained(),
        (0, 0),
        "a read-only managed subagent stages no upload"
    );

    use ycoding_core::{
        session::pending::Request,
        ycoding_schema::{
            DomainDecode, event, parse_json, session, session_message, session_pending,
        },
    };
    let id = "ses_connector_root";
    let session = session::Id::new(id).unwrap();
    let sessions = &world().core.sessions;
    for (message, origin) in [
        ("msg_connector_unread", "direct"),
        ("msg_connector_plugin", "plugin"),
    ] {
        let input = parse_json(&format!(
            r#"{{"type":"user","data":{{"text":"Shared Session","metadata":{{"inputOrigin":"{origin}"}}}},"delivery":"steer"}}"#
        ))
        .unwrap();
        sessions
            .admit(Request {
                id: session_message::Id::new(message).unwrap(),
                session_id: session.clone(),
                input: session_pending::Message::decode(&input).unwrap(),
                event_id: event::Id::new(format!("evt_{message}")).unwrap(),
                created: 10,
            })
            .await
            .unwrap();
    }
    assert_eq!(sessions.promote_steers(&session, 20).await.unwrap(), 2);
    let refused = failure(
        dispatcher
            .invoke_remote(
                environment.clone(),
                "remote-test".into(),
                &peer,
                delete(id, "msg_connector_plugin"),
            )
            .await,
    );
    assert_eq!(
        refused.type_name,
        v5::MessageDeleteRefusedError::full_name()
    );
    let error: v5::MessageDeleteRefusedError = decode_strict(&refused.payload).unwrap();
    assert_eq!(error.reason, 2);
    assert_eq!(units(&error.message_id), "msg_connector_plugin");
    let _: v5::SessionDeleteMessageResult = result(
        dispatcher
            .invoke_remote(
                environment,
                "remote-test".into(),
                &peer,
                delete(id, "msg_connector_unread"),
            )
            .await,
    );
}

#[compio::test]
async fn local_control_socket_owns_enable_disable_and_server_lifetime_cleanup() {
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let saved = Arc::new(AtomicBool::new(false));
    let control = Control::load(Arc::new(Saved(saved.clone())), unenrolled()).await;
    let environment = environment(Some(control.clone()));
    let server = support::start(environment.services.clone(), standard().unwrap()).await;
    let connector = Connector::start(
        control.clone(),
        Settings::new(access(&relay, None)),
        environment,
        Arc::new(test_dispatcher()),
    )
    .unwrap();
    let mut local = support::Client::open(server.address(), &[]).await.unwrap();
    let off: v5::RemoteGetResult =
        support::success(local.call("remote.get", machine(), Vec::new()).await);
    assert_eq!(off.data.state, 1);
    assert_eq!(off.data.device, None);
    let enabled: v5::RemoteSetResult = support::success(
        local
            .call(
                "remote.set",
                machine(),
                v5::RemoteSetRequest {
                    payload: v5::RemoteSetRequestPayload { enabled: true },
                }
                .encode_to_vec(),
            )
            .await,
    );
    assert_eq!(enabled.data.state, 2);
    let opening = relay.opening().await;
    wait_state(&control, State::On).await;
    let online: v5::RemoteGetResult =
        support::success(local.call("remote.get", machine(), Vec::new()).await);
    assert_eq!(online.data.state, 3);
    assert_eq!(online.data.device, None);
    opening.commands.send(Command::Close(4403)).await.unwrap();
    wait_state(&control, State::Error).await;
    let rejected: v5::RemoteGetResult =
        support::success(local.call("remote.get", machine(), Vec::new()).await);
    assert_eq!(rejected.data.state, 4);
    assert_eq!(
        rejected.data.message.as_ref().map(units).as_deref(),
        Some("The relay rejected this device. Enroll it again, then turn Remote connection on.")
    );
    assert!(saved.load(Ordering::Acquire));
    let disabled: v5::RemoteSetResult = support::success(
        local
            .call(
                "remote.set",
                machine(),
                v5::RemoteSetRequest {
                    payload: v5::RemoteSetRequestPayload { enabled: false },
                }
                .encode_to_vec(),
            )
            .await,
    );
    assert_eq!(disabled.data.state, 1);
    relay.closed(opening.generation).await;
    assert!(!saved.load(Ordering::Acquire));
    connector.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
    relay.shutdown().await;
}

struct ExpiringAccess {
    origin: String,
    device: String,
    ttl_ms: i64,
    calls: Arc<AtomicUsize>,
    revoke_after: Option<usize>,
}

impl Credentials for ExpiringAccess {
    fn enrolled(&self) -> ycoding_runtime::Boxed<Result<Enrolled, Error>> {
        let enrolled = Enrolled::new(&self.origin, self.device.clone());
        Box::pin(async move { enrolled })
    }

    fn access(&self) -> ycoding_runtime::Boxed<Result<Credential, Error>> {
        let call = self.calls.fetch_add(1, Ordering::AcqRel) + 1;
        let origin = self.origin.clone();
        let device = self.device.clone();
        let ttl = self.ttl_ms;
        let revoked = self.revoke_after.is_some_and(|limit| call > limit);
        Box::pin(async move {
            if revoked {
                return Err(Error::Unauthorized);
            }
            Ok(Credential::new(
                "stand-in-token".into(),
                now() + ttl,
                origin,
                device,
            ))
        })
    }
}

#[compio::test]
async fn in_place_credential_renewal_keeps_one_relay_connection_across_multiple_ttls() {
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let credentials = Arc::new(ExpiringAccess {
        origin: relay.origin(),
        device: "device-a".into(),
        ttl_ms: 400,
        calls: calls.clone(),
        revoke_after: None,
    });
    let saved = Arc::new(AtomicBool::new(false));
    let control = Control::load(Arc::new(Saved(saved)), unenrolled()).await;
    let mut settings = Settings::new(credentials);
    settings.reconnect_initial = Duration::from_millis(30);
    settings.reconnect_max = Duration::from_millis(100);
    let connector = Connector::start(
        control.clone(),
        settings,
        environment(Some(control.clone())),
        Arc::new(test_dispatcher()),
    )
    .unwrap();
    control.set(true).await.unwrap();

    let opening = relay.opening().await;
    assert_eq!(opening.generation, 1);
    wait_state(&control, State::On).await;

    let deadline = Instant::now() + Duration::from_secs(5);
    while calls.load(Ordering::Acquire) < 3 {
        assert!(
            Instant::now() < deadline,
            "expected in-place credential renewals"
        );
        ycoding_core::exec::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(control.status().state, State::On);
    assert!(
        ycoding_core::exec::timeout(Duration::from_millis(250), relay.opening())
            .await
            .is_err(),
        "in-place renewal must not open a replacement relay connection"
    );

    let request_id = opening
        .request(
            operation("workspace.list").operation_id,
            machine(),
            v5::WorkspaceListRequest {
                payload: v5::WorkspaceListRequestPayload::default(),
            }
            .encode_to_vec(),
        )
        .await;
    let answer = relay
        .matching(opening.generation, |frame| {
            matches!(
                &frame.body,
                Some(v5::frame::Body::Result(result))
                    if result.request_id == request_id
                        && matches!(result.outcome, Some(v5::result::Outcome::Success(_)))
            )
        })
        .await;
    assert!(matches!(answer.body, Some(v5::frame::Body::Result(_))));

    connector.shutdown().await.unwrap();
    relay.shutdown().await;
}

#[compio::test]
async fn revoked_device_during_in_place_renewal_stops_the_connector() {
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let credentials = Arc::new(ExpiringAccess {
        origin: relay.origin(),
        device: "device-a".into(),
        ttl_ms: 300,
        calls: calls.clone(),
        revoke_after: Some(1),
    });
    let saved = Arc::new(AtomicBool::new(false));
    let control = Control::load(Arc::new(Saved(saved)), unenrolled()).await;
    let mut settings = Settings::new(credentials);
    settings.reconnect_initial = Duration::from_millis(30);
    settings.reconnect_max = Duration::from_millis(100);
    let connector = Connector::start(
        control.clone(),
        settings,
        environment(Some(control.clone())),
        Arc::new(test_dispatcher()),
    )
    .unwrap();
    control.set(true).await.unwrap();

    let opening = relay.opening().await;
    wait_state(&control, State::On).await;
    wait_state(&control, State::Error).await;
    relay.closed(opening.generation).await;
    assert_eq!(calls.load(Ordering::Acquire), 2);
    assert!(
        ycoding_core::exec::timeout(Duration::from_millis(200), relay.opening())
            .await
            .is_err(),
        "revoked renewal must stop without reconnecting"
    );

    connector.shutdown().await.unwrap();
    relay.shutdown().await;
}
