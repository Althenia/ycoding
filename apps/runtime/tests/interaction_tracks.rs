mod support;

use see::sync as watch;
use std::{ops::Bound, sync::Arc};
use support::{WAIT, insert_session, services, start, world};
use ycoding_client::{Domain, interaction::InteractionUpdate};
use ycoding_core::{
    event_feed::{Data, Feed, ephemeral::InteractionChanged},
    exec::timeout,
    platform::{
        computer::Future,
        interaction::{Authority, Control, Driver, Error, Operation, Options, Value, from_domain},
    },
    ycoding_schema::{LosslessString, ObjectEncoder, interaction::Generation, parse_json, session},
    ycoding_store::session::{EventTable, NewEvent, append},
};
use ycoding_runtime::{LocalAuth, standard};

const SESSION: &str = "ses_interaction_track";
const SIBLING: &str = "ses_interaction_sibling";
const TARGET: &str = "10000000-0000-4000-8000-000000000001";
const PREVIEW: &str = r#"{"mimeType":"image/png","base64":"iVBORw0KGgoAAAANSUhEUgAAAAQAAAADCAIAAAA7ljmR","width":4,"height":3}"#;

fn value(text: &str) -> Value {
    from_domain(&parse_json(text).unwrap()).unwrap()
}

struct Tab;

impl Driver for Tab {
    fn platform(&self) -> &'static str {
        "chrome"
    }

    fn call(
        &self,
        operation: Operation,
        _: Value,
        _: watch::Receiver<bool>,
    ) -> Future<'_, Result<Value, Error>> {
        Box::pin(async move {
            Ok(value(match operation {
                Operation::Inventory => {
                    r#"[{"kind":"chrome-tab","id":"10000000-0000-4000-8000-000000000001","label":"Fixture","origin":"https://example.test","pathname":"/"}]"#
                }
                Operation::Attach => r#"{"id":"10000000-0000-4000-8000-000000000002"}"#,
                Operation::Preview => PREVIEW,
                Operation::Resume => "true",
                _ => "null",
            }))
        })
    }
}

fn field(value: &Domain, name: &str) -> Option<Domain> {
    let Domain::Object(fields) = value else {
        return None;
    };
    fields
        .iter()
        .find(|(key, _)| key.iter().copied().eq(name.encode_utf16()))
        .map(|(_, value)| value.clone())
}

fn text(value: &str) -> Option<Domain> {
    Some(Domain::Text(value.encode_utf16().collect()))
}

async fn rename(session: &str, event: &str) {
    let (session, event) = (session.to_owned(), event.to_owned());
    world()
        .store
        .submit(move |tx| {
            append(
                tx,
                &NewEvent {
                    id: event.into(),
                    aggregate_id: session.clone().into(),
                    created: 1_000,
                    type_: "session.renamed.1".into(),
                    data: ObjectEncoder::new()
                        .field("sessionID", &LosslessString::from(session.as_str()))
                        .field("title", &LosslessString::from("renamed"))
                        .finish(),
                },
                None,
            )?;
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
}

fn durable_events(session: &str) -> usize {
    world()
        .store
        .snapshot()
        .unwrap()
        .scan::<EventTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)
        .unwrap()
        .iter()
        .filter(|event| event.aggregate_id.as_str() == Some(session))
        .count()
}

async fn update(track: &mut ycoding_client::interaction::InteractionTrack) -> InteractionUpdate {
    timeout(WAIT, track.next())
        .await
        .expect("timed out waiting for an interaction update")
        .unwrap()
        .expect("the interaction track ended early")
}

async fn sibling_delivers(subscription: &mut ycoding_client::Subscription, event: &str) {
    rename(SIBLING, event).await;
    assert!(
        timeout(WAIT, subscription.next())
            .await
            .expect("the sibling live track stopped delivering")
            .unwrap()
            .is_some()
    );
}

#[compio::test]
async fn interaction_tracks_stream_status_and_frames_without_store_writes_and_end_alone_on_stop() {
    insert_session(SESSION, "/project", None).await;
    insert_session(SIBLING, "/project", None).await;
    let feed = Feed::attach(&world().store);
    let changes = feed.clone();
    let authority = Authority::new(Options {
        changed: Arc::new(move |raw, generation| {
            let Ok(session_id) = session::Id::new(raw) else {
                return;
            };
            let _ = changes.emit(
                Data::InteractionChanged(Box::new(InteractionChanged {
                    session_id,
                    generation: Generation(generation.into()),
                    pill_action: None,
                })),
                None,
            );
        }),
        ..Options::default()
    });
    let native = authority.register("chrome", Arc::new(Tab)).unwrap();
    let mut configured = services(LocalAuth::with_password("synthetic"), true);
    let core = configured.core.as_mut().unwrap();
    core.events = feed.clone();
    core.interaction = Some(authority.clone());
    let server = start(configured, standard().unwrap()).await;
    let client = ycoding_client::Client::connect(
        ycoding_client::Endpoint::explicit(
            &format!("http://{}", server.address()),
            Some("synthetic".into()),
        )
        .unwrap(),
    )
    .await
    .unwrap();

    authority
        .request_control(
            SESSION,
            value(r#"{"platform":"chrome"}"#),
            Control::Background,
        )
        .unwrap();
    let generation = authority.status(SESSION)["generation"]
        .as_str()
        .unwrap()
        .to_owned();
    let candidate = native.pending()[0].clone();
    native
        .inventory(candidate["candidateID"].as_str().unwrap())
        .await;
    assert!(
        native
            .approve(value(&format!(
                r#"{{"candidateID":{},"sessionID":"{SESSION}","targetID":"{TARGET}","authorization":"fixture-consent"}}"#,
                candidate["candidateID"]
            )))
            .await
    );
    assert_eq!(authority.status(SESSION)["state"], "active");

    let mut sibling = client.subscribe_session(SIBLING).await.unwrap();
    let written = durable_events(SESSION);

    for round in 0..3 {
        let mut track = client
            .subscribe_interaction(SESSION, &generation)
            .await
            .unwrap();
        let InteractionUpdate::Status(status) = update(&mut track).await else {
            panic!("the track opens with the current status")
        };
        assert_eq!(field(&status, "state"), text("active"));
        for _ in 0..2 {
            let InteractionUpdate::Frame(frame) = update(&mut track).await else {
                panic!("an active interaction streams preview frames")
            };
            assert_eq!(field(&frame, "state"), text("ready"));
            assert_eq!(
                field(&field(&frame, "frame").unwrap(), "width"),
                Some(Domain::Number(4.0))
            );
        }
        drop(track);
        sibling_delivers(&mut sibling, &format!("evt_interaction_sibling_{round}")).await;
    }

    let stale = client
        .subscribe_interaction(SESSION, "10000000-0000-4000-8000-000000000099")
        .await
        .err()
        .expect("a foreign generation has no interaction track");
    assert!(stale.track_terminal(), "{stale:?}");

    let mut track = client
        .subscribe_interaction(SESSION, &generation)
        .await
        .unwrap();
    assert!(matches!(
        update(&mut track).await,
        InteractionUpdate::Status(_)
    ));
    assert!(authority.stop(SESSION, &generation));
    let stopped = loop {
        match update(&mut track).await {
            InteractionUpdate::Status(status) => break status,
            InteractionUpdate::Frame(_) | InteractionUpdate::FramesDropped => {}
        }
    };
    assert_eq!(field(&stopped, "state"), text("stopped"));
    loop {
        match timeout(WAIT, track.next()).await.unwrap().unwrap() {
            None => break,
            Some(InteractionUpdate::Frame(_) | InteractionUpdate::FramesDropped) => {}
            Some(InteractionUpdate::Status(status)) => {
                panic!("no status follows the stop: {status:?}")
            }
        }
    }
    sibling_delivers(&mut sibling, "evt_interaction_sibling_after_stop").await;

    assert_eq!(
        durable_events(SESSION),
        written,
        "statuses and frames are never written to the store"
    );
    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
    authority.shutdown().await.unwrap();
}
