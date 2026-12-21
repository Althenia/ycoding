mod support;

use prost::{Message, Name};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use support::{machine, operation, record, services, session_scope, text, world};
use ycoding_core::ycoding_schema::{ObjectEncoder, coordination, session as schema_session};
use ycoding_core::ycoding_store::{IndexOrder, IndexQuery, KeyPart, session, tuple_key};
use ycoding_protocol::{
    domain_json::{self, Domain},
    limits, v5,
};
use ycoding_runtime::{
    Environment, LocalAuth, Settled, Staging, Subscriptions,
    connector::{Credential, Enrolled, Peer},
    standard,
};

static SERIAL: maitake_sync::Mutex<()> = maitake_sync::Mutex::new(());
static REQUEST: AtomicU64 = AtomicU64::new(0);

fn object<const N: usize>(fields: [(&str, Domain); N]) -> Domain {
    Domain::Object(
        fields
            .into_iter()
            .map(|(key, value)| (key.encode_utf16().collect(), value))
            .collect(),
    )
}

fn string(value: &str) -> Domain {
    Domain::Text(value.encode_utf16().collect())
}

fn field<'a>(value: &'a Domain, name: &str) -> &'a Domain {
    let Domain::Object(fields) = value else {
        panic!("expected an object for {name}, got {value:?}");
    };
    let key: Vec<_> = name.encode_utf16().collect();
    &fields
        .iter()
        .find(|(candidate, _)| *candidate == key)
        .unwrap_or_else(|| panic!("missing {name} in {value:?}"))
        .1
}

fn seed(rows: &[(&str, Option<&str>, Option<i64>)]) {
    let rows: Vec<_> = rows
        .iter()
        .map(|(id, parent, archived)| {
            let mut row = record(id);
            row.parent_id = parent.map(Into::into);
            row.time_archived = *archived;
            row
        })
        .collect();
    world()
        .store
        .submit(move |tx| {
            for row in rows {
                session::SessionTable::insert(tx, &row)?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
}

async fn settle(name: &str, payload: Vec<u8>, scope: v5::Scope) -> v5::Result {
    dispatch(name, payload, scope, None).await
}

async fn dispatch(
    name: &str,
    payload: Vec<u8>,
    scope: v5::Scope,
    peer: Option<&Peer>,
) -> v5::Result {
    let Settled::Result(result) = invoke(name, payload, scope, peer).await else {
        panic!("small coordination result must use inline settlement");
    };
    result
}

async fn invoke(name: &str, payload: Vec<u8>, scope: v5::Scope, peer: Option<&Peer>) -> Settled {
    let descriptor = operation(name);
    ycoding_protocol::validate_binary(&descriptor.request_type, &payload).unwrap();
    let request_id = format!(
        "{name}-boundary-{}",
        REQUEST.fetch_add(1, Ordering::Relaxed)
    );
    let environment = Arc::new(Environment {
        services: services(LocalAuth::disabled(), true),
        urls: vec![],
        subscriptions: Subscriptions::default(),
        uploads: Staging::default(),
    });
    let request = v5::Request {
        request_id: request_id.clone(),
        operation_id: descriptor.operation_id,
        scope,
        payload,
    };
    let settled = ycoding_core::exec::timeout(Duration::from_secs(30), async {
        let dispatcher = standard().unwrap();
        let connection = "coordination-boundary".into();
        match peer {
            Some(peer) => {
                dispatcher
                    .invoke_remote(environment, connection, peer, request)
                    .await
            }
            None => dispatcher.invoke(environment, connection, request).await,
        }
    })
    .await
    .expect("public dispatcher exceeded its time bound")
    .expect("current operation must dispatch for the client");
    match &settled {
        Settled::Result(result) => {
            assert_eq!(result.request_id, request_id);
            assert_eq!(result.operation_id, descriptor.operation_id);
            assert_eq!(result.settlement, descriptor.settlement);
        }
        Settled::Bulk(bulk) => {
            assert_eq!(bulk.request_id, request_id);
            assert_eq!(bulk.operation_id, descriptor.operation_id);
            assert_eq!(bulk.type_name, descriptor.result_type);
            assert_eq!(bulk.content_kind, v5::ContentKind::TypedMessage);
        }
        Settled::Asset { .. } => panic!("unexpected asset for {name}"),
    }
    settled
}

fn success(name: &str, result: v5::Result) -> v5::TypedPayload {
    let payload = match result.outcome {
        Some(v5::result::Outcome::Success(payload)) => payload,
        other => panic!("{name} must succeed, got {other:?}"),
    };
    assert_eq!(payload.type_name, operation(name).result_type);
    payload
}

async fn call(name: &str, request: Domain) -> Domain {
    let descriptor = operation(name);
    let bytes = domain_json::encode(&descriptor.request_type, &request, 65_536).unwrap();
    let payload = success(name, settle(name, bytes, machine()).await);
    domain_json::decode(&payload.type_name, &payload.payload).unwrap()
}

async fn refused(name: &str, request: Domain, reason: &str) {
    rejection(name, request, reason).await;
}

async fn rejection(name: &str, request: Domain, reason: &str) -> v5::CoordinationError {
    let descriptor = operation(name);
    let bytes = domain_json::encode(&descriptor.request_type, &request, 65_536).unwrap();
    let payload = error_payload(name, settle(name, bytes, machine()).await);
    assert_eq!(payload.type_name, v5::CoordinationError::full_name());
    let error = v5::CoordinationError::decode(payload.payload.as_slice()).unwrap();
    assert_eq!(error.reason, text(reason));
    error
}

fn error_payload(name: &str, result: v5::Result) -> v5::TypedPayload {
    let payload = match result.outcome {
        Some(v5::result::Outcome::Error(payload)) => payload,
        other => panic!("{name} must reject, got {other:?}"),
    };
    assert!(operation(name).error_types.contains(&payload.type_name));
    payload
}

fn create_request(name: &str, master: &str, members: &[&str]) -> Domain {
    object([(
        "payload",
        object([
            ("name", string(name)),
            ("masterSessionID", string(master)),
            (
                "memberSessionIDs",
                Domain::List(members.iter().map(|id| string(id)).collect()),
            ),
        ]),
    )])
}

fn group_request(id: &Domain) -> Domain {
    object([("params", object([("groupID", id.clone())]))])
}

const CONTINUITY: &str = "coordination.continuity";

fn continuity_request(id: &Domain, since_revision: Option<&Domain>) -> Vec<u8> {
    let mut params = vec![("groupID".encode_utf16().collect(), id.clone())];
    if let Some(revision) = since_revision {
        params.push(("sinceRevision".encode_utf16().collect(), revision.clone()));
    }
    domain_json::encode(
        &operation(CONTINUITY).request_type,
        &object([("params", Domain::Object(params))]),
        65_536,
    )
    .unwrap()
}

async fn continuity(id: &Domain, since_revision: Option<&Domain>, peer: Option<&Peer>) -> Domain {
    let request = continuity_request(id, since_revision);
    let payload = success(
        CONTINUITY,
        dispatch(CONTINUITY, request, machine(), peer).await,
    );
    domain_json::decode(&payload.type_name, &payload.payload).unwrap()
}

#[compio::test]
async fn coordination_continuity_refreshes_stale_revisions_and_keeps_equal_reads_quiet() {
    let _serial = SERIAL.lock().await;
    let core = &world().core;
    let master = "ses_continuity_master";
    let foreign_master = "ses_continuity_other_master";
    seed(&[(master, None, None), (foreign_master, None, None)]);

    let mut groups = Vec::new();
    for (master, work) in [(master, "kept"), (foreign_master, "foreign")] {
        let created = call(
            "coordination.create",
            create_request("Continuity", master, &[]),
        )
        .await;
        let id = field(field(&created, "data"), "id").clone();
        let Domain::Text(units) = &id else {
            panic!("group ID must be text")
        };
        let group = coordination::GroupId::new(String::from_utf16(units).unwrap()).unwrap();
        let caller = schema_session::Id::new(master).unwrap();
        core.coordination.activate_async(&group).await.unwrap();
        let runtime = core.coordination_runtime.as_ref().unwrap();
        for input in [
            ObjectEncoder::new()
                .field("action", "track")
                .field("kind", "assignment")
                .field("workID", work)
                .field("objective", "Review output")
                .field("acceptance", "Output matches")
                .finish(),
            ObjectEncoder::new()
                .field("action", "resolve")
                .field("workID", work)
                .field("revision", &coordination::Revision::new(1).unwrap())
                .field("outcome", "cancelled")
                .field("evidence", "Synthetic cancellation")
                .finish(),
        ] {
            runtime.work(&caller, &input).await.unwrap();
        }
        core.coordination.pause_master_async(&caller).await.unwrap();
        groups.push(id);
    }

    let id = &groups[0];
    let history = events(id);
    let full = continuity(id, None, None).await;
    let data = field(&full, "data");
    assert_eq!(field(data, "groupID"), id);
    assert_eq!(field(data, "masterSessionID"), &string(master));
    assert_eq!(field(data, "active"), &Domain::Bool(false));
    assert_eq!(field(data, "changed"), &Domain::Bool(true));
    assert_eq!(field(data, "truncated"), &Domain::Bool(false));
    let Domain::List(outcomes) = field(data, "outcomes") else {
        panic!("outcomes must be a list")
    };
    assert_eq!(outcomes.len(), 1);
    assert_eq!(field(&outcomes[0], "workID"), &string("kept"));
    assert_eq!(field(&outcomes[0], "state"), &string("cancelled"));
    assert_eq!(
        field(&outcomes[0], "evidence"),
        &string("Synthetic cancellation")
    );

    let revision = field(data, "revision");
    let Domain::Text(token) = revision else {
        panic!("revision must be text")
    };
    assert!(!token.is_empty());
    let stale = string("stale:opaque/revision");
    assert_ne!(revision, &stale);
    assert_eq!(continuity(id, Some(&stale), None).await, full);
    let quiet = continuity(id, Some(revision), None).await;
    let quiet = field(&quiet, "data");
    for key in [
        "groupID",
        "masterSessionID",
        "groupRevision",
        "revision",
        "active",
        "truncated",
    ] {
        assert_eq!(field(quiet, key), field(data, key));
    }
    assert_eq!(field(quiet, "changed"), &Domain::Bool(false));
    for key in ["outcomes", "workers", "decisions"] {
        assert_eq!(field(quiet, key), &Domain::List(vec![]));
    }
    assert_eq!(events(id), history);

    for group in &groups {
        call("coordination.delete", group_request(group)).await;
    }
    for unknown in [id, &string("cgrp_continuity_unknown")] {
        let bytes = continuity_request(unknown, Some(revision));
        let payload = error_payload(CONTINUITY, settle(CONTINUITY, bytes, machine()).await);
        assert_eq!(payload.type_name, v5::CoordinationError::full_name());
        let error = v5::CoordinationError::decode(payload.payload.as_slice()).unwrap();
        assert_eq!(error.reason, text("Coordination.NotFoundError"));
    }
}

#[compio::test]
async fn coordination_continuity_uses_board_remote_access_and_machine_placement() {
    let _serial = SERIAL.lock().await;
    let descriptor = operation(CONTINUITY);
    let board = operation("coordination.board");
    assert_eq!(descriptor.operation_id, 6009);
    assert_eq!(descriptor.roles, board.roles);
    assert_eq!(descriptor.role_scopes, board.role_scopes);
    assert_eq!(descriptor.scope, board.scope);
    assert_eq!(descriptor.sensitivity, board.sensitivity);
    assert_eq!(descriptor.mutation, v5::MutationClass::Read as i32);

    let master = "ses_continuity_remote_master";
    seed(&[(master, None, None)]);
    let created = call(
        "coordination.create",
        create_request("Remote continuity", master, &[]),
    )
    .await;
    let id = field(field(&created, "data"), "id");
    let origin = "https://relay.invalid";
    let device = "continuity-device";
    let enrolled = Enrolled::new(origin, device.into()).unwrap();
    let peer = |expires| {
        Peer::authenticate(
            &enrolled,
            &Credential::new("synthetic".into(), expires, origin.into(), device.into()),
            0,
        )
        .unwrap()
    };
    let authorized = peer(i64::MAX);
    assert_eq!(
        continuity(id, None, Some(&authorized)).await,
        continuity(id, None, None).await
    );
    for scope in [
        support::wire::location_scope("/caller-chosen"),
        session_scope(master),
    ] {
        let result = dispatch(
            CONTINUITY,
            continuity_request(id, None),
            scope,
            Some(&authorized),
        )
        .await;
        assert_eq!(
            error_payload(CONTINUITY, result).type_name,
            v5::InvalidRequestError::full_name()
        );
    }
    let expired = peer(1);
    let result = dispatch(
        CONTINUITY,
        continuity_request(id, None),
        machine(),
        Some(&expired),
    )
    .await;
    assert_eq!(
        error_payload(CONTINUITY, result).type_name,
        v5::UnauthorizedError::full_name()
    );
    call("coordination.delete", group_request(id)).await;
}

#[compio::test]
async fn coordination_board_round_trips_inline_and_typed_bulk() {
    let _serial = SERIAL.lock().await;
    let name = "coordination.board";
    let descriptor = operation(name);
    assert_eq!(descriptor.streaming, v5::Streaming::TypedBulk as i32);
    let inline = limits::INLINE_BODY_BYTES as usize;
    let bulk = limits::BULK_MESSAGE_BYTES as usize;
    let master = "ses_board_bulk_master";
    let member = "ses_board_bulk_member";
    seed(&[(master, None, None), (member, None, None)]);
    let created = call(
        "coordination.create",
        create_request("Board boundary", master, &[member]),
    )
    .await;
    let id = field(field(&created, "data"), "id");
    let request =
        domain_json::encode(&descriptor.request_type, &group_request(id), inline).unwrap();
    let small = success(name, settle(name, request.clone(), machine()).await);
    assert!(small.payload.len() <= inline);
    let mut board = v5::CoordinationBoardResult::decode(small.payload.as_slice()).unwrap();
    assert_eq!(board.data.nodes.items.len(), 2);
    let mut rows = Vec::new();
    for (node, session) in board.data.nodes.items.iter_mut().zip([master, member]) {
        assert_eq!(node.session_id, text(session));
        assert_eq!(node.title, text(&format!("Title of {session}")));
        let mut row = record(session);
        let title = format!("{session}:{}", "x".repeat(inline / 2));
        node.title = text(&title);
        row.title = title.into();
        rows.push(row);
    }
    world()
        .store
        .submit(move |tx| {
            for row in rows {
                session::SessionTable::put(tx, &row)?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();

    let expected = domain_json::decode(&descriptor.result_type, &board.encode_to_vec()).unwrap();
    assert_eq!(
        domain_json::encode(&descriptor.result_type, &expected, inline),
        Err(domain_json::Error("domain byte limit"))
    );
    let encoded = domain_json::encode(&descriptor.result_type, &expected, bulk).unwrap();
    assert!(encoded.len() > inline && encoded.len() <= bulk);
    match invoke(name, request, machine(), None).await {
        Settled::Bulk(result) => {
            assert_eq!(result.body.len(), encoded.len());
            let actual = domain_json::decode(&result.type_name, &result.body).unwrap();
            assert_eq!(actual, expected);
        }
        Settled::Result(result) => {
            let error = error_payload(name, result);
            let detail = v5::InvalidRequestError::decode(error.payload.as_slice()).unwrap();
            panic!(
                "expected {} bytes as typed bulk, got {}: {}",
                encoded.len(),
                error.type_name,
                support::units(&detail.message)
            );
        }
        Settled::Asset { .. } => unreachable!(),
    }
    call("coordination.delete", group_request(id)).await;
}

#[compio::test]
async fn member_execution_is_a_local_only_operator_mutation() {
    let name = "coordination.memberExecution";
    assert_eq!(operation(name).roles, [v5::PeerRole::LocalClient as i32]);
    assert!(standard().unwrap().wired().contains(&name));
    let _serial = SERIAL.lock().await;
    let master = "ses_execution_master";
    let child = "ses_execution_child";
    let member = "ses_execution_member";
    let other = "ses_execution_other";
    seed(&[
        (master, None, None),
        (child, Some(master), None),
        (member, None, None),
        (other, None, None),
    ]);
    let created = call(
        "coordination.create",
        create_request("Execution", master, &[member]),
    )
    .await;
    let id = field(field(&created, "data"), "id");
    let request = |caller, revision, count, mode| {
        object([
            ("params", object([("groupID", id.clone())])),
            (
                "payload",
                object([
                    ("masterSessionID", string(caller)),
                    ("revision", Domain::Number(revision)),
                    ("memberCount", Domain::Number(count)),
                    ("execution", string(mode)),
                ]),
            ),
        ])
    };
    for caller in [member, child, other] {
        refused(
            name,
            request(caller, 0., 1., "full_access"),
            "CoordinationRuntime.RefusedError",
        )
        .await;
    }
    for (revision, count) in [(1., 1.), (0., 2.)] {
        refused(
            name,
            request(master, revision, count, "full_access"),
            "Coordination.ConflictError",
        )
        .await;
    }
    let before = events(id);
    for (mode, changed) in [
        ("sandboxed", false),
        ("full_access", true),
        ("full_access", false),
        ("sandboxed", true),
    ] {
        let prior = events(&string(member));
        let reply = call(name, request(master, 0., 1., mode)).await;
        let Domain::List(rows) = field(field(&reply, "data"), "members") else {
            panic!("missing member readback")
        };
        assert_eq!(rows.len(), 1);
        assert_eq!(field(&rows[0], "sessionID"), &string(member));
        assert_eq!(field(&rows[0], "execution"), &string(mode));
        assert_eq!(field(&rows[0], "changed"), &Domain::Bool(changed));
        if !changed {
            assert_eq!(events(&string(member)), prior);
        }
        assert_eq!(events(id), before);
    }
    call("coordination.detach", detach_request(id, member)).await;
    refused(
        name,
        request(master, 0., 1., "full_access"),
        "Coordination.ConflictError",
    )
    .await;
    let empty = call(name, request(master, 1., 0., "full_access")).await;
    assert_eq!(
        field(field(&empty, "data"), "members"),
        &Domain::List(vec![])
    );
    call("coordination.delete", group_request(id)).await;
    refused(
        name,
        request(master, 1., 0., "full_access"),
        "Coordination.NotFoundError",
    )
    .await;
}

#[compio::test]
async fn member_execution_reads_back_partial_failures_and_preserves_other_families() {
    use ycoding_core::{
        session::{
            autonomy::{DecisionChange, DecisionMode, ExecutionMode, Goal},
            review::OpenInput,
        },
        ycoding_schema::{
            DomainDecode, parse_json,
            session::Id,
            session_review::{Kind, Reason},
        },
    };
    let _serial = SERIAL.lock().await;
    let master = "ses_bulk_master";
    let member = "ses_bulk_member";
    let child = "ses_bulk_child";
    let private = "ses_bulk_private";
    let other = "ses_bulk_other";
    let other_member = "ses_bulk_outside";
    seed(&[
        (master, None, None),
        (member, None, None),
        (child, Some(member), None),
        (private, None, None),
        (other, None, None),
        (other_member, None, None),
    ]);
    let created = call(
        "coordination.create",
        create_request("Bulk", master, &[member, private]),
    )
    .await;
    let id = field(field(&created, "data"), "id");
    let unrelated = call(
        "coordination.create",
        create_request("Other", other, &[other_member]),
    )
    .await;
    let core = &world().core;
    let sid = |s: &str| Id::new(s).unwrap();
    core.autonomy
        .set_decisions(
            &sid(member),
            DecisionChange::new(
                Some(DecisionMode::Auto),
                None,
                Some(DecisionMode::ApproveForMe),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    core.autonomy
        .set_goal(&sid(member), Goal::new("retain", None, None))
        .await
        .unwrap();
    core.autonomy.set_defer(&sid(member), true).await.unwrap();
    let hold = core.reviews.open(OpenInput {
        session_id: sid(child),
        kind: Kind::Recovery,
        reason: Reason::Restart,
        choice: None,
        confidence: None,
        grades: None,
        origin: DomainDecode::decode(&parse_json(r#"{"questionID":"qst_bulk_recovery"}"#).unwrap()).unwrap(),
        payload: DomainDecode::decode(&parse_json(r#"{"type":"recovery","tools":[{"messageID":"msg_bulk","callID":"call_bulk","name":"edit"}]}"#).unwrap()).unwrap(),
        limit: 16,
        conversion: false,
        created: 10,
    }).await.unwrap();
    let mut expected = core.autonomy.get(&sid(member)).unwrap();
    expected.execution = Some(ExecutionMode::FullAccess);
    world()
        .store
        .submit(move |tx| {
            let mut row = record(private);
            row.scope = "standalone".into();
            session::SessionTable::put(tx, &row)
        })
        .unwrap()
        .wait()
        .unwrap();
    let untouched =
        [master, other, other_member, private].map(|s| core.autonomy.snapshot(&sid(s)).unwrap());
    let request = object([
        ("params", object([("groupID", id.clone())])),
        (
            "payload",
            object([
                ("masterSessionID", string(master)),
                ("revision", Domain::Number(0.)),
                ("memberCount", Domain::Number(2.)),
                ("execution", string("full_access")),
            ]),
        ),
    ]);
    for changed in [true, false] {
        let reply = call("coordination.memberExecution", request.clone()).await;
        let Domain::List(rows) = field(field(&reply, "data"), "members") else {
            panic!("missing member readback")
        };
        assert_eq!(rows.len(), 2);
        assert_eq!(field(&rows[0], "sessionID"), &string(member));
        assert_eq!(field(&rows[0], "changed"), &Domain::Bool(changed));
        assert_eq!(field(&rows[0], "execution"), &string("full_access"));
        assert_eq!(field(&rows[1], "sessionID"), &string(private));
        assert_eq!(field(&rows[1], "changed"), &Domain::Bool(false));
        assert_eq!(field(&rows[1], "execution"), &string("sandboxed"));
        assert_eq!(field(&rows[1], "error"), &string("Not a bound member root"));
        assert_eq!(core.autonomy.get(&sid(member)).unwrap(), expected);
        assert_eq!(
            core.reviews.list(&sid(member)).unwrap(),
            std::slice::from_ref(&hold)
        );
        assert_eq!(
            core.autonomy.execution(&sid(child)).unwrap(),
            ExecutionMode::FullAccess
        );
        assert_eq!(
            [master, other, other_member, private]
                .map(|s| core.autonomy.snapshot(&sid(s)).unwrap()),
            untouched
        );
        for s in [member, private, master, child] {
            assert!(!core.execution.is_active(&sid(s)));
            assert!(core.sessions.pending_list(&sid(s)).unwrap().is_empty());
        }
    }
    call("coordination.delete", group_request(id)).await;
    call(
        "coordination.delete",
        group_request(field(field(&unrelated, "data"), "id")),
    )
    .await;
}

#[compio::test]
async fn coordination_board_reuses_the_existing_root_and_excludes_unowned_children() {
    let _serial = SERIAL.lock().await;
    let master = "ses_swarm_board_root";
    let child = "ses_swarm_board_unmanaged";
    seed(&[(master, None, None), (child, Some(master), None)]);
    let before = world()
        .store
        .snapshot()
        .unwrap()
        .get::<session::SessionTable>(&tuple_key(&[KeyPart::String(&master.into())]))
        .unwrap()
        .unwrap();
    let created = call("coordination.create", create_request("Swarm", master, &[])).await;
    let id = field(field(&created, "data"), "id");
    let projected = call("coordination.board", group_request(id)).await;
    let board = field(&projected, "data");
    assert_eq!(field(board, "groupID"), id);
    let Domain::List(nodes) = field(board, "nodes") else {
        panic!("nodes must be a list")
    };
    assert_eq!(nodes.len(), 1);
    assert_eq!(field(&nodes[0], "sessionID"), &string(master));
    assert_eq!(field(&nodes[0], "role"), &string("master"));
    for key in ["tasks", "handoffs", "reviews"] {
        assert_eq!(field(board, key), &Domain::List(vec![]));
    }
    let after = world()
        .store
        .snapshot()
        .unwrap()
        .get::<session::SessionTable>(&tuple_key(&[KeyPart::String(&master.into())]))
        .unwrap()
        .unwrap();
    assert_eq!(after, before);
    refused(
        "coordination.create",
        create_request("Invalid", child, &[]),
        "Coordination.IneligibleSessionError",
    )
    .await;
    call("coordination.delete", group_request(id)).await;
}

fn attach_request(id: &Domain, session: &str, owner: Option<&str>) -> Domain {
    let mut payload = vec![("sessionID".encode_utf16().collect(), string(session))];
    if let Some(owner) = owner {
        payload.push(("ownerSessionID".encode_utf16().collect(), string(owner)));
    }
    object([
        ("params", object([("groupID", id.clone())])),
        ("payload", Domain::Object(payload)),
    ])
}

fn detach_request(id: &Domain, session: &str) -> Domain {
    object([(
        "params",
        object([("groupID", id.clone()), ("sessionID", string(session))]),
    )])
}

fn update_request(id: &Domain, revision: u32, name: &str) -> Domain {
    object([
        ("params", object([("groupID", id.clone())])),
        (
            "payload",
            object([
                ("revision", Domain::Number(f64::from(revision))),
                ("name", string(name)),
            ]),
        ),
    ])
}

fn events(id: &Domain) -> Vec<session::Event> {
    let Domain::Text(units) = id else {
        panic!("group identity must be a string");
    };
    let id = ycoding_core::ycoding_schema::LosslessString::from_utf16(units.clone());
    world()
        .store
        .snapshot()
        .unwrap()
        .index_range::<session::EventTable>(
            "event_aggregate_seq_idx",
            IndexQuery {
                lower: std::ops::Bound::Unbounded,
                upper: std::ops::Bound::Unbounded,
                prefix: Some(&tuple_key(&[KeyPart::String(&id)])),
                order: IndexOrder::Ascending,
                after: None,
                limit: 16,
            },
        )
        .unwrap()
        .into_iter()
        .map(|entry| entry.record)
        .collect()
}

#[compio::test]
async fn coordination_attach_and_detach_preserve_member_contracts() {
    let _serial = SERIAL.lock().await;
    let master = "ses_coord_attach_master";
    let root = "ses_coord_attach_root";
    seed(&[
        (master, None, None),
        (root, None, None),
        ("ses_coord_attach_child", Some(master), None),
        ("ses_coord_attach_archived", None, Some(3)),
        ("ses_coord_attach_standalone", None, None),
        ("ses_coord_attach_unowned", None, None),
    ]);
    world()
        .store
        .submit(move |tx| {
            let mut standalone = record("ses_coord_attach_standalone");
            standalone.scope = "standalone".into();
            session::SessionTable::put(tx, &standalone)?;
            let mut away = record(root);
            away.directory = "/independent/recorded-root".into();
            away.autonomy = Some(ycoding_core::ycoding_schema::parse_json(
            r#"{"mode":"normal","permissions":"auto","guardrails":"manual","answers":"manual"}"#,
        ).unwrap());
            session::SessionTable::put(tx, &away)
        })
        .unwrap()
        .wait()
        .unwrap();
    let before = world()
        .core
        .sessions
        .get(&ycoding_core::ycoding_schema::session::Id::new(root).unwrap())
        .unwrap()
        .unwrap();
    let created = call(
        "coordination.create",
        create_request("Attach boundary", master, &["ses_coord_attach_unowned"]),
    )
    .await;
    let id = field(field(&created, "data"), "id").clone();
    for (session, message) in [
        (master, "The Project's Master cannot attach itself as a member".to_owned()),
        ("ses_coord_attach_child", "Session ses_coord_attach_child is a child Session, not a root".to_owned()),
        ("ses_coord_attach_archived", "Session ses_coord_attach_archived is archived".to_owned()),
        ("ses_coord_attach_standalone", "Session ses_coord_attach_standalone is a standalone Session and cannot join a Project".to_owned()),
        ("ses_coord_attach_missing", "Session ses_coord_attach_missing does not exist".to_owned()),
        ("ses_coord_attach_unowned", "Session ses_coord_attach_unowned is already a member of this Project with a different owner; use assign to change its owner".to_owned()),
    ] {
        let history = events(&id);
        let error = rejection("coordination.attach", attach_request(&id, session, None), "CoordinationRuntime.RefusedError").await;
        assert_eq!(error.message, text(&message));
        assert_eq!(events(&id), history);
    }
    let expected = object([(
        "data",
        object([
            ("groupID", id.clone()),
            ("sessionID", string(root)),
            (
                "location",
                object([("directory", string("/independent/recorded-root"))]),
            ),
            ("ownerSessionID", string(master)),
            ("reconciled", Domain::Bool(false)),
        ]),
    )]);
    assert_eq!(
        call("coordination.attach", attach_request(&id, root, None)).await,
        expected
    );
    let history = events(&id);
    let repeated = call(
        "coordination.attach",
        attach_request(&id, root, Some(master)),
    )
    .await;
    assert_eq!(
        field(field(&repeated, "data"), "reconciled"),
        &Domain::Bool(true)
    );
    assert_eq!(events(&id), history);
    assert_eq!(
        world().core.sessions.get(&before.id).unwrap().unwrap(),
        before
    );
    let fetched = call("coordination.get", group_request(&id)).await;
    let Domain::List(members) = field(field(&fetched, "data"), "members") else {
        panic!("members must be a list")
    };
    assert!(
        members
            .iter()
            .any(|member| field(member, "sessionID") == &string(root)
                && field(field(member, "owner"), "sessionID") == &string(master))
    );

    world()
        .store
        .submit(move |tx| {
            session::PendingTable::insert(
                tx,
                &session::Pending {
                    id: "msg_coord_attach_pending".into(),
                    session_id: root.into(),
                    type_: "compaction".into(),
                    data: ycoding_core::ycoding_schema::JsonValue::Object(Default::default()),
                    delivery: None,
                    admitted_seq: 1,
                    time_created: 1,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    assert!(
        world()
            .core
            .sessions
            .pending_list(&before.id)
            .unwrap()
            .is_empty()
    );
    assert!(
        world()
            .core
            .sessions
            .has_pending_compaction(&before.id)
            .unwrap()
    );
    let history = events(&id);
    let busy = rejection(
        "coordination.detach",
        detach_request(&id, root),
        "CoordinationRuntime.RefusedError",
    )
    .await;
    assert_eq!(
        busy.message,
        text(&format!(
            "Session {root} has active work or pending requests; wait for it to settle or interrupt it before removing it from the Project"
        ))
    );
    assert_eq!(events(&id), history);
    world()
        .store
        .submit(|tx| {
            tx.delete::<session::PendingTable>(&tuple_key(&[KeyPart::String(
                &"msg_coord_attach_pending".into(),
            )]))
        })
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        call("coordination.detach", detach_request(&id, root)).await,
        object([(
            "data",
            object([("sessionID", string(root)), ("removed", Domain::Bool(true))])
        )])
    );
    assert_eq!(
        world().core.sessions.get(&before.id).unwrap().unwrap(),
        before
    );
    let missing = rejection(
        "coordination.detach",
        detach_request(&id, root),
        "CoordinationRuntime.RefusedError",
    )
    .await;
    assert_eq!(
        missing.message,
        text(&format!("Session {root} is not a member of this Project"))
    );
    let fetched = call("coordination.get", group_request(&id)).await;
    let Domain::List(members) = field(field(&fetched, "data"), "members") else {
        panic!("members must be a list")
    };
    assert_eq!(members.len(), 1);
    assert_eq!(
        field(&members[0], "sessionID"),
        &string("ses_coord_attach_unowned")
    );
    call("coordination.delete", group_request(&id)).await;
    let unknown = string("cgrp_coord_attach_unknown");
    let get_error = rejection(
        "coordination.get",
        group_request(&unknown),
        "Coordination.NotFoundError",
    )
    .await;
    for (operation, request) in [
        ("coordination.attach", attach_request(&unknown, root, None)),
        ("coordination.detach", detach_request(&unknown, root)),
    ] {
        assert_eq!(
            rejection(operation, request, "Coordination.NotFoundError").await,
            get_error
        );
    }
}

#[compio::test]
async fn coordination_list_dispatches_current_empty_request() {
    let _serial = SERIAL.lock().await;
    let bytes = v5::CoordinationListRequest {}.encode_to_vec();
    assert!(bytes.is_empty());
    let payload = success(
        "coordination.list",
        settle("coordination.list", bytes, machine()).await,
    );
    let result = v5::CoordinationListResult::decode(payload.payload.as_slice()).unwrap();
    assert!(result.data.items.is_empty());
}

#[compio::test]
async fn coordination_settings_dispatches_current_empty_request() {
    let _serial = SERIAL.lock().await;
    let bytes = v5::CoordinationSettingsRequest {}.encode_to_vec();
    assert!(bytes.is_empty());
    let payload = success(
        "coordination.settings",
        settle("coordination.settings", bytes, machine()).await,
    );
    let result = v5::CoordinationSettingsResult::decode(payload.payload.as_slice()).unwrap();
    assert!(result.data.enabled);
    assert_eq!(result.data.categories.items, vec![1, 2, 3]);
    assert!(result.data.actions.is_none());
    assert!(result.data.resources.is_none());
    assert!(result.data.expires_at.is_none());
}

#[compio::test]
async fn coordination_crud_preserves_defaults_settings_replacement_and_event_order() {
    let _serial = SERIAL.lock().await;
    seed(&[
        ("ses_coord_crud_master", None, None),
        ("ses_coord_crud_member", None, None),
    ]);
    let created = call(
        "coordination.create",
        create_request(
            "Boundary",
            "ses_coord_crud_master",
            &["ses_coord_crud_member"],
        ),
    )
    .await;
    let group = field(&created, "data");
    let id = field(group, "id").clone();
    assert_eq!(field(group, "revision"), &Domain::Number(0.0));
    assert_eq!(field(group, "active"), &Domain::Bool(false));
    assert_eq!(
        field(field(group, "master"), "sessionID"),
        &string("ses_coord_crud_master")
    );
    assert_eq!(
        field(field(group, "settings"), "concurrency"),
        &Domain::Null
    );
    let Domain::List(members) = field(group, "members") else {
        panic!("members must be a list")
    };
    assert_eq!(members.len(), 1);
    assert_eq!(
        field(&members[0], "sessionID"),
        &string("ses_coord_crud_member")
    );

    let changed = call(
        "coordination.update",
        object([
            ("params", object([("groupID", id.clone())])),
            (
                "payload",
                object([
                    ("revision", Domain::Number(0.0)),
                    (
                        "settings",
                        object([
                            ("concurrency", Domain::Number(2.0)),
                            (
                                "delegatedDecisions",
                                object([("categories", Domain::List(vec![string("question")]))]),
                            ),
                        ]),
                    ),
                ]),
            ),
        ]),
    )
    .await;
    assert_eq!(
        field(field(&changed, "data"), "revision"),
        &Domain::Number(1.0)
    );
    let replacement = object([("concurrency", Domain::Null)]);
    let changed = call(
        "coordination.update",
        object([
            ("params", object([("groupID", id.clone())])),
            (
                "payload",
                object([
                    ("revision", Domain::Number(1.0)),
                    ("settings", replacement.clone()),
                ]),
            ),
        ]),
    )
    .await;
    assert_eq!(field(field(&changed, "data"), "settings"), &replacement);
    let before = events(&id);
    refused(
        "coordination.update",
        update_request(&id, 1, "Stale"),
        "Coordination.ConflictError",
    )
    .await;
    assert_eq!(events(&id), before);
    let fetched = call("coordination.get", group_request(&id)).await;
    assert_eq!(field(&fetched, "data"), field(&changed, "data"));
    let listed = call("coordination.list", object([])).await;
    let Domain::List(groups) = field(&listed, "data") else {
        panic!("summary data must be a list")
    };
    let summary = groups
        .iter()
        .find(|group| field(group, "id") == &id)
        .unwrap();
    assert_eq!(field(summary, "memberCount"), &Domain::Number(1.0));
    assert_eq!(field(summary, "revision"), &Domain::Number(2.0));
    call("coordination.delete", group_request(&id)).await;
    refused(
        "coordination.get",
        group_request(&id),
        "Coordination.NotFoundError",
    )
    .await;
    let history = events(&id);
    let types: Vec<_> = history
        .iter()
        .map(|event| event.type_.to_utf8().unwrap())
        .collect();
    assert_eq!(
        types,
        [
            "coordination.group.created.2",
            "coordination.group.changed.1",
            "coordination.group.changed.1",
            "coordination.group.deleted.1"
        ]
    );
    assert_eq!(
        history.iter().map(|event| event.seq).collect::<Vec<_>>(),
        vec![0, 1, 2, 3]
    );
    for id in ["ses_coord_crud_master", "ses_coord_crud_member"] {
        assert!(
            world()
                .core
                .sessions
                .get(&ycoding_core::ycoding_schema::session::Id::new(id).unwrap())
                .unwrap()
                .is_some()
        );
    }
}

#[compio::test]
async fn coordination_concurrent_revision_updates_have_one_winner_and_one_event() {
    let _serial = SERIAL.lock().await;
    seed(&[("ses_coord_cas_master", None, None)]);
    let created = call(
        "coordination.create",
        create_request("Concurrent", "ses_coord_cas_master", &[]),
    )
    .await;
    let id = field(field(&created, "data"), "id").clone();
    let descriptor = operation("coordination.update");
    let first = domain_json::encode(
        &descriptor.request_type,
        &update_request(&id, 0, "First"),
        65_536,
    )
    .unwrap();
    let second = domain_json::encode(
        &descriptor.request_type,
        &update_request(&id, 0, "Second"),
        65_536,
    )
    .unwrap();
    let start = async_lock::Barrier::new(2);
    let (first, second) = futures_util::join!(
        async {
            start.wait().await;
            settle("coordination.update", first, machine()).await
        },
        async {
            start.wait().await;
            settle("coordination.update", second, machine()).await
        },
    );
    let mut winners = 0;
    let mut conflicts = 0;
    for result in [first, second] {
        match result.outcome {
            Some(v5::result::Outcome::Success(payload)) => {
                winners += 1;
                assert_eq!(payload.type_name, descriptor.result_type);
                let changed = domain_json::decode(&payload.type_name, &payload.payload).unwrap();
                assert_eq!(
                    field(field(&changed, "data"), "revision"),
                    &Domain::Number(1.0)
                );
            }
            Some(v5::result::Outcome::Error(payload)) => {
                conflicts += 1;
                assert_eq!(payload.type_name, v5::CoordinationError::full_name());
                let error = v5::CoordinationError::decode(payload.payload.as_slice()).unwrap();
                assert_eq!(error.reason, text("Coordination.ConflictError"));
            }
            other => panic!("unexpected update outcome {other:?}"),
        }
    }
    assert_eq!((winners, conflicts), (1, 1));
    let history = events(&id);
    assert_eq!(history.len(), 2);
    assert_eq!(history[1].seq, 1);
    assert_eq!(
        history[1].type_.to_utf8().unwrap(),
        "coordination.group.changed.1"
    );
    call("coordination.delete", group_request(&id)).await;
}

#[compio::test]
async fn coordination_rejects_ineligible_roots_and_cross_group_participation() {
    let _serial = SERIAL.lock().await;
    seed(&[
        ("ses_coord_validation_master", None, None),
        ("ses_coord_validation_member", None, None),
        ("ses_coord_validation_other", None, None),
        (
            "ses_coord_validation_child",
            Some("ses_coord_validation_master"),
            None,
        ),
        ("ses_coord_validation_archived", None, Some(3)),
    ]);
    for (master, members) in [
        ("ses_coord_validation_unknown", vec![]),
        ("ses_coord_validation_child", vec![]),
        ("ses_coord_validation_archived", vec![]),
        (
            "ses_coord_validation_master",
            vec!["ses_coord_validation_unknown"],
        ),
        (
            "ses_coord_validation_master",
            vec!["ses_coord_validation_child"],
        ),
        (
            "ses_coord_validation_master",
            vec!["ses_coord_validation_archived"],
        ),
        (
            "ses_coord_validation_master",
            vec!["ses_coord_validation_member", "ses_coord_validation_member"],
        ),
        (
            "ses_coord_validation_master",
            vec!["ses_coord_validation_master"],
        ),
    ] {
        refused(
            "coordination.create",
            create_request("Invalid", master, &members),
            "Coordination.IneligibleSessionError",
        )
        .await;
    }
    let created = call(
        "coordination.create",
        create_request(
            "Existing",
            "ses_coord_validation_master",
            &["ses_coord_validation_member"],
        ),
    )
    .await;
    let id = field(field(&created, "data"), "id").clone();
    let history = events(&id);
    for members in [
        ["ses_coord_validation_member"],
        ["ses_coord_validation_master"],
    ] {
        refused(
            "coordination.create",
            create_request("Foreign", "ses_coord_validation_other", &members),
            "Coordination.IneligibleSessionError",
        )
        .await;
    }
    assert_eq!(events(&id), history);
    let fetched = call("coordination.get", group_request(&id)).await;
    assert_eq!(field(&fetched, "data"), field(&created, "data"));
    call("coordination.delete", group_request(&id)).await;
}

#[compio::test]
async fn coordination_master_family_removal_preserves_unrelated_group_and_history() {
    let _serial = SERIAL.lock().await;
    seed(&[
        ("ses_coord_remove_master", None, None),
        (
            "ses_coord_remove_child",
            Some("ses_coord_remove_master"),
            None,
        ),
        (
            "ses_coord_remove_grandchild",
            Some("ses_coord_remove_child"),
            None,
        ),
        ("ses_coord_remove_member", None, None),
        ("ses_coord_remove_other", None, None),
    ]);
    let doomed = call(
        "coordination.create",
        create_request(
            "Removed",
            "ses_coord_remove_master",
            &["ses_coord_remove_member"],
        ),
    )
    .await;
    let doomed_id = field(field(&doomed, "data"), "id").clone();
    let unrelated = call(
        "coordination.create",
        create_request("Unrelated", "ses_coord_remove_other", &[]),
    )
    .await;
    let unrelated_id = field(field(&unrelated, "data"), "id").clone();
    let before = events(&doomed_id);
    let request = v5::SessionRemoveRequest {
        params: v5::SessionRemoveRequestParams {
            command_id: None,
            session_id: text("ses_coord_remove_master"),
        },
    };
    success(
        "session.remove",
        settle(
            "session.remove",
            request.encode_to_vec(),
            session_scope("ses_coord_remove_master"),
        )
        .await,
    );
    for id in [
        "ses_coord_remove_master",
        "ses_coord_remove_child",
        "ses_coord_remove_grandchild",
    ] {
        assert!(
            world()
                .core
                .sessions
                .get(&ycoding_core::ycoding_schema::session::Id::new(id).unwrap())
                .unwrap()
                .is_none()
        );
    }
    assert!(
        world()
            .core
            .sessions
            .get(
                &ycoding_core::ycoding_schema::session::Id::new("ses_coord_remove_member").unwrap()
            )
            .unwrap()
            .is_some()
    );
    refused(
        "coordination.get",
        group_request(&doomed_id),
        "Coordination.NotFoundError",
    )
    .await;
    assert_eq!(events(&doomed_id), before);
    let fetched = call("coordination.get", group_request(&unrelated_id)).await;
    assert_eq!(field(&fetched, "data"), field(&unrelated, "data"));
    call("coordination.delete", group_request(&unrelated_id)).await;
}

#[compio::test]
async fn coordination_retains_archived_rows_but_revalidates_update_admission() {
    let _serial = SERIAL.lock().await;
    seed(&[
        ("ses_coord_archive_master", None, None),
        ("ses_coord_archive_member", None, None),
        ("ses_coord_archived_new", None, Some(5)),
    ]);
    let created = call(
        "coordination.create",
        create_request(
            "Retained",
            "ses_coord_archive_master",
            &["ses_coord_archive_member"],
        ),
    )
    .await;
    let id = field(field(&created, "data"), "id").clone();
    world()
        .store
        .submit(|tx| {
            let mut row = record("ses_coord_archive_member");
            row.time_archived = Some(5);
            session::SessionTable::put(tx, &row)
        })
        .unwrap()
        .wait()
        .unwrap();
    let fetched = call("coordination.get", group_request(&id)).await;
    let Domain::List(members) = field(field(&fetched, "data"), "members") else {
        panic!("members must be a list")
    };
    assert_eq!(members.len(), 1);
    assert_eq!(
        field(&members[0], "sessionID"),
        &string("ses_coord_archive_member")
    );
    let renamed = call("coordination.update", update_request(&id, 0, "Renamed")).await;
    assert_eq!(
        field(field(&renamed, "data"), "revision"),
        &Domain::Number(1.0)
    );
    assert_eq!(
        field(field(&renamed, "data"), "members"),
        &Domain::List(members.clone())
    );
    let before = events(&id);
    let admission = object([
        ("params", object([("groupID", id.clone())])),
        (
            "payload",
            object([
                ("revision", Domain::Number(1.0)),
                (
                    "memberSessionIDs",
                    Domain::List(vec![
                        string("ses_coord_archive_member"),
                        string("ses_coord_archived_new"),
                    ]),
                ),
            ]),
        ),
    ]);
    refused(
        "coordination.update",
        admission,
        "Coordination.IneligibleSessionError",
    )
    .await;
    assert_eq!(events(&id), before);
    call("coordination.delete", group_request(&id)).await;
}

#[compio::test]
async fn coordination_create_and_get_persist_optional_outcome_atomically_without_dispatch() {
    let _serial = SERIAL.lock().await;
    seed(&[
        ("ses_coord_outcome_master", None, None),
        ("ses_coord_outcome_member", None, None),
        ("ses_coord_outcome_other", None, None),
        (
            "ses_coord_outcome_child",
            Some("ses_coord_outcome_master"),
            None,
        ),
    ]);
    let request_with_outcome = |name: &str, master: &str, members: &[&str], outcome: &str| {
        object([(
            "payload",
            object([
                ("name", string(name)),
                ("masterSessionID", string(master)),
                (
                    "memberSessionIDs",
                    Domain::List(members.iter().map(|id| string(id)).collect()),
                ),
                ("outcome", string(outcome)),
            ]),
        )])
    };
    let has_field = |value: &Domain, name: &str| {
        let Domain::Object(fields) = value else {
            panic!("expected object, got {value:?}");
        };
        let key: Vec<_> = name.encode_utf16().collect();
        fields.iter().any(|(candidate, _)| *candidate == key)
    };

    let groups_before = world().core.coordination.list().unwrap().len();
    refused(
        "coordination.create",
        request_with_outcome(
            "Blank outcome",
            "ses_coord_outcome_master",
            &["ses_coord_outcome_member"],
            " \t\n\u{3000}",
        ),
        "Coordination.InvalidInputError",
    )
    .await;
    assert_eq!(
        world().core.coordination.list().unwrap().len(),
        groups_before
    );

    refused(
        "coordination.create",
        request_with_outcome(
            "Rollback outcome",
            "ses_coord_outcome_master",
            &["ses_coord_outcome_child"],
            "Must roll back atomically",
        ),
        "Coordination.IneligibleSessionError",
    )
    .await;
    assert_eq!(
        world().core.coordination.list().unwrap().len(),
        groups_before
    );

    let outcome_text = format!("Deliver #82 {}", "😀".repeat(994));
    let created = call(
        "coordination.create",
        request_with_outcome(
            "Outcome Project",
            "ses_coord_outcome_master",
            &["ses_coord_outcome_member"],
            &outcome_text,
        ),
    )
    .await;
    let group = field(&created, "data");
    let id = field(group, "id").clone();
    assert_eq!(field(group, "outcome"), &string(&outcome_text));
    assert_eq!(field(group, "active"), &Domain::Bool(false));

    let fetched = call("coordination.get", group_request(&id)).await;
    assert_eq!(
        field(field(&fetched, "data"), "outcome"),
        &string(&outcome_text)
    );

    let renamed = call("coordination.update", update_request(&id, 0, "Renamed")).await;
    assert_eq!(
        field(field(&renamed, "data"), "outcome"),
        &string(&outcome_text)
    );

    let Domain::Text(id_units) = &id else {
        panic!("group ID must be text");
    };
    let group_id = coordination::GroupId::new(String::from_utf16(id_units).unwrap()).unwrap();
    let reopened = ycoding_core::coordination::Service::new(
        world().store.clone(),
        world().core.events.clone(),
    );
    assert_eq!(
        reopened
            .get(&group_id)
            .unwrap()
            .outcome
            .as_ref()
            .and_then(|value| value.as_str()),
        Some(outcome_text.as_str())
    );

    let board = call("coordination.board", group_request(&id)).await;
    assert_eq!(field(field(&board, "data"), "tasks"), &Domain::List(vec![]));
    let continuity_view = continuity(&id, None, None).await;
    assert_eq!(
        field(field(&continuity_view, "data"), "outcomes"),
        &Domain::List(vec![])
    );
    let snapshot = world().store.snapshot().unwrap();
    for session_id in ["ses_coord_outcome_master", "ses_coord_outcome_member"] {
        let prefix = tuple_key(&[KeyPart::String(&session_id.into())]);
        let pending = snapshot
            .index_range::<session::PendingTable>(
                "session_pending_session_admitted_seq_idx",
                IndexQuery {
                    lower: std::ops::Bound::Unbounded,
                    upper: std::ops::Bound::Unbounded,
                    prefix: Some(&prefix),
                    order: IndexOrder::Ascending,
                    after: None,
                    limit: 4,
                },
            )
            .unwrap();
        assert!(pending.is_empty());
        let row = snapshot
            .get::<session::SessionTable>(&prefix)
            .unwrap()
            .unwrap();
        assert_eq!(row.permission, None);
        assert_eq!(row.autonomy, None);
        assert_eq!(row.orchestration_revision, 0);
    }
    drop(snapshot);

    let unset = call(
        "coordination.create",
        create_request("Unset Project", "ses_coord_outcome_other", &[]),
    )
    .await;
    let unset_group = field(&unset, "data");
    let unset_id = field(unset_group, "id").clone();
    assert!(!has_field(unset_group, "outcome"));
    let unset_fetched = call("coordination.get", group_request(&unset_id)).await;
    assert!(!has_field(field(&unset_fetched, "data"), "outcome"));

    call("coordination.delete", group_request(&id)).await;
    call("coordination.delete", group_request(&unset_id)).await;
}
