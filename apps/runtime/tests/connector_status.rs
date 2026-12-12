mod connector_status_support;
mod connector_support;
mod support;

use connector_support::{Command, Relay};
use prost::Message as _;
use std::{sync::Arc, time::Duration};
use support::{services, world};
use ycoding_core::{
    session::{
        pending::Request,
        review::{
            ChildAnswer, Delivery, DeliveryFuture, OpenInput, RecoveryResolution,
            Service as Reviews, WithdrawReason,
        },
    },
    ycoding_schema::{
        DomainDecode, JsonValue, event, form, guardrail, parse_json, permission, question, session,
        session_message, session_pending,
        session_review::{Kind, Origin, Payload, Reason},
    },
    ycoding_store::{
        KeyPart,
        resources::{Shell, ShellTable},
        session::{NewEvent, append},
        tuple_key,
    },
};
use ycoding_protocol::{connection::Budgets, v5};
use ycoding_runtime::{
    Environment, LocalAuth, Subscriptions,
    connector::{Connector, Control, Credential, Credentials, Enrolled, Error, Settings},
    standard,
};

struct Access(String);
static SERIAL: maitake_sync::Mutex<()> = maitake_sync::Mutex::new(());

impl Credentials for Access {
    fn enrolled(&self) -> ycoding_runtime::Boxed<Result<Enrolled, Error>> {
        let enrolled = Enrolled::new(&self.0, "device-status".into());
        Box::pin(async move { enrolled })
    }
    fn access(&self) -> ycoding_runtime::Boxed<Result<Credential, Error>> {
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
                "device-status".into(),
            ))
        })
    }
}

async fn status(relay: &mut Relay, generation: usize, attention: &[&str]) -> v5::Status {
    let frame = relay.matching(generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Control(v5::Control { kind: Some(v5::control::Kind::Status(status)) })) if status.attention == attention)).await;
    let Some(v5::frame::Body::Control(v5::Control {
        kind: Some(v5::control::Kind::Status(status)),
    })) = frame.body
    else {
        unreachable!()
    };
    status
}

#[compio::test]
async fn connector_publishes_running_status_and_serves_an_independent_rpc_without_loading_a_location()
 {
    use ycoding_core::{event_feed::Data, exec::timeout, ycoding_schema::session_status_event};

    let _serial = SERIAL.lock().await;
    let id = session::Id::new("ses_connector_status_blocked").unwrap();
    let directory = "/synthetic-status-read";
    support::insert_session("ses_connector_status_blocked", directory, None).await;
    let mut configured = services(LocalAuth::disabled(), true);
    let core = configured.core.as_mut().unwrap();
    let mut configuration = support::configuration();
    let (entered, started) = async_channel::bounded(1);
    let running = core
        .sessions
        .live_source(ycoding_core::session::index::Live::Running);
    configuration.helpers = Some(Arc::new(move |info| {
        if info.directory.as_lossless().as_str() == Some(directory) {
            let _ = entered.try_send(());
        }
        None
    }));
    core.locations = ycoding_runtime::Locations::new(
        world().store.clone(),
        core.sessions.clone(),
        configuration,
        core.events.clone(),
        core.autonomy.clone(),
        core.reviews.clone(),
    );
    let feed = core.events.clone();
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let directory =
        std::env::temp_dir().join(format!("connector-status-blocked-{}", std::process::id()));
    let control = Control::open(&directory).await.unwrap();
    let connector = Connector::start(
        control.clone(),
        Settings::new(Arc::new(Access(relay.origin()))),
        Arc::new(Environment {
            services: configured,
            urls: Vec::new(),
            subscriptions: Subscriptions::default(),
            uploads: Default::default(),
        }),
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
                    kind: Some(v5::control::Kind::Status(_))
                }))
            )
        })
        .await;

    running.publish([id.as_lossless().clone()].into());
    feed.emit(
        Data::SessionStatus(Box::new(session_status_event::StatusData {
            session_id: id,
            status: session_status_event::Info::Busy,
        })),
        None,
    )
    .unwrap();
    timeout(Duration::from_secs(3),relay.matching(opening.generation, |frame| {
        matches!(&frame.body, Some(v5::frame::Body::Control(v5::Control { kind: Some(v5::control::Kind::Status(status)) })) if status.running.iter().any(|id| id == "ses_connector_status_blocked"))
    })).await.unwrap();
    let request = opening
        .request(
            support::operation("keepAwake.get").operation_id,
            support::machine(),
            v5::KeepAwakeGetRequest {}.encode_to_vec(),
        )
        .await;
    let frame = timeout(
        Duration::from_secs(3),
        relay.matching(opening.generation, |frame| {
            matches!(
                &frame.body,
                Some(v5::frame::Body::Result(result)) if result.request_id == request
            )
        }),
    )
    .await;
    assert!(
        started.is_empty(),
        "status publication booted an idle Location"
    );
    assert!(matches!(
        frame.unwrap().body,
        Some(v5::frame::Body::Result(v5::Result {
            outcome: Some(v5::result::Outcome::Success(_)),
            ..
        }))
    ));
    assert_eq!(relay.upgrades(), 1);
    connector.shutdown().await.unwrap();
    relay.shutdown().await;
}

#[compio::test]
async fn completion_fixture_preserves_typed_session_lifecycle_reads() {
    let _serial = SERIAL.lock().await;
    let id = session::Id::new("ses_status_lifecycle").unwrap();
    support::insert_session(
        "ses_status_lifecycle",
        std::env::current_dir().unwrap().to_str().unwrap(),
        None,
    )
    .await;
    connector_status_support::complete(&world().store, &world().core, &id).await;
    let page = world().core.sessions.log(&id, None, 512).unwrap();
    assert!(page.events.iter().any(|entry| {
        entry.event.0.event_type.as_str() == Some("session.work.completed") && entry.version == 1
    }));
}

#[compio::test]
async fn authoritative_family_requests_failures_and_reconnect_publish_status() {
    let _serial = SERIAL.lock().await;
    ycoding_core::exec::timeout(Duration::from_secs(60), async {
        let root = session::Id::new("ses_get").unwrap();
        let child = session::Id::new("ses_status_child").unwrap();
        world().store.submit(|tx| {
            let mut row = support::record("ses_status_child");
            row.parent_id = Some("ses_get".into());
            row.directory = "/project/team".into();
            ycoding_core::ycoding_store::session::SessionTable::insert(tx, &row)
        }).unwrap().await.unwrap();
        world().core.sessions.change(&root, ycoding_core::session::lifecycle::Change::Rename(format!("\u{202e} Review\n{}", "🦀".repeat(130)).into())).await.unwrap();
        let core = connector_status_support::with_guardrail(&world().core, &world().store);
        let mut relay = Relay::start(5, false, Budgets::default()).await;
        let directory = std::env::temp_dir().join(format!("connector-status-{}", std::process::id()));
        let control = Control::open(&directory).await.unwrap();
        let mut settings = Settings::new(Arc::new(Access(relay.origin())));
        settings.reconnect_initial = Duration::from_millis(10);
        let mut relay_services = services(LocalAuth::disabled(), true);
        relay_services.core = Some(core.clone());
        let connector = Connector::start(control.clone(), settings, Arc::new(Environment { services: relay_services, urls: vec![], subscriptions: Subscriptions::default(), uploads: Default::default() }), Arc::new(standard().unwrap())).unwrap();
        control.set(true).await.unwrap();
        let first = relay.opening().await;
        assert!(status(&mut relay, first.generation, &[]).await.running.is_empty());
        world().core.execution.prompt(Request { id: session_message::Id::new("msg_status_child").unwrap(), session_id: child.clone(), input: session_pending::Message::decode(&parse_json(r#"{"type":"user","data":{"text":"queued"},"delivery":"queue"}"#).unwrap()).unwrap(), event_id: event::Id::new("evt_status_child").unwrap(), created: 10 }, Some(false)).await.unwrap();
        world().core.execution.wake(&child).unwrap();
        world().active_children.started(&child).await;
        let (_, location) = core.locations.session(&child).unwrap();
        let question = question::Request::decode(&parse_json(r#"{"id":"que_status","sessionID":"ses_status_child","questions":[{"question":"Continue?","header":"Status","options":[]}]}"#).unwrap()).unwrap();
        let question_wait = location.questions.ask(question.clone()).unwrap();
        let asked = status(&mut relay, first.generation, &["ses_get"]).await;
        assert_eq!(asked.running, ["ses_get"]);
        let detail = &asked.details.unwrap().items[0];
        assert_eq!(detail.need, Some(v5::AttentionNeed::Question as i32));
        let title = support::units(detail.title.as_ref().unwrap());
        assert_eq!(title.chars().count(), 120);
        assert!(title.starts_with("Review ") && title.ends_with('…'));
        let permission = permission::Request::decode(&parse_json(r#"{"id":"per_status","sessionID":"ses_status_child","action":"fixture","resources":["resource"]}"#).unwrap()).unwrap();
        let permission_wait = location.permissions.ask(permission.clone(), None).unwrap();
        let permitted = relay.matching(first.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Control(v5::Control { kind: Some(v5::control::Kind::Status(value)) })) if value.details.as_ref().is_some_and(|details| details.items[0].need == Some(v5::AttentionNeed::Permission as i32)))).await;
        assert!(matches!(permitted.body, Some(v5::frame::Body::Control(_))));
        first.commands.send(Command::Close(1012)).await.unwrap();
        let second = relay.opening().await;
        let replayed = status(&mut relay, second.generation, &["ses_get"]).await;
        assert_eq!(replayed.details.unwrap().items[0].need, Some(v5::AttentionNeed::Permission as i32));
        location.permissions.reply(&permission.id, permission::Reply("once".into()), None).unwrap();
        permission_wait.wait.unwrap().await.unwrap().unwrap();
        let review = location.guardrails.assert(ycoding_core::process::guardrails::Input { session_id: child.clone(), action: "shell".into(), resources: vec!["rm -rf /project".into()], metadata: None, skip_review: false, holder: None, source: None }).unwrap();
        location.questions.reject(&question.id).unwrap();
        drop(question_wait);
        let reviewed = status(&mut relay, second.generation, &["ses_get"]).await;
        assert_eq!(reviewed.details.unwrap().items[0].need, Some(v5::AttentionNeed::Review as i32));
        location.guardrails.reply(&child, &review.request.unwrap().id, guardrail::Reply::Reject).unwrap();
        assert!(review.wait.unwrap().await.unwrap().is_err());
        assert!(status(&mut relay, second.generation, &[]).await.attention.is_empty());
        world().core.execution.interrupt(&child).await.unwrap();
        connector_status_support::fail(&world().store, &child).await;
        let failed = status(&mut relay, second.generation, &["ses_get"]).await;
        assert_eq!(failed.failed.unwrap().items, ["ses_get"]);
        assert!(failed.running.is_empty());
        assert_eq!(failed.outstanding.unwrap().items, ["ses_get"]);
        connector_status_support::complete(&world().store, &world().core, &session::Id::new("ses_other").unwrap()).await;
        let live = relay.matching(second.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Control(v5::Control { kind: Some(v5::control::Kind::Completions(value)) })) if value.items.iter().any(|item| item.session_id == "ses_other"))).await;
        assert!(matches!(live.body, Some(v5::frame::Body::Control(_))));
        second.commands.send(Command::Close(1012)).await.unwrap();
        let third = relay.opening().await;
        let resent = relay.matching(third.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Control(v5::Control { kind: Some(v5::control::Kind::Status(_)) })))).await;
        assert!(matches!(resent.body, Some(v5::frame::Body::Control(_))));
        let replay = relay.matching(third.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Control(v5::Control { kind: Some(v5::control::Kind::Completions(value)) })) if value.items.iter().any(|item| item.session_id == "ses_other" && item.title.is_some()))).await;
        assert!(matches!(replay.body, Some(v5::frame::Body::Control(_))));
        let (_, idle) = core.locations.session(&root).unwrap();
        let form = form::Info::decode(&parse_json(r#"{"id":"frm_status_idle","sessionID":"ses_get","title":"Idle request","fields":[{"key":"approve","type":"boolean"}]}"#).unwrap()).unwrap();
        idle.forms.create(form.clone()).unwrap();
        relay.matching(third.generation, |frame| matches!(&frame.body, Some(v5::frame::Body::Control(v5::Control { kind: Some(v5::control::Kind::Status(value)) })) if value.details.as_ref().is_some_and(|details| details.items.iter().any(|item| item.session_id == "ses_get" && item.need == Some(v5::AttentionNeed::Question as i32))))).await;
        third.commands.send(Command::Close(1012)).await.unwrap();
        let fourth = relay.opening().await;
        let pending = status(&mut relay, fourth.generation, &["ses_get"]).await;
        assert!(pending.running.is_empty());
        assert!(pending.failed.is_none());
        assert_eq!(pending.details.unwrap().items[0].need, Some(v5::AttentionNeed::Question as i32));
        idle.forms.cancel(&form.id).unwrap();
        connector.shutdown().await.unwrap();
        relay.shutdown().await;
    }).await.unwrap();
}

#[compio::test]
async fn completion_baseline_pages_are_bounded_ordered_and_terminated() {
    let _serial = SERIAL.lock().await;
    use ycoding_core::ycoding_store::session::{NewEvent, SessionTable, append};
    world().store.submit(|tx| {
        for index in 0..201 {
            let id = format!("ses_status_page_{index:03}");
            SessionTable::insert(tx, &support::record(&id))?;
            append(tx, &NewEvent {
                id: format!("evt_status_page_{index:03}").into(),
                aggregate_id: id.as_str().into(),
                created: 10,
                type_: "session.work.completed.1".into(),
                data: parse_json(&format!(r#"{{"sessionID":"{id}","inputID":"msg_status_input","assistantMessageID":"msg_status_final"}}"#)).unwrap(),
            }, None)?;
        }
        Ok(())
    }).unwrap().await.unwrap();
    let mut relay = Relay::start(5, false, Budgets::default()).await;
    let directory =
        std::env::temp_dir().join(format!("connector-completions-{}", std::process::id()));
    let control = Control::open(&directory).await.unwrap();
    let connector = Connector::start(
        control.clone(),
        Settings::new(Arc::new(Access(relay.origin()))),
        Arc::new(Environment {
            services: services(LocalAuth::disabled(), true),
            urls: vec![],
            subscriptions: Subscriptions::default(),
            uploads: Default::default(),
        }),
        Arc::new(standard().unwrap()),
    )
    .unwrap();
    control.set(true).await.unwrap();
    let opening = relay.opening().await;
    let mut ids = Vec::new();
    let mut pages = 0;
    loop {
        let frame = relay
            .matching(opening.generation, |frame| {
                matches!(
                    &frame.body,
                    Some(v5::frame::Body::Control(v5::Control {
                        kind: Some(v5::control::Kind::Completions(_))
                    }))
                )
            })
            .await;
        let Some(v5::frame::Body::Control(v5::Control {
            kind: Some(v5::control::Kind::Completions(page)),
        })) = frame.body
        else {
            unreachable!()
        };
        assert!(page.items.len() <= 200);
        if pages == 0 {
            assert_eq!(page.items.len(), 200);
            assert!(page.more);
        }
        pages += 1;
        ids.extend(page.items.into_iter().map(|item| item.session_id));
        if !page.more {
            break;
        }
    }
    assert_eq!(pages, 2);
    assert!(ids.windows(2).all(|pair| pair[0] < pair[1]));
    assert_eq!(
        ids.iter()
            .filter(|id| id.starts_with("ses_status_page_"))
            .count(),
        201
    );
    connector.shutdown().await.unwrap();
    relay.shutdown().await;
}

struct Silent;

impl Delivery for Silent {
    fn wake(&self, _: &session::Id) {}
    fn answer_child<'a>(&'a self, _: ChildAnswer) -> DeliveryFuture<'a> {
        Box::pin(async { Ok(()) })
    }
    fn resolve_recovery<'a>(&'a self, _: RecoveryResolution) -> DeliveryFuture<'a> {
        Box::pin(async { Ok(()) })
    }
}

fn reviews() -> Reviews {
    Reviews::new(world().core.sessions.clone(), Arc::new(Silent))
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

async fn defer(id: &str) {
    reviews()
        .open(OpenInput {
            session_id: session::Id::new(id).unwrap(),
            kind: Kind::decode(&JsonValue::String("question".into())).unwrap(),
            reason: Reason::decode(&JsonValue::String("free_text".into())).unwrap(),
            choice: None,
            confidence: None,
            grades: None,
            origin: Origin::Request {
                request_id: "frm_status".into(),
                executor: false,
            },
            payload: Payload::decode(
                &parse_json(
                    r#"{"type":"form","title":"Plan","fields":[{"key":"plan","type":"string","required":true}]}"#,
                )
                .unwrap(),
            )
            .unwrap(),
            limit: 16,
            conversion: false,
            created: now(),
        })
        .await
        .unwrap();
}

async fn withdraw(id: &str) {
    reviews()
        .withdraw(
            &session::Id::new(id).unwrap(),
            WithdrawReason::TaskClosed,
            now(),
        )
        .await
        .unwrap();
}

fn shell_key(id: &str) -> Vec<u8> {
    tuple_key(&[KeyPart::String(&format!("shl_status_{id}").as_str().into())])
}

async fn lose(id: &str) {
    let row = Shell {
        id: format!("shl_status_{id}").as_str().into(),
        session_id: Some(id.into()),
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

async fn found(id: &str) {
    let key = shell_key(id);
    world()
        .store
        .submit(move |tx| tx.delete::<ShellTable>(&key))
        .unwrap()
        .await
        .unwrap();
}

async fn recover(id: &str) {
    let event = NewEvent {
        id: format!("evt_status_restart_{id}").into(),
        aggregate_id: id.into(),
        created: now(),
        type_: "session.execution.started.1".into(),
        data: parse_json(&format!(r#"{{"sessionID":"{id}"}}"#)).unwrap(),
    };
    world()
        .store
        .submit(move |tx| append(tx, &event, None).map(|_| ()))
        .unwrap()
        .await
        .unwrap();
}

fn names(items: &[String], mine: &[&str]) -> Vec<String> {
    items
        .iter()
        .filter(|id| mine.contains(&id.as_str()))
        .cloned()
        .collect()
}

fn lost(status: &v5::Status, mine: &[&str]) -> Vec<String> {
    status
        .lost
        .as_ref()
        .map(|lost| names(&lost.items, mine))
        .unwrap_or_default()
}

fn failed(status: &v5::Status, mine: &[&str]) -> Vec<String> {
    status
        .failed
        .as_ref()
        .map(|failed| names(&failed.items, mine))
        .unwrap_or_default()
}

fn need(status: &v5::Status, id: &str) -> Option<i32> {
    status
        .details
        .as_ref()?
        .items
        .iter()
        .find(|detail| detail.session_id == id)?
        .need
}

async fn attending(
    relay: &mut Relay,
    generation: usize,
    mine: &'static [&'static str],
) -> v5::Status {
    let frame = relay
        .matching(generation, |frame| {
            matches!(&frame.body, Some(v5::frame::Body::Control(v5::Control { kind: Some(v5::control::Kind::Status(status)) })) if mine.iter().all(|id| status.attention.iter().any(|seen| seen == *id)))
        })
        .await;
    let Some(v5::frame::Body::Control(v5::Control {
        kind: Some(v5::control::Kind::Status(status)),
    })) = frame.body
    else {
        unreachable!()
    };
    status
}

async fn unattending(relay: &mut Relay, generation: usize, id: &'static str) -> v5::Status {
    let frame = relay
        .matching(generation, |frame| {
            matches!(&frame.body, Some(v5::frame::Body::Control(v5::Control { kind: Some(v5::control::Kind::Status(status)) })) if !status.attention.iter().any(|seen| seen == id))
        })
        .await;
    let Some(v5::frame::Body::Control(v5::Control {
        kind: Some(v5::control::Kind::Status(status)),
    })) = frame.body
    else {
        unreachable!()
    };
    status
}

async fn connect(relay: &Relay, name: &str) -> (Connector, Control) {
    let directory = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
    let control = Control::open(&directory).await.unwrap();
    let mut settings = Settings::new(Arc::new(Access(relay.origin())));
    settings.reconnect_initial = Duration::from_millis(10);
    let connector = Connector::start(
        control.clone(),
        settings,
        Arc::new(Environment {
            services: services(LocalAuth::disabled(), true),
            urls: vec![],
            subscriptions: Subscriptions::default(),
            uploads: Default::default(),
        }),
        Arc::new(standard().unwrap()),
    )
    .unwrap();
    control.set(true).await.unwrap();
    (connector, control)
}

#[compio::test]
async fn lost_work_is_reported_loss_only_and_yields_to_requests_and_failures() {
    let _serial = SERIAL.lock().await;
    const MINE: &[&str] = &[
        "ses_cs_lost",
        "ses_cs_lost_failed",
        "ses_cs_lost_pending",
        "ses_cs_failed",
    ];
    ycoding_core::exec::timeout(Duration::from_secs(60), async {
        for id in MINE {
            support::insert_session(id, "/project", None).await;
        }
        for id in ["ses_cs_lost", "ses_cs_lost_failed", "ses_cs_lost_pending"] {
            lose(id).await;
        }
        connector_status_support::fail(&world().store, &session::Id::new("ses_cs_lost_failed").unwrap()).await;
        connector_status_support::fail(&world().store, &session::Id::new("ses_cs_failed").unwrap()).await;
        let (_, location) = world().core.locations.session(&session::Id::new("ses_cs_lost_pending").unwrap()).unwrap();
        let request = form::Info::decode(&parse_json(r#"{"id":"frm_cs_lost_pending","sessionID":"ses_cs_lost_pending","title":"Lost with request","fields":[{"key":"approve","type":"boolean"}]}"#).unwrap()).unwrap();
        location.forms.create(request.clone()).unwrap();
        let mut relay = Relay::start(5, false, Budgets::default()).await;
        let (connector, _control) = connect(&relay, "connector-status-lost").await;
        let opening = relay.opening().await;
        let status = attending(&mut relay, opening.generation, MINE).await;
        assert_eq!(lost(&status, MINE), ["ses_cs_lost", "ses_cs_lost_failed"]);
        assert_eq!(failed(&status, MINE), ["ses_cs_failed"]);
        assert_eq!(need(&status, "ses_cs_lost_pending"), Some(v5::AttentionNeed::Question as i32));
        assert_eq!(need(&status, "ses_cs_lost"), None);
        assert_eq!(need(&status, "ses_cs_lost_failed"), None);
        location.forms.cancel(&request.id).unwrap();
        for id in MINE {
            found(id).await;
        }
        for id in ["ses_cs_lost_failed", "ses_cs_failed"] {
            recover(id).await;
        }
        connector.shutdown().await.unwrap();
        relay.shutdown().await;
    })
    .await
    .unwrap();
}

#[compio::test]
async fn open_review_items_hold_attention_without_a_live_waiter_until_withdrawn() {
    let _serial = SERIAL.lock().await;
    ycoding_core::exec::timeout(Duration::from_secs(60), async {
        support::insert_session("ses_cs_review", "/project", None).await;
        world()
            .store
            .submit(|tx| {
                let mut row = support::record("ses_cs_review_child");
                row.parent_id = Some("ses_cs_review".into());
                ycoding_core::ycoding_store::session::SessionTable::insert(tx, &row)
            })
            .unwrap()
            .await
            .unwrap();
        let mut relay = Relay::start(5, false, Budgets::default()).await;
        let (connector, _control) = connect(&relay, "connector-status-review").await;
        let opening = relay.opening().await;
        let baseline = unattending(&mut relay, opening.generation, "ses_cs_review").await;
        assert!(need(&baseline, "ses_cs_review").is_none());

        defer("ses_cs_review_child").await;
        let waiting = attending(&mut relay, opening.generation, &["ses_cs_review"]).await;
        assert_eq!(
            need(&waiting, "ses_cs_review"),
            Some(v5::AttentionNeed::Review as i32)
        );
        assert!(waiting.running.iter().all(|id| id != "ses_cs_review"));

        opening.commands.send(Command::Close(1012)).await.unwrap();
        let reopened = relay.opening().await;
        let restored = attending(&mut relay, reopened.generation, &["ses_cs_review"]).await;
        assert_eq!(
            need(&restored, "ses_cs_review"),
            Some(v5::AttentionNeed::Review as i32)
        );

        withdraw("ses_cs_review_child").await;
        unattending(&mut relay, reopened.generation, "ses_cs_review").await;
        connector.shutdown().await.unwrap();
        relay.shutdown().await;
    })
    .await
    .unwrap();
}
