mod support;
use prost::Message;
use see::sync as watch;
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use ycoding_core::{
    platform::{
        computer::Future,
        interaction::{
            Authority, Capabilities, Driver, Error, Operation, Options, Value, from_domain,
            planner::{self, Planner},
        },
    },
    ycoding_ai::route::{AttemptFuture, Executor, ProcessAttempt, ProcessInput, Route, Transport},
    ycoding_schema::{JsonValue, parse_json},
};
use ycoding_protocol::{domain_json, limits, v5};
use ycoding_runtime::{Dispatcher, Environment, LocalAuth, Settled, standard};

const SESSION: &str = "ses_get";
const TARGET: &str = "40000000-0000-4000-8000-000000000001";
const LEASE: &str = "40000000-0000-4000-8000-000000000002";
const SLIDER: &str = "40000000-0000-4000-8000-000000000003";
const SAVE: &str = "40000000-0000-4000-8000-000000000004";
const SPOKEN: &str = "set parallel jobs to seventy five percent";

fn value(text: &str) -> Value {
    from_domain(&parse_json(text).unwrap()).unwrap()
}

struct BuildSettings {
    revision: AtomicU64,
    jobs: Mutex<String>,
    attached: Mutex<Vec<Value>>,
    performed: Mutex<Vec<Value>>,
    detached: AtomicU64,
}
impl Driver for BuildSettings {
    fn platform(&self) -> &'static str {
        "macos"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            attended: true,
            show_me: true,
            overlay: true,
            ..Capabilities::default()
        }
    }
    fn present(&self, _: Value, _: watch::Receiver<bool>) -> Future<'_, Result<Value, Error>> {
        Box::pin(async { Ok(value(r#"{"shown":true}"#)) })
    }
    fn call(
        &self,
        operation: Operation,
        input: Value,
        _: watch::Receiver<bool>,
    ) -> Future<'_, Result<Value, Error>> {
        Box::pin(async move {
            Ok(match operation {
                Operation::Inventory => value(&format!(
                    r#"[{{"kind":"macos-window","id":"{TARGET}","label":"Build Settings","bundleID":"local.synthetic.BuildSettings"}}]"#
                )),
                Operation::Attach => {
                    self.attached.lock().unwrap().push(input);
                    value(&format!(r#"{{"id":"{LEASE}"}}"#))
                }
                Operation::Observe => {
                    let jobs = self.jobs.lock().unwrap().clone();
                    value(&format!(
                        r#"{{"revision":{},"elements":[{{"id":"{SAVE}","role":"AXButton","label":"Apply build settings","actions":["press"],"editable":false}},{{"id":"{SLIDER}","role":"AXSlider","label":"Parallel jobs","value":"{jobs}","actions":["drag"],"editable":false}}]}}"#,
                        self.revision.fetch_add(1, Ordering::SeqCst)
                    ))
                }
                Operation::Perform => {
                    if input["action"]["elementID"] == SLIDER {
                        *self.jobs.lock().unwrap() = input["action"]["positionPercent"].to_string();
                    }
                    self.performed.lock().unwrap().push(input);
                    value(r#"{"outcome":"applied"}"#)
                }
                Operation::Detach => {
                    self.detached.fetch_add(1, Ordering::SeqCst);
                    Value::Null
                }
                Operation::Resume => value("true"),
                Operation::Run | Operation::Preview => Value::Null,
            })
        })
    }
}

#[derive(Default)]
struct Model {
    replies: Mutex<VecDeque<String>>,
}
impl ProcessAttempt for Model {
    fn attempt(&self, _: ProcessInput) -> AttemptFuture<'_> {
        Box::pin(async move {
            let content = self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected planner request")
                .replace('"', "\\\"");
            Ok(vec![
                parse_json(&format!(
                    r#"{{"choices":[{{"index":0,"delta":{{"content":"{content}"}},"finish_reason":null}}]}}"#
                ))
                .unwrap(),
                parse_json(r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}"#)
                    .unwrap(),
            ])
        })
    }
}

fn step(revision: u64, step: &str, control: &str, percent: &str, expected: &str) -> String {
    format!(
        r#"{{"revision":{revision},"step":"{step}","control":{control},"point":null,"text":null,"key":null,"positionPercent":{percent},"deltaY":null,"expected":"{expected}"}}"#
    )
}

async fn invoke(
    dispatcher: &Dispatcher,
    environment: Arc<Environment>,
    name: &str,
    input: &str,
) -> v5::TypedPayload {
    fn domain(value: &JsonValue) -> domain_json::Domain {
        match value {
            JsonValue::Null => domain_json::Domain::Null,
            JsonValue::Bool(v) => domain_json::Domain::Bool(*v),
            JsonValue::Number(v) => domain_json::Domain::Number(*v),
            JsonValue::String(v) => domain_json::Domain::Text(v.code_units().collect()),
            JsonValue::Array(v) => domain_json::Domain::List(v.iter().map(domain).collect()),
            JsonValue::Object(v) => domain_json::Domain::Object(
                v.iter()
                    .map(|(k, v)| (k.code_units().collect(), domain(v)))
                    .collect(),
            ),
        }
    }
    let operation = dispatcher
        .descriptors()
        .into_iter()
        .find(|o| o.diagnostic_name == name)
        .unwrap();
    let payload = domain_json::encode(
        &operation.request_type,
        &domain(&parse_json(input).unwrap()),
        limits::INLINE_BODY_BYTES as usize,
    )
    .unwrap();
    let Some(Settled::Result(result)) = dispatcher
        .invoke(
            environment,
            "live-control-attended".into(),
            v5::Request {
                request_id: "live-control-attended".into(),
                operation_id: operation.operation_id,
                scope: support::session_scope(SESSION),
                payload,
            },
        )
        .await
    else {
        panic!("inline settlement")
    };
    match result.outcome.unwrap() {
        v5::result::Outcome::Success(payload) | v5::result::Outcome::Error(payload) => payload,
        _ => panic!("inline payload"),
    }
}

async fn eventually(mut done: impl FnMut() -> bool) {
    for _ in 0..250 {
        if done() {
            return;
        }
        compio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(done(), "condition not reached within five seconds");
}

#[compio::test]
async fn a_spoken_instruction_in_attended_mode_acts_reads_back_and_stops_through_the_runtime() {
    let model = Arc::new(Model::default());
    model.replies.lock().unwrap().extend([
        step(7, "drag", "2", "75", "Parallel jobs shows 75"),
        step(8, "guidance", "null", "null", "Parallel jobs is now 75."),
    ]);
    let mut route = Route::openai_chat();
    route.transport = Transport::Process(model.clone());
    let planner = Arc::new(
        Planner::new(
            Executor::new(Executor::http_client().unwrap()),
            route.model("local-planner"),
            planner::Capabilities {
                tools: false,
                structured: true,
                images: false,
            },
            planner::Settings::default(),
        )
        .unwrap(),
    );
    let facts = Arc::new(Mutex::new(Vec::<Value>::new()));
    let recorded = facts.clone();
    let authority = Authority::new(Options {
        planner: Arc::new(move |_| {
            let planner = planner.clone();
            Box::pin(async move { Some(planner) })
        }),
        record: Arc::new(move |_, fact| recorded.lock().unwrap().push(fact)),
        ..Options::default()
    });
    let app = Arc::new(BuildSettings {
        revision: AtomicU64::new(7),
        jobs: Mutex::new("4".into()),
        attached: Mutex::new(vec![]),
        performed: Mutex::new(vec![]),
        detached: AtomicU64::new(0),
    });
    let native = authority.register("macos", app.clone()).unwrap();
    let mut services = support::services(LocalAuth::disabled(), true);
    services.core.as_mut().unwrap().interaction = Some(authority.clone());
    let environment = Arc::new(Environment {
        services,
        urls: vec![],
        subscriptions: Default::default(),
        uploads: Default::default(),
    });
    let dispatcher = standard().unwrap();

    invoke(
        &dispatcher,
        environment.clone(),
        "session.interaction.request",
        &format!(
            r#"{{"params":{{"sessionID":"{SESSION}"}},"payload":{{"platform":"macos","control":"attended"}}}}"#
        ),
    )
    .await;
    let candidate = native.pending()[0]["candidateID"]
        .as_str()
        .unwrap()
        .to_owned();
    native.inventory(&candidate).await;
    assert!(
        native
            .approve(value(&format!(
                r#"{{"candidateID":"{candidate}","sessionID":"{SESSION}","targetID":"{TARGET}","authorization":"fixture-consent"}}"#
            )))
            .await
    );
    let generation = authority.status(SESSION)["generation"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(app.attached.lock().unwrap()[0]["control"], "attended");

    let steered = invoke(
        &dispatcher,
        environment.clone(),
        "session.interaction.control",
        &format!(
            r#"{{"params":{{"sessionID":"{SESSION}"}},"payload":{{"generation":"{generation}","action":"steer","text":"{SPOKEN}","source":"spoken"}}}}"#
        ),
    )
    .await;
    assert_eq!(
        steered.type_name,
        <v5::SessionInteractionControlResult as prost::Name>::full_name()
    );

    eventually(|| {
        app.performed.lock().unwrap().len() == 1 && model.replies.lock().unwrap().is_empty()
    })
    .await;
    assert_eq!(
        app.performed.lock().unwrap()[0]["action"]["positionPercent"],
        75
    );
    let readback = || async {
        let status = invoke(
            &dispatcher,
            environment.clone(),
            "session.interaction.status",
            &format!(r#"{{"params":{{"sessionID":"{SESSION}"}}}}"#),
        )
        .await;
        v5::SessionInteractionStatusResult::decode(status.payload.as_slice())
            .unwrap()
            .data
            .kind
    };
    let mut summary = None;
    for _ in 0..250 {
        if let Some(v5::interaction_status::Kind::Value3(active)) = readback().await {
            assert_eq!(
                active.control,
                Some(v5::InteractionControl::Attended as i32)
            );
            summary = active.task.and_then(|task| task.summary);
            if summary == Some(support::text("drag 75% verified")) {
                break;
            }
        }
        compio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(summary, Some(support::text("drag 75% verified")));

    let stopped = invoke(
        &dispatcher,
        environment.clone(),
        "session.interaction.stop",
        &format!(
            r#"{{"params":{{"sessionID":"{SESSION}"}},"payload":{{"generation":"{generation}"}}}}"#
        ),
    )
    .await;
    assert_eq!(
        stopped.type_name,
        <v5::SessionInteractionStopResult as prost::Name>::full_name()
    );
    authority.drain().await.unwrap();
    let status = authority.status(SESSION);
    assert_eq!(
        (status["state"].clone(), status["cleanup"].clone()),
        (value(r#""stopped""#), value(r#""complete""#)),
        "{status}"
    );
    assert_eq!(app.detached.load(Ordering::SeqCst), 1);
    assert_eq!(app.performed.lock().unwrap().len(), 1);

    let timeline = facts
        .lock()
        .unwrap()
        .iter()
        .map(|fact| {
            format!(
                "{} {}",
                fact["kind"].as_str().unwrap_or_default(),
                fact["source"]
                    .as_str()
                    .or(fact["outcome"].as_str())
                    .or(fact["reason"].as_str())
                    .unwrap_or_default()
            )
        })
        .collect::<Vec<_>>();
    let position = |entry: &str| {
        timeline
            .iter()
            .position(|line| line == entry)
            .unwrap_or_else(|| panic!("{entry} missing from {timeline:?}"))
    };
    assert!(position("instruction spoken") < position("outcome verified"));
    assert!(position("outcome verified") < position("termination stopped"));
    authority.shutdown().await.unwrap();
}
