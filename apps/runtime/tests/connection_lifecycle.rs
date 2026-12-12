mod support;

use std::time::{Duration, Instant};
use support::*;
use tokio::time::timeout;
use ycoding_client::{Client, Domain, Endpoint, Error, Location, Scope, Subscription, from_json};
use ycoding_core::event_feed::{Data, Ephemeral};
use ycoding_core::ycoding_schema::parse_json;
use ycoding_protocol::connection::Budgets;
use ycoding_runtime::{LocalAuth, standard};

const SESSION: &str = "ses_interrupt";
static EXCLUSIVE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn json(text: &str) -> Domain {
    from_json(parse_json(text).unwrap())
}

fn interaction(label: &str, index: usize) -> Ephemeral {
    let data = Data::decode(
        "session.interaction.changed",
        &parse_json(&format!(
            r#"{{"sessionID":"{SESSION}","generation":"12345678-1234-4234-8234-{index:012}"}}"#
        ))
        .unwrap(),
    )
    .unwrap();
    Ephemeral {
        id: format!("evt_{label}_{index}").into(),
        created: 42,
        session: data.session().unwrap(),
        data,
        location: None,
        metadata: None,
    }
}

async fn connect(server: &ycoding_runtime::Server) -> Client {
    let origin = format!("http://{}", server.address());
    Client::connect(Endpoint::explicit(&origin, Some("synthetic".into())).unwrap())
        .await
        .unwrap()
}

async fn subscribe(client: &Client, scope: &str) -> Subscription {
    client
        .subscribe(
            "event.subscribe",
            Scope::Global,
            json(&format!(r#"{{"scope":{scope}}}"#)),
        )
        .await
        .unwrap()
}

async fn opened(client: &Client, scope: &str) -> (Subscription, String) {
    let mut stream = subscribe(client, scope).await;
    let connection = event_id(&mut stream).await.expect("server.connected");
    (stream, connection)
}

async fn global(client: &Client) -> (Subscription, String) {
    opened(client, r#"{"global":{}}"#).await
}

async fn event_id(stream: &mut Subscription) -> Option<String> {
    let event = timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("the stream delivers or ends")
        .expect("the stream stays healthy")?;
    let Domain::Object(fields) = event else {
        panic!("events are objects");
    };
    fields.into_iter().find_map(|(key, value)| match value {
        Domain::Text(units) if String::from_utf16_lossy(&key) == "id" => {
            Some(String::from_utf16_lossy(&units))
        }
        _ => None,
    })
}

async fn health(client: &Client) -> Result<Domain, Error> {
    client.call("health.get", Scope::Machine, json("{}")).await
}

fn ended(log: &RuntimeLog, connection: &str) -> Option<String> {
    let connection = format!("connection={connection} ");
    log.line(&["closing v5 connection", &connection])
        .or_else(|| log.line(&["v5 peer closed the connection", &connection]))
}

async fn collect(mut stream: Subscription, count: usize) -> (Subscription, Vec<String>) {
    let mut received = Vec::new();
    while received.len() < count {
        received.push(event_id(&mut stream).await.expect("the stream stays open"));
    }
    (stream, received)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn request_burst_beyond_the_rate_window_is_paced_on_one_connection() {
    let _guard = EXCLUSIVE.lock().await;
    let log = runtime_log();
    let server = start(
        services(LocalAuth::with_password("synthetic"), true),
        standard().unwrap(),
    )
    .await;
    let client = connect(&server).await;
    let (mut stream, connection) = global(&client).await;
    let burst = Budgets::default().client_rate + 5;
    let started = Instant::now();
    for call in 0..burst {
        health(&client)
            .await
            .unwrap_or_else(|error| panic!("call {call} of {burst}: {error}"));
    }
    assert!(
        started.elapsed() >= Duration::from_millis(Budgets::default().rate_window_ms),
        "the calls beyond the rate window wait for it: {:?}",
        started.elapsed()
    );
    world().core.events.publish(interaction("paced", 0));
    assert_eq!(event_id(&mut stream).await.as_deref(), Some("evt_paced_0"));
    assert_eq!(ended(log, &connection), None);
    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_and_streaming_connection_stays_open_across_heartbeats_with_ordered_delivery() {
    let _guard = EXCLUSIVE.lock().await;
    const EVENTS: usize = 400;
    let log = runtime_log();
    let mut configured = services(LocalAuth::with_password("synthetic"), true);
    configured.budgets = Budgets {
        ping_interval_ms: 250,
        ..Budgets::default()
    };
    let server = start(configured, standard().unwrap()).await;
    let client = connect(&server).await;
    let (mut events, connection) = global(&client).await;
    let (session, _) = opened(&client, &format!(r#"{{"session":"{SESSION}"}}"#)).await;

    assert!(
        timeout(Duration::from_millis(1500), events.next())
            .await
            .is_err(),
        "an idle stream neither delivers nor ends"
    );
    health(&client).await.unwrap();

    let reads = {
        let client = client.clone();
        tokio::spawn(async move {
            for _ in 0..40 {
                health(&client).await?;
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Ok::<_, Error>(())
        })
    };
    let publisher = tokio::spawn(async {
        for index in 0..EVENTS {
            world().core.events.publish(interaction("stream", index));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    let expected = (0..EVENTS)
        .map(|index| format!("evt_stream_{index}"))
        .collect::<Vec<_>>();
    let ((_events, global_ids), (_session, session_ids)) =
        tokio::join!(collect(events, EVENTS), collect(session, EVENTS));
    assert_eq!(global_ids, expected);
    assert_eq!(session_ids, expected);
    publisher.await.unwrap();
    reads.await.unwrap().unwrap();
    assert_eq!(ended(log, &connection), None);
    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_connection_ends_each_stream_once_and_a_new_connection_recovers() {
    let _guard = EXCLUSIVE.lock().await;
    let server = start(
        services(LocalAuth::with_password("synthetic"), true),
        standard().unwrap(),
    )
    .await;
    let client = connect(&server).await;
    let (mut events, _) = global(&client).await;
    let (mut session, _) = opened(&client, &format!(r#"{{"session":"{SESSION}"}}"#)).await;
    server.shutdown().await.unwrap();
    for stream in [&mut events, &mut session] {
        let first = timeout(Duration::from_secs(5), stream.next())
            .await
            .unwrap();
        assert!(
            first.is_err(),
            "a lost connection ends the stream with one error, got {first:?}"
        );
        assert!(matches!(stream.next().await, Ok(None)));
    }
    assert!(matches!(health(&client).await, Err(Error::Unsent)));

    let server = start(
        services(LocalAuth::with_password("synthetic"), true),
        standard().unwrap(),
    )
    .await;
    let client = connect(&server).await;
    let (mut events, _) = global(&client).await;
    world().core.events.publish(interaction("recovered", 0));
    assert_eq!(
        event_id(&mut events).await.as_deref(),
        Some("evt_recovered_0")
    );
    health(&client).await.unwrap();
    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_connect_create_reconnect_resync_and_protocol_rejection_log_safe_diagnostics() {
    let _guard = EXCLUSIVE.lock().await;
    let log = runtime_log();
    let log_start = log.len();
    let root =
        std::env::temp_dir().join(format!("ycoding-local-diag-{}-project", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let canonical = std::fs::canonicalize(&root).unwrap();
    let directory = canonical.to_str().unwrap().to_owned();
    insert_project("prj_local_diag", &directory).await;

    let secret = "local-secret-token";
    let session_id = "ses_local_diag_retry";
    let missing_id = "ses_local_diag_missing";
    let server = start(
        services(LocalAuth::with_password(secret), true),
        standard().unwrap(),
    )
    .await;
    let origin = format!("http://{}", server.address());
    let endpoint = || Endpoint::explicit(&origin, Some(secret.into())).unwrap();

    let first = Client::connect(endpoint()).await.unwrap();
    let (_events, first_epoch) = global(&first).await;
    let established = log
        .wait_for(&[
            "v5 connection established",
            &format!("connection={first_epoch}"),
            "revision=5",
            "local_contract=",
            "peer_contract=",
            "elapsed_ms=",
        ])
        .await;
    assert!(
        established.contains("mapping=\"tracks\"") || established.contains("mapping=\"legacy\""),
        "{established}"
    );
    assert!(established.contains("version="), "{established}");

    let location = Scope::Location(Location {
        directory: directory.clone(),
        workspace_id: None,
    });
    let create_payload = || {
        json(&format!(
            r#"{{"payload":{{"id":"{session_id}","location":{{"directory":"{directory}"}}}}}}"#
        ))
    };
    let created = first
        .call("session.create", location.clone(), create_payload())
        .await
        .unwrap();
    log.wait_for(&[
        "v5 request settled",
        "route=\"local\"",
        &format!("connection={first_epoch}"),
        "operation=\"session.create\"",
        "outcome=\"success\"",
        "elapsed_ms=",
    ])
    .await;

    let missing = first
        .call(
            "session.get",
            Scope::Session(missing_id.into()),
            json(&format!(r#"{{"params":{{"sessionID":"{missing_id}"}}}}"#)),
        )
        .await;
    assert!(missing.is_err());
    log.wait_for(&[
        "v5 request settled",
        "route=\"local\"",
        &format!("connection={first_epoch}"),
        "operation=\"session.get\"",
        "outcome=\"error\"",
        "error_type=\"ycoding.v5.SessionNotFoundError\"",
    ])
    .await;

    first.close("client_closed").await.unwrap();
    log.wait_for(&[
        "v5 peer closed the connection",
        &format!("connection={first_epoch}"),
        "initiator=\"peer\"",
        "code=Some(1000)",
        "reason=\"client_closed\"",
        "uptime_ms=",
    ])
    .await;

    let second = Client::connect(endpoint()).await.unwrap();
    let (_events_after, second_epoch) = global(&second).await;
    assert_ne!(first_epoch, second_epoch);
    log.wait_for(&[
        "v5 connection established",
        &format!("connection={second_epoch}"),
        "revision=5",
    ])
    .await;

    let fetched = second
        .call(
            "session.get",
            Scope::Session(session_id.into()),
            json(&format!(r#"{{"params":{{"sessionID":"{session_id}"}}}}"#)),
        )
        .await
        .unwrap();
    assert_eq!(fetched, created);
    log.wait_for(&[
        "v5 request settled",
        "route=\"local\"",
        &format!("connection={second_epoch}"),
        "operation=\"session.get\"",
        "outcome=\"success\"",
    ])
    .await;

    let _snapshot = second
        .call(
            "session.snapshot",
            Scope::Session(session_id.into()),
            json(&format!(
                r#"{{"params":{{"sessionID":"{session_id}"}},"query":{{"limit":100}}}}"#
            )),
        )
        .await
        .unwrap();
    log.wait_for(&[
        "v5 request settled",
        "route=\"local\"",
        &format!("connection={second_epoch}"),
        "operation=\"session.snapshot\"",
        "outcome=\"success\"",
    ])
    .await;

    let retried = second
        .call("session.create", location, create_payload())
        .await
        .unwrap();
    assert_eq!(
        retried, created,
        "retrying session.create with the same ID after reconnect must not create a duplicate"
    );
    log.wait_for(&[
        "v5 request settled",
        "route=\"local\"",
        &format!("connection={second_epoch}"),
        "operation=\"session.create\"",
        "outcome=\"success\"",
    ])
    .await;

    let listed = second
        .call(
            "session.list",
            Scope::Machine,
            json(&format!(r#"{{"query":{{"directory":"{directory}"}}}}"#)),
        )
        .await
        .unwrap();
    let Domain::Object(listed_fields) = listed else {
        panic!("expected session.list result object");
    };
    let rows = listed_fields
        .into_iter()
        .find_map(|(key, value)| match value {
            Domain::Object(inner) if String::from_utf16_lossy(&key) == "data" => {
                inner.into_iter().find_map(|(k, v)| match v {
                    Domain::List(items) if String::from_utf16_lossy(&k) == "data" => Some(items),
                    _ => None,
                })
            }
            _ => None,
        })
        .expect("session.list data.data array");
    let matching = rows
        .into_iter()
        .filter(|row| match row {
            Domain::Object(fields) => fields.iter().any(|(k, v)| match v {
                Domain::Text(units) => {
                    String::from_utf16_lossy(k) == "id"
                        && String::from_utf16_lossy(units) == session_id
                }
                _ => false,
            }),
            _ => false,
        })
        .count();
    assert_eq!(
        matching, 1,
        "session.create retry must leave exactly one session"
    );

    let mut malformed =
        support::Client::open(server.address(), &[("authorization", basic(secret))])
            .await
            .unwrap();
    malformed.socket.send_binary(&[0xff, 0xff, 0xff]).await;
    assert_eq!(malformed.closed().await.0, 1002);
    log.wait_for(&["closing v5 connection", "initiator=\"local\"", "code=1002"])
        .await;

    health(&second)
        .await
        .expect("sibling local client stays healthy after peer 1002 close");
    second.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(&root);

    let captured = log.since(log_start);
    for forbidden in [secret, session_id, missing_id, directory.as_str()] {
        assert!(
            !captured.contains(forbidden),
            "diagnostic logs must redact {forbidden:?}:\n{captured}"
        );
    }
}
