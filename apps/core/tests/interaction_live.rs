use maitake_sync::WaitQueue;
use see::sync as watch;
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use ycoding_core::platform::{
    computer::Future,
    interaction::{
        Authority, Capabilities, Control, Driver, Error, Fence, Native, Operation, Options, Source,
        macos,
    },
};

const SESSION: &str = "ses_live_fixture";
const TARGET: &str = "20000000-0000-4000-8000-000000000001";
const LEASE: &str = "20000000-0000-4000-8000-000000000002";
const SLIDER: &str = "20000000-0000-4000-8000-000000000003";
const CALL: &str = "20000000-0000-4000-8000-000000000004";
const SECOND_CALL: &str = "20000000-0000-4000-8000-000000000005";
const CALL_C: &str = "20000000-0000-4000-8000-000000000006";
const CALL_D: &str = "20000000-0000-4000-8000-000000000007";
const CALL_E: &str = "20000000-0000-4000-8000-000000000008";

#[derive(Debug, Clone, PartialEq)]
enum Event {
    Call(Operation, Value),
    Fence(String, Fence),
    Present(Value),
    Frame(Value),
}

struct Helper {
    platform: &'static str,
    live: bool,
    revision: AtomicU64,
    value: Mutex<String>,
    events: Mutex<Vec<Event>>,
    result: Mutex<Value>,
    hold: AtomicBool,
    entered: WaitQueue,
    release: WaitQueue,
    status_at_detach: Mutex<Option<Value>>,
    authority: Mutex<Option<std::sync::Weak<Authority>>>,
}
impl Helper {
    fn new(live: bool) -> Arc<Self> {
        Self::on("macos", live)
    }
    fn on(platform: &'static str, live: bool) -> Arc<Self> {
        Arc::new(Self {
            platform,
            live,
            revision: AtomicU64::new(0),
            value: Mutex::new("4".into()),
            events: Mutex::new(vec![]),
            result: Mutex::new(json!({"outcome":"applied"})),
            hold: AtomicBool::new(false),
            entered: WaitQueue::new(),
            release: WaitQueue::new(),
            status_at_detach: Mutex::new(None),
            authority: Mutex::new(None),
        })
    }
    fn count(&self, operation: Operation) -> usize {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| matches!(e, Event::Call(op, _) if *op == operation))
            .count()
    }
    fn presented(&self) -> Vec<Value> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                Event::Present(input) => Some(input["overlay"].clone()),
                _ => None,
            })
            .collect()
    }
    fn last_input(&self, operation: Operation) -> Value {
        self.events
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|e| match e {
                Event::Call(op, input) if *op == operation => Some(input.clone()),
                _ => None,
            })
            .unwrap()
    }
}
impl Driver for Helper {
    fn platform(&self) -> &'static str {
        self.platform
    }
    fn capabilities(&self) -> Capabilities {
        if self.live {
            Capabilities {
                attended: true,
                show_me: true,
                overlay: true,
                ..Capabilities::default()
            }
        } else {
            Capabilities::default()
        }
    }
    fn fence(&self, lease: &str, fence: Fence) {
        self.events
            .lock()
            .unwrap()
            .push(Event::Fence(lease.into(), fence));
    }
    fn present(&self, input: Value, _: watch::Receiver<bool>) -> Future<'_, Result<Value, Error>> {
        self.events.lock().unwrap().push(Event::Present(input));
        Box::pin(async { Ok(json!({"shown":true})) })
    }
    fn frame(&self, input: Value, _: watch::Receiver<bool>) -> Future<'_, Result<Value, Error>> {
        self.events.lock().unwrap().push(Event::Frame(input));
        Box::pin(async {
            if self.hold.load(Ordering::SeqCst) {
                self.entered.wake_all();
                let _ = self.release.wait().await;
            }
            Ok(
                json!({"frame":{"sequence":3,"capturedAt":777_000,"capturedAtMs":now_ms(),"width":4,"height":4,"jpeg":"AAAA"},"dropped":0,"pictureRequiredAfter":1}),
            )
        })
    }
    fn call(
        &self,
        op: Operation,
        input: Value,
        _: watch::Receiver<bool>,
    ) -> Future<'_, Result<Value, Error>> {
        self.events
            .lock()
            .unwrap()
            .push(Event::Call(op, input.clone()));
        if op == Operation::Detach {
            let authority = self.authority.lock().unwrap().clone();
            *self.status_at_detach.lock().unwrap() = authority
                .and_then(|a| a.upgrade())
                .map(|a| a.status(SESSION));
        }
        Box::pin(async move {
            Ok(match op {
                Operation::Inventory => {
                    json!([{"kind":"macos-window","id":TARGET,"label":"Build Settings","bundleID":"app.example.buildsettings"}])
                }
                Operation::Attach => json!({"id":LEASE}),
                Operation::Observe => {
                    json!({"revision":self.revision.fetch_add(1,Ordering::SeqCst)+1,"elements":[{"id":SLIDER,"role":"AXSlider","label":"Parallel jobs","value":self.value.lock().unwrap().clone(),"actions":["drag"],"editable":true}]})
                }
                Operation::Perform => {
                    if self.hold.load(Ordering::SeqCst) {
                        self.entered.wake_all();
                        let _ = self.release.wait().await;
                    }
                    *self.value.lock().unwrap() = "8".into();
                    self.result.lock().unwrap().clone()
                }
                Operation::Resume => json!(true),
                Operation::Run | Operation::Preview | Operation::Detach => Value::Null,
            })
        })
    }
}

struct Live {
    authority: Arc<Authority>,
    native: Native,
    helper: Arc<Helper>,
    facts: Arc<Mutex<Vec<Value>>>,
    results: Arc<Mutex<Vec<Value>>>,
    shortcuts: Arc<AtomicU64>,
}
fn live(capable: bool) -> Live {
    live_with(capable, Options::default())
}
fn live_with(capable: bool, base: Options) -> Live {
    let facts = Arc::new(Mutex::new(vec![]));
    let sink = facts.clone();
    let results = Arc::new(Mutex::new(vec![]));
    let reported = results.clone();
    let shortcuts = Arc::new(AtomicU64::new(0));
    let pressed = shortcuts.clone();
    let authority = Authority::new(Options {
        record: Arc::new(move |session, fact| {
            assert_eq!(session, SESSION);
            sink.lock().unwrap().push(fact);
        }),
        command_result: Arc::new(move |session, result| {
            assert_eq!(session, SESSION);
            reported.lock().unwrap().push(result);
        }),
        shortcut: Arc::new(move || {
            pressed.fetch_add(1, Ordering::SeqCst);
        }),
        ..base
    });
    let helper = Helper::new(capable);
    *helper.authority.lock().unwrap() = Some(Arc::downgrade(&authority));
    let native = authority.register("macos", helper.clone()).unwrap();
    Live {
        authority,
        native,
        helper,
        facts,
        results,
        shortcuts,
    }
}
async fn grant(live: &Live, control: Control) -> String {
    let pending = live
        .authority
        .request_control(SESSION, json!({"platform":"macos"}), control)
        .unwrap();
    assert_eq!(pending["state"], "pending", "{pending}");
    let candidate = live.native.pending()[0].clone();
    let id = candidate["candidateID"].as_str().unwrap();
    assert_eq!(live.native.inventory(id).await.len(), 1);
    assert!(
        live.native
            .approve(json!({"candidateID":id,"sessionID":SESSION,"targetID":TARGET,"authorization":"native-proof"}))
            .await
    );
    pending["generation"].as_str().unwrap().to_owned()
}
fn drag(percent: u64) -> Value {
    json!({"platform":"macos","type":"drag","elementID":SLIDER,"positionPercent":percent})
}
fn kinds(facts: &Mutex<Vec<Value>>) -> Vec<String> {
    facts
        .lock()
        .unwrap()
        .iter()
        .map(|f| f["kind"].as_str().unwrap().to_owned())
        .collect()
}

#[compio::test]
async fn an_older_peer_refuses_attended_control_as_unsupported_without_a_candidate() {
    let live = live(false);
    for control in [Control::Attended, Control::ShowMe] {
        assert_eq!(
            live.authority
                .request_control(SESSION, json!({"platform":"macos"}), control)
                .unwrap(),
            json!({"state":"unavailable","reason":"unsupported"})
        );
    }
    assert!(live.native.pending().is_empty());
    assert!(live.helper.events.lock().unwrap().is_empty());
    let generation = grant(&live, Control::Background).await;
    assert_eq!(live.authority.status(SESSION)["state"], "active");
    assert!(live.authority.status(SESSION).get("control").is_none());
    assert!(
        live.helper
            .last_input(Operation::Attach)
            .get("control")
            .is_none()
    );
    assert!(
        live.helper
            .last_input(Operation::Attach)
            .get("pointerSpeed")
            .is_none()
    );
    assert!(live.authority.stop(SESSION, &generation));
    live.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn a_background_grant_is_never_upgraded_to_attended() {
    let live = live(true);
    let generation = grant(&live, Control::Background).await;
    let status = live
        .authority
        .request_control(SESSION, json!({"platform":"macos"}), Control::Attended)
        .unwrap();
    assert_eq!(status["generation"], generation.as_str());
    assert!(status.get("control").is_none());
    assert!(live.authority.status(SESSION).get("control").is_none());
    assert!(live.native.pending().is_empty());
    assert_eq!(live.helper.count(Operation::Attach), 1);
    live.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn a_correction_rejects_the_stale_proposal_before_any_dispatch() {
    let live = live(true);
    let generation = grant(&live, Control::Attended).await;
    assert_eq!(live.authority.status(SESSION)["control"], "attended");
    assert_eq!(
        live.helper.last_input(Operation::Attach)["control"],
        "attended"
    );
    let status = live
        .authority
        .steer(
            SESSION,
            &generation,
            "Find the parallel jobs slider",
            Source::Spoken,
        )
        .unwrap();
    assert_eq!(status["task"]["intent"], 2);
    let mut planner = live.authority.intent(SESSION).unwrap();
    let observed = live.authority.observe(SESSION, &generation).await.unwrap();
    assert_eq!(observed["intent"], 2);
    let revision = observed["revision"].as_u64().unwrap();

    live.authority
        .steer(
            SESSION,
            &generation,
            "Actually, just show me where it is",
            Source::Typed,
        )
        .unwrap();
    assert!(planner.has_changed().unwrap());
    assert_eq!(*planner.borrow_and_update(), 3);
    assert!(
        live.helper
            .events
            .lock()
            .unwrap()
            .contains(&Event::Fence(LEASE.into(), Fence::Intent(3)))
    );
    assert_eq!(
        live.authority
            .propose(
                SESSION,
                &generation,
                revision,
                CALL,
                drag(80),
                Some(2),
                None
            )
            .await,
        json!({"outcome":"refused","reason":"stale"})
    );
    let fresh = live.authority.observe(SESSION, &generation).await.unwrap()["revision"]
        .as_u64()
        .unwrap();
    assert_eq!(
        live.authority
            .propose(SESSION, &generation, fresh, CALL, drag(80), Some(2), None)
            .await,
        json!({"outcome":"refused","reason":"stale"})
    );
    assert_eq!(live.helper.count(Operation::Perform), 0);
    assert_eq!(kinds(&live.facts), ["instruction", "correction"]);
    assert_eq!(live.facts.lock().unwrap()[1]["source"], "typed");
    live.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn a_duplicate_proposal_dispatches_once_and_success_needs_the_observed_postcondition() {
    let live = live(true);
    let generation = grant(&live, Control::Attended).await;
    live.authority
        .steer(
            SESSION,
            &generation,
            "Set parallel jobs to eight",
            Source::Typed,
        )
        .unwrap();
    let revision = live.authority.observe(SESSION, &generation).await.unwrap()["revision"]
        .as_u64()
        .unwrap();
    let expect = json!({"elementID":SLIDER,"value":"8"});
    assert_eq!(
        live.authority
            .propose(
                SESSION,
                &generation,
                revision,
                CALL,
                drag(80),
                Some(2),
                Some(expect.clone())
            )
            .await,
        json!({"outcome":"applied"})
    );
    assert_eq!(live.helper.last_input(Operation::Perform)["intent"], 2);
    assert_eq!(
        live.authority.status(SESSION)["task"]["outcome"],
        "dispatched"
    );
    assert_eq!(live.authority.status(SESSION)["task"]["step"], "drag 80%");
    assert_eq!(
        live.authority
            .propose(
                SESSION,
                &generation,
                revision,
                CALL,
                drag(80),
                Some(2),
                Some(expect)
            )
            .await,
        json!({"outcome":"refused","reason":"stale"})
    );
    assert_eq!(live.helper.count(Operation::Perform), 1);
    let observed = live.authority.observe(SESSION, &generation).await.unwrap();
    assert_eq!(observed["postcondition"], "verified");
    assert_eq!(
        live.authority.status(SESSION)["task"]["outcome"],
        "verified"
    );

    let revision = observed["revision"].as_u64().unwrap();
    live.authority
        .propose(
            SESSION,
            &generation,
            revision,
            SECOND_CALL,
            drag(10),
            Some(2),
            Some(json!({"elementID":SLIDER,"value":"1"})),
        )
        .await;
    assert_eq!(
        live.authority.observe(SESSION, &generation).await.unwrap()["postcondition"],
        "unverified"
    );
    assert_eq!(
        live.authority.status(SESSION)["task"]["outcome"],
        "unverified"
    );
    let outcomes = live
        .facts
        .lock()
        .unwrap()
        .iter()
        .filter(|f| f["kind"] == "outcome")
        .map(|f| f["outcome"].clone())
        .collect::<Vec<_>>();
    assert_eq!(outcomes, [json!("verified"), json!("unverified")]);
    live.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn a_correction_withdraws_a_pending_confirmation_so_stale_consent_is_rejected() {
    let live = live(true);
    let generation = grant(&live, Control::Attended).await;
    let revision = live.authority.observe(SESSION, &generation).await.unwrap()["revision"]
        .as_u64()
        .unwrap();
    assert_eq!(
        live.authority
            .confirmation(SESSION, &generation, revision, drag(80))
            .unwrap(),
        None
    );
    let candidate = live.native.pending()[0].clone();
    let id = candidate["candidateID"].as_str().unwrap().to_owned();
    assert_eq!(live.native.inventory(&id).await.len(), 1);
    assert_eq!(
        live.authority.status(SESSION)["task"]["pendingDecisions"],
        1
    );
    live.authority
        .steer(SESSION, &generation, "Do not change it", Source::Spoken)
        .unwrap();
    assert!(
        !live
            .native
            .approve(json!({"candidateID":id,"sessionID":SESSION,"targetID":TARGET,"authorization":"native-proof"}))
            .await
    );
    assert_eq!(
        live.authority.status(SESSION)["task"]["pendingDecisions"],
        0
    );
    assert_eq!(
        live.authority
            .propose(SESSION, &generation, revision, CALL, drag(80), None, None)
            .await,
        json!({"outcome":"refused","reason":"stale"})
    );
    assert_eq!(live.helper.count(Operation::Perform), 0);
    live.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn a_changed_target_or_revoked_scope_refuses_without_dispatch() {
    let live = live(true);
    let generation = grant(&live, Control::Attended).await;
    let revision = live.authority.observe(SESSION, &generation).await.unwrap()["revision"]
        .as_u64()
        .unwrap();
    live.helper.revision.store(0, Ordering::SeqCst);
    assert!(live.authority.observe(SESSION, &generation).await.is_err());
    assert_eq!(live.authority.status(SESSION)["reason"], "target_lost");
    assert_eq!(
        live.authority
            .propose(SESSION, &generation, revision, CALL, drag(80), None, None)
            .await,
        json!({"outcome":"refused","reason":"stale"})
    );
    live.authority.drain().await.unwrap();

    let generation = grant(&live, Control::Attended).await;
    let revision = live.authority.observe(SESSION, &generation).await.unwrap()["revision"]
        .as_u64()
        .unwrap();
    live.authority.revoke(SESSION);
    assert_eq!(
        live.authority
            .propose(SESSION, &generation, revision, CALL, drag(80), None, None)
            .await,
        json!({"outcome":"refused","reason":"stale"})
    );
    assert_eq!(
        live.authority
            .highlight(
                SESSION,
                &generation,
                revision,
                json!({"kind":"spotlight","elementID":SLIDER})
            )
            .await["outcome"],
        "refused"
    );
    assert_eq!(live.helper.count(Operation::Perform), 0);
    assert_eq!(live.helper.count(Operation::Attach), 2);
    let reasons = live
        .facts
        .lock()
        .unwrap()
        .iter()
        .map(|f| (f["kind"].clone(), f["reason"].clone()))
        .collect::<Vec<_>>();
    assert_eq!(
        reasons,
        [
            (json!("termination"), json!("target_lost")),
            (json!("termination"), json!("permission"))
        ]
    );
    live.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn stop_during_a_gesture_blocks_input_first_and_retires_before_cleanup() {
    let live = live(true);
    let generation = grant(&live, Control::Attended).await;
    let revision = live.authority.observe(SESSION, &generation).await.unwrap()["revision"]
        .as_u64()
        .unwrap();
    live.helper.hold.store(true, Ordering::SeqCst);
    let authority = live.authority.clone();
    let gesture_generation = generation.clone();
    let gesture = ycoding_core::exec::spawn(async move {
        authority
            .propose(
                SESSION,
                &gesture_generation,
                revision,
                CALL,
                drag(80),
                None,
                None,
            )
            .await
    });
    let _ = live.helper.entered.wait().await;
    let planner = live.authority.intent(SESSION).unwrap();
    assert!(live.authority.stop(SESSION, &generation));
    assert_eq!(live.authority.status(SESSION)["state"], "stopped");
    assert!(planner.has_changed().unwrap());
    let block = live
        .helper
        .events
        .lock()
        .unwrap()
        .iter()
        .position(|e| *e == Event::Fence(LEASE.into(), Fence::Block))
        .expect("input blocked at the helper");
    assert_eq!(gesture.await.unwrap(), json!({"outcome":"uncertain"}));
    live.helper.release.wake_all();
    live.authority.drain().await.unwrap();
    let detach = live
        .helper
        .events
        .lock()
        .unwrap()
        .iter()
        .position(|e| matches!(e, Event::Call(Operation::Detach, _)))
        .unwrap();
    assert!(block < detach);
    assert_eq!(
        live.helper
            .status_at_detach
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()["state"],
        "stopped"
    );
    live.helper.hold.store(false, Ordering::SeqCst);
    assert_eq!(
        live.authority
            .propose(
                SESSION,
                &generation,
                revision,
                SECOND_CALL,
                drag(10),
                None,
                None
            )
            .await["outcome"],
        "refused"
    );
    assert_eq!(live.helper.count(Operation::Perform), 1);
    let facts = live
        .facts
        .lock()
        .unwrap()
        .iter()
        .map(|f| (f["kind"].clone(), f["scope"].clone(), f["outcome"].clone()))
        .collect::<Vec<_>>();
    assert_eq!(
        facts,
        [
            (json!("termination"), json!("control"), Value::Null),
            (json!("outcome"), Value::Null, json!("uncertain"))
        ]
    );
    live.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn stop_action_cancels_only_the_task_and_keeps_the_grant() {
    let live = live(true);
    let generation = grant(&live, Control::Attended).await;
    live.authority
        .steer(SESSION, &generation, "Show the jobs slider", Source::Typed)
        .unwrap();
    let revision = live.authority.observe(SESSION, &generation).await.unwrap()["revision"]
        .as_u64()
        .unwrap();
    let status = live.authority.stop_action(SESSION, &generation);
    assert_eq!(status["state"], "active");
    assert_eq!(status["task"]["intent"], 3);
    assert_eq!(
        live.authority
            .propose(SESSION, &generation, revision, CALL, drag(80), None, None)
            .await["reason"],
        "stale"
    );
    assert_eq!(live.helper.count(Operation::Perform), 0);
    let facts = live.facts.lock().unwrap().clone();
    assert_eq!(facts.last().unwrap()["scope"], "action");
    live.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn takeover_pauses_without_the_planner_and_resume_needs_a_fresh_observation() {
    let live = live(true);
    let generation = grant(&live, Control::Attended).await;
    let revision = live.authority.observe(SESSION, &generation).await.unwrap()["revision"]
        .as_u64()
        .unwrap();
    let planner = live.authority.intent(SESSION).unwrap();
    assert!(live.native.pause(LEASE, "user_takeover"));
    assert!(planner.has_changed().unwrap());
    let status = live.authority.status(SESSION);
    assert_eq!(status["state"], "paused");
    assert_eq!(status["reason"], "user_takeover");
    assert_eq!(
        live.authority
            .propose(SESSION, &generation, revision, CALL, drag(80), None, None)
            .await,
        json!({"outcome":"paused","reason":"user_takeover"})
    );
    assert!(live.authority.resume(SESSION, &generation).await);
    assert_eq!(
        live.authority
            .propose(SESSION, &generation, revision, CALL, drag(80), None, None)
            .await,
        json!({"outcome":"refused","reason":"stale"})
    );
    assert_eq!(live.helper.count(Operation::Perform), 0);
    assert!(
        live.authority
            .pause(SESSION, &generation, "planner_offline")
    );
    assert_eq!(live.authority.status(SESSION)["reason"], "planner_offline");
    assert!(!live.authority.pause(SESSION, &generation, "anything"));
    assert_eq!(kinds(&live.facts), ["pause", "pause"]);
    live.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn a_helper_crash_revokes_and_a_reconnected_helper_never_replays() {
    let live = live(true);
    let generation = grant(&live, Control::Attended).await;
    let revision = live.authority.observe(SESSION, &generation).await.unwrap()["revision"]
        .as_u64()
        .unwrap();
    live.native.disconnect();
    assert_eq!(live.authority.status(SESSION)["reason"], "disconnected");
    let replacement = Helper::new(true);
    let _native = live
        .authority
        .register("macos", replacement.clone())
        .unwrap();
    assert_eq!(
        live.authority
            .propose(SESSION, &generation, revision, CALL, drag(80), None, None)
            .await["outcome"],
        "refused"
    );
    assert!(!live.authority.resume(SESSION, &generation).await);
    assert!(
        live.authority
            .steer(SESSION, &generation, "continue", Source::Typed)
            .is_err()
    );
    assert!(replacement.events.lock().unwrap().is_empty());
    live.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn show_me_highlights_bound_to_the_observation_and_never_dispatches_input() {
    let live = live(true);
    let generation = grant(&live, Control::ShowMe).await;
    assert_eq!(live.authority.status(SESSION)["control"], "show_me");
    let revision = live.authority.observe(SESSION, &generation).await.unwrap()["revision"]
        .as_u64()
        .unwrap();
    assert_eq!(
        live.authority
            .propose(SESSION, &generation, revision, CALL, drag(80), None, None)
            .await,
        json!({"outcome":"refused","reason":"policy"})
    );
    assert!(
        live.authority
            .confirmation(SESSION, &generation, revision, drag(80))
            .is_err()
    );
    let overlay = json!({"kind":"spotlight","elementID":SLIDER,"label":"Parallel jobs"});
    assert_eq!(
        live.authority
            .highlight(SESSION, &generation, revision + 1, overlay.clone())
            .await,
        json!({"outcome":"refused","reason":"stale"})
    );
    assert_eq!(
        live.authority
            .highlight(
                SESSION,
                &generation,
                revision,
                json!({"kind":"spotlight","elementID":CALL})
            )
            .await,
        json!({"outcome":"refused","reason":"policy"})
    );
    assert_eq!(
        live.authority
            .highlight(SESSION, &generation, revision, overlay.clone())
            .await,
        json!({"outcome":"shown"})
    );
    let presented = live
        .helper
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            Event::Present(input) => Some(input.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        presented,
        [json!({"id":LEASE,"revision":revision,"overlay":overlay})]
    );
    assert_eq!(live.helper.count(Operation::Perform), 0);
    assert_eq!(live.authority.status(SESSION)["task"]["step"], "highlight");
    live.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn show_me_draws_bounded_normalized_strokes_and_refuses_malformed_geometry() {
    let live = live(true);
    let generation = grant(&live, Control::ShowMe).await;
    let revision = live.authority.observe(SESSION, &generation).await.unwrap()["revision"]
        .as_u64()
        .unwrap();
    let stroke = json!({"kind":"freehand","points":[{"x":0.1,"y":0.2},{"x":0.5,"y":0.25},{"x":0.9,"y":0.8}],"id":"ring-1","expiresMs":4000});
    for refused in [
        json!({"kind":"freehand"}),
        json!({"kind":"freehand","points":[{"x":0.1,"y":0.2}]}),
        json!({"kind":"freehand","points":[{"x":1.5,"y":0.2},{"x":0.5,"y":0.5}]}),
        json!({"kind":"freehand","points":[{"x":-0.1,"y":0.2},{"x":0.5,"y":0.5}]}),
        json!({"kind":"freehand","points":[{"x":0.1,"y":0.2,"z":1},{"x":0.5,"y":0.5}]}),
        json!({"kind":"freehand","points":[{"x":"0.1","y":0.2},{"x":0.5,"y":0.5}]}),
        json!({"kind":"freehand","points":vec![json!({"x":0.5,"y":0.5}); 257]}),
        json!({"kind":"rectangle","points":[{"x":0.1,"y":0.2}]}),
        json!({"kind":"pointer","points":[{"x":0.1,"y":0.2},{"x":0.5,"y":0.5}]}),
        json!({"kind":"label","label":"Here","points":[]}),
        json!({"kind":"spotlight","points":[{"x":0.1,"y":0.2},{"x":0.5,"y":0.5}]}),
        json!({"kind":"label","label":"Here"}),
        json!({"kind":"clear","points":[{"x":0.1,"y":0.2},{"x":0.5,"y":0.5}]}),
        json!({"kind":"freehand","points":[{"x":0.1,"y":0.2},{"x":0.5,"y":0.5}],"expiresMs":100}),
        json!({"kind":"freehand","points":[{"x":0.1,"y":0.2},{"x":0.5,"y":0.5}],"expiresMs":30001}),
        json!({"kind":"freehand","points":[{"x":0.1,"y":0.2},{"x":0.5,"y":0.5}],"id":"bad id"}),
        json!({"kind":"freehand","points":[{"x":0.1,"y":0.2},{"x":0.5,"y":0.5}],"id":"x".repeat(65)}),
        json!({"kind":"circle"}),
        json!({"kind":"underline"}),
    ] {
        assert_eq!(
            live.authority
                .highlight(SESSION, &generation, revision, refused.clone())
                .await,
            json!({"outcome":"refused","reason":"policy"}),
            "{refused}"
        );
    }
    let ring = json!({"kind":"circle","elementID":SLIDER,"id":"ring-2"});
    let underline = json!({"kind":"underline","elementID":SLIDER,"label":"Set the limit"});
    let two = json!([{"x":0.2,"y":0.3},{"x":0.6,"y":0.4}]);
    let planned = [
        json!({"kind":"arrow","points":two}),
        json!({"kind":"rectangle","points":two}),
        json!({"kind":"circle","points":two,"label":"Set the limit"}),
        json!({"kind":"underline","points":two}),
        json!({"kind":"pointer","points":[{"x":0.2,"y":0.3}]}),
        json!({"kind":"label","label":"Here","points":[{"x":0.2,"y":0.3}]}),
        json!({"kind":"rectangle","elementID":SLIDER,"points":two}),
    ];
    let clear = json!({"kind":"clear","id":"ring-1"});
    let accepted_all = [stroke.clone(), ring, underline]
        .into_iter()
        .chain(planned)
        .chain([clear])
        .collect::<Vec<_>>();
    for accepted in accepted_all.clone() {
        assert_eq!(
            live.authority
                .highlight(SESSION, &generation, revision, accepted.clone())
                .await,
            json!({"outcome":"shown"}),
            "{accepted}"
        );
    }
    let presented = live
        .helper
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            Event::Present(input) => Some(input["overlay"].clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(presented, accepted_all);
    assert_eq!(live.helper.count(Operation::Perform), 0);
    live.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn live_facts_carry_no_typed_text_and_background_grants_record_nothing() {
    let live = live(true);
    let generation = grant(&live, Control::Background).await;
    let revision = live.authority.observe(SESSION, &generation).await.unwrap()["revision"]
        .as_u64()
        .unwrap();
    live.authority
        .propose(SESSION, &generation, revision, CALL, drag(80), None, None)
        .await;
    assert!(live.authority.stop(SESSION, &generation));
    assert!(live.facts.lock().unwrap().is_empty());

    let live = self::live(true);
    let generation = grant(&live, Control::Attended).await;
    live.authority
        .steer(
            SESSION,
            &generation,
            "type my secret hunter2",
            Source::Typed,
        )
        .unwrap();
    let revision = live.authority.observe(SESSION, &generation).await.unwrap()["revision"]
        .as_u64()
        .unwrap();
    live.authority
        .propose(
            SESSION,
            &generation,
            revision,
            CALL,
            json!({"platform":"macos","type":"setValue","elementID":SLIDER,"text":"hunter2"}),
            None,
            None,
        )
        .await;
    assert!(live.authority.stop(SESSION, &generation));
    let facts = serde_json::to_string(&*live.facts.lock().unwrap()).unwrap();
    assert!(!facts.contains("hunter2"), "{facts}");
    assert_eq!(
        kinds(&live.facts),
        ["instruction", "outcome", "termination"]
    );
    live.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn every_chrome_offer_is_routine_and_names_its_control_mode() {
    let authority = Authority::new(Options::default());
    let native = authority
        .register("chrome", Helper::on("chrome", true))
        .unwrap();
    for (control, expected) in [
        (Control::Background, Value::Null),
        (Control::Attended, json!("attended")),
    ] {
        let status = authority
            .request_control(SESSION, json!({"platform":"chrome"}), control)
            .unwrap();
        let offer = native.pending()[0].clone();
        assert_eq!(offer["routineAllowed"], true, "{offer}");
        assert_eq!(offer["control"], expected, "{offer}");
        assert!(authority.stop(SESSION, status["generation"].as_str().unwrap()));
    }
    authority.shutdown().await.unwrap();
}

#[compio::test]
async fn a_macos_offer_names_its_control_mode_and_voice_is_ephemeral_task_state() {
    let live = live(true);
    let pending = live
        .authority
        .request_control(SESSION, json!({"platform":"macos"}), Control::Attended)
        .unwrap();
    let candidate = live.native.pending()[0].clone();
    assert_eq!(candidate["control"], "attended");
    assert!(!live.native.voice(LEASE, true));
    let id = candidate["candidateID"].as_str().unwrap();
    live.native.inventory(id).await;
    assert!(
        live.native
            .approve(json!({"candidateID":id,"sessionID":SESSION,"targetID":TARGET,"authorization":"native-proof"}))
            .await
    );
    let generation = pending["generation"].as_str().unwrap();
    assert!(
        live.authority.status(SESSION)["task"]
            .get("voice")
            .is_none()
    );
    let recorded = live.facts.lock().unwrap().len();
    assert!(live.native.voice(LEASE, true));
    assert_eq!(live.authority.status(SESSION)["task"]["voice"], "requested");
    assert!(live.native.voice(LEASE, false));
    assert_eq!(live.authority.status(SESSION)["task"]["voice"], "off");
    assert_eq!(live.facts.lock().unwrap().len(), recorded);
    assert!(live.authority.stop(SESSION, generation));
    assert!(!live.native.voice(LEASE, true));
    live.authority.shutdown().await.unwrap();
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}
async fn observed(live: &Live, generation: &str) -> u64 {
    live.authority.observe(SESSION, generation).await.unwrap()["revision"]
        .as_u64()
        .unwrap()
}
fn update(op: &str, id: &str, intent: u64, frame: u64, revision: u64, action: Value) -> Value {
    json!({"op":op,"commandID":id,"intent":intent,"capturedAt":frame,"revision":revision,"action":action})
}
fn skipped(id: &str, reason: &str) -> Value {
    json!({"commandID":id,"outcome":"skipped","reason":reason,"message":"Skipped command: stale input context."})
}
fn clear(id: &str) -> Value {
    json!({"kind":"clear","commandID":id})
}

#[compio::test]
async fn a_streamed_command_previews_on_begin_and_delta_and_executes_only_on_ready() {
    let live = live(true);
    let generation = grant(&live, Control::Attended).await;
    let revision = observed(&live, &generation).await;
    let frame = now_ms();
    let command = |op: &str, action: Value| {
        live.authority.command(
            SESSION,
            &generation,
            update(op, CALL, 1, frame, revision, action),
        )
    };
    assert_eq!(
        command("begin", drag(40)).await,
        json!({"state":"previewing"})
    );
    assert_eq!(
        command("delta", drag(60)).await,
        json!({"state":"previewing"})
    );
    assert_eq!(live.helper.count(Operation::Perform), 0);
    assert_eq!(
        live.helper.presented(),
        [
            json!({"kind":"pointer","elementID":SLIDER,"commandID":CALL}),
            json!({"kind":"pointer","elementID":SLIDER,"commandID":CALL})
        ]
    );
    let ready = live
        .authority
        .command(
            SESSION,
            &generation,
            json!({"op":"ready","commandID":CALL,"intent":1,"capturedAt":frame}),
        )
        .await;
    assert_eq!(
        ready,
        json!({"commandID":CALL,"outcome":"executed","result":{"outcome":"applied"}})
    );
    assert_eq!(live.helper.count(Operation::Perform), 1);
    assert_eq!(
        live.helper.last_input(Operation::Perform)["action"],
        drag(60)
    );
    assert_eq!(live.helper.last_input(Operation::Perform)["callID"], CALL);
    assert_eq!(*live.results.lock().unwrap(), [ready]);
    live.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn ready_is_skipped_when_its_frame_predates_user_input_or_the_last_action_or_input_is_live() {
    let live = live(true);
    let generation = grant(&live, Control::Attended).await;
    let base = now_ms() - 60_000;
    let revision = observed(&live, &generation).await;
    let command = |update: Value| live.authority.command(SESSION, &generation, update);
    command(update("begin", CALL, 1, base, revision, drag(40))).await;
    assert!(live.native.user_input(LEASE, base + 10, base + 10).await);
    assert_eq!(*live.results.lock().unwrap(), [skipped(CALL, "user_input")]);
    assert_eq!(live.helper.presented().last(), Some(&clear(CALL)));

    let revision = observed(&live, &generation).await;
    command(update(
        "begin",
        SECOND_CALL,
        1,
        base + 5,
        revision,
        drag(40),
    ))
    .await;
    assert_eq!(
        command(update(
            "ready",
            SECOND_CALL,
            1,
            base + 5,
            revision,
            drag(40)
        ))
        .await,
        skipped(SECOND_CALL, "stale_input")
    );
    assert_eq!(live.helper.presented().last(), Some(&clear(SECOND_CALL)));
    assert_eq!(live.helper.count(Operation::Perform), 0);

    command(update("begin", CALL_C, 1, base + 20, revision, drag(60))).await;
    assert_eq!(
        command(update("ready", CALL_C, 1, base + 20, revision, drag(60))).await["outcome"],
        "executed"
    );
    assert_eq!(live.helper.count(Operation::Perform), 1);

    let revision = observed(&live, &generation).await;
    command(update("begin", CALL_D, 1, base + 30, revision, drag(70))).await;
    assert_eq!(
        command(update("ready", CALL_D, 1, base + 30, revision, drag(70))).await,
        skipped(CALL_D, "stale_input")
    );

    assert!(
        live.native
            .user_input(LEASE, now_ms(), now_ms() + 60_000)
            .await
    );
    let revision = observed(&live, &generation).await;
    let fresh = now_ms() + 1;
    command(update("begin", CALL_E, 1, fresh, revision, drag(70))).await;
    assert_eq!(
        command(update("ready", CALL_E, 1, fresh, revision, drag(70))).await,
        skipped(CALL_E, "user_input")
    );
    assert_eq!(live.helper.count(Operation::Perform), 1);
    assert_eq!(live.results.lock().unwrap().len(), 5);
    live.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn a_cancelled_or_superseded_command_clears_its_preview_without_dispatch() {
    let live = live(true);
    let generation = grant(&live, Control::Attended).await;
    let revision = observed(&live, &generation).await;
    let frame = now_ms();
    let command = |update: Value| live.authority.command(SESSION, &generation, update);
    command(update("begin", CALL, 1, frame, revision, drag(40))).await;
    assert_eq!(
        command(json!({"op":"cancelled","commandID":CALL,"intent":1,"capturedAt":frame})).await,
        json!({"commandID":CALL,"outcome":"cancelled"})
    );
    assert_eq!(live.helper.presented().last(), Some(&clear(CALL)));

    command(update("begin", SECOND_CALL, 1, frame, revision, drag(40))).await;
    live.authority
        .steer(SESSION, &generation, "Use sixty instead", Source::Typed)
        .unwrap();
    assert_eq!(
        command(update("ready", SECOND_CALL, 1, frame, revision, drag(40))).await,
        skipped(SECOND_CALL, "stale_intent")
    );
    assert_eq!(live.helper.presented().last(), Some(&clear(SECOND_CALL)));
    assert_eq!(live.helper.count(Operation::Perform), 0);
    assert_eq!(
        *live.results.lock().unwrap(),
        [
            json!({"commandID":CALL,"outcome":"cancelled"}),
            skipped(SECOND_CALL, "stale_intent")
        ]
    );
    live.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn the_task_anchor_names_the_admitted_instruction_and_records_nothing() {
    let live = live(true);
    let generation = grant(&live, Control::Attended).await;
    live.authority
        .steer(
            SESSION,
            &generation,
            "Set parallel jobs to eight",
            Source::Typed,
        )
        .unwrap();
    assert!(
        live.authority.status(SESSION)["task"]
            .get("anchor")
            .is_none()
    );
    let recorded = live.facts.lock().unwrap().len();
    assert!(!live.authority.anchor(
        SESSION,
        "20000000-0000-4000-8000-000000000099",
        "msg_0001",
        None
    ));
    assert!(
        live.authority
            .anchor(SESSION, &generation, "msg_0001", Some("build"))
    );
    assert_eq!(
        live.authority.status(SESSION)["task"]["anchor"],
        json!({"messageID":"msg_0001","agent":"build"})
    );
    assert_eq!(live.facts.lock().unwrap().len(), recorded);
    live.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn an_attended_attach_carries_the_configured_pointer_speed() {
    let authority = Authority::new(Options {
        pointer_speed: Arc::new(|session| {
            assert_eq!(session, SESSION);
            "fast".into()
        }),
        ..Options::default()
    });
    let helper = Helper::new(true);
    let native = authority.register("macos", helper.clone()).unwrap();
    authority
        .request_control(SESSION, json!({"platform":"macos"}), Control::Attended)
        .unwrap();
    let id = native.pending()[0]["candidateID"]
        .as_str()
        .unwrap()
        .to_owned();
    native.inventory(&id).await;
    assert!(
        native
            .approve(json!({"candidateID":id,"sessionID":SESSION,"targetID":TARGET,"authorization":"native-proof"}))
            .await
    );
    assert_eq!(helper.last_input(Operation::Attach)["pointerSpeed"], "fast");
    authority.shutdown().await.unwrap();
}

#[compio::test]
async fn speech_onset_inhibits_open_commands_like_physical_input() {
    let live = live(true);
    let generation = grant(&live, Control::Attended).await;
    let revision = observed(&live, &generation).await;
    let frame = now_ms();
    live.authority
        .command(
            SESSION,
            &generation,
            update("begin", CALL, 1, frame, revision, drag(40)),
        )
        .await;
    assert!(live.authority.inhibit(SESSION, &generation).await);
    assert_eq!(*live.results.lock().unwrap(), [skipped(CALL, "user_input")]);
    let revision = observed(&live, &generation).await;
    let fresh = now_ms() + 1;
    live.authority
        .command(
            SESSION,
            &generation,
            update("begin", SECOND_CALL, 1, fresh, revision, drag(40)),
        )
        .await;
    assert_eq!(
        live.authority
            .command(
                SESSION,
                &generation,
                update("ready", SECOND_CALL, 1, fresh, revision, drag(40))
            )
            .await,
        skipped(SECOND_CALL, "user_input")
    );
    assert_eq!(live.helper.count(Operation::Perform), 0);
    assert!(
        !live
            .authority
            .inhibit(SESSION, "20000000-0000-4000-8000-000000000099")
            .await
    );
    live.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn the_frame_a_streamed_command_was_planned_from_reaches_perform_as_its_capture_time() {
    let live = live_with(
        true,
        Options {
            destinations: Arc::new(
                |_| json!({"planner":{"kind":"local","name":"session"},"visual":{"kind":"planner"}}),
            ),
            ..Options::default()
        },
    );
    let generation = grant(&live, Control::Attended).await;
    let frame = live
        .authority
        .frame(SESSION, &generation, Some(2))
        .await
        .unwrap();
    assert_eq!(frame["capturedAt"], 777_000);
    assert!(
        live.helper
            .events
            .lock()
            .unwrap()
            .contains(&Event::Frame(json!({"id":LEASE,"after":2})))
    );
    let revision = observed(&live, &generation).await;
    let at = now_ms();
    let mut begin = update("begin", CALL, 1, at, revision, drag(40));
    begin["frameCapturedAt"] = frame["capturedAt"].clone();
    live.authority.command(SESSION, &generation, begin).await;
    let ready = live
        .authority
        .command(
            SESSION,
            &generation,
            update("ready", CALL, 1, at, revision, drag(40)),
        )
        .await;
    assert_eq!(ready["outcome"], "executed", "{ready}");
    assert_eq!(
        live.helper.last_input(Operation::Perform)["capturedAt"],
        777_000
    );
    let revision = observed(&live, &generation).await;
    let at = now_ms() + 1;
    for op in ["begin", "ready"] {
        live.authority
            .command(
                SESSION,
                &generation,
                update(op, SECOND_CALL, 1, at, revision, drag(60)),
            )
            .await;
    }
    assert_eq!(live.helper.count(Operation::Perform), 2);
    assert_eq!(
        live.helper.last_input(Operation::Perform).get("capturedAt"),
        None
    );
    live.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn a_helper_stale_input_refusal_skips_the_command_and_needs_a_fresh_observation() {
    let live = live(true);
    let generation = grant(&live, Control::Attended).await;
    let revision = observed(&live, &generation).await;
    let frame = now_ms();
    *live.helper.result.lock().unwrap() = json!({"outcome":"refused","reason":"stale_input"});
    let command = |update: Value| live.authority.command(SESSION, &generation, update);
    command(update("begin", CALL, 1, frame, revision, drag(40))).await;
    assert_eq!(
        command(update("ready", CALL, 1, frame, revision, drag(40))).await,
        skipped(CALL, "stale_input")
    );
    assert_eq!(
        *live.results.lock().unwrap(),
        [skipped(CALL, "stale_input")]
    );
    assert_eq!(live.helper.count(Operation::Perform), 1);
    assert_eq!(
        command(update("ready", CALL, 1, frame, revision, drag(40))).await,
        skipped(CALL, "unknown")
    );
    assert_eq!(
        live.authority
            .propose(
                SESSION,
                &generation,
                revision,
                SECOND_CALL,
                drag(40),
                Some(1),
                None
            )
            .await,
        json!({"outcome":"refused","reason":"stale"})
    );
    assert_eq!(live.helper.count(Operation::Perform), 1);
    live.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn the_helper_shortcut_reaches_the_shortcut_entry_point_without_a_grant() {
    let live = live(true);
    assert!(live.native.shortcut());
    assert_eq!(live.shortcuts.load(Ordering::SeqCst), 1);
    assert_eq!(live.authority.status(SESSION)["state"], "unavailable");
    live.authority.shutdown().await.unwrap();
    assert!(!live.native.shortcut());
    assert_eq!(live.shortcuts.load(Ordering::SeqCst), 1);
}

#[compio::test]
async fn the_helper_blocked_notice_records_the_stop_to_block_time_only_after_stop() {
    let live = live(true);
    let generation = grant(&live, Control::Attended).await;
    assert!(!live.native.blocked(LEASE, 1_000, 251_000));
    assert!(live.authority.stop(SESSION, &generation));
    assert!(live.native.blocked(LEASE, 1_000, 251_000));
    let status = live.authority.status(SESSION);
    assert_eq!(
        (
            status["state"].clone(),
            status["stoppedAt"].clone(),
            status["blockedAt"].clone()
        ),
        (json!("stopped"), json!(1_000), json!(251_000))
    );
    assert!(
        !live
            .native
            .blocked("20000000-0000-4000-8000-000000000099", 1_000, 2_000)
    );
    live.authority.shutdown().await.unwrap();
}

#[cfg(unix)]
#[test]
fn the_login_agent_registers_only_after_an_explicit_opt_in() {
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir().join(format!("ycoding-login-agent-{}", std::process::id()));
    let directory = root.join("YCoding Interaction.app/Contents/MacOS");
    std::fs::create_dir_all(&directory).unwrap();
    let calls = root.join("calls");
    let helper = directory.join("ycoding-interaction");
    std::fs::write(
        &helper,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\necho enabled\n",
            calls.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let application = root.join("YCoding Interaction.app");
    assert_eq!(macos::login_agent(&application, false), Ok(false));
    assert!(!calls.exists());
    assert_eq!(macos::login_agent(&application, true), Ok(true));
    assert_eq!(
        std::fs::read_to_string(&calls).unwrap(),
        "--login-agent register\n"
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[compio::test]
async fn absence_missing_from_an_observation_is_not_positive_removal_evidence() {
    let live = live(true);
    let generation = grant(&live, Control::Attended).await;
    let revision = observed(&live, &generation).await;
    assert_eq!(
        live.authority
            .propose(
                SESSION,
                &generation,
                revision,
                CALL,
                drag(80),
                None,
                Some(json!({"label":"Remove row","absent":true})),
            )
            .await,
        json!({"outcome":"applied"})
    );
    assert_eq!(live.helper.count(Operation::Perform), 1);
    let observed = live.authority.observe(SESSION, &generation).await.unwrap();
    assert_eq!(observed["postcondition"], "unverified");
    assert_eq!(
        live.authority.status(SESSION)["task"]["outcome"],
        "unverified"
    );
    assert_eq!(live.helper.count(Operation::Perform), 1);
    live.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn a_frame_requested_before_pause_and_resume_is_discarded_when_it_arrives_late() {
    let live = live_with(
        true,
        Options {
            destinations: Arc::new(
                |_| json!({"planner":{"kind":"local","name":"session"},"visual":{"kind":"planner"}}),
            ),
            ..Options::default()
        },
    );
    let generation = grant(&live, Control::Attended).await;
    live.helper.hold.store(true, Ordering::SeqCst);
    let entered = live.helper.entered.wait();
    let late = ycoding_core::exec::spawn({
        let authority = live.authority.clone();
        let generation = generation.clone();
        async move { authority.frame(SESSION, &generation, Some(120)).await }
    });
    entered.await.unwrap();
    assert!(live.authority.pause(SESSION, &generation, "user_takeover"));
    assert!(live.authority.resume(SESSION, &generation).await);
    live.helper.hold.store(false, Ordering::SeqCst);
    live.helper.release.wake_all();
    assert_eq!(late.await.unwrap(), None);
    let fresh = live.authority.frame(SESSION, &generation, None).await;
    assert_eq!(fresh.unwrap()["sequence"], 3);
    live.authority.shutdown().await.unwrap();
}
