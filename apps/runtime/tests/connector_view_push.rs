mod connector_support;
mod support;

use connector_support::{Opening, Relay, WAIT};
use prost::Message;
use std::{
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use support::{insert_session_of, machine, operation, services, world};
use ycoding_core::{
    event_feed::{Data, Ephemeral},
    remote::Device,
    ycoding_schema::{LosslessString, parse_json},
    ycoding_store::{session, usage_cells, workspace_view},
};
use ycoding_protocol::{OPERATIONS, connection::Budgets, v5};
use ycoding_runtime::{
    Dispatcher, Environment, LocalAuth, Subscriptions,
    connector::{
        Connector, Control, Credential, Credentials, Enrolled, Error, Preference, Settings, State,
    },
};

const QUIET: Duration = Duration::from_millis(400);
const PUSH_WITHIN: Duration = Duration::from_secs(2);

static SERIAL: maitake_sync::Mutex<()> = maitake_sync::Mutex::new(());

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

struct Saved;

impl Preference for Saved {
    fn load(&self) -> ycoding_runtime::Boxed<Result<bool, Error>> {
        Box::pin(async { Ok(false) })
    }
    fn save(&self, _: bool) -> ycoding_runtime::Boxed<Result<(), Error>> {
        Box::pin(async { Ok(()) })
    }
}

struct Access(String);

impl Credentials for Access {
    fn enrolled(&self) -> ycoding_runtime::Boxed<Result<Enrolled, Error>> {
        let enrolled = Enrolled::new(&self.0, "device-a".into());
        Box::pin(async move { enrolled })
    }
    fn access(&self) -> ycoding_runtime::Boxed<Result<Credential, Error>> {
        let origin = self.0.clone();
        Box::pin(async move {
            Ok(Credential::new(
                "stand-in-token".into(),
                now() + 60_000,
                origin,
                "device-a".into(),
            ))
        })
    }
}

fn is_invalidation(frame: &v5::Frame) -> bool {
    matches!(&frame.body, Some(v5::frame::Body::Control(control)) if matches!(control.kind, Some(v5::control::Kind::InventoryInvalidated(_))))
}

async fn invalidations_within(relay: &mut Relay, generation: usize, window: Duration) -> usize {
    let deadline = Instant::now() + window;
    let mut count = 0;
    while let Ok(Ok(seen)) = ycoding_core::exec::timeout_at(deadline, relay.frames.recv()).await {
        if seen.generation == generation && seen.frame.as_ref().is_some_and(is_invalidation) {
            count += 1;
        }
    }
    count
}

async fn first_invalidation(relay: &mut Relay, generation: usize, stage: &str, within: Duration) {
    ycoding_core::exec::timeout(within, async {
        loop {
            let seen = relay.frames.recv().await.unwrap();
            if seen.generation == generation && seen.frame.as_ref().is_some_and(is_invalidation) {
                return;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no inventory invalidation within the bounded wait: {stage}"));
}

async fn nudge(opening: &Opening) {
    opening
        .request(
            operation("workspace.list").operation_id,
            machine(),
            v5::WorkspaceListRequest {
                payload: Default::default(),
            }
            .encode_to_vec(),
        )
        .await;
}

fn dispatcher() -> Dispatcher {
    let mut dispatcher = Dispatcher::new(OPERATIONS.clone());
    dispatcher
        .handle("workspace.list", |_, _: v5::WorkspaceListRequest| async {
            Ok(v5::WorkspaceListResult {
                data: v5::WorkspaceListResultData { items: Vec::new() },
            })
        })
        .unwrap();
    dispatcher
}

async fn catch_up() {
    let client = world().store.clone();
    ycoding_core::exec::spawn_blocking(move || {
        loop {
            let workspaces = workspace_view::consume(&client).unwrap().position.behind();
            let usage = usage_cells::consume(&client).unwrap().position.behind();
            if usage_cells::maintain(&client).unwrap() && workspaces == 0 && usage == 0 {
                return;
            }
        }
    })
    .await
    .unwrap();
}

async fn session_updated(id: &str) {
    insert_session_of("prj_one", id, "/project", None).await;
    let event = session::NewEvent {
        id: format!("evt_{id}").into(),
        aggregate_id: id.into(),
        created: now(),
        type_: "session.updated.1".into(),
        data: parse_json("{}").unwrap(),
    };
    world()
        .store
        .submit(move |tx| session::append(tx, &event, None).map(|_| ()))
        .unwrap()
        .await
        .unwrap();
}

async fn coordination_updated(id: &str) {
    insert_session_of("prj_one", id, "/project", None).await;
    let data = Data::decode(
        "coordination.updated",
        &parse_json(r#"{"groupID":"cgrp_push","revision":1}"#).unwrap(),
    )
    .unwrap();
    world().core.events.publish(Ephemeral {
        id: LosslessString::from(format!("evt_{id}").as_str()),
        created: now(),
        session: data.session().unwrap(),
        location: None,
        metadata: None,
        data,
    });
}

struct Session {
    relay: Relay,
    opening: Opening,
    connector: Connector,
}

async fn connect() -> Session {
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let origin = relay.origin();
    let control = Control::load(
        Arc::new(Saved),
        Device::new(&std::env::temp_dir().join("ycoding-connector-view-push")).unwrap(),
    )
    .await;
    let environment = {
        let mut services = services(LocalAuth::disabled(), true);
        services.core.as_mut().unwrap().remote = Some(control.clone());
        Arc::new(Environment {
            services,
            urls: Vec::new(),
            subscriptions: Subscriptions::default(),
            uploads: Default::default(),
        })
    };
    let settings = Settings::new(Arc::new(Access(origin)));
    let connector = Connector::start(
        control.clone(),
        settings,
        environment,
        Arc::new(dispatcher()),
    )
    .unwrap();
    control.set(true).await.unwrap();
    let opening = relay.opening().await;
    let mut observer = control.observe();
    ycoding_core::exec::timeout(
        WAIT,
        observer.wait_for(|(_, value)| value.state == State::On),
    )
    .await
    .unwrap()
    .unwrap();
    first_invalidation(
        &mut relay,
        opening.generation,
        "after the connection is established",
        WAIT,
    )
    .await;
    Session {
        relay,
        opening,
        connector,
    }
}

impl Session {
    async fn close(self) {
        self.connector.shutdown().await.unwrap();
        self.relay.shutdown().await;
    }
}

async fn push_follows_catch_up(change: impl AsyncFn(&str), id: &str, pass_while_lagging: bool) {
    let _serial = SERIAL.lock().await;
    catch_up().await;
    let mut session = connect().await;
    let generation = session.opening.generation;
    assert_eq!(
        invalidations_within(&mut session.relay, generation, QUIET).await,
        0
    );

    change(id).await;
    if pass_while_lagging {
        nudge(&session.opening).await;
    }
    assert!(!world().core.sessions.views_current().unwrap());
    assert_eq!(
        invalidations_within(&mut session.relay, generation, QUIET).await,
        0,
        "no invalidation may be pushed while the views lag"
    );

    catch_up().await;
    assert!(world().core.sessions.views_current().unwrap());
    first_invalidation(
        &mut session.relay,
        generation,
        "after the lagging views caught up",
        PUSH_WITHIN,
    )
    .await;
    assert_eq!(
        invalidations_within(&mut session.relay, generation, QUIET).await,
        0,
        "one change pushes exactly one invalidation"
    );

    session.close().await;
}

#[compio::test]
async fn local_archive_and_restore_refresh_remote_inventory_once_per_change() {
    use ycoding_core::session::lifecycle::Change;
    let _serial = SERIAL.lock().await;
    let id = ycoding_core::ycoding_schema::session::Id::new("ses_remote_archive").unwrap();
    insert_session_of("prj_one", "ses_remote_archive", "/project", None).await;
    catch_up().await;
    let mut session = connect().await;
    let generation = session.opening.generation;
    for archived in [true, false] {
        let change = || {
            if archived {
                Change::Archive
            } else {
                Change::Unarchive
            }
        };
        assert!(world().core.sessions.change(&id, change()).await.unwrap());
        catch_up().await;
        first_invalidation(
            &mut session.relay,
            generation,
            if archived { "archive" } else { "restore" },
            PUSH_WITHIN,
        )
        .await;
        assert!(world().core.sessions.change(&id, change()).await.unwrap());
        catch_up().await;
        assert_eq!(
            invalidations_within(&mut session.relay, generation, QUIET).await,
            0
        );
    }
    session.close().await;
}

#[compio::test]
async fn family_refresh_wakes_after_shell_deletion_without_a_status_change() {
    let _serial = SERIAL.lock().await;
    catch_up().await;
    let mut session = connect().await;
    let generation = session.opening.generation;
    assert_eq!(
        invalidations_within(&mut session.relay, generation, QUIET).await,
        0
    );
    let data = Data::decode(
        "shell.deleted",
        &parse_json(r#"{"id":"sh_external"}"#).unwrap(),
    )
    .unwrap();
    world().core.events.publish(Ephemeral {
        id: "evt_shell_deleted".into(),
        created: now(),
        session: data.session().unwrap(),
        location: None,
        metadata: None,
        data,
    });
    first_invalidation(
        &mut session.relay,
        generation,
        "shell deletion",
        PUSH_WITHIN,
    )
    .await;
    assert_eq!(
        invalidations_within(&mut session.relay, generation, QUIET).await,
        0
    );
    session.close().await;
}

#[compio::test]
async fn family_refresh_coalesces_child_action_changes_while_the_root_stays_running() {
    let _serial = SERIAL.lock().await;
    insert_session_of("prj_one", "ses_family_wake", "/project", None).await;
    world()
        .store
        .submit(|tx| {
            let mut child = support::record("ses_family_worker");
            child.parent_id = Some("ses_family_wake".into());
            session::SessionTable::insert(tx, &child)
        })
        .unwrap()
        .await
        .unwrap();
    catch_up().await;
    let running = world()
        .core
        .sessions
        .live_source(ycoding_core::session::index::Live::Running);
    running.publish(["ses_family_worker".into()].into());
    let mut session = connect().await;
    let generation = session.opening.generation;
    let active = |frame: &v5::Frame| {
        matches!(&frame.body, Some(v5::frame::Body::Control(v5::Control {
        kind: Some(v5::control::Kind::Status(status))
    })) if status.running.iter().any(|id| id == "ses_family_wake"))
    };
    session.relay.matching(generation, active).await;
    let event = session::NewEvent {
        id: "evt_family_action".into(),
        aggregate_id: "ses_family_worker".into(),
        created: now(),
        type_: "session.reasoning.started.1".into(),
        data: parse_json(
            r#"{"sessionID":"ses_family_worker","assistantMessageID":"msg_action","ordinal":0}"#,
        )
        .unwrap(),
    };
    world().store.submit(move |tx| {
        session::append(tx, &event, None)?;
        session::append(tx, &session::NewEvent {
            id: "evt_family_next".into(), type_: "session.reasoning.ended.1".into(),
            data: parse_json(r#"{"sessionID":"ses_family_worker","assistantMessageID":"msg_action","ordinal":0,"text":""}"#).unwrap(), ..event
        }, None).map(|_| ())
    }).unwrap().await.unwrap();
    let frame = ycoding_core::exec::timeout(
        PUSH_WITHIN,
        session
            .relay
            .matching(generation, |frame| active(frame) || is_invalidation(frame)),
    )
    .await
    .expect("child action did not wake Office");
    assert!(active(&frame));
    assert!(
        ycoding_core::exec::timeout(
            QUIET,
            session
                .relay
                .matching(generation, |frame| active(frame) || is_invalidation(frame))
        )
        .await
        .is_err()
    );
    session.close().await;
}

#[compio::test]
async fn a_session_change_pushes_one_inventory_invalidation_after_the_lagging_views_catch_up() {
    push_follows_catch_up(
        async |id| session_updated(id).await,
        "ses_view_push_session",
        false,
    )
    .await;
}

#[compio::test]
async fn a_coordination_change_pushes_one_inventory_invalidation_after_the_lagging_views_catch_up()
{
    push_follows_catch_up(
        async |id| coordination_updated(id).await,
        "ses_view_push_coordination",
        false,
    )
    .await;
}

#[compio::test]
async fn the_push_after_the_views_catch_up_arrives_without_any_tick() {
    push_follows_catch_up(
        async |id| session_updated(id).await,
        "ses_view_push_held",
        true,
    )
    .await;
}

#[compio::test]
async fn a_cold_connect_with_lagging_views_pushes_one_ready_invalidation_when_they_catch_up() {
    let _serial = SERIAL.lock().await;
    catch_up().await;
    session_updated("ses_view_push_cold").await;
    assert!(!world().core.sessions.views_current().unwrap());
    let mut session = connect().await;
    let generation = session.opening.generation;
    assert_eq!(
        invalidations_within(&mut session.relay, generation, QUIET).await,
        0,
        "nothing more is pushed while the views still lag"
    );

    catch_up().await;
    first_invalidation(
        &mut session.relay,
        generation,
        "after the cold connect's lagging views caught up",
        PUSH_WITHIN,
    )
    .await;
    assert_eq!(
        invalidations_within(&mut session.relay, generation, QUIET).await,
        0,
        "the catch-up pushes exactly one ready invalidation"
    );

    session.close().await;
}

#[compio::test]
async fn pending_inventory_waits_for_the_last_usage_family_commit() {
    use ycoding_core::ycoding_store::{KeyPart, tuple_key};
    let _serial = SERIAL.lock().await;
    catch_up().await;
    world()
        .store
        .submit(|tx| {
            tx.delete::<usage_cells::BackfillTable>(&tuple_key(&[KeyPart::String(
                &"backend".into(),
            )]))
        })
        .unwrap()
        .wait()
        .unwrap();
    let mut session = connect().await;
    let generation = session.opening.generation;
    assert_eq!(
        invalidations_within(&mut session.relay, generation, QUIET).await,
        0
    );
    catch_up().await;
    first_invalidation(
        &mut session.relay,
        generation,
        "after pending Usage family maintenance completed",
        PUSH_WITHIN,
    )
    .await;
    assert_eq!(
        invalidations_within(&mut session.relay, generation, QUIET).await,
        0
    );
    session.close().await;
}

#[compio::test]
async fn a_connect_with_current_views_pushes_no_extra_invalidation() {
    let _serial = SERIAL.lock().await;
    catch_up().await;
    let mut session = connect().await;
    let generation = session.opening.generation;
    nudge(&session.opening).await;
    catch_up().await;
    assert_eq!(
        invalidations_within(&mut session.relay, generation, QUIET).await,
        0,
        "only the handshake invalidation is sent"
    );

    session.close().await;
}
