mod connector_support;
mod support;

use connector_support::{Command, Opening, Relay};
use prost::Message;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use support::{machine, operation, services, session_scope, text, world};
use ycoding_core::{
    event_feed::{Data, Feed, ephemeral::Fragment},
    session::pending::Request,
    ycoding_schema::{
        DomainDecode, event, parse_json, schema::NonNegativeInt, session, session_message,
        session_pending,
    },
};
use ycoding_protocol::{OPERATIONS, connection::Budgets, decode_strict, v5};
use ycoding_runtime::{
    Dispatcher, Environment, Failure, Invocation, LocalAuth, Subscriptions,
    connector::{Connector, Control, Credential, Credentials, Enrolled, Error, Settings, State},
    standard,
};

static ONE_AT_A_TIME: async_lock::Mutex<()> = async_lock::Mutex::new(());

struct Access(String, std::sync::Mutex<Option<Instant>>);

impl Access {
    fn new(origin: String) -> Self {
        Self(origin, Default::default())
    }
}

impl Credentials for Access {
    fn enrolled(&self) -> ycoding_runtime::Boxed<Result<Enrolled, Error>> {
        let enrolled = Enrolled::new(&self.0, "device-a".into());
        Box::pin(async move { enrolled })
    }
    fn access(&self) -> ycoding_runtime::Boxed<Result<Credential, Error>> {
        *self.1.lock().unwrap() = Some(Instant::now());
        let origin = self.0.clone();
        Box::pin(async move {
            Ok(Credential::new(
                "stand-in-token".into(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as i64
                    + 600_000,
                origin,
                "device-a".into(),
            ))
        })
    }
}

async fn snapshot(opening: &Opening, client: &str, sessions: &[&str]) {
    opening
        .commands
        .send(Command::Body(v5::frame::Body::Control(v5::Control {
            kind: Some(v5::control::Kind::SubscriptionSnapshot(
                v5::SubscriptionSnapshot {
                    client_id: client.into(),
                    session_ids: sessions.iter().map(|session| (*session).into()).collect(),
                },
            )),
        })))
        .await
        .unwrap();
}

async fn request_subscription(opening: &Opening, session: &str) -> String {
    let scope = session_scope(session);
    opening
        .request(
            operation("event.subscribe").operation_id,
            scope.clone(),
            v5::EventSubscribeRequest { scope }.encode_to_vec(),
        )
        .await
}

fn accepted(frame: v5::Frame) -> String {
    let Some(v5::frame::Body::Result(v5::Result {
        outcome: Some(v5::result::Outcome::Success(payload)),
        ..
    })) = frame.body
    else {
        panic!("subscription failed");
    };
    let result = decode_strict::<v5::EventSubscribeResult>(&payload.payload).unwrap();
    String::from_utf16(&ycoding_protocol::decode_lossless(&result.subscription_id, 1024).unwrap())
        .unwrap()
}

async fn subscribe(relay: &mut Relay, opening: &Opening, session: &str) -> String {
    let id = request_subscription(opening, session).await;
    accepted(relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == id)).await)
}

async fn request_log(opening: &Opening, session: &str) -> String {
    opening
        .request(
            operation("session.log").operation_id,
            session_scope(session),
            v5::SessionLogRequest {
                params: v5::SessionLogRequestParams {
                    session_id: text(session),
                },
                query: v5::SessionLogRequestQuery {
                    after: None,
                    follow: Some(false),
                },
            }
            .encode_to_vec(),
        )
        .await
}

fn unavailable(frame: v5::Frame) {
    let Some(v5::frame::Body::Result(v5::Result {
        outcome: Some(v5::result::Outcome::Error(error)),
        ..
    })) = frame.body
    else {
        panic!("a subscription without a Session interest was accepted");
    };
    assert_eq!(error.type_name, "ycoding.v5.InvalidRequestError");
    let error = decode_strict::<v5::InvalidRequestError>(&error.payload).unwrap();
    assert_eq!(support::units(error.kind.as_ref().unwrap()), "unavailable");
}

async fn list_workspaces(opening: &Opening) -> String {
    opening
        .request(
            operation("workspace.list").operation_id,
            machine(),
            v5::WorkspaceListRequest {
                payload: Default::default(),
            }
            .encode_to_vec(),
        )
        .await
}

async fn resync_or_result(
    relay: &mut Relay,
    opening: &Opening,
    session: &str,
    id: &str,
) -> v5::Frame {
    relay
        .matching(opening.generation, |frame| match &frame.body {
            Some(v5::frame::Body::Control(v5::Control {
                kind: Some(v5::control::Kind::ResyncRequired(resync)),
            })) => resync.scope == session_scope(session),
            Some(v5::frame::Body::Result(result)) => result.request_id == id,
            _ => false,
        })
        .await
}

fn is_resync(frame: &v5::Frame) -> bool {
    matches!(
        &frame.body,
        Some(v5::frame::Body::Control(v5::Control {
            kind: Some(v5::control::Kind::ResyncRequired(_))
        }))
    )
}

/// Holds each interest `event.subscribe` until the test settles it, and reports every subscribe it answers.
fn interest_dispatcher(
    interests: async_channel::Receiver<Result<(), ()>>,
    answered: async_channel::Sender<&'static str>,
) -> Dispatcher {
    let logged = answered.clone();
    let mut dispatcher = Dispatcher::new(OPERATIONS.clone());
    dispatcher
        .handle(
            "event.subscribe",
            move |invocation: Invocation, _: v5::EventSubscribeRequest| {
                let interests = interests.clone();
                let answered = answered.clone();
                async move {
                    let kind = if invocation.request_id.starts_with("interest:") {
                        let decision = interests.recv().await.unwrap();
                        answered.send("interest").await.unwrap();
                        decision.map_err(|()| {
                            Failure::Unavailable("Session Location is unavailable".into())
                        })?;
                        "interest"
                    } else {
                        answered.send("remote").await.unwrap();
                        "remote"
                    };
                    Ok(v5::EventSubscribeResult {
                        subscription_id: text(&format!("{}_{kind}", invocation.connection_id)),
                    })
                }
            },
        )
        .unwrap();
    dispatcher
        .handle(
            "session.log",
            move |invocation: Invocation, _: v5::SessionLogRequest| {
                let answered = logged.clone();
                async move {
                    answered.send("log").await.unwrap();
                    Ok(v5::SessionLogResult {
                        subscription_id: text(&format!("{}_log", invocation.request_id)),
                    })
                }
            },
        )
        .unwrap();
    dispatcher
        .handle("workspace.list", |_, _: v5::WorkspaceListRequest| async {
            Ok(v5::WorkspaceListResult {
                data: v5::WorkspaceListResultData { items: Vec::new() },
            })
        })
        .unwrap();
    dispatcher
}

async fn connected(session: &str, dispatcher: Dispatcher) -> (Relay, Opening, Control, Connector) {
    let directory = std::env::temp_dir().join(format!("{session}-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    support::insert_session(session, directory.to_str().unwrap(), None).await;
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let control = Control::open(&directory).await.unwrap();
    let environment = Arc::new(Environment {
        services: services(LocalAuth::disabled(), true),
        urls: vec![],
        subscriptions: Subscriptions::default(),
        uploads: Default::default(),
    });
    let mut settings = Settings::new(Arc::new(Access::new(relay.origin())));
    settings.reconnect_initial = Duration::from_secs(60);
    settings.reconnect_max = Duration::from_secs(60);
    let connector =
        Connector::start(control.clone(), settings, environment, Arc::new(dispatcher)).unwrap();
    control.set(true).await.unwrap();
    let opening = relay.opening().await;
    relay
        .matching(opening.generation, |frame| {
            matches!(
                &frame.body,
                Some(v5::frame::Body::Control(v5::Control {
                    kind: Some(v5::control::Kind::Ping(_))
                }))
            )
        })
        .await;
    (relay, opening, control, connector)
}

async fn fence(relay: &mut Relay, opening: &Opening, session: &str) {
    let id = opening
        .request(
            operation("session.todo.list").operation_id,
            session_scope(session),
            v5::SessionTodoListRequest {
                params: v5::SessionTodoListRequestParams {
                    session_id: text(session),
                },
            }
            .encode_to_vec(),
        )
        .await;
    relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == id)).await;
}

fn emit(feed: &Feed, session: &str, index: i64, length: usize) {
    feed.emit(
        Data::SessionTextDelta(Box::new(Fragment {
            session_id: session::Id::new(session).unwrap(),
            assistant_message_id: session_message::Id::new("msg_events").unwrap(),
            ordinal: NonNegativeInt::new(index).unwrap(),
            delta: format!("{index}:{}", "x".repeat(length)).into(),
        })),
        None,
    )
    .unwrap();
}

#[compio::test]
async fn snapshots_share_one_observer_order_bounded_events_and_release_only_the_last_owner() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let directory = std::env::temp_dir().join(format!("connector-events-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    support::insert_session("ses_connector_events", directory.to_str().unwrap(), None).await;
    let feed = Feed::attach_with(
        &world().store,
        ycoding_core::event_feed::RETAINED_ITEMS,
        ycoding_core::event_feed::SUBSCRIBER_CAPACITY,
    );
    let budgets = Budgets {
        event_window_bytes: 8192,
        event_queue_bytes: 16384,
        event_queue_count: 2,
        ..Budgets::default()
    };
    let mut relay = Relay::start(5, false, budgets.clone()).await;
    let control = Control::open(&directory).await.unwrap();
    let mut services = services(LocalAuth::disabled(), true);
    services.budgets = budgets;
    services.core.as_mut().unwrap().events = feed.clone();
    let environment = Arc::new(Environment {
        services,
        urls: vec![],
        subscriptions: Subscriptions::default(),
        uploads: Default::default(),
    });
    let mut settings = Settings::new(Arc::new(Access::new(relay.origin())));
    settings.reconnect_initial = Duration::from_secs(60);
    settings.reconnect_max = Duration::from_secs(60);
    let connector = Connector::start(
        control.clone(),
        settings,
        environment,
        Arc::new(standard().unwrap()),
    )
    .unwrap();
    control.set(true).await.unwrap();
    let opening = relay.opening().await;
    relay
        .matching(opening.generation, |frame| {
            matches!(
                &frame.body,
                Some(v5::frame::Body::Control(v5::Control {
                    kind: Some(v5::control::Kind::Ping(_))
                }))
            )
        })
        .await;
    let connected_subscribers = feed.subscribers();
    snapshot(&opening, "unknown", &["ses_connector_absent"]).await;
    let scope = session_scope("ses_connector_absent");
    let id = opening
        .request(
            operation("event.subscribe").operation_id,
            scope.clone(),
            v5::EventSubscribeRequest { scope }.encode_to_vec(),
        )
        .await;
    let rejected = relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == id)).await;
    let Some(v5::frame::Body::Result(v5::Result {
        outcome: Some(v5::result::Outcome::Error(error)),
        ..
    })) = rejected.body
    else {
        panic!("unknown Session was accepted");
    };
    assert_eq!(error.type_name, "ycoding.v5.InvalidRequestError");
    let error = decode_strict::<v5::InvalidRequestError>(&error.payload).unwrap();
    assert_eq!(support::units(error.kind.as_ref().unwrap()), "not_found");
    assert_eq!(feed.subscribers(), connected_subscribers);
    snapshot(&opening, "unknown", &[]).await;
    snapshot(&opening, "first", &["ses_connector_events"]).await;
    let first = subscribe(&mut relay, &opening, "ses_connector_events").await;
    snapshot(&opening, "second", &["ses_connector_events"]).await;
    let second = subscribe(&mut relay, &opening, "ses_connector_events").await;
    assert_eq!(first, second);
    assert_eq!(feed.subscribers(), connected_subscribers + 1);
    for index in 0..8 {
        emit(&feed, "ses_connector_events", index, 4000);
    }
    let first_frame = relay
        .matching(opening.generation, |frame| {
            matches!(frame.body, Some(v5::frame::Body::EventBatch(_)))
        })
        .await;
    fence(&mut relay, &opening, "ses_connector_events").await;
    let mut frame = first_frame;
    let mut received = Vec::new();
    loop {
        let Some(v5::frame::Body::EventBatch(batch)) = &frame.body else {
            panic!("event batch");
        };
        assert_eq!(batch.subscription_id, first);
        assert_eq!(batch.source_epoch, "source-epoch-test");
        for event in &batch.events {
            let public = decode_strict::<v5::PublicEvent>(&event.event.payload).unwrap();
            let Some(v5::public_event::Kind::SessionTextDelta(delta)) = public.kind else {
                panic!("text delta");
            };
            received.push(delta.data.ordinal);
        }
        opening
            .commands
            .send(Command::ConsumeEvent(frame.delivery_ordinal.unwrap()))
            .await
            .unwrap();
        if received.len() == 8 {
            break;
        }
        frame = relay
            .matching(opening.generation, |frame| {
                matches!(frame.body, Some(v5::frame::Body::EventBatch(_)))
            })
            .await;
    }
    assert_eq!(received, (0..8).collect::<Vec<_>>());
    snapshot(&opening, "first", &[]).await;
    fence(&mut relay, &opening, "ses_connector_events").await;
    assert_eq!(feed.subscribers(), connected_subscribers + 1);
    emit(&feed, "ses_connector_events", 8, 0);
    let frame = relay
        .matching(opening.generation, |frame| {
            matches!(frame.body, Some(v5::frame::Body::EventBatch(_)))
        })
        .await;
    opening
        .commands
        .send(Command::ConsumeEvent(frame.delivery_ordinal.unwrap()))
        .await
        .unwrap();
    snapshot(&opening, "second", &[]).await;
    fence(&mut relay, &opening, "ses_connector_events").await;
    assert_eq!(feed.subscribers(), connected_subscribers);
    assert_eq!(control.status().state, State::On);
    connector.shutdown().await.unwrap();
    assert_eq!(feed.subscribers(), 0);
    relay.shutdown().await;
}

#[compio::test]
async fn an_oversized_event_resyncs_its_session_after_earlier_event_credits_without_disconnecting()
{
    let _turn = ONE_AT_A_TIME.lock().await;
    let session = "ses_connector_oversized";
    let directory =
        std::env::temp_dir().join(format!("connector-oversized-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    support::insert_session(session, directory.to_str().unwrap(), None).await;
    let feed = Feed::attach_with(
        &world().store,
        ycoding_core::event_feed::RETAINED_ITEMS,
        ycoding_core::event_feed::SUBSCRIBER_CAPACITY,
    );
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let control = Control::open(&directory).await.unwrap();
    let mut services = services(LocalAuth::disabled(), true);
    services.core.as_mut().unwrap().events = feed.clone();
    let environment = Arc::new(Environment {
        services,
        urls: vec![],
        subscriptions: Subscriptions::default(),
        uploads: Default::default(),
    });
    let mut settings = Settings::new(Arc::new(Access::new(relay.origin())));
    settings.reconnect_initial = Duration::from_secs(60);
    settings.reconnect_max = Duration::from_secs(60);
    let connector = Connector::start(
        control.clone(),
        settings,
        environment,
        Arc::new(standard().unwrap()),
    )
    .unwrap();
    control.set(true).await.unwrap();
    let opening = relay.opening().await;
    relay
        .matching(opening.generation, |frame| {
            matches!(
                &frame.body,
                Some(v5::frame::Body::Control(v5::Control {
                    kind: Some(v5::control::Kind::Ping(_))
                }))
            )
        })
        .await;
    snapshot(&opening, "browser", &[session]).await;
    let subscription = subscribe(&mut relay, &opening, session).await;
    world()
        .core
        .execution
        .prompt(
            Request {
                id: session_message::Id::new("msg_connector_oversized").unwrap(),
                session_id: session::Id::new(session).unwrap(),
                input: session_pending::Message::decode(
                    &parse_json(r#"{"type":"user","data":{"text":"admitted"},"delivery":"steer"}"#)
                        .unwrap(),
                )
                .unwrap(),
                event_id: event::Id::new("evt_connector_oversized").unwrap(),
                created: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as i64,
            },
            Some(false),
        )
        .await
        .unwrap();
    for index in 0..3 {
        emit(&feed, session, index, 16);
    }
    emit(&feed, session, 3, 2_320_000);
    let mut durable = 0;
    let mut small = Vec::new();
    let resync = loop {
        let frame = relay
            .matching(opening.generation, |frame| {
                matches!(
                    &frame.body,
                    Some(v5::frame::Body::EventBatch(_))
                        | Some(v5::frame::Body::Control(v5::Control {
                            kind: Some(v5::control::Kind::ResyncRequired(_))
                        }))
                )
            })
            .await;
        match frame.body {
            Some(v5::frame::Body::EventBatch(batch)) => {
                assert_eq!(batch.subscription_id, subscription);
                assert_eq!(batch.scope, session_scope(session));
                for event in &batch.events {
                    let public = decode_strict::<v5::PublicEvent>(&event.event.payload).unwrap();
                    match public.kind {
                        Some(v5::public_event::Kind::SessionTextDelta(delta)) => {
                            small.push(delta.data.ordinal)
                        }
                        _ => {
                            assert!(event.durable.is_some(), "an unexpected ephemeral event");
                            durable += 1;
                        }
                    }
                }
                opening
                    .commands
                    .send(Command::ConsumeEvent(frame.delivery_ordinal.unwrap()))
                    .await
                    .unwrap();
            }
            Some(v5::frame::Body::Control(v5::Control {
                kind: Some(v5::control::Kind::ResyncRequired(resync)),
            })) => break resync,
            _ => unreachable!(),
        }
    };
    assert!(
        durable > 0,
        "the durable admission did not precede the resync"
    );
    assert_eq!(
        small,
        vec![0, 1, 2],
        "every small event precedes the resync and the oversized delta is never sent inline"
    );
    assert_eq!(
        resync,
        v5::ResyncRequired {
            scope: session_scope(session),
            source_epoch: "source-epoch-test".into(),
            message_id: None,
        }
    );
    fence(&mut relay, &opening, session).await;
    assert_eq!(relay.upgrades(), 1);
    assert_eq!(control.status().state, State::On);
    connector.shutdown().await.unwrap();
    relay.shutdown().await;
}

#[compio::test]
async fn a_slow_session_interest_never_holds_the_connector_and_its_resync_precedes_waiting_subscribes()
 {
    let _turn = ONE_AT_A_TIME.lock().await;
    let session = "ses_connector_slow_interest";
    let (release, interests) = async_channel::bounded(1);
    let (answered, answers) = async_channel::unbounded();
    let (mut relay, opening, control, connector) =
        connected(session, interest_dispatcher(interests, answered)).await;
    snapshot(&opening, "browser", &[session]).await;
    let subscribed = request_subscription(&opening, session).await;
    let answer = ycoding_core::exec::timeout(connector_support::WAIT, answers.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(answer, "remote");
    let listed = list_workspaces(&opening).await;
    let first = relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == listed || result.request_id == subscribed)).await;
    assert!(
        matches!(&first.body, Some(v5::frame::Body::Result(result)) if result.request_id == listed),
        "a remote subscribe must wait for its Session interest while other requests keep settling"
    );
    release.send(Ok(())).await.unwrap();
    let next = resync_or_result(&mut relay, &opening, session, &subscribed).await;
    assert!(
        is_resync(&next),
        "the Session resync must precede the subscribe result that waited for it"
    );
    let subscription = accepted(relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == subscribed)).await);
    assert!(subscription.ends_with("_interest"));
    assert_eq!(relay.upgrades(), 1);
    assert_eq!(control.status().state, State::On);
    connector.shutdown().await.unwrap();
    relay.shutdown().await;
}

#[compio::test]
async fn a_failed_session_interest_settles_remote_subscribes_as_unavailable_and_recovers_when_named_again()
 {
    let _turn = ONE_AT_A_TIME.lock().await;
    let session = "ses_connector_failed_interest";
    let (release, interests) = async_channel::bounded(1);
    let (answered, answers) = async_channel::unbounded();
    let (mut relay, opening, control, connector) =
        connected(session, interest_dispatcher(interests, answered)).await;
    snapshot(&opening, "browser", &[session]).await;
    release.send(Err(())).await.unwrap();
    let answer = ycoding_core::exec::timeout(connector_support::WAIT, answers.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(answer, "interest");
    let listed = list_workspaces(&opening).await;
    relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == listed)).await;

    let refused = request_subscription(&opening, session).await;
    unavailable(relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == refused)).await);
    let listed = list_workspaces(&opening).await;
    relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == listed)).await;
    assert_eq!(control.status().state, State::On);

    snapshot(&opening, "browser", &[session]).await;
    release.send(Ok(())).await.unwrap();
    let subscribed = request_subscription(&opening, session).await;
    let next = resync_or_result(&mut relay, &opening, session, &subscribed).await;
    assert!(
        is_resync(&next),
        "a retried Session interest must resync before its subscribe result"
    );
    let subscription = accepted(relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == subscribed)).await);
    assert!(subscription.ends_with("_interest"));
    assert_eq!(relay.upgrades(), 1);
    assert_eq!(control.status().state, State::On);
    connector.shutdown().await.unwrap();
    relay.shutdown().await;
}

#[compio::test]
async fn a_remote_session_log_waits_for_its_session_interest_and_is_unavailable_without_one() {
    let _turn = ONE_AT_A_TIME.lock().await;
    let session = "ses_connector_log_interest";
    let (release, interests) = async_channel::bounded(1);
    let (answered, answers) = async_channel::unbounded();
    let (mut relay, opening, control, connector) =
        connected(session, interest_dispatcher(interests, answered)).await;
    snapshot(&opening, "browser", &[session]).await;
    let logged = request_log(&opening, session).await;
    let answer = ycoding_core::exec::timeout(connector_support::WAIT, answers.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(answer, "log");
    let listed = list_workspaces(&opening).await;
    let first = relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == listed || result.request_id == logged)).await;
    assert!(
        matches!(&first.body, Some(v5::frame::Body::Result(result)) if result.request_id == listed),
        "a remote session.log must wait for its Session interest while other requests keep settling"
    );
    release.send(Ok(())).await.unwrap();
    let next = resync_or_result(&mut relay, &opening, session, &logged).await;
    assert!(
        is_resync(&next),
        "the Session resync must precede the session.log result that waited for it"
    );
    let frame = relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == logged)).await;
    assert!(matches!(
        frame.body,
        Some(v5::frame::Body::Result(v5::Result {
            outcome: Some(v5::result::Outcome::Success(_)),
            ..
        }))
    ));

    snapshot(&opening, "browser", &[]).await;
    let refused = request_log(&opening, session).await;
    unavailable(relay.matching(opening.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Result(result)) if result.request_id == refused)).await);
    assert_eq!(relay.upgrades(), 1);
    assert_eq!(control.status().state, State::On);
    connector.shutdown().await.unwrap();
    relay.shutdown().await;
}

#[compio::test]
async fn automatic_recovery_after_repeated_relay_interruptions() {
    let _turn = ONE_AT_A_TIME.lock().await;
    exercise_recovery(
        "ses_auto_recovery",
        false,
        if cfg!(debug_assertions) { 3 } else { 100 },
    )
    .await;
}

#[compio::test]
async fn automatic_recovery_after_silent_break() {
    let _turn = ONE_AT_A_TIME.lock().await;
    exercise_recovery("ses_silent_break", true, 1).await;
}

#[compio::test]
#[ignore = "bounded release recovery across a sustained outage and two replacements"]
async fn bounded_relay_outage_recovery() {
    let _turn = ONE_AT_A_TIME.lock().await;
    exercise_recovery("ses_bounded_recovery", false, 3).await;
}

async fn exercise_recovery(session: &str, silent: bool, cycles: i64) {
    let directory = std::env::temp_dir().join(format!("{session}-{}", std::process::id()));
    ycoding_core::exec::fs::create_dir(&directory)
        .await
        .unwrap();
    support::insert_session(session, directory.to_str().unwrap(), None).await;
    let feed = Feed::attach_with(
        &world().store,
        ycoding_core::event_feed::RETAINED_ITEMS,
        ycoding_core::event_feed::SUBSCRIBER_CAPACITY,
    );
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let control = Control::open(&directory).await.unwrap();
    let mut services = services(LocalAuth::disabled(), true);
    services.core.as_mut().unwrap().events = feed.clone();
    let environment = Arc::new(Environment {
        services,
        urls: vec![],
        subscriptions: Subscriptions::default(),
        uploads: Default::default(),
    });
    let (cut, pause) = async_channel::bounded(1);
    let (available, restored_link) = async_channel::bounded(1);
    let (origin, proxy) = if silent {
        let listener = compio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let target = relay.address;
        let task = ycoding_core::exec::spawn_local(async move {
            let (agent, _) = listener.accept().await.unwrap();
            let upstream = compio::net::TcpStream::connect(target).await.unwrap();
            {
                let traffic = compio::io::util::copy_bidirectional(&agent, &upstream);
                assert!(matches!(
                    futures_util::future::select(
                        std::pin::pin!(pause.recv()),
                        std::pin::pin!(traffic)
                    )
                    .await,
                    futures_util::future::Either::Left((Ok(()), _))
                ));
            }
            available.send(Instant::now()).await.unwrap();
            let (next, _) = listener.accept().await.unwrap();
            drop((agent, upstream));
            let replacement = compio::net::TcpStream::connect(target).await.unwrap();
            let _ = compio::io::util::copy_bidirectional(next, replacement).await;
        });
        (origin, Some(task))
    } else {
        (relay.origin(), None)
    };
    let access = Arc::new(Access::new(origin));
    let settings = Settings::new(access.clone());
    let connector = Connector::start(
        control.clone(),
        settings,
        environment,
        Arc::new(standard().unwrap()),
    )
    .unwrap();
    control.set(true).await.unwrap();
    let mut opening = relay.opening().await;
    let wait_ready = || async {
        let mut status = control.observe();
        ycoding_core::exec::timeout(
            connector_support::WAIT,
            status.wait_for(|(_, status)| status.state == State::On),
        )
        .await
        .unwrap()
        .unwrap();
    };
    wait_ready().await;
    snapshot(&opening, "browser", &[session]).await;
    subscribe(&mut relay, &opening, session).await;
    let baseline = feed.subscribers();
    let mut read_times = Vec::new();
    let mut live_times = Vec::new();
    for index in 0..cycles {
        let generation = opening.generation;
        let attempts = relay.upgrades();
        let mut status = control.observe();
        let failed = Instant::now();
        let reachable = if silent {
            cut.send(()).await.unwrap();
            Some(
                ycoding_core::exec::timeout(connector_support::WAIT, restored_link.recv())
                    .await
                    .unwrap()
                    .unwrap(),
            )
        } else {
            relay.interrupt(true);
            opening.commands.send(Command::Close(1012)).await.unwrap();
            None
        };
        ycoding_core::exec::timeout(
            connector_support::WAIT,
            status.wait_for(|(_, value)| value.state == State::Connecting),
        )
        .await
        .unwrap()
        .unwrap();
        let detected = Instant::now();
        let restored = if let Some(at) = reachable {
            at
        } else {
            relay.closed(generation).await;
            if index == 0 {
                relay.wait_upgrades(attempts + 4).await;
            }
            let at = Instant::now();
            relay.interrupt(false);
            at
        };
        let verify = async {
            let opening = relay.opening().await;
            assert_eq!(opening.generation, generation + 1);
            assert_eq!(
                relay.upgrades() - attempts,
                if !silent && index == 0 { 5 } else { 1 }
            );
            wait_ready().await;
            let ready_at = Instant::now();
            let dial = access.1.lock().unwrap().unwrap();
            assert!(dial >= detected && dial >= restored);
            let ready = ready_at.duration_since(restored).as_micros();
            let request = opening
                .request(
                    operation("session.get").operation_id,
                    session_scope(session),
                    v5::SessionGetRequest {
                        params: v5::SessionGetRequestParams {
                            session_id: text(session),
                        },
                    }
                    .encode_to_vec(),
                )
                .await;
            let frame = relay
                .matching(opening.generation, |frame| {
                    matches!(
                        &frame.body,
                        Some(v5::frame::Body::Result(result)) if result.request_id == request
                    )
                })
                .await;
            let Some(v5::frame::Body::Result(v5::Result {
                outcome: Some(v5::result::Outcome::Success(payload)),
                ..
            })) = frame.body
            else {
                panic!("session.get did not succeed: {:?}", frame.body)
            };
            let result = decode_strict::<v5::SessionGetResult>(&payload.payload).unwrap();
            assert_eq!(support::units(&result.data.id), session);
            let read = restored.elapsed().as_micros();
            snapshot(&opening, "browser", &[session]).await;
            let subscription = subscribe(&mut relay, &opening, session).await;
            let subscribed = restored.elapsed().as_micros();
            emit(&feed, session, index, 0);
            let frame = relay
                .matching(opening.generation, |frame| {
                    matches!(frame.body, Some(v5::frame::Body::EventBatch(_)))
                })
                .await;
            let Some(v5::frame::Body::EventBatch(batch)) = frame.body else {
                unreachable!()
            };
            assert_eq!(batch.subscription_id, subscription);
            let public = decode_strict::<v5::PublicEvent>(&batch.events[0].event.payload).unwrap();
            let Some(v5::public_event::Kind::SessionTextDelta(delta)) = public.kind else {
                panic!("missing live delta")
            };
            assert_eq!(delta.data.ordinal, index as u64);
            let live = restored.elapsed().as_micros();
            assert_eq!(support::units(&delta.data.session_id), session);
            assert_eq!(support::units(&delta.data.delta), format!("{index}:"));
            opening
                .commands
                .send(Command::ConsumeEvent(frame.delivery_ordinal.unwrap()))
                .await
                .unwrap();
            let (send, sent) = futures_channel::oneshot::channel();
            opening.commands.send(Command::Probe(send)).await.unwrap();
            let (ping, id) = sent.await.unwrap();
            relay.matching(opening.generation, |frame| matches!(&frame.body,
                Some(v5::frame::Body::Control(v5::Control { kind: Some(v5::control::Kind::Pong(pong)) })) if pong.id == id)).await;
            eprintln!(
                "automatic_recovery_us cycle={index} silent={silent} attempts={} unavailable={} detection={} retry_to_dial={} handshake={} ready={ready} read={read} subscribed={subscribed} live={live} rtt={}",
                relay.upgrades() - attempts,
                restored.duration_since(failed).as_micros(),
                detected.duration_since(failed).as_micros(),
                dial.duration_since(detected).as_micros(),
                ready_at.duration_since(dial).as_micros(),
                ping.elapsed().as_micros()
            );
            (opening, read, live)
        };
        let (next, read, live) = ycoding_core::exec::timeout_at(
            restored + Duration::from_secs(5),
            verify,
        )
        .await
        .expect("automatic recovery must reach a verified read and live event within five seconds");
        opening = next;
        read_times.push(read);
        live_times.push(live);
        assert_eq!(control.status().state, State::On);
        assert_eq!(feed.subscribers(), baseline);
    }
    connector.shutdown().await.unwrap();
    if let Some(proxy) = proxy {
        ycoding_core::exec::timeout(connector_support::WAIT, proxy)
            .await
            .unwrap()
            .unwrap();
    }
    relay.shutdown().await;
    assert_eq!(feed.subscribers(), 0);
    ycoding_core::exec::fs::remove_dir_all(&directory)
        .await
        .unwrap();
    for (name, mut samples) in [("read", read_times), ("live", live_times)] {
        samples.sort_unstable();
        let percentile = |p: usize| samples[(p * samples.len()).div_ceil(100) - 1];
        eprintln!(
            "automatic_recovery_us {name} n={cycles} p50={} p95={} p99={} max={}",
            percentile(50),
            percentile(95),
            percentile(99),
            percentile(100)
        );
        let p95_limit = if cfg!(target_os = "linux") {
            4_000_000
        } else {
            3_000_000
        };
        assert!(percentile(95) <= p95_limit, "{name} p95 too slow");
        assert!(percentile(99) <= 5_000_000, "{name} p99 exceeds 5s");
    }
}
