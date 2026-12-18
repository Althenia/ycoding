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
        Authority, Capabilities, Control, Driver, Error, Fence, Native, Operation, Options,
        Reservation, Source,
        planner::{Planner, Settings, Visual},
    },
};

const SESSION: &str = "ses_authority_fixture";
const TARGET: &str = "40000000-0000-4000-8000-000000000001";
const LEASE: &str = "40000000-0000-4000-8000-000000000002";
const QUESTION: &str = "Where can I change parallel jobs?";
const SET_EIGHT: &str = "Set parallel jobs to 8";
const GUIDANCE: &str = "Open the Parallel jobs stepper and raise it to 8.";

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

#[derive(Clone, Copy, PartialEq)]
enum Perform {
    Apply,
    Ignore,
    Refuse,
    Lose,
    Hold,
}

struct Window {
    revision: AtomicU64,
    value: Mutex<String>,
    perform: Perform,
    performed: Mutex<Vec<Value>>,
    presented: Mutex<Vec<Value>>,
    present_works: bool,
    frames: AtomicU64,
    observed: AtomicU64,
    fences: Mutex<Vec<(String, Fence)>>,
    gate: (async_channel::Sender<()>, async_channel::Receiver<()>),
}

impl Window {
    fn new(perform: Perform) -> Arc<Self> {
        Arc::new(Self {
            revision: AtomicU64::new(7),
            value: Mutex::new("4".into()),
            perform,
            performed: Mutex::new(vec![]),
            presented: Mutex::new(vec![]),
            present_works: true,
            frames: AtomicU64::new(0),
            observed: AtomicU64::new(0),
            fences: Mutex::new(vec![]),
            gate: async_channel::unbounded(),
        })
    }
    fn performed(&self) -> usize {
        self.performed.lock().unwrap().len()
    }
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
    fn fence(&self, lease: &str, fence: Fence) {
        self.fences.lock().unwrap().push((lease.into(), fence));
    }
    fn present(&self, input: Value, _: watch::Receiver<bool>) -> Future<'_, Result<Value, Error>> {
        if input["overlay"]["kind"] != "clear" {
            self.presented.lock().unwrap().push(input);
        }
        let works = self.present_works;
        Box::pin(async move {
            match works {
                true => Ok(json!({"shown":true})),
                false => Err(Error("unsupported")),
            }
        })
    }
    fn frame(&self, input: Value, _: watch::Receiver<bool>) -> Future<'_, Result<Value, Error>> {
        assert_eq!(input["id"], LEASE);
        let sequence = self.frames.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move {
            Ok(
                json!({"state":"ok","frame":{"sequence":sequence,"capturedAt":1_000 + sequence,"capturedAtMs":now_ms(),"width":1,"height":1,"jpeg":PNG},"dropped":0,"pictureRequiredAfter":0}),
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
            self.performed.lock().unwrap().push(input.clone());
            if self.perform == Perform::Apply
                && let Some(text) = input["action"]["text"].as_str()
            {
                *self.value.lock().unwrap() = text.into();
            }
        }
        if operation == Operation::Observe {
            self.observed.fetch_add(1, Ordering::SeqCst);
        }
        let value = self.value.lock().unwrap().clone();
        let gate = self.gate.1.clone();
        Box::pin(async move {
            if operation == Operation::Perform && self.perform == Perform::Hold {
                let _ = gate.recv().await;
            }
            match operation {
                Operation::Inventory => Ok(
                    json!([{"kind":"macos-window","id":TARGET,"label":"Build Settings","bundleID":"app.example.buildsettings"}]),
                ),
                Operation::Attach => Ok(json!({"id":LEASE})),
                Operation::Observe => Ok(json!({
                    "revision": self.revision.fetch_add(1, Ordering::SeqCst),
                    "elements": [
                        {"id":GENERAL,"role":"AXButton","label":"General","actions":["press"],"editable":false},
                        {"id":SLIDER,"role":"AXIncrementor","label":"Parallel jobs","value":value,"actions":["setValue"],"editable":true},
                        {"id":SAVE,"role":"AXButton","label":"Save","actions":["press"],"editable":false}
                    ]
                })),
                Operation::Perform => match self.perform {
                    Perform::Apply | Perform::Ignore | Perform::Hold => {
                        Ok(json!({"outcome":"applied"}))
                    }
                    Perform::Refuse => Ok(json!({"outcome":"refused","reason":"policy"})),
                    Perform::Lose => Err(Error("unavailable")),
                },
                Operation::Resume => Ok(json!(true)),
                Operation::Run | Operation::Preview | Operation::Detach => Ok(Value::Null),
            }
        })
    }
}

struct Fixture {
    authority: Arc<Authority>,
    native: Native,
    window: Arc<Window>,
    facts: Arc<Mutex<Vec<Value>>>,
}

impl Fixture {
    fn new(window: Arc<Window>, planner: Option<Planner>, visual: &'static str) -> Self {
        Self::with_source(window, planner.map(Arc::new), None, visual)
    }

    fn with_source(
        window: Arc<Window>,
        planner: Option<Arc<Planner>>,
        gate: Option<async_channel::Receiver<()>>,
        visual: &'static str,
    ) -> Self {
        let facts = Arc::new(Mutex::new(Vec::new()));
        let recorded = facts.clone();
        let authority = Authority::new(Options {
            planner: Arc::new(move |_| {
                let planner = planner.clone();
                let gate = gate.clone();
                Box::pin(async move {
                    if let Some(gate) = gate {
                        let _ = gate.recv().await;
                    }
                    planner
                })
            }),
            record: Arc::new(move |_, fact| recorded.lock().unwrap().push(fact)),
            destinations: Arc::new(
                move |_| json!({"planner":{"kind":"local","name":"fixture"},"visual":{"kind":visual}}),
            ),
            ..Options::default()
        });
        let native = authority.register("macos", window.clone()).unwrap();
        Self {
            authority,
            native,
            window,
            facts,
        }
    }

    async fn grant(&self, control: Control) -> String {
        let pending = self
            .authority
            .request_control(SESSION, json!({"platform":"macos"}), control)
            .unwrap();
        let candidate = self.native.pending()[0]["candidateID"]
            .as_str()
            .unwrap()
            .to_owned();
        self.native.inventory(&candidate).await;
        assert!(
            self.native
                .approve(json!({"candidateID":candidate,"sessionID":SESSION,"targetID":TARGET,"authorization":"native-proof"}))
                .await
        );
        pending["generation"].as_str().unwrap().to_owned()
    }

    fn outcomes(&self) -> Vec<String> {
        self.facts
            .lock()
            .unwrap()
            .iter()
            .filter(|fact| fact["kind"] == "outcome")
            .filter_map(|fact| fact["outcome"].as_str().map(str::to_owned))
            .collect()
    }

    fn instructions(&self) -> usize {
        self.facts
            .lock()
            .unwrap()
            .iter()
            .filter(|fact| matches!(fact["kind"].as_str(), Some("instruction" | "correction")))
            .count()
    }

    fn task(&self) -> Value {
        self.authority.status(SESSION)["task"].clone()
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

fn set_eight() -> Value {
    let mut value = proposal("setValue", Some(2), None);
    value["text"] = json!("8");
    value["expected"] = json!("Parallel jobs shows 8");
    value
}

fn show_jobs() -> Value {
    proposal("highlight", Some(2), None)
}

fn planner_with(
    replies: Vec<Reply>,
    capabilities: ycoding_core::platform::interaction::planner::Capabilities,
    visual: Visual,
) -> (Arc<Provider>, Planner) {
    let provider = Provider::with(replies);
    let planner = planner(
        &provider,
        capabilities,
        Settings {
            visual,
            ..Settings::default()
        },
    );
    (provider, planner)
}

#[compio::test]
async fn a_dispatched_write_that_leaves_four_unchanged_is_unverified() {
    let (_provider, planner) = planner_with(
        vec![Reply::Revised(set_eight()), Reply::Offline],
        TEXT,
        Visual::Off,
    );
    let fixture = Fixture::new(Window::new(Perform::Ignore), Some(planner), "off");
    let generation = fixture.grant(Control::Attended).await;
    fixture
        .authority
        .steer(SESSION, &generation, SET_EIGHT, Source::Typed)
        .unwrap();
    eventually(|| !fixture.outcomes().is_empty()).await;
    assert_eq!(fixture.window.performed(), 1);
    assert_eq!(fixture.outcomes(), ["unverified"]);
    fixture.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn a_dispatched_write_that_shows_eight_is_verified() {
    let (_provider, planner) = planner_with(
        vec![Reply::Revised(set_eight()), Reply::Offline],
        TEXT,
        Visual::Off,
    );
    let fixture = Fixture::new(Window::new(Perform::Apply), Some(planner), "off");
    let generation = fixture.grant(Control::Attended).await;
    fixture
        .authority
        .steer(SESSION, &generation, SET_EIGHT, Source::Typed)
        .unwrap();
    eventually(|| !fixture.outcomes().is_empty()).await;
    assert_eq!(fixture.outcomes(), ["verified"]);
    fixture.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn a_refused_write_with_the_element_still_present_is_never_verified() {
    let (_provider, planner) = planner_with(
        vec![Reply::Revised(set_eight()), Reply::Offline],
        TEXT,
        Visual::Off,
    );
    let fixture = Fixture::new(Window::new(Perform::Refuse), Some(planner), "off");
    let generation = fixture.grant(Control::Attended).await;
    fixture
        .authority
        .steer(SESSION, &generation, SET_EIGHT, Source::Typed)
        .unwrap();
    eventually(|| fixture.window.observed.load(Ordering::SeqCst) >= 2).await;
    compio::time::sleep(Duration::from_millis(200)).await;
    let outcomes = fixture.outcomes();
    assert!(outcomes.contains(&"failed".to_owned()), "{outcomes:?}");
    assert!(!outcomes.contains(&"verified".to_owned()), "{outcomes:?}");
    fixture.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn an_ambiguous_delivery_stays_uncertain_and_is_never_replayed() {
    let (_provider, planner) = planner_with(
        vec![Reply::Revised(set_eight()), Reply::Offline],
        TEXT,
        Visual::Off,
    );
    let fixture = Fixture::new(Window::new(Perform::Lose), Some(planner), "off");
    let generation = fixture.grant(Control::Attended).await;
    fixture
        .authority
        .steer(SESSION, &generation, SET_EIGHT, Source::Typed)
        .unwrap();
    eventually(|| fixture.outcomes().contains(&"uncertain".to_owned())).await;
    compio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(fixture.window.performed(), 1);
    assert!(!fixture.outcomes().contains(&"verified".to_owned()));
    assert_ne!(fixture.authority.status(SESSION)["state"], "active");
    fixture.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn the_first_show_me_request_on_an_idle_grant_highlights_the_fresh_observation() {
    let (provider, planner) = planner_with(
        vec![Reply::Revised(show_jobs()), Reply::Offline],
        TEXT,
        Visual::Off,
    );
    let fixture = Fixture::new(Window::new(Perform::Apply), Some(planner), "off");
    let generation = fixture.grant(Control::ShowMe).await;
    eventually(|| fixture.window.observed.load(Ordering::SeqCst) >= 1).await;
    compio::time::sleep(Duration::from_millis(100)).await;
    fixture
        .authority
        .steer(SESSION, &generation, QUESTION, Source::Spoken)
        .unwrap();
    eventually(|| !fixture.window.presented.lock().unwrap().is_empty()).await;
    let presented = fixture.window.presented.lock().unwrap()[0].clone();
    assert_eq!(presented["overlay"]["kind"], "spotlight");
    assert_eq!(presented["overlay"]["elementID"], SLIDER);
    assert_eq!(fixture.window.performed(), 0);
    assert!(stringify(&provider.bodies()[0]).contains(QUESTION));
    fixture.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn a_guidance_only_model_shows_its_answer_as_text_without_mutation() {
    let provider = Provider::with(vec![Reply::Frames(text(GUIDANCE))]);
    let planner = planner(&provider, PROSE, Settings::default());
    let fixture = Fixture::new(Window::new(Perform::Apply), Some(planner), "off");
    let generation = fixture.grant(Control::ShowMe).await;
    fixture
        .authority
        .steer(SESSION, &generation, QUESTION, Source::Typed)
        .unwrap();
    eventually(|| fixture.task()["summary"] == GUIDANCE).await;
    assert_eq!(fixture.task()["step"], "guidance");
    assert_eq!(fixture.window.performed(), 0);
    fixture.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn a_failed_highlight_falls_back_to_its_text() {
    let (_provider, planner) = planner_with(
        vec![Reply::Revised(show_jobs()), Reply::Offline],
        TEXT,
        Visual::Off,
    );
    let window = Arc::new(Window {
        present_works: false,
        ..Arc::into_inner(Window::new(Perform::Apply)).unwrap()
    });
    let fixture = Fixture::new(window, Some(planner), "off");
    let generation = fixture.grant(Control::ShowMe).await;
    fixture
        .authority
        .steer(SESSION, &generation, QUESTION, Source::Typed)
        .unwrap();
    eventually(|| fixture.task()["outcome"] == "failed").await;
    assert_eq!(fixture.task()["summary"], "Parallel jobs shows 75%");
    assert_eq!(fixture.window.performed(), 0);
    fixture.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn visual_off_reads_no_helper_frame_and_sends_no_image() {
    let (provider, planner) = planner_with(
        vec![Reply::Revised(set_eight()), Reply::Offline],
        VISION,
        Visual::Off,
    );
    let fixture = Fixture::new(Window::new(Perform::Apply), Some(planner), "off");
    let generation = fixture.grant(Control::Attended).await;
    fixture
        .authority
        .steer(SESSION, &generation, SET_EIGHT, Source::Typed)
        .unwrap();
    eventually(|| fixture.window.performed() == 1).await;
    assert_eq!(fixture.window.frames.load(Ordering::SeqCst), 0);
    assert!(!stringify(&provider.bodies()[0]).contains("image_url"));
    assert!(
        fixture.window.performed.lock().unwrap()[0]
            .get("capturedAt")
            .is_none()
    );
    fixture.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn a_planner_without_image_input_reads_no_helper_frame() {
    let (_provider, planner) = planner_with(
        vec![Reply::Revised(set_eight()), Reply::Offline],
        TEXT,
        Visual::Planner,
    );
    let fixture = Fixture::new(Window::new(Perform::Apply), Some(planner), "planner");
    let generation = fixture.grant(Control::Attended).await;
    fixture
        .authority
        .steer(SESSION, &generation, SET_EIGHT, Source::Typed)
        .unwrap();
    eventually(|| fixture.window.performed() == 1).await;
    assert_eq!(fixture.window.frames.load(Ordering::SeqCst), 0);
    fixture.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn planner_visual_with_image_input_shares_the_approved_window_frame() {
    let (provider, planner) = planner_with(
        vec![Reply::Revised(set_eight()), Reply::Offline],
        VISION,
        Visual::Planner,
    );
    let fixture = Fixture::new(Window::new(Perform::Apply), Some(planner), "planner");
    let generation = fixture.grant(Control::Attended).await;
    fixture
        .authority
        .steer(SESSION, &generation, SET_EIGHT, Source::Typed)
        .unwrap();
    eventually(|| fixture.window.performed() == 1).await;
    assert!(fixture.window.frames.load(Ordering::SeqCst) >= 1);
    assert!(stringify(&provider.bodies()[0]).contains("image_url"));
    fixture.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn a_paused_generation_reads_no_frame() {
    let fixture = Fixture::new(Window::new(Perform::Apply), None, "planner");
    let generation = fixture.grant(Control::Attended).await;
    assert!(
        fixture
            .authority
            .frame(SESSION, &generation, None)
            .await
            .is_some()
    );
    let before = fixture.window.frames.load(Ordering::SeqCst);
    assert!(
        fixture
            .authority
            .pause(SESSION, &generation, "user_takeover")
    );
    assert!(
        fixture
            .authority
            .frame(SESSION, &generation, None)
            .await
            .is_none()
    );
    assert_eq!(fixture.window.frames.load(Ordering::SeqCst), before);
    fixture.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn visual_off_without_a_planner_reads_no_frame() {
    let fixture = Fixture::new(Window::new(Perform::Apply), None, "off");
    let generation = fixture.grant(Control::Attended).await;
    assert!(
        fixture
            .authority
            .frame(SESSION, &generation, None)
            .await
            .is_none()
    );
    assert_eq!(fixture.window.frames.load(Ordering::SeqCst), 0);
    fixture.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn an_instruction_accepted_before_the_planner_attaches_still_runs_once() {
    let (provider, planner) = planner_with(
        vec![Reply::Revised(set_eight()), Reply::Offline],
        TEXT,
        Visual::Off,
    );
    let (open, gate) = async_channel::bounded(1);
    let fixture = Fixture::with_source(
        Window::new(Perform::Apply),
        Some(Arc::new(planner)),
        Some(gate),
        "off",
    );
    let pending = fixture
        .authority
        .request_control(SESSION, json!({"platform":"macos"}), Control::Attended)
        .unwrap();
    let generation = pending["generation"].as_str().unwrap().to_owned();
    let candidate = fixture.native.pending()[0]["candidateID"]
        .as_str()
        .unwrap()
        .to_owned();
    fixture.native.inventory(&candidate).await;
    let native = &fixture.native;
    let authority = fixture.authority.clone();
    let steer_generation = generation.clone();
    let (approved, ()) = futures_util::join!(
        native.approve(json!({"candidateID":candidate,"sessionID":SESSION,"targetID":TARGET,"authorization":"native-proof"})),
        async move {
            eventually(|| authority.status(SESSION)["state"] == "active").await;
            authority
                .steer(SESSION, &steer_generation, SET_EIGHT, Source::Typed)
                .unwrap();
            open.send(()).await.unwrap();
        }
    );
    assert!(approved);
    eventually(|| fixture.window.performed() == 1).await;
    compio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(fixture.window.performed(), 1);
    assert!(stringify(&provider.bodies()[0]).contains(SET_EIGHT));
    fixture.authority.shutdown().await.unwrap();
}

fn stringify(body: &ycoding_schema::JsonValue) -> String {
    ycoding_schema::stringify_json(body)
}

#[compio::test]
async fn speech_onset_inhibits_the_current_lease_and_never_a_stale_generation() {
    let fixture = Fixture::new(Window::new(Perform::Apply), None, "off");
    let generation = fixture.grant(Control::Attended).await;
    let inhibits = || {
        fixture
            .window
            .fences
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(lease, fence)| match fence {
                Fence::Inhibit { intent, until } => Some((lease.clone(), *intent, *until)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert!(!fixture.authority.inhibit(SESSION, "stale-generation").await);
    assert!(inhibits().is_empty());
    let intent = fixture.task()["intent"].as_u64().unwrap_or(1);
    let before = now_ms();
    assert!(fixture.authority.inhibit(SESSION, &generation).await);
    let after = now_ms();
    let fenced = inhibits();
    let [(lease, inhibited, until)] = fenced.as_slice() else {
        panic!("one inhibit fence: {fenced:?}");
    };
    assert_eq!(lease, LEASE);
    assert_eq!(*inhibited, intent);
    assert!((before + 2_000..=after + 2_000).contains(until), "{until}");
    fixture.authority.shutdown().await.unwrap();
}

const FIRST: &str = "steer-request-1";
const SECOND: &str = "steer-request-2";

fn reserved(reservation: Result<Reservation, Error>) -> u64 {
    match reservation {
        Ok(Reservation::Reserved { intent }) => intent,
        Ok(Reservation::Committed(view)) => panic!("unexpected commit {view}"),
        Err(error) => panic!("unexpected refusal {error:?}"),
    }
}

#[compio::test]
async fn a_rejected_admission_releases_nothing_and_cannot_resurrect_the_superseded_intent() {
    let (provider, planner) = planner_with(vec![], TEXT, Visual::Off);
    let fixture = Fixture::new(Window::new(Perform::Apply), Some(planner), "off");
    let generation = fixture.grant(Control::Attended).await;
    let authority = &fixture.authority;
    let intent =
        reserved(authority.reserve_steer(SESSION, &generation, FIRST, SET_EIGHT, Source::Spoken));
    assert_eq!(fixture.task()["intent"], intent);
    assert!(authority.release_steer(SESSION, &generation, FIRST));
    assert_eq!(
        authority
            .commit_steer(SESSION, &generation, FIRST, "msg_first")
            .unwrap_err(),
        Error("stale")
    );
    assert!(matches!(
        authority.reserve_steer(SESSION, &generation, FIRST, SET_EIGHT, Source::Spoken),
        Err(Error("stale"))
    ));
    compio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(fixture.window.performed(), 0);
    assert!(provider.bodies().is_empty());
    assert_eq!(fixture.instructions(), 0);
    assert_eq!(fixture.task()["intent"], intent);
    fixture.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn duplicate_delivery_and_a_retry_after_a_lost_reply_admit_one_instruction() {
    let (_provider, planner) = planner_with(
        vec![Reply::Revised(set_eight()), Reply::Offline],
        TEXT,
        Visual::Off,
    );
    let fixture = Fixture::new(Window::new(Perform::Apply), Some(planner), "off");
    let generation = fixture.grant(Control::Attended).await;
    let authority = &fixture.authority;
    let intent =
        reserved(authority.reserve_steer(SESSION, &generation, FIRST, SET_EIGHT, Source::Typed));
    assert_eq!(
        reserved(authority.reserve_steer(SESSION, &generation, FIRST, SET_EIGHT, Source::Typed)),
        intent
    );
    let view = authority
        .commit_steer(SESSION, &generation, FIRST, "msg_first")
        .unwrap();
    assert_eq!(view["task"]["anchor"]["messageID"], "msg_first");
    assert_eq!(
        authority
            .commit_steer(SESSION, &generation, FIRST, "msg_first")
            .unwrap()["task"]["intent"],
        intent
    );
    assert!(matches!(
        authority.reserve_steer(SESSION, &generation, FIRST, SET_EIGHT, Source::Typed),
        Ok(Reservation::Committed(_))
    ));
    assert!(matches!(
        authority.reserve_steer(
            SESSION,
            &generation,
            FIRST,
            "Set parallel jobs to 2",
            Source::Typed
        ),
        Err(Error("invalid"))
    ));
    eventually(|| fixture.window.performed() == 1).await;
    compio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(fixture.window.performed(), 1);
    assert_eq!(fixture.instructions(), 1);
    fixture.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn a_reservation_superseded_before_its_admission_commits_nothing() {
    let (provider, planner) = planner_with(
        vec![Reply::Revised(show_jobs()), Reply::Offline],
        TEXT,
        Visual::Off,
    );
    let fixture = Fixture::new(Window::new(Perform::Apply), Some(planner), "off");
    let generation = fixture.grant(Control::ShowMe).await;
    let authority = &fixture.authority;
    reserved(authority.reserve_steer(SESSION, &generation, FIRST, SET_EIGHT, Source::Typed));
    reserved(authority.reserve_steer(SESSION, &generation, SECOND, QUESTION, Source::Spoken));
    assert_eq!(
        authority
            .commit_steer(SESSION, &generation, FIRST, "msg_first")
            .unwrap_err(),
        Error("stale")
    );
    authority
        .commit_steer(SESSION, &generation, SECOND, "msg_second")
        .unwrap();
    eventually(|| !fixture.window.presented.lock().unwrap().is_empty()).await;
    let body = stringify(&provider.bodies()[0]);
    assert!(body.contains(QUESTION));
    assert!(!body.contains(SET_EIGHT));
    assert_eq!(fixture.instructions(), 1);
    assert_eq!(fixture.window.performed(), 0);
    fixture.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn steering_under_signal_pressure_is_refused_busy_and_still_supersedes_input() {
    let (_provider, planner) = planner_with(vec![Reply::Revised(set_eight())], TEXT, Visual::Off);
    let fixture = Fixture::new(Window::new(Perform::Hold), Some(planner), "off");
    let generation = fixture.grant(Control::Attended).await;
    let authority = &fixture.authority;
    authority
        .steer(SESSION, &generation, SET_EIGHT, Source::Typed)
        .unwrap();
    eventually(|| fixture.window.performed() == 1).await;
    let mut accepted = 0;
    let refusal = loop {
        let request = format!("pressure-{accepted}");
        match authority.reserve_steer(
            SESSION,
            &generation,
            &request,
            "Keep it at 8",
            Source::Typed,
        ) {
            Ok(Reservation::Reserved { .. }) => {
                authority
                    .commit_steer(SESSION, &generation, &request, "msg_pressure")
                    .unwrap();
                accepted += 1;
                assert!(accepted <= 64, "pressure never refused");
            }
            other => break other,
        }
    };
    assert!(matches!(refusal, Err(Error("busy"))));
    let intent = fixture.task()["intent"].as_u64().unwrap();
    assert_eq!(intent, accepted + 3);
    let _ = fixture.window.gate.0.try_send(());
    fixture.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn pause_stop_action_and_stop_interrupt_a_steer_stalled_in_admission_and_late_acks_cannot_undo_them()
 {
    for interrupt in ["pause", "stop_action", "stop"] {
        let (provider, planner) = planner_with(
            vec![Reply::Revised(set_eight()), Reply::Offline],
            TEXT,
            Visual::Off,
        );
        let fixture = Fixture::new(Window::new(Perform::Apply), Some(planner), "off");
        let generation = fixture.grant(Control::Attended).await;
        let authority = &fixture.authority;
        let intent = reserved(authority.reserve_steer(
            SESSION,
            &generation,
            FIRST,
            SET_EIGHT,
            Source::Typed,
        ));
        let live = match interrupt {
            "pause" => {
                assert!(authority.pause(SESSION, &generation, "user_takeover"));
                assert_eq!(authority.status(SESSION)["state"], "paused");
                generation.clone()
            }
            "stop_action" => {
                assert_eq!(
                    authority.stop_action(SESSION, &generation)["state"],
                    "active"
                );
                generation.clone()
            }
            _ => {
                assert!(authority.stop(SESSION, &generation));
                assert_eq!(authority.status(SESSION)["state"], "stopped");
                generation.clone()
            }
        };
        assert_eq!(
            authority
                .commit_steer(SESSION, &generation, FIRST, "msg_first")
                .unwrap_err(),
            Error("stale"),
            "{interrupt}"
        );
        assert!(
            authority
                .reserve_steer(SESSION, &generation, FIRST, SET_EIGHT, Source::Typed)
                .is_err(),
            "{interrupt}"
        );
        if interrupt == "pause" {
            assert!(authority.resume(SESSION, &generation).await);
        }
        compio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(fixture.window.performed(), 0, "{interrupt}");
        assert_eq!(fixture.instructions(), 0, "{interrupt}");
        assert!(provider.bodies().is_empty(), "{interrupt}");
        if matches!(interrupt, "pause" | "stop_action") {
            assert!(
                fixture.task()["intent"].as_u64().unwrap() > intent,
                "{interrupt}"
            );
            assert_eq!(authority.status(SESSION)["generation"], live.as_str());
            assert_eq!(authority.status(SESSION)["state"], "active", "{interrupt}");
        }
        fixture.authority.shutdown().await.unwrap();
    }
}

#[compio::test]
async fn stop_action_after_commit_fences_the_stalled_dispatch_and_keeps_the_grant() {
    let (_provider, planner) = planner_with(vec![Reply::Revised(set_eight())], TEXT, Visual::Off);
    let fixture = Fixture::new(Window::new(Perform::Hold), Some(planner), "off");
    let generation = fixture.grant(Control::Attended).await;
    let authority = &fixture.authority;
    authority
        .steer(SESSION, &generation, SET_EIGHT, Source::Typed)
        .unwrap();
    eventually(|| fixture.window.performed() == 1).await;
    let before = fixture.task()["intent"].as_u64().unwrap();
    let view = authority.stop_action(SESSION, &generation);
    assert_eq!(view["state"], "active");
    assert!(fixture.task()["intent"].as_u64().unwrap() > before);
    let _ = fixture.window.gate.0.try_send(());
    compio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(fixture.window.performed(), 1);
    assert_eq!(authority.status(SESSION)["state"], "active");
    assert_eq!(authority.status(SESSION)["generation"], generation.as_str());
    fixture.authority.shutdown().await.unwrap();
}
