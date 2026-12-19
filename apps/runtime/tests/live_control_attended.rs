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
            Authority, Capabilities, Driver, Error, Native, Operation, Options, Value, from_domain,
            planner::{self, Planner},
        },
    },
    ycoding_ai::route::{AttemptFuture, Executor, ProcessAttempt, ProcessInput, Route, Transport},
    ycoding_schema::{JsonValue, parse_json},
};
use ycoding_protocol::{connection::Outcome, domain_json, limits, v5};
use ycoding_runtime::{Dispatcher, Environment, LocalAuth, Server, Settled, standard};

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
    requests: AtomicU64,
}
impl ProcessAttempt for Model {
    fn attempt(&self, _: ProcessInput) -> AttemptFuture<'_> {
        self.requests.fetch_add(1, Ordering::SeqCst);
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
    invoke_on(
        dispatcher,
        environment,
        ("live-control-attended", "live-control-attended"),
        name,
        input,
    )
    .await
}

async fn invoke_on(
    dispatcher: &Dispatcher,
    environment: Arc<Environment>,
    (connection, request): (&str, &str),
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
            connection.into(),
            v5::Request {
                request_id: request.into(),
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
        step(7, "drag", "2", "75", "Parallel jobs shows 75")
            .replace(r#""Parallel jobs shows 75""#, r#"{"value":"75"}"#),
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

    let retry = invoke(
        &dispatcher,
        environment.clone(),
        "session.interaction.control",
        &format!(
            r#"{{"params":{{"sessionID":"{SESSION}"}},"payload":{{"generation":"{generation}","action":"steer","text":"{SPOKEN}","source":"spoken"}}}}"#
        ),
    )
    .await;
    assert_eq!(retry.type_name, steered.type_name);
    assert_eq!(
        facts
            .lock()
            .unwrap()
            .iter()
            .filter(|fact| matches!(fact["kind"].as_str(), Some("instruction" | "correction")))
            .count(),
        1,
        "retrying a lost acknowledgement must not issue a second instruction"
    );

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

#[compio::test]
async fn capabilities_disclose_the_resolved_planner_and_disable_unsupported_image_sharing() {
    let planner = Arc::new(
        Planner::new(
            Executor::new(Executor::http_client().unwrap()),
            Route::openai_chat().model("text-planner"),
            planner::Capabilities {
                tools: false,
                structured: false,
                images: false,
            },
            planner::Settings {
                visual: planner::Visual::Planner,
                ..Default::default()
            },
        )
        .unwrap(),
    );
    let authority = Authority::new(Options {
        planner: Arc::new(move |_| {
            let planner = planner.clone();
            Box::pin(async move { Some(planner) })
        }),
        ..Options::default()
    });
    let mut services = support::services(LocalAuth::disabled(), true);
    services.core.as_mut().unwrap().interaction = Some(authority);
    let environment = Arc::new(Environment {
        services,
        urls: vec![],
        subscriptions: Default::default(),
        uploads: Default::default(),
    });
    let result = invoke(
        &standard().unwrap(),
        environment,
        "session.interaction.capabilities",
        &format!(r#"{{"params":{{"sessionID":"{SESSION}"}}}}"#),
    )
    .await;
    let data = v5::SessionInteractionCapabilitiesResult::decode(result.payload.as_slice())
        .unwrap()
        .data;
    assert_eq!(
        data.destinations.planner.kind,
        v5::InteractionDestinationKind::Remote as i32
    );
    assert_eq!(
        data.destinations.visual.kind,
        v5::InteractionDestinationKind::Off as i32
    );
    assert!(data.destinations.planner.name.is_some());
}

#[compio::test]
async fn opening_the_pill_without_a_native_host_never_starts_a_grant() {
    let authority = Authority::new(Options::default());
    let app = Arc::new(BuildSettings {
        revision: AtomicU64::new(1),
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
    let result = invoke(&standard().unwrap(), environment, "session.interaction.request", &format!(r#"{{"params":{{"sessionID":"{SESSION}"}},"payload":{{"platform":"macos","control":"attended"}},"revealOnly":true}}"#)).await;
    assert!(
        native.pending().is_empty(),
        "reveal must not open the target picker"
    );
    assert_ne!(
        result.type_name,
        <v5::SessionInteractionRequestResult as prost::Name>::full_name()
    );
    assert!(app.attached.lock().unwrap().is_empty());
    assert!(app.performed.lock().unwrap().is_empty());
    authority.shutdown().await.unwrap();
}

#[compio::test]
async fn repeated_attended_generations_inhibit_input_and_never_reuse_an_old_stop() {
    let authority = Authority::new(Options::default());
    let app = Arc::new(BuildSettings {
        revision: AtomicU64::new(1),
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
    let mut previous = String::new();
    let mut stop_times = Vec::new();
    for _ in 0..100 {
        invoke(&dispatcher,environment.clone(),"session.interaction.request",&format!(r#"{{"params":{{"sessionID":"{SESSION}"}},"payload":{{"platform":"macos","control":"attended"}}}}"#)).await;
        let candidate = native.pending()[0]["candidateID"]
            .as_str()
            .unwrap()
            .to_owned();
        native.inventory(&candidate).await;
        assert!(native.approve(value(&format!(r#"{{"candidateID":"{candidate}","sessionID":"{SESSION}","targetID":"{TARGET}","authorization":"fixture-consent"}}"#))).await);
        let generation = authority.status(SESSION)["generation"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_ne!(generation, previous);
        assert!(!authority.stop(SESSION, &previous));
        let action = |name: &str| {
            format!(
                r#"{{"params":{{"sessionID":"{SESSION}"}},"payload":{{"generation":"{generation}",{name}}}}}"#
            )
        };
        let response = invoke(
            &dispatcher,
            environment.clone(),
            "session.interaction.control",
            &action(r#""action":"steer","text":"Only show me, do not change it""#),
        )
        .await;
        assert_eq!(
            response.type_name,
            <v5::SessionInteractionControlResult as prost::Name>::full_name()
        );
        invoke(
            &dispatcher,
            environment.clone(),
            "session.interaction.control",
            &action(r#""action":"pause""#),
        )
        .await;
        assert_eq!(authority.status(SESSION)["state"], "paused");
        let fence = format!(
            r#"{{"params":{{"sessionID":"{SESSION}"}},"payload":{{"generation":"{generation}"}}}}"#
        );
        invoke(
            &dispatcher,
            environment.clone(),
            "session.interaction.resume",
            &fence,
        )
        .await;
        assert_eq!(authority.status(SESSION)["state"], "active");
        let start = std::time::Instant::now();
        invoke(
            &dispatcher,
            environment.clone(),
            "session.interaction.stop",
            &fence,
        )
        .await;
        assert_eq!(authority.status(SESSION)["state"], "stopped");
        stop_times.push(start.elapsed().as_micros());
        assert!(authority.observe(SESSION, &generation).await.is_err());
        authority.drain().await.unwrap();
        assert!(app.performed.lock().unwrap().is_empty());
        previous = generation;
    }
    stop_times.sort_unstable();
    println!(
        "fixture Stop round trip (microseconds) p50={} p95={} p99={} max={}",
        stop_times[49], stop_times[94], stop_times[98], stop_times[99]
    );
    assert_eq!(app.detached.load(Ordering::SeqCst), 100);
    authority.shutdown().await.unwrap();
}

#[compio::test]
async fn equal_request_numbers_from_two_connections_are_distinct_steers() {
    let authority = Authority::new(Options::default());
    let app = Arc::new(BuildSettings {
        revision: AtomicU64::new(1),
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
    invoke(&dispatcher,environment.clone(),"session.interaction.request",&format!(r#"{{"params":{{"sessionID":"{SESSION}"}},"payload":{{"platform":"macos","control":"attended"}}}}"#)).await;
    let candidate = native.pending()[0]["candidateID"]
        .as_str()
        .unwrap()
        .to_owned();
    native.inventory(&candidate).await;
    assert!(native.approve(value(&format!(r#"{{"candidateID":"{candidate}","sessionID":"{SESSION}","targetID":"{TARGET}","authorization":"fixture-consent"}}"#))).await);
    let generation = authority.status(SESSION)["generation"]
        .as_str()
        .unwrap()
        .to_owned();
    let steer = |text: &str| {
        format!(
            r#"{{"params":{{"sessionID":"{SESSION}"}},"payload":{{"generation":"{generation}","action":"steer","text":"{text}","source":"typed"}}}}"#
        )
    };
    let control = <v5::SessionInteractionControlResult as prost::Name>::full_name();
    let desktop = invoke_on(
        &dispatcher,
        environment.clone(),
        ("desktop-connection", "1"),
        "session.interaction.control",
        &steer("Set parallel jobs to 8"),
    )
    .await;
    assert_eq!(desktop.type_name, control);
    let web = invoke_on(
        &dispatcher,
        environment.clone(),
        ("web-connection", "1"),
        "session.interaction.control",
        &steer("Only show me, do not change it"),
    )
    .await;
    assert_eq!(web.type_name, control);
    assert_eq!(authority.status(SESSION)["task"]["intent"], 3);
    assert!(app.performed.lock().unwrap().is_empty());
    authority.shutdown().await.unwrap();
}

#[compio::test]
async fn a_client_steer_key_reconciles_a_lost_reply_across_reconnects_and_refuses_changed_content()
{
    let facts = Arc::new(Mutex::new(Vec::<Value>::new()));
    let recorded = facts.clone();
    let authority = Authority::new(Options {
        record: Arc::new(move |_, fact| recorded.lock().unwrap().push(fact)),
        ..Options::default()
    });
    let app = Arc::new(BuildSettings {
        revision: AtomicU64::new(1),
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
    assert!(native.approve(value(&format!(r#"{{"candidateID":"{candidate}","sessionID":"{SESSION}","targetID":"{TARGET}","authorization":"fixture-consent"}}"#))).await);
    let generation = authority.status(SESSION)["generation"]
        .as_str()
        .unwrap()
        .to_owned();
    let steer = |key: &str, text: &str| {
        format!(
            r#"{{"params":{{"sessionID":"{SESSION}"}},"payload":{{"generation":"{generation}","action":"steer","text":"{text}","source":"spoken","requestID":"{key}"}}}}"#
        )
    };
    let instructions = || {
        facts
            .lock()
            .unwrap()
            .iter()
            .filter(|fact| matches!(fact["kind"].as_str(), Some("instruction" | "correction")))
            .count()
    };
    let control = <v5::SessionInteractionControlResult as prost::Name>::full_name();
    let first = invoke_on(
        &dispatcher,
        environment.clone(),
        ("desktop-before-reconnect", "4"),
        "session.interaction.control",
        &steer("steer_7d0c2a", "Set parallel jobs to 8"),
    )
    .await;
    assert_eq!(first.type_name, control);
    assert_eq!(instructions(), 1);

    let reconciled = invoke_on(
        &dispatcher,
        environment.clone(),
        ("desktop-after-reconnect", "1"),
        "session.interaction.control",
        &steer("steer_7d0c2a", "Set parallel jobs to 8"),
    )
    .await;
    assert_eq!(reconciled.type_name, control);
    assert_eq!(
        instructions(),
        1,
        "a reconnect retry reconciles, never re-admits"
    );
    assert_eq!(authority.status(SESSION)["task"]["intent"], 2);

    let changed = invoke_on(
        &dispatcher,
        environment.clone(),
        ("desktop-after-reconnect", "2"),
        "session.interaction.control",
        &steer("steer_7d0c2a", "Set parallel jobs to 2"),
    )
    .await;
    assert_ne!(changed.type_name, control);
    assert_eq!(instructions(), 1);
    assert_eq!(authority.status(SESSION)["task"]["intent"], 2);

    let next = invoke_on(
        &dispatcher,
        environment.clone(),
        ("web-connection", "4"),
        "session.interaction.control",
        &steer("steer_91be44", "Only show me, do not change it"),
    )
    .await;
    assert_eq!(next.type_name, control);
    assert_eq!(instructions(), 2);
    assert_eq!(authority.status(SESSION)["task"]["intent"], 3);
    assert!(app.performed.lock().unwrap().is_empty());
    authority.shutdown().await.unwrap();
}

#[compio::test]
async fn pause_stop_action_and_stop_from_another_connection_act_while_a_steer_is_held() {
    for action in ["pause", "stop_action", "stop"] {
        let authority = Authority::new(Options::default());
        let app = Arc::new(BuildSettings {
            revision: AtomicU64::new(1),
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
        assert!(native.approve(value(&format!(r#"{{"candidateID":"{candidate}","sessionID":"{SESSION}","targetID":"{TARGET}","authorization":"fixture-consent"}}"#))).await);
        let generation = authority.status(SESSION)["generation"]
            .as_str()
            .unwrap()
            .to_owned();
        let held = "held-steer-request";
        assert!(matches!(
            authority.reserve_steer(
                SESSION,
                &generation,
                held,
                SPOKEN,
                ycoding_core::platform::interaction::Source::Spoken
            ),
            Ok(ycoding_core::platform::interaction::Reservation::Reserved { .. })
        ));
        let (name, input, state, result) = match action {
            "stop" => (
                "session.interaction.stop",
                format!(
                    r#"{{"params":{{"sessionID":"{SESSION}"}},"payload":{{"generation":"{generation}"}}}}"#
                ),
                "stopped",
                <v5::SessionInteractionStopResult as prost::Name>::full_name(),
            ),
            _ => (
                "session.interaction.control",
                format!(
                    r#"{{"params":{{"sessionID":"{SESSION}"}},"payload":{{"generation":"{generation}","action":"{action}"}}}}"#
                ),
                if action == "pause" {
                    "paused"
                } else {
                    "active"
                },
                <v5::SessionInteractionControlResult as prost::Name>::full_name(),
            ),
        };
        let reply = invoke_on(
            &dispatcher,
            environment.clone(),
            ("second-connection", "1"),
            name,
            &input,
        )
        .await;
        assert_eq!(reply.type_name, result, "{action}");
        assert_eq!(authority.status(SESSION)["state"], state, "{action}");
        assert!(
            authority
                .commit_steer(SESSION, &generation, held, "msg_late")
                .is_err(),
            "{action}"
        );
        assert!(app.performed.lock().unwrap().is_empty(), "{action}");
        authority.shutdown().await.unwrap();
    }
}

#[compio::test]
async fn pause_stop_action_and_resume_retried_after_a_lost_reply_on_a_new_connection_apply_once() {
    let facts = Arc::new(Mutex::new(Vec::<Value>::new()));
    let recorded = facts.clone();
    let authority = Authority::new(Options {
        record: Arc::new(move |_, fact| recorded.lock().unwrap().push(fact)),
        ..Options::default()
    });
    let app = Arc::new(BuildSettings {
        revision: AtomicU64::new(1),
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
    assert!(native.approve(value(&format!(r#"{{"candidateID":"{candidate}","sessionID":"{SESSION}","targetID":"{TARGET}","authorization":"fixture-consent"}}"#))).await);
    let generation = authority.status(SESSION)["generation"]
        .as_str()
        .unwrap()
        .to_owned();
    let control = |action: &str| {
        format!(
            r#"{{"params":{{"sessionID":"{SESSION}"}},"payload":{{"generation":"{generation}","action":"{action}"}}}}"#
        )
    };
    let resume = format!(
        r#"{{"params":{{"sessionID":"{SESSION}"}},"payload":{{"generation":"{generation}"}}}}"#
    );
    let pauses = || {
        facts
            .lock()
            .unwrap()
            .iter()
            .filter(|fact| fact["kind"] == "pause")
            .count()
    };
    let result = <v5::SessionInteractionControlResult as prost::Name>::full_name();
    let resumed = <v5::SessionInteractionResumeResult as prost::Name>::full_name();

    for connection in ["before-reconnect", "after-reconnect"] {
        let reply = invoke_on(
            &dispatcher,
            environment.clone(),
            (connection, "1"),
            "session.interaction.control",
            &control("pause"),
        )
        .await;
        assert_eq!(reply.type_name, result, "{connection}");
        assert_eq!(authority.status(SESSION)["state"], "paused");
        assert_eq!(pauses(), 1, "a retried pause records one fact");
    }

    let first = invoke_on(
        &dispatcher,
        environment.clone(),
        ("before-reconnect", "2"),
        "session.interaction.resume",
        &resume,
    )
    .await;
    assert_eq!(first.type_name, resumed);
    assert_eq!(authority.status(SESSION)["state"], "active");
    let intent_after_resume = authority.status(SESSION)["task"]["intent"].clone();
    let retried = invoke_on(
        &dispatcher,
        environment.clone(),
        ("after-reconnect", "2"),
        "session.interaction.resume",
        &resume,
    )
    .await;
    assert_ne!(retried.type_name, resumed, "no paused Interaction remains");
    assert_eq!(authority.status(SESSION)["state"], "active");
    assert_eq!(
        authority.status(SESSION)["task"]["intent"],
        intent_after_resume
    );

    for connection in ["before-reconnect", "after-reconnect"] {
        let reply = invoke_on(
            &dispatcher,
            environment.clone(),
            (connection, "3"),
            "session.interaction.control",
            &control("stop_action"),
        )
        .await;
        assert_eq!(reply.type_name, result, "{connection}");
        assert_eq!(authority.status(SESSION)["state"], "active");
    }
    assert_eq!(pauses(), 1);
    assert!(app.performed.lock().unwrap().is_empty());
    authority.shutdown().await.unwrap();
}

fn to_domain(value: &JsonValue) -> domain_json::Domain {
    match value {
        JsonValue::Null => domain_json::Domain::Null,
        JsonValue::Bool(v) => domain_json::Domain::Bool(*v),
        JsonValue::Number(v) => domain_json::Domain::Number(*v),
        JsonValue::String(v) => domain_json::Domain::Text(v.code_units().collect()),
        JsonValue::Array(v) => domain_json::Domain::List(v.iter().map(to_domain).collect()),
        JsonValue::Object(v) => domain_json::Domain::Object(
            v.iter()
                .map(|(k, v)| (k.code_units().collect(), to_domain(v)))
                .collect(),
        ),
    }
}

fn encode(name: &str, input: &str) -> Vec<u8> {
    domain_json::encode(
        &support::operation(name).request_type,
        &to_domain(&parse_json(input).unwrap()),
        limits::INLINE_BODY_BYTES as usize,
    )
    .unwrap()
}

fn typed(outcome: Outcome) -> v5::TypedPayload {
    match outcome {
        Outcome::Success { payload, .. } | Outcome::Rejected(payload) => payload,
        other => panic!("unexpected outcome {other:?}"),
    }
}

fn durable_ids(domain: &domain_json::Domain, id: &str) -> usize {
    use domain_json::Domain;
    match domain {
        Domain::Object(fields) => fields
            .iter()
            .map(|(key, field)| {
                let own = String::from_utf16_lossy(key) == "id"
                    && matches!(field, Domain::Text(text) if String::from_utf16_lossy(text) == id);
                usize::from(own) + durable_ids(field, id)
            })
            .sum(),
        Domain::List(items) => items.iter().map(|item| durable_ids(item, id)).sum(),
        _ => 0,
    }
}

struct Rig {
    authority: Arc<Authority>,
    native: Native,
    app: Arc<BuildSettings>,
    model: Arc<Model>,
    facts: Arc<Mutex<Vec<(String, Value)>>>,
    server: Server,
}

impl Rig {
    async fn start() -> Self {
        let model = Arc::new(Model::default());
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
        let facts = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
        let recorded = facts.clone();
        let authority = Authority::new(Options {
            planner: Arc::new(move |_| {
                let planner = planner.clone();
                Box::pin(async move { Some(planner) })
            }),
            record: Arc::new(move |session, fact| {
                recorded.lock().unwrap().push((session.to_owned(), fact))
            }),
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
        let server = support::start(services, standard().unwrap()).await;
        Self {
            authority,
            native,
            app,
            model,
            facts,
            server,
        }
    }

    fn plan(&self) {
        self.app.revision.store(7, Ordering::SeqCst);
        *self.app.jobs.lock().unwrap() = "4".into();
        self.model.replies.lock().unwrap().extend([
            step(7, "drag", "2", "75", "Parallel jobs shows 75")
                .replace(r#""Parallel jobs shows 75""#, r#"{"value":"75"}"#),
            step(8, "guidance", "null", "null", "Parallel jobs is now 75."),
        ]);
    }

    async fn client(&self) -> support::Client {
        support::Client::open(self.server.address(), &[])
            .await
            .unwrap()
    }

    async fn call(
        &self,
        client: &mut support::Client,
        name: &str,
        session: &str,
        input: &str,
    ) -> Outcome {
        client
            .call(name, support::session_scope(session), encode(name, input))
            .await
    }

    async fn grant(&self, session: &str) -> String {
        let mut client = self.client().await;
        let granted = self
            .call(
                &mut client,
                "session.interaction.request",
                session,
                &format!(
                    r#"{{"params":{{"sessionID":"{session}"}},"payload":{{"platform":"macos","control":"attended"}}}}"#
                ),
            )
            .await;
        assert!(!matches!(granted, Outcome::Rejected(_)), "{granted:?}");
        let candidate = self.native.pending().last().unwrap()["candidateID"]
            .as_str()
            .unwrap()
            .to_owned();
        self.native.inventory(&candidate).await;
        assert!(self.native.approve(value(&format!(r#"{{"candidateID":"{candidate}","sessionID":"{session}","targetID":"{TARGET}","authorization":"fixture-consent"}}"#))).await);
        self.authority.status(session)["generation"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn steer(session: &str, generation: &str, key: &str, text: &str) -> String {
        format!(
            r#"{{"params":{{"sessionID":"{session}"}},"payload":{{"generation":"{generation}","action":"steer","text":"{text}","source":"spoken","requestID":"{key}"}}}}"#
        )
    }

    async fn stop(&self, session: &str, generation: &str) {
        let mut client = self.client().await;
        let stopped = self
            .call(
                &mut client,
                "session.interaction.stop",
                session,
                &format!(
                    r#"{{"params":{{"sessionID":"{session}"}},"payload":{{"generation":"{generation}"}}}}"#
                ),
            )
            .await;
        assert!(!matches!(stopped, Outcome::Rejected(_)), "{stopped:?}");
        self.authority.drain().await.unwrap();
    }

    fn timeline(&self, session: &str) -> Vec<String> {
        self.facts
            .lock()
            .unwrap()
            .iter()
            .filter(|(owner, _)| owner == session)
            .map(|(_, fact)| {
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
            .collect()
    }

    fn instructions(&self, session: &str) -> usize {
        self.timeline(session)
            .iter()
            .filter(|line| line.starts_with("instruction ") || line.starts_with("correction "))
            .count()
    }

    fn verified(&self, session: &str) -> usize {
        self.timeline(session)
            .iter()
            .filter(|line| *line == "outcome verified")
            .count()
    }

    fn effects(&self) -> usize {
        self.app.performed.lock().unwrap().len()
    }

    fn planner_requests(&self) -> u64 {
        self.model.requests.load(Ordering::SeqCst)
    }

    async fn stored(&self, session: &str, id: &str) -> usize {
        let mut reader = self.client().await;
        let input = format!(r#"{{"params":{{"sessionID":"{session}"}}}}"#);
        let mut found = 0;
        for operation in ["session.messages", "session.pending.list"] {
            let reply = typed(self.call(&mut reader, operation, session, &input).await);
            let listed = domain_json::decode(&reply.type_name, &reply.payload).unwrap();
            found += durable_ids(&listed, id);
        }
        found
    }

    async fn finish(self) {
        self.server.shutdown().await.unwrap();
        self.authority.shutdown().await.unwrap();
    }
}

#[compio::test]
async fn a_dropped_reply_after_admission_reconciles_to_one_message_two_planner_steps_and_one_effect_per_session()
 {
    const KEY: &str = "steer_f05_lost_reply";
    const CHANGED: &str = "Set parallel jobs to 2";
    const OTHER_TEXT: &str = "Set parallel jobs to 75 percent";
    const OTHER_SESSION: &str = "ses_other";
    let rig = Rig::start().await;
    rig.plan();
    let control = <v5::SessionInteractionControlResult as prost::Name>::full_name();
    let steer =
        |session: &str, generation: &str, text: &str| Rig::steer(session, generation, KEY, text);

    let generation = rig.grant(SESSION).await;
    let mut first = rig.client().await;
    first
        .send(
            "session.interaction.control",
            support::session_scope(SESSION),
            encode(
                "session.interaction.control",
                &steer(SESSION, &generation, SPOKEN),
            ),
        )
        .await;
    eventually(|| rig.instructions(SESSION) == 1).await;
    drop(first);
    eventually(|| {
        rig.verified(SESSION) == 1
            && rig.effects() == 1
            && rig.model.replies.lock().unwrap().is_empty()
    })
    .await;
    assert_eq!(
        rig.app.performed.lock().unwrap()[0]["action"]["positionPercent"],
        75
    );
    let message = rig.authority.status(SESSION)["task"]["anchor"]["messageID"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(message.starts_with("msg_live_"));
    assert_eq!(rig.stored(SESSION, &message).await, 1);
    let admitted = (
        rig.instructions(SESSION),
        rig.effects(),
        rig.planner_requests(),
    );
    assert_eq!(
        admitted,
        (1, 1, 2),
        "one instruction, one effect, two strict planner steps"
    );
    let observed = rig.app.revision.load(Ordering::SeqCst);

    for _ in 0..2 {
        let mut retry = rig.client().await;
        let outcome = rig
            .call(
                &mut retry,
                "session.interaction.control",
                SESSION,
                &steer(SESSION, &generation, SPOKEN),
            )
            .await;
        assert_eq!(typed(outcome).type_name, control);
        assert_eq!(
            rig.authority.status(SESSION)["task"]["anchor"]["messageID"],
            message.as_str()
        );
    }
    let mut changed = rig.client().await;
    let refused = rig
        .call(
            &mut changed,
            "session.interaction.control",
            SESSION,
            &steer(SESSION, &generation, CHANGED),
        )
        .await;
    assert!(matches!(refused, Outcome::Rejected(_)), "{refused:?}");
    assert_eq!(
        (
            rig.instructions(SESSION),
            rig.effects(),
            rig.planner_requests()
        ),
        admitted,
        "replays and a changed payload admit, plan and act on nothing"
    );
    assert_eq!(
        rig.app.revision.load(Ordering::SeqCst),
        observed,
        "a reconciled replay observes nothing"
    );
    assert_eq!(rig.stored(SESSION, &message).await, 1);

    rig.stop(SESSION, &generation).await;
    let mut stale = rig.client().await;
    let after_stop = rig
        .call(
            &mut stale,
            "session.interaction.control",
            SESSION,
            &steer(SESSION, &generation, SPOKEN),
        )
        .await;
    assert!(matches!(after_stop, Outcome::Rejected(_)), "{after_stop:?}");
    let regranted = rig.grant(SESSION).await;
    assert_ne!(regranted, generation);
    let mut stale = rig.client().await;
    let after_regrant = rig
        .call(
            &mut stale,
            "session.interaction.control",
            SESSION,
            &steer(SESSION, &generation, SPOKEN),
        )
        .await;
    assert!(
        matches!(after_regrant, Outcome::Rejected(_)),
        "{after_regrant:?}"
    );
    rig.stop(SESSION, &regranted).await;
    assert_eq!(
        (
            rig.instructions(SESSION),
            rig.effects(),
            rig.planner_requests()
        ),
        admitted,
        "a stale generation admits, plans and acts on nothing"
    );
    assert_eq!(rig.stored(SESSION, &message).await, 1);

    rig.plan();
    let other = rig.grant(OTHER_SESSION).await;
    let mut fresh = rig.client().await;
    let reused = rig
        .call(
            &mut fresh,
            "session.interaction.control",
            OTHER_SESSION,
            &steer(OTHER_SESSION, &other, OTHER_TEXT),
        )
        .await;
    assert_eq!(
        typed(reused).type_name,
        control,
        "the same key with other content is a fresh admission in another Session"
    );
    eventually(|| {
        rig.verified(OTHER_SESSION) == 1
            && rig.effects() == 2
            && rig.model.replies.lock().unwrap().is_empty()
    })
    .await;
    let other_message = rig.authority.status(OTHER_SESSION)["task"]["anchor"]["messageID"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(other_message.starts_with("msg_live_"));
    assert_ne!(other_message, message);
    assert_eq!(
        (
            rig.instructions(SESSION),
            rig.instructions(OTHER_SESSION),
            rig.effects(),
            rig.planner_requests()
        ),
        (1, 1, 2, 4)
    );
    assert_eq!(rig.stored(OTHER_SESSION, &other_message).await, 1);
    assert_eq!(rig.stored(OTHER_SESSION, &message).await, 0);
    assert_eq!(rig.stored(SESSION, &other_message).await, 0);
    assert_eq!(rig.stored(SESSION, &message).await, 1);
    rig.stop(OTHER_SESSION, &other).await;
    rig.finish().await;
}
