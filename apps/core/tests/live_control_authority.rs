#[path = "live_control_support/mod.rs"]
mod support;

use see::sync as watch;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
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
const OLD_PIXELS: &str = "/9j/4AAQSkZJRgABAQAASABIAAD/4QBMRXhpZgAATU0AKgAAAAgAAYdpAAQAAAABAAAAGgAAAAAAA6ABAAMAAAABAAEAAKACAAQAAAABAAAAAaADAAQAAAABAAAAAQAAAAD/7QA4UGhvdG9zaG9wIDMuMAA4QklNBAQAAAAAAAA4QklNBCUAAAAAABDUHYzZjwCyBOmACZjs+EJ+/8AAEQgAAQABAwEiAAIRAQMRAf/EAB8AAAEFAQEBAQEBAAAAAAAAAAABAgMEBQYHCAkKC//EALUQAAIBAwMCBAMFBQQEAAABfQECAwAEEQUSITFBBhNRYQcicRQygZGhCCNCscEVUtHwJDNicoIJChYXGBkaJSYnKCkqNDU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6g4SFhoeIiYqSk5SVlpeYmZqio6Slpqeoqaqys7S1tre4ubrCw8TFxsfIycrS09TV1tfY2drh4uPk5ebn6Onq8fLz9PX29/j5+v/EAB8BAAMBAQEBAQEBAQEAAAAAAAABAgMEBQYHCAkKC//EALURAAIBAgQEAwQHBQQEAAECdwABAgMRBAUhMQYSQVEHYXETIjKBCBRCkaGxwQkjM1LwFWJy0QoWJDThJfEXGBkaJicoKSo1Njc4OTpDREVGR0hJSlNUVVZXWFlaY2RlZmdoaWpzdHV2d3h5eoKDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uLj5OXm5+jp6vLz9PX29/j5+v/bAEMAAgICAgICAwICAwUDAwMFBgUFBQUGCAYGBgYGCAoICAgICAgKCgoKCgoKCgwMDAwMDA4ODg4ODw8PDw8PDw8PD//bAEMBAgICBAQEBwQEBxALCQsQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEP/dAAQAAf/aAAwDAQACEQMRAD8A+Q6KKK/Cz/VQ/9k=";
const FRESH_PIXELS: &str = "/9j/4AAQSkZJRgABAQAASABIAAD/4QBMRXhpZgAATU0AKgAAAAgAAYdpAAQAAAABAAAAGgAAAAAAA6ABAAMAAAABAAEAAKACAAQAAAABAAAAAaADAAQAAAABAAAAAQAAAAD/7QA4UGhvdG9zaG9wIDMuMAA4QklNBAQAAAAAAAA4QklNBCUAAAAAABDUHYzZjwCyBOmACZjs+EJ+/8AAEQgAAQABAwEiAAIRAQMRAf/EAB8AAAEFAQEBAQEBAAAAAAAAAAABAgMEBQYHCAkKC//EALUQAAIBAwMCBAMFBQQEAAABfQECAwAEEQUSITFBBhNRYQcicRQygZGhCCNCscEVUtHwJDNicoIJChYXGBkaJSYnKCkqNDU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6g4SFhoeIiYqSk5SVlpeYmZqio6Slpqeoqaqys7S1tre4ubrCw8TFxsfIycrS09TV1tfY2drh4uPk5ebn6Onq8fLz9PX29/j5+v/EAB8BAAMBAQEBAQEBAQEAAAAAAAABAgMEBQYHCAkKC//EALURAAIBAgQEAwQHBQQEAAECdwABAgMRBAUhMQYSQVEHYXETIjKBCBRCkaGxwQkjM1LwFWJy0QoWJDThJfEXGBkaJicoKSo1Njc4OTpDREVGR0hJSlNUVVZXWFlaY2RlZmdoaWpzdHV2d3h5eoKDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uLj5OXm5+jp6vLz9PX29/j5+v/bAEMAAgICAgICAwICAwUDAwMFBgUFBQUGCAYGBgYGCAoICAgICAgKCgoKCgoKCgwMDAwMDA4ODg4ODw8PDw8PDw8PD//bAEMBAgICBAQEBwQEBxALCQsQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEP/dAAQAAf/aAAwDAQACEQMRAD8A83ooor8PP4bP/9k=";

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
    scripted_frames: Mutex<VecDeque<(u64, &'static str)>>,
    frame_requests: Mutex<Vec<Option<u64>>>,
    frame_hold: Mutex<Option<async_channel::Receiver<()>>>,
    observed: AtomicU64,
    fences: Mutex<Vec<(String, Fence)>>,
    fenced_at: Mutex<Vec<Instant>>,
    block_receipt: bool,
    gate: (async_channel::Sender<()>, async_channel::Receiver<()>),
}

impl Window {
    fn new(perform: Perform) -> Arc<Self> {
        Self::build(perform, false)
    }
    fn acknowledging() -> Arc<Self> {
        Self::build(Perform::Apply, true)
    }
    fn holding_with_receipt() -> Arc<Self> {
        Self::build(Perform::Hold, true)
    }
    fn build(perform: Perform, block_receipt: bool) -> Arc<Self> {
        Arc::new(Self {
            revision: AtomicU64::new(7),
            value: Mutex::new("4".into()),
            perform,
            performed: Mutex::new(vec![]),
            presented: Mutex::new(vec![]),
            present_works: true,
            frames: AtomicU64::new(0),
            scripted_frames: Mutex::new(VecDeque::new()),
            frame_requests: Mutex::new(vec![]),
            frame_hold: Mutex::new(None),
            observed: AtomicU64::new(0),
            fences: Mutex::new(vec![]),
            fenced_at: Mutex::new(vec![]),
            block_receipt,
            gate: async_channel::unbounded(),
        })
    }
    fn performed(&self) -> usize {
        self.performed.lock().unwrap().len()
    }
    fn script_frames(&self, frames: &[(u64, &'static str)]) {
        self.scripted_frames.lock().unwrap().extend(frames);
    }
    fn hold_next_frame(&self) -> async_channel::Sender<()> {
        let (release, held) = async_channel::bounded(1);
        *self.frame_hold.lock().unwrap() = Some(held);
        release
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
    fn needs_block_receipt(&self) -> bool {
        self.block_receipt
    }
    fn fence(&self, lease: &str, fence: Fence) {
        self.fenced_at.lock().unwrap().push(Instant::now());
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
        let call = self.frames.fetch_add(1, Ordering::SeqCst) + 1;
        self.frame_requests
            .lock()
            .unwrap()
            .push(input["after"].as_u64());
        let (sequence, jpeg) = self
            .scripted_frames
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or((call, PNG));
        let held = self.frame_hold.lock().unwrap().take();
        Box::pin(async move {
            if let Some(held) = held {
                let _ = held.recv().await;
            }
            Ok(
                json!({"state":"ok","frame":{"sequence":sequence,"capturedAt":1_000 + sequence,"capturedAtMs":now_ms(),"width":1,"height":1,"jpeg":jpeg},"dropped":0,"pictureRequiredAfter":0}),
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
    results: Arc<Mutex<Vec<Value>>>,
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
        let results = Arc::new(Mutex::new(Vec::new()));
        let reported = results.clone();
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
            command_result: Arc::new(move |_, result| reported.lock().unwrap().push(result)),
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
            results,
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

    fn facts_of(&self, kind: &str) -> Vec<Value> {
        self.facts
            .lock()
            .unwrap()
            .iter()
            .filter(|fact| fact["kind"] == kind)
            .cloned()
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

fn blocked(window: &Window) -> bool {
    window
        .fences
        .lock()
        .unwrap()
        .iter()
        .any(|(_, fence)| matches!(fence, Fence::Block))
}

fn intent_fences(window: &Window) -> usize {
    window
        .fences
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, fence)| matches!(fence, Fence::Intent(_)))
        .count()
}

async fn held_steer(fixture: &Fixture) -> String {
    let generation = fixture.grant(Control::Attended).await;
    reserved(fixture.authority.reserve_steer(
        SESSION,
        &generation,
        FIRST,
        SET_EIGHT,
        Source::Typed,
    ));
    generation
}

#[compio::test]
async fn pause_acts_at_once_while_a_steer_is_held_before_admission_and_its_late_commit_changes_nothing()
 {
    let (provider, planner) = planner_with(vec![], TEXT, Visual::Off);
    let fixture = Fixture::new(Window::new(Perform::Apply), Some(planner), "off");
    let generation = held_steer(&fixture).await;
    let fenced = intent_fences(&fixture.window);
    assert!(
        fixture
            .authority
            .pause(SESSION, &generation, "user_takeover")
    );
    assert_eq!(fixture.authority.status(SESSION)["state"], "paused");
    assert!(intent_fences(&fixture.window) > fenced);
    assert!(matches!(
        fixture
            .authority
            .commit_steer(SESSION, &generation, FIRST, "msg_late"),
        Err(Error("stale"))
    ));
    compio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(fixture.instructions(), 0);
    assert_eq!(fixture.window.performed(), 0);
    assert!(provider.bodies().is_empty());
    fixture.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn stop_action_cancels_a_held_steer_keeps_the_grant_and_the_late_commit_changes_nothing() {
    let (provider, planner) = planner_with(vec![], TEXT, Visual::Off);
    let fixture = Fixture::new(Window::new(Perform::Apply), Some(planner), "off");
    let generation = held_steer(&fixture).await;
    assert_eq!(
        fixture.authority.stop_action(SESSION, &generation)["state"],
        "active"
    );
    assert!(matches!(
        fixture
            .authority
            .commit_steer(SESSION, &generation, FIRST, "msg_late"),
        Err(Error("stale"))
    ));
    compio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(fixture.authority.status(SESSION)["state"], "active");
    assert!(!blocked(&fixture.window));
    assert_eq!(fixture.instructions(), 0);
    assert_eq!(fixture.window.performed(), 0);
    assert!(provider.bodies().is_empty());
    fixture.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn stop_control_blocks_input_while_a_steer_is_held_and_every_late_callback_is_refused() {
    let (provider, planner) = planner_with(vec![], TEXT, Visual::Off);
    let fixture = Fixture::new(Window::new(Perform::Apply), Some(planner), "off");
    let generation = held_steer(&fixture).await;
    assert!(fixture.authority.stop(SESSION, &generation));
    assert!(blocked(&fixture.window));
    assert_eq!(fixture.authority.status(SESSION)["state"], "stopped");
    assert!(matches!(
        fixture
            .authority
            .commit_steer(SESSION, &generation, FIRST, "msg_late"),
        Err(Error("stale"))
    ));
    assert!(!fixture.authority.release_steer(SESSION, &generation, FIRST));
    assert_eq!(fixture.instructions(), 0);
    assert_eq!(fixture.window.performed(), 0);
    assert!(provider.bodies().is_empty());
    fixture.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn stop_control_reaches_the_input_barrier_with_a_saturated_steer_queue() {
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
        let request = format!("saturate-{accepted}");
        match authority.reserve_steer(SESSION, &generation, &request, "Keep it", Source::Typed) {
            Ok(Reservation::Reserved { .. }) => {
                authority
                    .commit_steer(SESSION, &generation, &request, "msg_saturate")
                    .unwrap();
                accepted += 1;
                assert!(accepted <= 64, "saturation never refused");
            }
            other => break other,
        }
    };
    assert!(matches!(refusal, Err(Error("busy"))));
    assert!(authority.stop(SESSION, &generation));
    assert!(blocked(&fixture.window));
    assert_eq!(authority.status(SESSION)["state"], "stopped");
    let _ = fixture.window.gate.0.try_send(());
    authority.shutdown().await.unwrap();
}

#[compio::test]
async fn a_lost_reply_retried_after_stop_and_a_new_grant_never_repeats_the_effect() {
    let (provider, planner) = planner_with(
        vec![Reply::Revised(set_eight()), Reply::Offline],
        TEXT,
        Visual::Off,
    );
    let fixture = Fixture::new(Window::new(Perform::Apply), Some(planner), "off");
    let generation = fixture.grant(Control::Attended).await;
    let authority = &fixture.authority;
    reserved(authority.reserve_steer(SESSION, &generation, FIRST, SET_EIGHT, Source::Typed));
    authority
        .commit_steer(SESSION, &generation, FIRST, "msg_first")
        .unwrap();
    eventually(|| fixture.window.performed() == 1).await;
    eventually(|| provider.exhausted()).await;
    assert!(authority.stop(SESSION, &generation));
    eventually(|| authority.status(SESSION)["cleanup"] == "complete").await;
    let next = fixture.grant(Control::Attended).await;
    assert_ne!(next, generation);
    for retry in [&generation, &next] {
        let outcome = authority.reserve_steer(SESSION, retry, FIRST, SET_EIGHT, Source::Typed);
        assert!(!matches!(outcome, Ok(Reservation::Committed(_))));
    }
    compio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(fixture.window.performed(), 1);
    assert_eq!(provider.bodies().len(), 2);
    assert_eq!(fixture.instructions(), 1);
    authority.shutdown().await.unwrap();
}

#[compio::test]
async fn pause_and_stop_action_survive_a_saturated_signal_queue_and_obsolete_the_queued_steers() {
    let (provider, planner) = planner_with(
        vec![Reply::Revised(set_eight()), Reply::Offline],
        TEXT,
        Visual::Off,
    );
    let fixture = Fixture::new(Window::new(Perform::Hold), Some(planner), "off");
    let generation = fixture.grant(Control::Attended).await;
    let authority = &fixture.authority;
    authority
        .steer(SESSION, &generation, SET_EIGHT, Source::Typed)
        .unwrap();
    eventually(|| fixture.window.performed() == 1).await;
    let mut accepted = 0;
    let refusal = loop {
        let request = format!("saturate-{accepted}");
        match authority.reserve_steer(SESSION, &generation, &request, "Keep it", Source::Typed) {
            Ok(Reservation::Reserved { .. }) => {
                authority
                    .commit_steer(SESSION, &generation, &request, "msg_saturate")
                    .unwrap();
                accepted += 1;
                assert!(accepted <= 64, "saturation never refused");
            }
            other => break other,
        }
    };
    assert!(matches!(refusal, Err(Error("busy"))));
    assert!(authority.pause(SESSION, &generation, "user_takeover"));
    authority.stop_action(SESSION, &generation);
    let _ = fixture.window.gate.0.try_send(());
    compio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(authority.status(SESSION)["state"], "paused");
    assert_eq!(fixture.window.performed(), 1);
    assert_eq!(provider.bodies().len(), 1, "no queued steer is planned");
    authority.shutdown().await.unwrap();
}

fn percentiles(label: &str, mut micros: Vec<u128>) -> u128 {
    micros.sort_unstable();
    let at = |percent: usize| micros[(micros.len() * percent / 100).min(micros.len() - 1)];
    println!(
        "{label} n={} p50={}us p95={}us p99={}us max={}us",
        micros.len(),
        at(50),
        at(95),
        at(99),
        at(100)
    );
    at(100)
}

fn now_ns() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64
}

#[compio::test]
async fn stop_and_speech_onset_reach_their_fences_without_stalling_over_one_hundred_cycles() {
    const CYCLES: usize = 100;
    const STALL_MICROS: u128 = 2_000_000;
    let window = Window::acknowledging();
    let fixture = Fixture::new(window.clone(), None, "off");
    let (mut stops, mut inhibits) = (Vec::new(), Vec::new());
    for _ in 0..CYCLES {
        let generation = fixture.grant(Control::Attended).await;
        let reset = || {
            window.fences.lock().unwrap().clear();
            window.fenced_at.lock().unwrap().clear();
        };
        let delivered = || {
            window
                .fenced_at
                .lock()
                .unwrap()
                .last()
                .copied()
                .expect("fence delivered")
        };

        reset();
        let onset = Instant::now();
        assert!(fixture.authority.inhibit(SESSION, &generation).await);
        inhibits.push(delivered().duration_since(onset).as_micros());
        assert_eq!(fixture.authority.status(SESSION)["state"], "active");

        reset();
        let receipt = Instant::now();
        let confirm = fixture.authority.stop_confirmed(SESSION, &generation);
        let acknowledge = async {
            for _ in 0..500 {
                if blocked(&window) {
                    assert!(fixture.native.blocked(LEASE, now_ns(), now_ns()));
                    return;
                }
                compio::time::sleep(Duration::from_micros(100)).await;
            }
            panic!("input block fence never delivered");
        };
        let (confirmed, ()) = futures_util::join!(confirm, acknowledge);
        assert!(confirmed);
        stops.push(delivered().duration_since(receipt).as_micros());
        assert_eq!(fixture.authority.status(SESSION)["state"], "stopped");
        assert!(
            fixture
                .authority
                .observe(SESSION, &generation)
                .await
                .is_err()
        );
        fixture.authority.drain().await.unwrap();
    }
    assert_eq!(window.performed(), 0);
    let stopped = percentiles(
        "synthetic driver: stop receipt -> input block fence",
        stops.clone(),
    );
    let inhibited = percentiles("synthetic driver: speech onset -> inhibit fence", inhibits);
    assert!(
        stopped < STALL_MICROS && inhibited < STALL_MICROS,
        "a fence stalled past {STALL_MICROS}us"
    );
    assert!(p95(&stops) < 50_000, "stop p95 {}us", p95(&stops));
    fixture.authority.shutdown().await.unwrap();
}

fn p95(micros: &[u128]) -> u128 {
    let mut sorted = micros.to_vec();
    sorted.sort_unstable();
    sorted[(sorted.len() * 95 / 100).min(sorted.len() - 1)]
}

async fn acknowledge_block(window: &Window, native: &Native) {
    for _ in 0..500 {
        if blocked(window) {
            assert!(native.blocked(LEASE, now_ns(), now_ns()));
            return;
        }
        compio::time::sleep(Duration::from_micros(100)).await;
    }
    panic!("input block fence never delivered");
}

fn last_fence_at(window: &Window) -> Instant {
    window
        .fenced_at
        .lock()
        .unwrap()
        .last()
        .copied()
        .expect("fence delivered")
}

fn forget_fences(window: &Window) {
    window.fences.lock().unwrap().clear();
    window.fenced_at.lock().unwrap().clear();
}

#[compio::test]
async fn a_proposal_planned_before_speech_onset_never_dispatches_over_one_hundred_held_cycles() {
    const CYCLES: usize = 100;
    let (mut inhibits, mut stops, mut confirmations) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..CYCLES {
        let (started, planning) = async_channel::bounded(1);
        let (release, released) = async_channel::bounded(1);
        let (provider, planner) = planner_with(
            vec![
                Reply::HeldRevised(started, released, set_eight()),
                Reply::Offline,
            ],
            TEXT,
            Visual::Off,
        );
        let window = Window::acknowledging();
        let fixture = Fixture::new(window.clone(), Some(planner), "off");
        let generation = fixture.grant(Control::Attended).await;
        fixture
            .authority
            .steer(SESSION, &generation, SET_EIGHT, Source::Spoken)
            .unwrap();
        planning.recv().await.unwrap();
        compio::time::sleep(Duration::from_millis(5)).await;

        forget_fences(&window);
        let onset = Instant::now();
        assert!(fixture.authority.inhibit(SESSION, &generation).await);
        inhibits.push(last_fence_at(&window).duration_since(onset).as_micros());

        release.send(()).await.unwrap();
        eventually(|| provider.exhausted()).await;
        eventually(|| fixture.authority.status(SESSION)["state"] == "paused").await;
        eventually(|| fixture.facts_of("pause").len() == 1).await;
        let revisions = provider
            .bodies()
            .iter()
            .map(requested_revision)
            .collect::<Vec<_>>();
        assert_eq!(revisions.len(), 2, "one held plan and one re-plan");
        assert!(
            revisions[1] > revisions[0],
            "the re-plan read a fresh observation, not a repeat: {revisions:?}"
        );
        assert_eq!(
            fixture.authority.status(SESSION)["reason"],
            "planner_offline"
        );
        let pauses = fixture.facts_of("pause");
        assert_eq!(pauses.len(), 1);
        assert_eq!(pauses[0]["reason"], "planner_offline");
        let results = fixture.results.lock().unwrap().clone();
        let outcomes = |kind: &str| results.iter().filter(|r| r["outcome"] == kind).count();
        assert_eq!(outcomes("executed"), 0, "{results:?}");
        let skipped = results
            .iter()
            .filter(|r| r["outcome"] == "skipped")
            .collect::<Vec<_>>();
        assert_eq!(
            skipped.len(),
            1,
            "the held command is settled once: {results:?}"
        );
        let held = skipped[0]["commandID"].clone();
        assert_eq!(skipped[0]["reason"], "user_input", "{results:?}");
        let cancelled = results
            .iter()
            .filter(|r| r["outcome"] == "cancelled")
            .collect::<Vec<_>>();
        assert_eq!(cancelled.len(), 1, "{results:?}");
        assert_ne!(
            cancelled[0]["commandID"], held,
            "the re-plan is a distinct command"
        );
        assert_eq!(results.len(), outcomes("skipped") + outcomes("cancelled"));
        assert_eq!(
            window.performed(),
            0,
            "a proposal older than the onset acted"
        );
        assert!(fixture.outcomes().is_empty());

        forget_fences(&window);
        let receipt = Instant::now();
        let confirm = fixture.authority.stop_confirmed(SESSION, &generation);
        let (confirmed, ()) =
            futures_util::join!(confirm, acknowledge_block(&window, &fixture.native));
        assert!(confirmed);
        confirmations.push(receipt.elapsed().as_micros());
        stops.push(last_fence_at(&window).duration_since(receipt).as_micros());
        assert_eq!(window.performed(), 0);
        fixture.authority.drain().await.unwrap();
        fixture.authority.shutdown().await.unwrap();
    }
    percentiles(
        "held planner: speech onset -> runtime inhibit fence",
        inhibits.clone(),
    );
    percentiles("held planner: stop confirmation round trip", confirmations);
    percentiles("held planner: stop receipt -> block fence", stops.clone());
    assert!(p95(&inhibits) < 50_000, "inhibit p95 {}us", p95(&inhibits));
    assert!(p95(&stops) < 50_000, "stop p95 {}us", p95(&stops));
}

#[compio::test]
async fn pause_inhibit_stop_action_and_stop_stay_fast_and_never_replay_with_a_saturated_queue_over_one_hundred_cycles()
 {
    const CYCLES: usize = 100;
    let (mut inhibits, mut pauses, mut stop_actions, mut stops, mut confirmations) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for _ in 0..CYCLES {
        let (provider, planner) =
            planner_with(vec![Reply::Revised(set_eight())], TEXT, Visual::Off);
        let window = Window::holding_with_receipt();
        let fixture = Fixture::new(window.clone(), Some(planner), "off");
        let generation = fixture.grant(Control::Attended).await;
        let authority = &fixture.authority;
        authority
            .steer(SESSION, &generation, SET_EIGHT, Source::Typed)
            .unwrap();
        eventually(|| window.performed() == 1).await;
        let mut accepted = 0;
        let refusal = loop {
            let request = format!("saturate-{accepted}");
            match authority.reserve_steer(SESSION, &generation, &request, "Keep it", Source::Typed)
            {
                Ok(Reservation::Reserved { .. }) => {
                    authority
                        .commit_steer(SESSION, &generation, &request, "msg_saturate")
                        .unwrap();
                    accepted += 1;
                    assert!(accepted <= 64, "saturation never refused");
                }
                other => break other,
            }
        };
        assert!(matches!(refusal, Err(Error("busy"))));

        forget_fences(&window);
        let started = Instant::now();
        assert!(authority.inhibit(SESSION, &generation).await);
        inhibits.push(last_fence_at(&window).duration_since(started).as_micros());

        forget_fences(&window);
        let started = Instant::now();
        assert!(authority.pause(SESSION, &generation, "user_takeover"));
        pauses.push(last_fence_at(&window).duration_since(started).as_micros());
        assert_eq!(authority.status(SESSION)["state"], "paused");

        forget_fences(&window);
        let started = Instant::now();
        authority.stop_action(SESSION, &generation);
        stop_actions.push(last_fence_at(&window).duration_since(started).as_micros());

        forget_fences(&window);
        let receipt = Instant::now();
        let confirm = authority.stop_confirmed(SESSION, &generation);
        let (confirmed, ()) =
            futures_util::join!(confirm, acknowledge_block(&window, &fixture.native));
        assert!(confirmed);
        confirmations.push(receipt.elapsed().as_micros());
        stops.push(last_fence_at(&window).duration_since(receipt).as_micros());

        let _ = window.gate.0.try_send(());
        compio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(
            window.performed(),
            1,
            "only the dispatch made before inhibition"
        );
        assert_eq!(provider.bodies().len(), 1, "no queued steer is planned");
        authority.drain().await.unwrap();
        authority.shutdown().await.unwrap();
    }
    percentiles("saturated: speech onset -> runtime inhibit fence", inhibits);
    percentiles("saturated: pause -> intent fence", pauses);
    percentiles("saturated: stop action -> intent fence", stop_actions);
    percentiles("saturated: stop confirmation round trip", confirmations);
    percentiles("saturated: stop receipt -> block fence", stops.clone());
    assert!(p95(&stops) < 50_000, "stop p95 {}us", p95(&stops));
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

#[compio::test]
async fn interruptions_reach_their_fences_while_admission_is_slow_and_no_late_commit_dispatches_over_one_hundred_cycles()
 {
    const CYCLES: usize = 100;
    const STALL_MICROS: u128 = 2_000_000;
    const SLOW_ADMISSION: Duration = Duration::from_millis(3);
    let (provider, planner) = planner_with(vec![], TEXT, Visual::Off);
    let window = Window::acknowledging();
    let fixture = Fixture::new(window.clone(), Some(planner), "off");
    let authority = &fixture.authority;
    let (mut pauses, mut stop_actions, mut stops, mut confirmations) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for cycle in 0..CYCLES {
        let generation = fixture.grant(Control::Attended).await;
        let request = format!("slow-admission-{cycle}");
        reserved(authority.reserve_steer(
            SESSION,
            &generation,
            &request,
            SET_EIGHT,
            Source::Spoken,
        ));
        compio::time::sleep(SLOW_ADMISSION).await;

        forget_fences(&window);
        let receipt = Instant::now();
        assert!(authority.pause(SESSION, &generation, "user_takeover"));
        pauses.push(last_fence_at(&window).duration_since(receipt).as_micros());
        assert_eq!(authority.status(SESSION)["state"], "paused");
        assert!(matches!(
            authority.commit_steer(SESSION, &generation, &request, "msg_late_pause"),
            Err(Error("stale"))
        ));

        forget_fences(&window);
        let receipt = Instant::now();
        authority.stop_action(SESSION, &generation);
        stop_actions.push(last_fence_at(&window).duration_since(receipt).as_micros());
        assert!(matches!(
            authority.commit_steer(SESSION, &generation, &request, "msg_late_stop_action"),
            Err(Error("stale"))
        ));

        forget_fences(&window);
        let receipt = Instant::now();
        let confirm = authority.stop_confirmed(SESSION, &generation);
        let (confirmed, ()) =
            futures_util::join!(confirm, acknowledge_block(&window, &fixture.native));
        assert!(confirmed);
        confirmations.push(receipt.elapsed().as_micros());
        stops.push(last_fence_at(&window).duration_since(receipt).as_micros());
        assert_eq!(authority.status(SESSION)["state"], "stopped");
        assert!(matches!(
            authority.commit_steer(SESSION, &generation, &request, "msg_late_stop"),
            Err(Error("stale"))
        ));
        assert!(!authority.release_steer(SESSION, &generation, &request));
        assert_eq!(window.performed(), 0, "cycle {cycle}");
        assert_eq!(fixture.instructions(), 0, "cycle {cycle}");
        authority.drain().await.unwrap();
    }
    compio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(window.performed(), 0, "a late commit dispatched");
    assert_eq!(fixture.instructions(), 0);
    assert!(provider.bodies().is_empty(), "no held steer was planned");
    let slowest = [
        percentiles("slow admission: pause -> intent fence", pauses.clone()),
        percentiles(
            "slow admission: stop action -> intent fence",
            stop_actions.clone(),
        ),
        percentiles("slow admission: stop receipt -> block fence", stops.clone()),
    ];
    percentiles(
        "slow admission: stop confirmation round trip",
        confirmations,
    );
    assert!(
        slowest.iter().all(|max| *max < STALL_MICROS),
        "a fence stalled past {STALL_MICROS}us"
    );
    assert!(p95(&pauses) < 50_000, "pause p95 {}us", p95(&pauses));
    assert!(
        p95(&stop_actions) < 50_000,
        "stop action p95 {}us",
        p95(&stop_actions)
    );
    assert!(p95(&stops) < 50_000, "stop p95 {}us", p95(&stops));
    authority.shutdown().await.unwrap();
}

fn frame_input_leaks(provider: &Provider, pixels: &str) -> bool {
    provider
        .bodies()
        .iter()
        .any(|body| stringify(body).contains(pixels))
}

fn performed_frames(window: &Window) -> Vec<u64> {
    window
        .performed
        .lock()
        .unwrap()
        .iter()
        .filter_map(|input| input["capturedAt"].as_u64())
        .collect()
}

#[compio::test]
async fn a_frame_read_in_flight_across_pause_and_resume_is_dropped_and_the_delayed_fresh_frame_is_planned_on()
 {
    let (provider, planner) = planner_with(
        vec![
            Reply::Revised(set_eight()),
            Reply::Revised(set_eight()),
            Reply::Offline,
        ],
        VISION,
        Visual::Planner,
    );
    let window = Window::new(Perform::Apply);
    window.script_frames(&[(120, OLD_PIXELS), (1, FRESH_PIXELS), (2, FRESH_PIXELS)]);
    let stale_read = window.hold_next_frame();
    let fixture = Fixture::new(window.clone(), Some(planner), "planner");
    let generation = fixture.grant(Control::Attended).await;
    fixture
        .authority
        .steer(SESSION, &generation, SET_EIGHT, Source::Typed)
        .unwrap();
    eventually(|| window.frames.load(Ordering::SeqCst) == 1).await;

    assert!(
        fixture
            .authority
            .pause(SESSION, &generation, "user_takeover")
    );
    assert!(fixture.authority.resume(SESSION, &generation).await);
    let fresh_read = window.hold_next_frame();
    stale_read.try_send(()).unwrap();
    eventually(|| window.frames.load(Ordering::SeqCst) >= 2).await;
    assert_eq!(window.performed(), 0, "a stale frame or plan dispatched");
    assert!(
        !frame_input_leaks(&provider, OLD_PIXELS),
        "the planner was shown the pre-pause frame"
    );

    fresh_read.try_send(()).unwrap();
    eventually(|| window.performed() >= 1).await;
    let captured = performed_frames(&window);
    assert!(
        !captured.is_empty() && captured.iter().all(|at| (1_001..=1_003).contains(at)),
        "dispatch was anchored to a stale frame: {captured:?}"
    );
    assert!(frame_input_leaks(&provider, FRESH_PIXELS));
    assert!(!frame_input_leaks(&provider, OLD_PIXELS));
    fixture.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn the_first_frame_after_a_resume_is_requested_without_the_old_cursor_and_served_at_sequence_one()
 {
    let (started, planning) = async_channel::bounded(1);
    let (release, released) = async_channel::bounded(1);
    let (provider, planner) = planner_with(
        vec![
            Reply::HeldRevised(started, released, set_eight()),
            Reply::Revised(set_eight()),
            Reply::Offline,
        ],
        VISION,
        Visual::Planner,
    );
    let window = Window::new(Perform::Apply);
    window.script_frames(&[(120, OLD_PIXELS), (1, FRESH_PIXELS), (2, FRESH_PIXELS)]);
    let fixture = Fixture::new(window.clone(), Some(planner), "planner");
    let generation = fixture.grant(Control::Attended).await;
    fixture
        .authority
        .steer(SESSION, &generation, SET_EIGHT, Source::Typed)
        .unwrap();
    compio::time::timeout(Duration::from_secs(5), planning.recv())
        .await
        .expect("the first plan started within five seconds")
        .unwrap();
    assert!(frame_input_leaks(&provider, OLD_PIXELS));

    assert!(
        fixture
            .authority
            .pause(SESSION, &generation, "user_takeover")
    );
    assert!(fixture.authority.resume(SESSION, &generation).await);
    let _ = release.send(()).await;
    eventually(|| window.performed() >= 1).await;

    let requests = window.frame_requests.lock().unwrap().clone();
    assert!(
        requests.len() >= 2,
        "no read followed the resume: {requests:?}"
    );
    assert_eq!(
        requests[1], None,
        "the first read after the resume was requested behind the old cursor: {requests:?}"
    );
    assert!(
        requests.iter().all(|after| *after != Some(120)),
        "a read was requested behind the old cursor: {requests:?}"
    );
    let captured = performed_frames(&window);
    assert!(
        !captured.is_empty() && captured.iter().all(|at| (1_001..=1_003).contains(at)),
        "dispatch was anchored to a stale frame: {captured:?}"
    );
    let later = provider.bodies().into_iter().skip(1).collect::<Vec<_>>();
    assert!(
        !later
            .iter()
            .any(|body| stringify(body).contains(OLD_PIXELS))
    );
    assert!(
        later
            .iter()
            .any(|body| stringify(body).contains(FRESH_PIXELS))
    );
    fixture.authority.shutdown().await.unwrap();
}

#[compio::test]
async fn a_frame_read_in_flight_across_a_target_change_is_never_consumed_and_the_new_target_serves_sequence_one()
 {
    let window = Window::new(Perform::Apply);
    window.script_frames(&[(120, OLD_PIXELS), (1, FRESH_PIXELS)]);
    let stale_read = window.hold_next_frame();
    let fixture = Fixture::new(window.clone(), None, "planner");
    let first = fixture.grant(Control::Attended).await;
    let authority = fixture.authority.clone();
    let stale = authority.frame(SESSION, &first, None);
    let change = async {
        eventually(|| window.frames.load(Ordering::SeqCst) == 1).await;
        assert!(authority.stop(SESSION, &first));
        eventually(|| authority.status(SESSION)["cleanup"] == "complete").await;
        let next = fixture.grant(Control::Attended).await;
        let fresh_read = window.hold_next_frame();
        stale_read.try_send(()).unwrap();
        (next, fresh_read)
    };
    let (late, (next, fresh_read)) = futures_util::join!(stale, change);
    assert_ne!(next, first);
    assert!(
        late.is_none(),
        "a frame from the previous target was consumed: {late:?}"
    );
    assert_eq!(window.performed(), 0);

    let fresh = authority.frame(SESSION, &next, None);
    let delay = async {
        eventually(|| window.frames.load(Ordering::SeqCst) == 2).await;
        fresh_read.try_send(()).unwrap();
    };
    let (fresh, ()) = futures_util::join!(fresh, delay);
    let fresh = fresh.expect("the fresh frame was refused behind the old cursor");
    assert_eq!(fresh["sequence"], 1);
    assert_eq!(fresh["jpeg"], FRESH_PIXELS);
    assert_eq!(fresh["capturedAt"], 1_001);
    assert!(authority.frame(SESSION, &first, None).await.is_none());
    assert_eq!(window.performed(), 0);
    authority.shutdown().await.unwrap();
}

#[compio::test]
async fn a_command_is_settled_once_whichever_way_it_ends_and_an_unknown_one_is_refused() {
    let window = Window::acknowledging();
    let fixture = Fixture::new(window.clone(), None, "off");
    let generation = fixture.grant(Control::Attended).await;
    let authority = &fixture.authority;
    let intent = authority.status(SESSION)["task"]["intent"]
        .as_u64()
        .unwrap();
    let begin = |id: &str| json!({"op":"begin","commandID":id,"intent":intent,"capturedAt":now_ms(),"revision":7});
    let ready = |id: &str| json!({"op":"ready","commandID":id,"intent":intent,"capturedAt":now_ms(),"revision":7,"action":{"platform":"macos","type":"setValue","elementID":SLIDER,"text":"8"}});
    let id = |n: u8| format!("20000000-0000-4000-8000-{n:012x}");
    let reports = || fixture.results.lock().unwrap().clone();

    authority.command(SESSION, &generation, begin(&id(1))).await;
    assert!(authority.inhibit(SESSION, &generation).await);
    let late = authority.command(SESSION, &generation, ready(&id(1))).await;
    assert_eq!(late["outcome"], "skipped");
    let again = authority.command(SESSION, &generation, ready(&id(1))).await;
    assert_eq!(again["outcome"], "skipped");
    assert_eq!(
        reports().len(),
        1,
        "drained then late ready: {:?}",
        reports()
    );
    assert_eq!(reports()[0]["reason"], "user_input");

    authority.command(SESSION, &generation, begin(&id(2))).await;
    let cancelled = json!({"op":"cancelled","commandID":id(2),"intent":0,"capturedAt":now_ms()});
    authority
        .command(SESSION, &generation, cancelled.clone())
        .await;
    authority.command(SESSION, &generation, cancelled).await;
    let late = authority.command(SESSION, &generation, ready(&id(2))).await;
    assert_eq!(late["outcome"], "skipped");
    assert_eq!(reports().len(), 2, "cancelled once: {:?}", reports());
    assert_eq!(reports()[1]["outcome"], "cancelled");
    for settled in [1, 2] {
        let reopened = authority
            .command(SESSION, &generation, begin(&id(settled)))
            .await;
        assert_eq!(reopened, json!({"outcome":"refused","reason":"stale"}));
        let late = authority
            .command(SESSION, &generation, ready(&id(settled)))
            .await;
        assert_eq!(late["outcome"], "skipped");
    }
    assert_eq!(reports().len(), 2, "a retained id is never reopened");
    assert!(window.presented.lock().unwrap().is_empty());

    let stranger = authority.command(SESSION, &generation, ready(&id(3))).await;
    assert_eq!(stranger["reason"], "unknown");
    authority.command(SESSION, &generation, ready(&id(3))).await;
    assert_eq!(reports().len(), 3, "an unknown command is refused once");
    assert_eq!(reports()[2]["reason"], "unknown");

    for n in 10..10 + 70 {
        authority.command(SESSION, &generation, ready(&id(n))).await;
    }
    assert_eq!(
        reports().len(),
        73,
        "every distinct unknown command is refused"
    );
    assert_eq!(window.performed(), 0);
    authority.shutdown().await.unwrap();
}

#[compio::test]
async fn a_dispatched_command_is_never_reopened_or_dispatched_twice() {
    let window = Window::acknowledging();
    let fixture = Fixture::new(window.clone(), None, "off");
    let generation = fixture.grant(Control::Attended).await;
    let authority = &fixture.authority;
    let observed = authority.observe(SESSION, &generation).await.unwrap();
    let revision = observed["revision"].as_u64().unwrap();
    let intent = authority.status(SESSION)["task"]["intent"]
        .as_u64()
        .unwrap();
    let id = "20000000-0000-4000-8000-0000000000aa";
    let update = |op: &str| json!({"op":op,"commandID":id,"intent":intent,"capturedAt":now_ms(),"revision":revision,"action":{"platform":"macos","type":"setValue","elementID":SLIDER,"text":"8"}});
    authority
        .command(SESSION, &generation, update("begin"))
        .await;
    let first = authority
        .command(SESSION, &generation, update("ready"))
        .await;
    assert_eq!(first["outcome"], "executed", "{first}");
    assert_eq!(window.performed(), 1);
    let reports = fixture.results.lock().unwrap().len();
    let presented = window.presented.lock().unwrap().len();
    let reopened = authority
        .command(SESSION, &generation, update("begin"))
        .await;
    assert_eq!(reopened, json!({"outcome":"refused","reason":"stale"}));
    for _ in 0..2 {
        let again = authority
            .command(SESSION, &generation, update("ready"))
            .await;
        assert_eq!(again["outcome"], "skipped");
    }
    assert_eq!(window.performed(), 1, "one effect for one command");
    assert_eq!(fixture.results.lock().unwrap().len(), reports);
    assert_eq!(
        window.presented.lock().unwrap().len(),
        presented,
        "a refused update presents nothing"
    );
    authority.shutdown().await.unwrap();
}
