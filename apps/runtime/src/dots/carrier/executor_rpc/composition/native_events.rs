use super::{
    Fixture, STREAM, Served, mcp_meta, owned, serving_field, serving_get, serving_result,
    serving_text,
};
use crate::{
    connector::mcp_events_authorization::Authorizer,
    dots::carrier::{
        executor_rpc::{direct_mcp, native_events, wire_fs::decode_base64},
        relay_tests::Harness,
        supervisor::{Diagnostics, Opened, Sessions, Summary},
        test_support::clock,
    },
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use ycoding_core::{
    event_feed::Feed,
    mcp_events::{
        Cancellation, Dependencies, HttpRequest, HttpResponse, ResultFuture, Secrets, Service,
        Transport, secret_box::SecretBox,
    },
    ycoding_schema::{
        DomainDecode, JsonValue, LosslessString, ObjectEncoder,
        mcp_events::{Name, Payload, State},
        parse_json, stringify_json,
    },
    ycoding_store::{KeyPart, session::NewEvent, tuple_key},
};

const CALLBACK_A: &str = "https://callback.invalid/native-a";
const CALLBACK_B: &str = "https://callback.invalid/native-b";
const CALLBACK_ARCHIVED: &str = "https://callback.invalid/native-archived";
const SECRET: &str = "whsec_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

#[derive(Default)]
struct Callback {
    state: Mutex<CallbackState>,
    delivered: maitake_sync::WaitQueue,
}

#[derive(Default)]
struct CallbackState {
    challenges: BTreeMap<String, usize>,
    deliveries: BTreeMap<String, usize>,
    target: Option<String>,
}

impl Callback {
    fn expect_challenge(&self, url: &str) {
        self.state
            .lock()
            .unwrap()
            .challenges
            .insert(url.to_owned(), 0);
    }

    fn expect_target(&self, target: String) {
        self.state.lock().unwrap().target = Some(target);
    }

    fn count(&self, url: &str, challenge: bool) -> usize {
        let state = self.state.lock().unwrap();
        let counts = if challenge {
            &state.challenges
        } else {
            &state.deliveries
        };
        counts.get(url).copied().unwrap_or(0)
    }

    async fn wait(&self, url: &str, count: usize) {
        loop {
            let mut delivered = std::pin::pin!(self.delivered.wait());
            let _ = delivered.as_mut().subscribe();
            if self.count(url, false) >= count {
                return;
            }
            let _ = delivered.await;
        }
    }
}

impl Transport for Callback {
    fn send(&self, request: HttpRequest, _: Cancellation) -> ResultFuture<'_, HttpResponse> {
        Box::pin(async move {
            assert_eq!(request.timeout_ms, 10_000);
            let id = request.headers.get("webhook-id").unwrap();
            assert!(!id.is_empty());
            let timestamp = request.headers.get("webhook-timestamp").unwrap();
            let subscription = request.headers.get("X-MCP-Subscription-Id").unwrap();
            assert!(!subscription.is_empty());
            assert_eq!(
                request.headers,
                ycoding_core::mcp_events::delivery::headers(
                    id,
                    timestamp.parse().unwrap(),
                    &request.body,
                    &[&[0; 32]],
                    subscription,
                )
            );

            let body = parse_json(&request.body).unwrap();
            if serving_get(&body, "type") == Some(&JsonValue::String("verification".into())) {
                let JsonValue::Object(fields) = &body else {
                    panic!("verification body must be an object")
                };
                assert_eq!(fields.len(), 2);
                let challenge = serving_text(&body, "challenge");
                let mut state = self.state.lock().unwrap();
                let count = state
                    .challenges
                    .get_mut(&request.url)
                    .unwrap_or_else(|| panic!("unexpected challenge callback: {}", request.url));
                assert_eq!(*count, 0, "duplicate challenge callback: {}", request.url);
                *count += 1;
                return Ok(HttpResponse {
                    status: 200,
                    body: stringify_json(
                        &ObjectEncoder::new().field("challenge", challenge).finish(),
                    ),
                });
            }

            assert!(matches!(request.url.as_str(), CALLBACK_A | CALLBACK_B));
            let payload = Payload::decode(&body).unwrap();
            assert_eq!(payload.name, Name::Completed);
            assert_eq!(payload.data.state, State::Completed);
            assert_eq!(payload.data.session_id, payload.data.root_session_id);
            let mut state = self.state.lock().unwrap();
            assert_eq!(
                payload.data.session_id.as_lossless().as_str(),
                state.target.as_deref()
            );
            *state.deliveries.entry(request.url).or_default() += 1;
            drop(state);
            self.delivered.wake_all();
            Ok(HttpResponse {
                status: 204,
                body: String::new(),
            })
        })
    }
}

#[test]
fn native_events_use_real_endpoint_authority_and_shared_durable_delivery() {
    owned(|context| {
        Box::pin(async move {
            let fixture = Fixture::new(&context).await;
            let callback = Arc::new(Callback::default());
            callback.expect_challenge(CALLBACK_A);
            callback.expect_challenge(CALLBACK_B);
            let authorizer = Arc::new(Authorizer::native_only());
            let service = Arc::new(Service::new(Dependencies {
                store: fixture._production.client(),
                authorization: authorizer.clone(),
                transport: callback.clone(),
                secrets: Secrets::Memory(Arc::new(SecretBox::new([31; 32]))),
                clock: Arc::new(crate::ids::now_millis),
            }));
            let feed = Feed::attach(&fixture._production.client());
            service.start(feed.clone()).unwrap();
            let runtime = Arc::new(
                direct_mcp::Runtime::new(
                    fixture.sessions.clone(),
                    fixture.locations.clone(),
                    fixture.dispatcher.clone(),
                    fixture.environment.clone(),
                )
                .with_events(native_events::Runtime::new(
                    service.clone(),
                    authorizer.native(),
                    fixture.sessions.clone(),
                )),
            );
            let mut first = serve(&fixture, runtime.clone()).await;
            let mut second = serve(&fixture, runtime).await;
            let direct =
                url::Url::parse(crate::dots::carrier::executor_rpc::core_adapter::DIRECT_MCP_URL)
                    .unwrap();
            let target = fixture.host.root.as_lossless().as_str().unwrap().to_owned();
            callback.expect_target(target.clone());

            assert!(
                serving_get(
                    &event_request(
                        &mut first,
                        &direct,
                        1,
                        "events/subscribe",
                        subscription(&target, CALLBACK_A, true),
                    )
                    .await,
                    "id"
                )
                .is_some()
            );
            assert!(
                serving_get(
                    &event_request(
                        &mut second,
                        &direct,
                        1,
                        "events/subscribe",
                        subscription(&target, CALLBACK_B, true),
                    )
                    .await,
                    "id"
                )
                .is_some()
            );
            assert_eq!(callback.count(CALLBACK_A, true), 1);
            assert_eq!(callback.count(CALLBACK_B, true), 1);

            publish(&fixture, "evt_native_first", &target).await;
            callback.wait(CALLBACK_A, 1).await;
            callback.wait(CALLBACK_B, 1).await;

            first.close().await;
            publish(&fixture, "evt_native_second", &target).await;
            callback.wait(CALLBACK_B, 2).await;
            assert_eq!(callback.count(CALLBACK_A, false), 1);

            archive(&fixture, &target).await;
            let response = event_envelope(
                &mut second,
                &direct,
                2,
                "events/subscribe",
                subscription(&target, CALLBACK_ARCHIVED, true),
            )
            .await;
            assert!(serving_get(&response, "error").is_some());
            assert_eq!(callback.count(CALLBACK_ARCHIVED, true), 0);

            let result = event_request(
                &mut second,
                &direct,
                3,
                "events/unsubscribe",
                subscription(&target, CALLBACK_B, false),
            )
            .await;
            assert_eq!(serving_text(&result, "resultType"), "complete");
            service.shutdown().await.unwrap();
            assert_eq!(callback.count(CALLBACK_A, false), 1);
            assert_eq!(callback.count(CALLBACK_B, false), 2);
            second.close().await;
        })
    });
}

async fn serve(fixture: &Fixture, runtime: Arc<direct_mcp::Runtime>) -> Served {
    let configuration = fixture.host.grant_scope().await;
    let mut composition = fixture.composition();
    composition.system_config_path = Some(fixture.directory.0.join("system-config.toml"));
    composition.direct_mcp = Some(Arc::new(move |executor| Ok(runtime.endpoint(executor))));
    let environment_id = composition.environment_id.clone();
    let serving = composition.into_serving().unwrap();
    let (clock, _) = clock();
    let diagnostics = Diagnostics::new(Arc::new(|_| {}));
    let sessions = Sessions::new(Arc::new(clock), 0, diagnostics.clone());
    let mut carrier = Harness::standard();
    let channel = carrier.open(STREAM).await;
    let service = ycoding_core::exec::spawn((serving.serve)(Opened {
        channel,
        configuration,
        sessions: sessions.clone(),
        environment_id,
        summary: Summary::default(),
        diagnostics,
    }));
    let mut peer = Served {
        carrier,
        sessions,
        service,
        send_seq: 0,
        next_id: 1,
    };
    let ack = peer
        .request(
            "initialize",
            parse_json(r#"{"clientName":"synthetic-events"}"#).unwrap(),
        )
        .await;
    assert!(serving_get(&ack, "result").is_some());
    peer.send_json(parse_json(r#"{"method":"initialized","params":{}}"#).unwrap());
    peer
}

async fn event_request(
    served: &mut Served,
    url: &url::Url,
    id: u32,
    method: &str,
    params: JsonValue,
) -> JsonValue {
    let response = event_envelope(served, url, id, method, params).await;
    serving_result(&response).clone()
}

async fn event_envelope(
    served: &mut Served,
    url: &url::Url,
    id: u32,
    method: &str,
    params: JsonValue,
) -> JsonValue {
    let JsonValue::Object(mut params) = params else {
        panic!("event params must be an object")
    };
    params.insert("_meta".into(), mcp_meta());
    let body = ObjectEncoder::new()
        .field("jsonrpc", "2.0")
        .field("id", &f64::from(id))
        .field("method", method)
        .field("params", &JsonValue::Object(params))
        .finish();
    let response = served.mcp_request(url, body).await;
    let http = serving_result(&response);
    assert_eq!(serving_field(http, "status"), &JsonValue::Number(200.0));
    let bytes = decode_base64(serving_text(http, "bodyBase64")).unwrap();
    let response = parse_json(std::str::from_utf8(&bytes).unwrap()).unwrap();
    assert_eq!(serving_text(&response, "jsonrpc"), "2.0");
    assert_eq!(
        serving_field(&response, "id"),
        &JsonValue::Number(f64::from(id))
    );
    response
}

fn subscription(target: &str, callback: &str, secret: bool) -> JsonValue {
    let mut delivery = ObjectEncoder::new()
        .field("mode", "webhook")
        .field("url", callback);
    if secret {
        delivery = delivery.field("secret", SECRET);
    }
    ObjectEncoder::new()
        .field("name", "session.completed")
        .field(
            "arguments",
            &ObjectEncoder::new().field("session_id", target).finish(),
        )
        .field("delivery", &delivery.finish())
        .finish()
}

async fn publish(fixture: &Fixture, id: &str, target: &str) {
    fixture
        .sessions
        .publish(NewEvent {
            id: id.into(),
            aggregate_id: target.into(),
            created: crate::ids::now_millis(),
            type_: "session.work.completed.1".into(),
            data: ObjectEncoder::new()
                .field("sessionID", target)
                .field("inputID", "msg_native_input")
                .field("assistantMessageID", "msg_native_assistant")
                .finish(),
        })
        .await
        .unwrap();
}

async fn archive(fixture: &Fixture, target: &str) {
    let target: LosslessString = target.into();
    fixture
        ._production
        .client()
        .submit(move |tx| {
            let mut row = tx
                .get::<ycoding_core::ycoding_store::session::SessionTable>(&tuple_key(&[
                    KeyPart::String(&target),
                ]))?
                .unwrap();
            row.time_archived = Some(crate::ids::now_millis());
            ycoding_core::ycoding_store::session::SessionTable::put(tx, &row)
        })
        .unwrap()
        .await
        .unwrap();
}
