use super::fixture::Provider;
use compio::{
    io::{AsyncWriteExt, compat::AsyncReadStream},
    process::Command,
};
use futures_util::AsyncBufReadExt;
use std::{
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};
use ycoding_client::{Client, Endpoint, Scope, from_json, to_json};
use ycoding_core::{
    exec,
    ycoding_schema::{JsonValue, parse_json, stringify_json},
};

fn field<'a>(value: &'a JsonValue, key: &str) -> &'a JsonValue {
    let JsonValue::Object(fields) = value else {
        panic!("expected object for {key}")
    };
    fields
        .get(&key.into())
        .unwrap_or_else(|| panic!("missing {key}"))
}

fn text<'a>(value: &'a JsonValue, key: &str) -> &'a str {
    let JsonValue::String(value) = field(value, key) else {
        panic!("expected {key} text")
    };
    value.as_str().unwrap()
}

async fn call(client: &Client, op: &str, scope: Scope, payload: &str) -> JsonValue {
    let result = client
        .call(op, scope, from_json(parse_json(payload).unwrap()))
        .await
        .unwrap_or_else(|error| panic!("{op}: {error}"));
    let result = to_json(result).unwrap();
    field(&result, "data").clone()
}

async fn session(client: &Client, op: &str, id: &str, extra: &str) -> JsonValue {
    call(
        client,
        op,
        Scope::Session(id.into()),
        &format!(r#"{{"params":{{"sessionID":"{id}"}}{extra}}}"#),
    )
    .await
}

async fn connect(registration: &Path, pid: u32) -> Client {
    let client = Client::connect(Endpoint::registered(registration).unwrap())
        .await
        .unwrap();
    assert_eq!(client.pid(), pid);
    assert_eq!(
        client.source_epoch(),
        std::env::var("YCODING_TEST_EPOCH").unwrap()
    );
    assert!(client.has_matching_contract() && client.supports_tracks());
    client
}

async fn execute(client: &Client, id: &str, round: u64) {
    let mut events = client.subscribe_session(id).await.unwrap();
    let payload = format!(
        r#", "payload":{{"id":"msg_mixed_{round}","text":"mixed-input-{round}","resume":true}}"#
    );
    session(client, "session.prompt", id, &payload).await;
    let mut tools = 0;
    let mut deltas = 0;
    loop {
        let event = to_json(events.next().await.unwrap().unwrap()).unwrap();
        match text(&event, "type") {
            "session.tool.success" => tools += 1,
            "session.text.delta" => deltas += 1,
            "session.execution.succeeded" => break,
            "session.tool.failed"
            | "session.step.failed"
            | "session.execution.failed"
            | "session.execution.interrupted" => {
                panic!("mixed execution stopped at {}", text(&event, "type"))
            }
            _ => {}
        }
    }
    assert_eq!(tools, 1);
    assert!(deltas > 0);
    let result = session(client, "session.compact", id, r#", "payload":{}"#).await;
    assert_eq!(text(&result, "status"), "ended");
}

async fn local(client: &Client, registration: &Path, pulse: &str, history: &str, round: u64) {
    let started = Instant::now();
    let attached = connect(registration, client.pid()).await;
    let ready = started.elapsed().as_micros();
    let slow = attached.subscribe_session_log(history).await.unwrap();
    let mut live = attached.subscribe_session(pulse).await.unwrap();
    let previous = session(
        &attached,
        "session.snapshot",
        pulse,
        r#", "query":{"limit":25}"#,
    )
    .await;
    let watermark = field(&previous, "watermark");
    assert_eq!(text(watermark, "aggregateID"), pulse);
    let JsonValue::Number(through) = field(watermark, "seq") else {
        panic!("missing position")
    };
    println!(
        "mixed_attachment_us ready={ready} read={}",
        started.elapsed().as_micros()
    );
    for index in 0..16 {
        let title = format!("mixed-{round}-{index}");
        let payload = format!(r#", "payload":{{"title":"{title}"}}"#);
        let before = Instant::now();
        session(client, "session.rename", pulse, &payload).await;
        let ack = before.elapsed().as_micros();
        let read = Instant::now();
        let result = session(&attached, "session.get", pulse, "").await;
        let elapsed = read.elapsed().as_micros();
        assert_eq!(text(&result, "id"), pulse);
        assert_eq!(text(&result, "title"), title);
        loop {
            let event = to_json(live.next().await.unwrap().unwrap()).unwrap();
            if text(&event, "type") == "session.renamed" {
                assert_eq!(text(field(&event, "data"), "title"), title);
                let durable = field(&event, "durable");
                assert_eq!(text(durable, "aggregateID"), pulse);
                assert_eq!(
                    field(durable, "seq"),
                    &JsonValue::Number(*through + f64::from(index + 1))
                );
                assert_eq!(text(&event, "sourceEpoch"), client.source_epoch());
                break;
            }
        }
        println!(
            "mixed_us ack={ack} read={elapsed} fresh={}",
            before.elapsed().as_micros()
        );
        call(&attached, "usage.get", Scope::Machine, "{}").await;
        exec::sleep(Duration::from_millis(200)).await;
    }
    drop((slow, live));
    attached.shutdown().await.unwrap();
}

pub async fn run() {
    let env = |key: &str| std::env::var(key).unwrap();
    let seconds = env("YCODING_TEST_MIXED_SECONDS").parse::<u64>().unwrap();
    let registration = std::path::PathBuf::from(env("YCODING_TEST_REGISTRATION"));
    assert!(registration.starts_with(env("XDG_STATE_HOME")));
    let pid = env("YCODING_TEST_PID").parse::<u32>().unwrap();
    let port = env("YCODING_TEST_PROVIDER_PORT").parse::<u16>().unwrap();
    let ids = env("YCODING_TEST_SESSIONS");
    let [work, pulse, remote, other]: [&str; 4] =
        ids.split(',').collect::<Vec<_>>().try_into().unwrap();
    assert!(
        ids.split(',').all(|id| id.starts_with("ses_")
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
    );
    let provider = Provider::start(false, port).await;
    let client = connect(&registration, pid).await;
    let epoch = stringify_json(&JsonValue::String(client.source_epoch().into()));
    let mut command = Command::new("bun");
    command
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/combined_pressure/relay.ts"))
        .env_remove("OPENAI_API_KEY")
        .env_remove("YCODING_CONFIG_CONTENT")
        .env_remove("YCODING_TEST_REGISTRATION");
    command.stdin(Stdio::piped()).unwrap();
    command.stdout(Stdio::piped()).unwrap();
    let mut child = command.spawn().unwrap();
    let mut reader = std::pin::pin!(AsyncReadStream::new(child.stdout.take().unwrap()));
    let mut input = child.stdin.take().unwrap();
    let mut line = String::new();
    exec::timeout(Duration::from_secs(90), reader.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    let enrollment = parse_json(line.trim()).expect("loopback relay enrollment");
    let url = url::Url::parse(text(&enrollment, "relayOrigin")).unwrap();
    assert_eq!(url.host_str(), Some("127.0.0.1"));
    assert_eq!(url.scheme(), "http");
    let device = call(
        &client,
        "remote.enroll",
        Scope::Machine,
        &format!(r#"{{"payload":{}}}"#, stringify_json(&enrollment)),
    )
    .await;
    call(
        &client,
        "remote.set",
        Scope::Machine,
        r#"{"payload":{"enabled":true}}"#,
    )
    .await;
    input
        .write_all(format!("{}\n", stringify_json(field(&device, "deviceID"))).into_bytes())
        .await
        .0
        .unwrap();
    line.clear();
    exec::timeout(Duration::from_secs(45), reader.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(line.trim(), "ready");
    let start = Instant::now();
    let mut elapsed = 0;
    let mut round = 0_u64;
    while start.elapsed() < Duration::from_secs(seconds) {
        let (session_id, history) = if round.is_multiple_of(2) {
            (work, other)
        } else {
            (other, work)
        };
        let remote_read = async {
            input
                .write_all(format!("{round}\n").into_bytes())
                .await
                .0
                .unwrap();
            line.clear();
            assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
            assert_eq!(line.trim(), format!("subscribed {round}"));
            let title = format!(r#", "payload":{{"title":"remote-{round}"}}"#);
            session(&client, "session.rename", remote, &title).await;
            line.clear();
            assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
            let event = parse_json(line.trim()).unwrap();
            assert_eq!(text(&event, "title"), format!("remote-{round}"));
            println!("mixed_remote {}", line.trim());
        };
        let marker = format!("mixed-input-{round}");
        exec::timeout(Duration::from_secs(60), async {
            futures_util::join!(
                provider.turn(session_id, &marker),
                execute(&client, session_id, round),
                local(&client, &registration, pulse, history, round),
                remote_read,
            );
        })
        .await
        .expect("mixed round stalled");
        let end = start.elapsed().as_millis();
        println!(
            r#"mixed {{"pid":{pid},"epoch":{epoch},"round":{round},"start":{}.{:03},"end":{}.{:03},"streams":1,"tools":1,"compactions":1,"commands":17,"analytics":16,"reads":16,"remote":1,"slow":1,"reconnects":2}}"#,
            elapsed / 1000,
            elapsed % 1000,
            end / 1000,
            end % 1000
        );
        elapsed = end;
        round += 1;
    }
    drop(input);
    assert!(
        exec::timeout(Duration::from_secs(15), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    call(
        &client,
        "remote.set",
        Scope::Machine,
        r#"{"payload":{"enabled":false}}"#,
    )
    .await;
    client.shutdown().await.unwrap();
    provider.close().await;
}
