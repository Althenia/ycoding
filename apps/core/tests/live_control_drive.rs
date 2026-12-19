#[path = "live_control_support/mod.rs"]
mod support;

use see::sync as watch;
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use support::*;
use ycoding_core::platform::{
    computer::Future,
    interaction::{
        Authority, Capabilities, Control, Driver, Error, Native, Operation, Options, Source,
        planner::{Settings, Visual},
    },
};

const SESSION: &str = "ses_drive_fixture";
const TARGET: &str = "30000000-0000-4000-8000-000000000001";
const LEASE: &str = "30000000-0000-4000-8000-000000000002";
const CORRECTION: &str = "Actually, set it to half";
const FRAME_NANOS: u64 = 987_654_321_000;

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

struct Window {
    revision: AtomicU64,
    performed: Mutex<Vec<Value>>,
    frames: bool,
    sequence: AtomicU64,
    afters: Mutex<Vec<Option<u64>>>,
}
impl Driver for Window {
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
        Box::pin(async { Ok(json!({"shown":true})) })
    }
    fn frame(&self, input: Value, _: watch::Receiver<bool>) -> Future<'_, Result<Value, Error>> {
        assert_eq!(input["id"], LEASE);
        let frames = self.frames;
        let after = input["after"].as_u64();
        self.afters.lock().unwrap().push(after);
        let sequence = self.sequence.load(Ordering::SeqCst) + 1;
        let fresh = after.is_none_or(|after| sequence > after);
        if frames && fresh {
            self.sequence.store(sequence, Ordering::SeqCst);
        }
        Box::pin(async move {
            if !frames || !fresh {
                return Err(Error("unsupported"));
            }
            Ok(
                json!({"state":"ok","frame":{"sequence":sequence,"capturedAt":FRAME_NANOS,"capturedAtMs":now_ms(),"width":1,"height":1,"jpeg":PNG},"dropped":0,"pictureRequiredAfter":0}),
            )
        })
    }
    fn call(
        &self,
        operation: Operation,
        input: Value,
        _: watch::Receiver<bool>,
    ) -> Future<'_, Result<Value, Error>> {
        if operation == Operation::Perform {
            self.performed.lock().unwrap().push(input);
        }
        Box::pin(async move {
            Ok(match operation {
                Operation::Inventory => {
                    json!([{"kind":"macos-window","id":TARGET,"label":"Build Settings","bundleID":"app.example.buildsettings"}])
                }
                Operation::Attach => json!({"id":LEASE}),
                Operation::Observe => json!({
                    "revision": self.revision.fetch_add(1, Ordering::SeqCst),
                    "elements": [
                        {"id":GENERAL,"role":"AXButton","label":"General","actions":["press"],"editable":false},
                        {"id":SLIDER,"role":"AXSlider","label":"Parallel jobs","value":"4","actions":["drag","key"],"editable":false},
                        {"id":SAVE,"role":"AXButton","label":"Save","actions":["press"],"editable":false}
                    ]
                }),
                Operation::Perform => json!({"outcome":"applied"}),
                Operation::Resume => {
                    self.sequence.store(0, Ordering::SeqCst);
                    json!(true)
                }
                Operation::Run | Operation::Preview | Operation::Detach => Value::Null,
            })
        })
    }
}

fn drag(revision: u64) -> Vec<ycoding_schema::JsonValue> {
    let mut value = proposal("drag", Some(2), None);
    value["revision"] = json!(revision);
    text(&value.to_string())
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

async fn attended(authority: &Arc<Authority>, native: &Native) -> String {
    let pending = authority
        .request_control(SESSION, json!({"platform":"macos"}), Control::Attended)
        .unwrap();
    let candidate = native.pending()[0]["candidateID"]
        .as_str()
        .unwrap()
        .to_owned();
    native.inventory(&candidate).await;
    assert!(
        native
            .approve(json!({"candidateID":candidate,"sessionID":SESSION,"targetID":TARGET,"authorization":"native-proof"}))
            .await
    );
    pending["generation"].as_str().unwrap().to_owned()
}

#[compio::test]
async fn an_instruction_executes_through_the_authority_a_correction_cancels_and_stop_action_halts()
{
    let (first_started, first) = async_channel::bounded(1);
    let (release_first, first_held) = async_channel::bounded(1);
    let (second_started, second) = async_channel::bounded(1);
    let (release_second, second_held) = async_channel::bounded(1);
    let provider = Provider::with(vec![
        Reply::Frames(drag(7)),
        Reply::Held(first_started, first_held, drag(8)),
        Reply::Held(second_started, second_held, drag(8)),
    ]);
    let planner = Arc::new(planner(&provider, TEXT, Default::default()));
    let results = Arc::new(Mutex::new(Vec::<Value>::new()));
    let reported = results.clone();
    let authority = Authority::new(Options {
        planner: Arc::new(move |session| {
            assert_eq!(session, SESSION);
            let planner = planner.clone();
            Box::pin(async move { Some(planner) })
        }),
        command_result: Arc::new(move |session, result| {
            assert_eq!(session, SESSION);
            reported.lock().unwrap().push(result);
        }),
        ..Options::default()
    });
    let window = Arc::new(Window {
        revision: AtomicU64::new(7),
        performed: Mutex::new(vec![]),
        frames: false,
        sequence: AtomicU64::new(119),
        afters: Mutex::new(vec![]),
    });
    let native = authority.register("macos", window.clone()).unwrap();
    let generation = attended(&authority, &native).await;

    authority
        .steer(SESSION, &generation, TASK, Source::Typed)
        .unwrap();
    eventually(|| window.performed.lock().unwrap().len() == 1).await;
    let performed = window.performed.lock().unwrap()[0].clone();
    assert_eq!(
        performed["action"],
        json!({"platform":"macos","type":"drag","elementID":SLIDER,"positionPercent":75})
    );
    assert_eq!(performed["intent"], 2);
    assert_eq!(performed["revision"], 7);
    assert!(performed.get("capturedAt").is_none());
    first.recv().await.unwrap();

    authority
        .steer(SESSION, &generation, CORRECTION, Source::Spoken)
        .unwrap();
    second.recv().await.unwrap();
    authority.stop_action(SESSION, &generation);
    let cancelled = || {
        results
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r["outcome"] == "cancelled")
            .count()
    };
    eventually(|| cancelled() == 2).await;
    let _ = release_first.try_send(());
    let _ = release_second.try_send(());
    compio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(cancelled(), 2);

    let results = results.lock().unwrap().clone();
    assert_eq!(results[0]["outcome"], "executed", "{results:?}");
    assert_eq!(results[0]["result"], json!({"outcome":"applied"}));
    assert!(
        results[1..]
            .iter()
            .all(|r| r["outcome"] == "cancelled" || r["reason"] == "stale_intent"),
        "{results:?}"
    );
    assert_eq!(window.performed.lock().unwrap().len(), 1);
    assert!(provider.exhausted());
    assert_eq!(provider.bodies().len(), 3);
    assert!(ycoding_schema::stringify_json(&provider.bodies()[2]).contains(CORRECTION));
    assert_eq!(authority.status(SESSION)["state"], "active");
    authority.shutdown().await.unwrap();
}

#[compio::test]
async fn an_unreachable_planner_pauses_live_control_as_planner_offline_without_input() {
    let provider = Provider::with(vec![Reply::Offline]);
    let planner = Arc::new(planner(&provider, TEXT, Default::default()));
    let authority = Authority::new(Options {
        planner: Arc::new(move |_| {
            let planner = planner.clone();
            Box::pin(async move { Some(planner) })
        }),
        ..Options::default()
    });
    let window = Arc::new(Window {
        revision: AtomicU64::new(7),
        performed: Mutex::new(vec![]),
        frames: false,
        sequence: AtomicU64::new(119),
        afters: Mutex::new(vec![]),
    });
    let native = authority.register("macos", window.clone()).unwrap();
    let generation = attended(&authority, &native).await;
    authority
        .steer(SESSION, &generation, TASK, Source::Spoken)
        .unwrap();
    eventually(|| authority.status(SESSION)["state"] == "paused").await;
    let status = authority.status(SESSION);
    assert_eq!(status["reason"], "planner_offline", "{status}");
    assert_eq!(status["generation"], generation.as_str());
    assert!(window.performed.lock().unwrap().is_empty());
    assert!(provider.exhausted());
    authority.shutdown().await.unwrap();
}

#[compio::test]
async fn a_tool_perform_in_attended_mode_carries_the_capture_time_of_a_frame_after_the_last_action()
{
    let authority = Authority::new(Options {
        destinations: Arc::new(
            |_| json!({"planner":{"kind":"local","name":"session"},"visual":{"kind":"planner"}}),
        ),
        ..Options::default()
    });
    let window = Arc::new(Window {
        revision: AtomicU64::new(7),
        performed: Mutex::new(vec![]),
        frames: true,
        sequence: AtomicU64::new(119),
        afters: Mutex::new(vec![]),
    });
    let native = authority.register("macos", window.clone()).unwrap();
    let generation = attended(&authority, &native).await;
    let observation = authority.observe(SESSION, &generation).await.unwrap();
    let result = authority
        .perform(
            SESSION,
            &generation,
            observation["revision"].as_u64().unwrap(),
            "30000000-0000-4000-8000-000000000003",
            json!({"platform":"macos","type":"drag","elementID":SLIDER,"positionPercent":40}),
        )
        .await;
    assert_eq!(result, json!({"outcome":"applied"}));
    assert_eq!(
        window.performed.lock().unwrap()[0]["capturedAt"],
        FRAME_NANOS
    );
    authority.shutdown().await.unwrap();
}

#[compio::test]
async fn the_helper_frame_the_planner_saw_stamps_the_perform_with_its_capture_time() {
    let provider = Provider::with(vec![Reply::Frames(drag(7)), Reply::Offline]);
    let settings = Settings {
        visual: Visual::Planner,
        ..Settings::default()
    };
    let planner = Arc::new(planner(&provider, VISION, settings));
    let authority = Authority::new(Options {
        planner: Arc::new(move |_| {
            let planner = planner.clone();
            Box::pin(async move { Some(planner) })
        }),
        ..Options::default()
    });
    let window = Arc::new(Window {
        revision: AtomicU64::new(7),
        performed: Mutex::new(vec![]),
        frames: true,
        sequence: AtomicU64::new(119),
        afters: Mutex::new(vec![]),
    });
    let native = authority.register("macos", window.clone()).unwrap();
    let generation = attended(&authority, &native).await;
    authority
        .steer(SESSION, &generation, TASK, Source::Typed)
        .unwrap();
    eventually(|| window.performed.lock().unwrap().len() == 1).await;
    assert_eq!(
        window.performed.lock().unwrap()[0]["capturedAt"],
        FRAME_NANOS
    );
    authority.shutdown().await.unwrap();
}

#[compio::test]
async fn resuming_on_a_restarted_frame_stream_reads_from_the_start_and_plans_on_the_fresh_picture()
{
    let (held_started, held) = async_channel::bounded(1);
    let (_release, held_open) = async_channel::bounded::<()>(1);
    let provider = Provider::with(vec![
        Reply::Frames(drag(7)),
        Reply::Held(held_started, held_open, drag(8)),
        Reply::Offline,
    ]);
    let settings = Settings {
        visual: Visual::Planner,
        ..Settings::default()
    };
    let planner = Arc::new(planner(&provider, VISION, settings));
    let authority = Authority::new(Options {
        planner: Arc::new(move |_| {
            let planner = planner.clone();
            Box::pin(async move { Some(planner) })
        }),
        ..Options::default()
    });
    let window = Arc::new(Window {
        revision: AtomicU64::new(7),
        performed: Mutex::new(vec![]),
        frames: true,
        sequence: AtomicU64::new(119),
        afters: Mutex::new(vec![]),
    });
    let native = authority.register("macos", window.clone()).unwrap();
    let generation = attended(&authority, &native).await;
    authority
        .steer(SESSION, &generation, TASK, Source::Typed)
        .unwrap();
    held.recv().await.unwrap();
    assert!(authority.pause(SESSION, &generation, "user_takeover"));
    let before = window.afters.lock().unwrap().len();
    assert!(authority.resume(SESSION, &generation).await);
    eventually(|| provider.bodies().len() == 3).await;
    let afters = window.afters.lock().unwrap().clone();
    assert_eq!(afters[before], None, "{afters:?}");
    let body = ycoding_schema::stringify_json(&provider.bodies()[2]);
    assert!(body.contains("frame-1"), "{body}");
    assert!(!body.contains("frame-12"));
    authority.shutdown().await.unwrap();
}
