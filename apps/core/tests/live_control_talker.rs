#[path = "live_control_support/mod.rs"]
mod support;

use serde_json::json;
use std::{sync::Arc, time::Duration};
use support::*;
use ycoding_core::platform::interaction::planner::{
    Frame, Settings, Step, Visual,
    talker::{Event, Signal, talk},
};
use ycoding_schema::stringify_json;

const CORRECTION: &str = "Actually, just show me where it is";

struct Session {
    signals: async_channel::Sender<Signal>,
    events: async_channel::Receiver<Event>,
}

impl Session {
    async fn send(&self, signal: Signal) {
        self.signals.send(signal).await.unwrap();
    }

    async fn next(&self) -> Event {
        compio::time::timeout(Duration::from_secs(5), self.events.recv())
            .await
            .expect("an event within five seconds")
            .expect("the talker is running")
    }

    async fn quiet(&self) -> bool {
        compio::time::timeout(Duration::from_millis(200), self.events.recv())
            .await
            .is_err()
    }

    async fn rest(&self) -> Vec<Event> {
        let mut rest = Vec::new();
        while let Ok(Ok(event)) =
            compio::time::timeout(Duration::from_secs(5), self.events.recv()).await
        {
            rest.push(event);
        }
        rest
    }
}

async fn run<F: std::future::Future<Output = ()>>(
    provider: &Arc<Provider>,
    settings: Settings,
    read_only: bool,
    script: impl FnOnce(Session) -> F,
) {
    let (signals, inbox) = async_channel::bounded(16);
    let (outbox, events) = async_channel::bounded(64);
    let planner = Arc::new(planner(provider, VISION, settings));
    futures_util::join!(
        talk(planner, read_only, inbox, outbox),
        script(Session { signals, events })
    );
}

fn instruction(text: &str, intent: u64) -> Signal {
    Signal::Instruction {
        text: text.into(),
        intent,
    }
}

fn reply(step: &str, control: Option<u64>, revision: u64) -> Vec<ycoding_schema::JsonValue> {
    let mut value = proposal(step, control, None);
    value["revision"] = json!(revision);
    text(&value.to_string())
}

fn ready(event: &Event) -> Option<(u64, u64, Option<u64>, &Step)> {
    match event {
        Event::Ready {
            proposal,
            intent,
            captured_ms,
            plan,
        } => Some((*proposal, *intent, *captured_ms, &plan.step)),
        _ => None,
    }
}

fn drag() -> Step {
    Step::Act {
        action: json!({"platform": "macos", "type": "drag", "elementID": SLIDER, "positionPercent": 75}),
        element: Some(SLIDER.into()),
        expected: "Parallel jobs shows 75%".into(),
    }
}

fn spotlight() -> Step {
    Step::Highlight {
        element: Some(SLIDER.into()),
        kind: "spotlight".into(),
        points: Vec::new(),
        label: "Parallel jobs shows 75%".into(),
    }
}

#[compio::test]
async fn an_instruction_streams_begin_delta_and_ready_stamped_with_the_newest_frame() {
    let provider = Provider::with(vec![Reply::Frames(reply("drag", Some(2), 7))]);
    let settings = Settings {
        visual: Visual::Planner,
        ..Settings::default()
    };
    run(&provider, settings, false, |session| async move {
        session
            .send(Signal::Frame(Frame {
                id: "frame-6".into(),
                captured_ms: 1_000,
                ..frame()
            }))
            .await;
        session.send(Signal::Frame(frame())).await;
        session.send(instruction(TASK, 1)).await;
        session.send(Signal::Observation(observation())).await;
        assert_eq!(
            session.next().await,
            Event::Begin {
                proposal: 1,
                intent: 1,
                revision: 7,
                captured_ms: Some(1_234),
            }
        );
        assert!(matches!(session.next().await, Event::Delta { proposal: 1, text } if text.contains("\"drag\"")));
        assert_eq!(
            ready(&session.next().await),
            Some((1, 1, Some(1_234), &drag()))
        );
        session.send(Signal::Stop).await;
        assert!(session.rest().await.is_empty());
    })
    .await;
    let body = stringify_json(&provider.bodies()[0]);
    assert!(body.contains("frame-7"));
    assert!(!body.contains("frame-6"));
}

#[compio::test]
async fn a_correction_during_a_delayed_planner_answer_cancels_it_before_ready() {
    let (started_send, started) = async_channel::bounded(1);
    let (release, held) = async_channel::bounded(1);
    let provider = Provider::with(vec![
        Reply::Held(started_send, held, reply("drag", Some(2), 7)),
        Reply::Frames(reply("highlight", Some(2), 7)),
    ]);
    run(
        &provider,
        Settings::default(),
        false,
        |session| async move {
            session.send(instruction(TASK, 1)).await;
            session.send(Signal::Observation(observation())).await;
            assert!(matches!(
                session.next().await,
                Event::Begin { proposal: 1, .. }
            ));
            started.recv().await.unwrap();
            session.send(instruction(CORRECTION, 2)).await;
            session.send(Signal::Observation(observation())).await;
            assert_eq!(
                session.next().await,
                Event::Cancelled {
                    proposal: 1,
                    reason: "superseded".into(),
                }
            );
            assert!(matches!(
                session.next().await,
                Event::Begin {
                    proposal: 2,
                    intent: 2,
                    ..
                }
            ));
            assert!(matches!(
                session.next().await,
                Event::Delta { proposal: 2, .. }
            ));
            assert_eq!(
                ready(&session.next().await),
                Some((2, 2, None, &spotlight()))
            );
            let _ = release.try_send(());
            session.send(Signal::Stop).await;
            assert!(session.rest().await.is_empty());
        },
    )
    .await;
    let bodies = provider.bodies();
    assert_eq!(bodies.len(), 2);
    let corrected = stringify_json(&bodies[1]);
    assert!(corrected.contains(CORRECTION));
    assert!(
        corrected.contains(TASK),
        "a correction keeps the instruction it corrects"
    );
}

#[compio::test]
async fn speech_onset_holds_a_finished_proposal_until_the_user_stops_speaking() {
    let (started_send, started) = async_channel::bounded(1);
    let (release, held) = async_channel::bounded(1);
    let provider = Provider::with(vec![Reply::Held(
        started_send,
        held,
        reply("drag", Some(2), 7),
    )]);
    run(
        &provider,
        Settings::default(),
        false,
        |session| async move {
            session.send(instruction(TASK, 1)).await;
            session.send(Signal::Observation(observation())).await;
            assert!(matches!(
                session.next().await,
                Event::Begin { proposal: 1, .. }
            ));
            started.recv().await.unwrap();
            session.send(Signal::Speech).await;
            release.send(()).await.unwrap();
            assert!(matches!(
                session.next().await,
                Event::Delta { proposal: 1, .. }
            ));
            assert!(session.quiet().await, "no Ready while the user speaks");
            session.send(Signal::SpeechEnded).await;
            assert_eq!(ready(&session.next().await), Some((1, 1, None, &drag())));
            session.send(Signal::Stop).await;
            assert!(session.rest().await.is_empty());
        },
    )
    .await;
}

#[compio::test]
async fn a_spoken_correction_discards_the_held_proposal() {
    let (started_send, started) = async_channel::bounded(1);
    let (release, held) = async_channel::bounded(1);
    let provider = Provider::with(vec![
        Reply::Held(started_send, held, reply("drag", Some(2), 7)),
        Reply::Frames(reply("highlight", Some(2), 7)),
    ]);
    run(
        &provider,
        Settings::default(),
        false,
        |session| async move {
            session.send(instruction(TASK, 1)).await;
            session.send(Signal::Observation(observation())).await;
            session.next().await;
            started.recv().await.unwrap();
            session.send(Signal::Speech).await;
            release.send(()).await.unwrap();
            session.next().await;
            assert!(session.quiet().await);
            session.send(instruction(CORRECTION, 2)).await;
            session.send(Signal::Observation(observation())).await;
            assert_eq!(
                session.next().await,
                Event::Cancelled {
                    proposal: 1,
                    reason: "superseded".into(),
                }
            );
            assert!(matches!(
                session.next().await,
                Event::Begin { proposal: 2, .. }
            ));
            session.next().await;
            assert_eq!(
                ready(&session.next().await),
                Some((2, 2, None, &spotlight()))
            );
            session.send(Signal::Stop).await;
            assert!(session.rest().await.is_empty());
        },
    )
    .await;
}

#[compio::test]
async fn revisable_speech_alone_never_starts_a_plan() {
    let provider = Provider::with(Vec::new());
    run(
        &provider,
        Settings::default(),
        false,
        |session| async move {
            session.send(Signal::Observation(observation())).await;
            session.send(Signal::Speech).await;
            session.send(Signal::Speech).await;
            session.send(Signal::SpeechEnded).await;
            session.send(Signal::Stop).await;
            assert!(session.rest().await.is_empty());
        },
    )
    .await;
    assert!(provider.bodies().is_empty());
}

#[compio::test]
async fn stop_control_cancels_the_in_flight_proposal_and_ends_the_loop() {
    let (started_send, started) = async_channel::bounded(1);
    let (_release, held) = async_channel::bounded::<()>(1);
    let provider = Provider::with(vec![Reply::Held(
        started_send,
        held,
        reply("drag", Some(2), 7),
    )]);
    run(
        &provider,
        Settings::default(),
        false,
        |session| async move {
            session.send(instruction(TASK, 1)).await;
            session.send(Signal::Observation(observation())).await;
            session.next().await;
            started.recv().await.unwrap();
            session.send(Signal::Stop).await;
            assert_eq!(
                session.next().await,
                Event::Cancelled {
                    proposal: 1,
                    reason: "stopped".into(),
                }
            );
            assert!(session.rest().await.is_empty());
            assert!(session.signals.send(instruction(TASK, 2)).await.is_err());
        },
    )
    .await;
    assert_eq!(provider.bodies().len(), 1);
}

#[compio::test]
async fn a_pause_cancels_the_proposal_and_resume_waits_for_a_fresh_observation() {
    let (started_send, started) = async_channel::bounded(1);
    let (_release, held) = async_channel::bounded::<()>(1);
    let provider = Provider::with(vec![
        Reply::Held(started_send, held, reply("drag", Some(2), 7)),
        Reply::Frames(reply("drag", Some(2), 9)),
    ]);
    run(
        &provider,
        Settings::default(),
        false,
        |session| async move {
            session.send(instruction(TASK, 1)).await;
            session.send(Signal::Observation(observation())).await;
            session.next().await;
            started.recv().await.unwrap();
            session
                .send(Signal::Pause {
                    reason: "user_takeover".into(),
                })
                .await;
            assert_eq!(
                session.next().await,
                Event::Cancelled {
                    proposal: 1,
                    reason: "user_takeover".into(),
                }
            );
            let mut during = observation();
            during.revision = 8;
            session.send(Signal::Observation(during)).await;
            assert!(session.quiet().await, "nothing is planned while paused");
            session.send(Signal::Resume { intent: 2 }).await;
            assert!(session.quiet().await, "resume needs a fresh observation");
            let mut fresh = observation();
            fresh.revision = 9;
            session.send(Signal::Observation(fresh)).await;
            assert_eq!(
                session.next().await,
                Event::Begin {
                    proposal: 2,
                    intent: 2,
                    revision: 9,
                    captured_ms: None,
                }
            );
            session.next().await;
            assert!(matches!(
                ready(&session.next().await),
                Some((2, 2, None, Step::Act { .. }))
            ));
            session.send(Signal::Stop).await;
            assert!(session.rest().await.is_empty());
        },
    )
    .await;
    let bodies = provider.bodies();
    assert_eq!(bodies.len(), 2);
    assert!(stringify_json(&bodies[1]).contains(TASK));
}

#[compio::test]
async fn stop_action_ends_the_task_and_the_next_instruction_starts_fresh() {
    let (started_send, started) = async_channel::bounded(1);
    let (_release, held) = async_channel::bounded::<()>(1);
    let provider = Provider::with(vec![
        Reply::Held(started_send, held, reply("drag", Some(2), 7)),
        Reply::Frames(reply("highlight", Some(2), 8)),
    ]);
    run(
        &provider,
        Settings::default(),
        false,
        |session| async move {
            session.send(instruction(TASK, 1)).await;
            session.send(Signal::Observation(observation())).await;
            session.next().await;
            started.recv().await.unwrap();
            session.send(Signal::StopAction).await;
            assert_eq!(
                session.next().await,
                Event::Cancelled {
                    proposal: 1,
                    reason: "stop_action".into(),
                }
            );
            let mut fresh = observation();
            fresh.revision = 8;
            session.send(Signal::Observation(fresh)).await;
            assert!(session.quiet().await, "the stopped task plans nothing");
            session.send(instruction(CORRECTION, 2)).await;
            session
                .send(Signal::Observation({
                    let mut again = observation();
                    again.revision = 8;
                    again
                }))
                .await;
            assert!(matches!(
                session.next().await,
                Event::Begin {
                    proposal: 2,
                    intent: 2,
                    ..
                }
            ));
            session.send(Signal::Stop).await;
            session.rest().await;
        },
    )
    .await;
    let second = stringify_json(&provider.bodies()[1]);
    assert!(second.contains(CORRECTION));
    assert!(!second.contains(TASK));
}

#[compio::test]
async fn the_next_step_waits_for_a_fresh_observation_and_sees_the_last_outcome() {
    let provider = Provider::with(vec![
        Reply::Frames(reply("drag", Some(2), 7)),
        Reply::Frames(reply("guidance", None, 8)),
    ]);
    run(
        &provider,
        Settings::default(),
        false,
        |session| async move {
            session.send(instruction(TASK, 1)).await;
            session.send(Signal::Observation(observation())).await;
            session.next().await;
            session.next().await;
            assert_eq!(ready(&session.next().await), Some((1, 1, None, &drag())));
            session
                .send(Signal::Outcome("drag dispatched; value unverified".into()))
                .await;
            session.send(Signal::Observation(observation())).await;
            assert!(session.quiet().await, "the same revision plans nothing");
            let mut fresh = observation();
            fresh.revision = 8;
            session.send(Signal::Observation(fresh)).await;
            assert_eq!(
                session.next().await,
                Event::Begin {
                    proposal: 2,
                    intent: 1,
                    revision: 8,
                    captured_ms: None,
                }
            );
            session.next().await;
            assert!(matches!(
                ready(&session.next().await),
                Some((2, 1, None, Step::Guidance { .. }))
            ));
            let mut later = observation();
            later.revision = 9;
            session.send(Signal::Observation(later)).await;
            assert!(session.quiet().await, "guidance ends the task");
            session.send(Signal::Stop).await;
            assert!(session.rest().await.is_empty());
        },
    )
    .await;
    let bodies = provider.bodies();
    assert_eq!(bodies.len(), 2);
    assert!(stringify_json(&bodies[1]).contains("drag dispatched; value unverified"));
}

#[compio::test]
async fn an_unreachable_planner_cancels_with_planner_offline() {
    let provider = Provider::with(vec![Reply::Offline]);
    run(
        &provider,
        Settings::default(),
        false,
        |session| async move {
            session.send(instruction(TASK, 1)).await;
            session.send(Signal::Observation(observation())).await;
            session.next().await;
            assert_eq!(
                session.next().await,
                Event::Cancelled {
                    proposal: 1,
                    reason: "planner_offline".into(),
                }
            );
            session.send(Signal::Stop).await;
            assert!(session.rest().await.is_empty());
        },
    )
    .await;
}

#[compio::test]
#[ignore = "needs local llama-server routes named in YCODING_LIVE_CONTROL_REAL"]
async fn real_local_talker_takes_a_correction_mid_proposal() {
    let config: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(std::env::var("YCODING_LIVE_CONTROL_REAL").unwrap()).unwrap(),
    )
    .unwrap();
    let route = config["routes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|route| route["role"] == "tool")
        .unwrap();
    let mut wire = ycoding_ai::route::Route::openai_chat();
    wire.endpoint =
        ycoding_ai::route::Endpoint::new(route["url"].as_str().unwrap(), "/chat/completions");
    let planner = Arc::new(
        ycoding_core::platform::interaction::planner::Planner::new(
            ycoding_ai::route::Executor::new(ycoding_ai::route::Executor::http_client().unwrap()),
            wire.model(route["model"].as_str().unwrap()),
            ycoding_core::platform::interaction::planner::Capabilities {
                tools: true,
                structured: true,
                images: false,
            },
            Settings {
                local_only: true,
                ..Settings::default()
            },
        )
        .unwrap(),
    );
    let (signals, inbox) = async_channel::bounded(16);
    let (outbox, events) = async_channel::bounded(256);
    let started = std::time::Instant::now();
    let script = async {
        signals.send(Signal::Frame(frame())).await.unwrap();
        signals.send(instruction(TASK, 1)).await.unwrap();
        signals
            .send(Signal::Observation(observation()))
            .await
            .unwrap();
        let mut log = Vec::new();
        let mut corrected = false;
        loop {
            let event = compio::time::timeout(Duration::from_secs(120), events.recv())
                .await
                .unwrap()
                .unwrap();
            let elapsed = started.elapsed().as_millis() as u64;
            if let Event::Begin { proposal: 1, .. } = event
                && !corrected
            {
                corrected = true;
                signals.send(instruction(CORRECTION, 2)).await.unwrap();
                signals
                    .send(Signal::Observation(observation()))
                    .await
                    .unwrap();
            }
            let done = matches!(
                &event,
                Event::Ready { proposal: 2, .. } | Event::Cancelled { proposal: 2, .. }
            );
            if !matches!(event, Event::Delta { .. }) {
                log.push(json!({"ms": elapsed, "event": format!("{event:?}")}));
            }
            if done {
                break;
            }
        }
        signals.send(Signal::Stop).await.unwrap();
        log
    };
    let (_, log) = futures_util::join!(talk(planner, false, inbox, outbox), script);
    let text = log
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    println!("{text}");
    std::fs::write(
        config["out"]
            .as_str()
            .unwrap()
            .replace(".jsonl", "-talker.jsonl"),
        text + "\n",
    )
    .unwrap();
}

#[compio::test]
async fn the_newest_correction_reaches_the_planner_whole_after_a_long_task() {
    let provider = Provider::with(vec![Reply::Frames(reply("highlight", Some(2), 7))]);
    let task = "Set parallel jobs carefully. ".repeat(70);
    let middle = "Use the Build Settings window only.";
    let tail = " Only show me, do not change it.";
    let restriction = "ก".repeat(4096 - tail.chars().count()) + tail;
    assert_eq!(restriction.chars().count(), 4096);
    let (task_text, newest) = (task.clone(), restriction.clone());
    run(
        &provider,
        Settings::default(),
        false,
        |session| async move {
            session.send(instruction(&task_text, 1)).await;
            session.send(instruction(middle, 2)).await;
            session.send(instruction(&newest, 3)).await;
            session.send(Signal::Observation(observation())).await;
            assert!(matches!(
                session.next().await,
                Event::Begin { intent: 3, .. }
            ));
            session.next().await;
            assert!(ready(&session.next().await).is_some());
            session.send(Signal::Stop).await;
            session.rest().await;
        },
    )
    .await;
    let body = stringify_json(&provider.bodies()[0]);
    assert!(
        body.contains(&restriction),
        "the newest correction is whole"
    );
    assert!(body.contains(middle));
    assert!(body.contains("Set parallel jobs carefully."));
}

#[compio::test]
async fn resume_after_a_restarted_stream_never_plans_from_old_frames_and_uses_frame_one_at_once() {
    let provider = Provider::with(vec![
        Reply::Frames(reply("drag", Some(2), 7)),
        Reply::Frames(reply("drag", Some(2), 9)),
        Reply::Frames(reply("drag", Some(2), 10)),
    ]);
    let settings = Settings {
        visual: Visual::Planner,
        ..Settings::default()
    };
    let old = |id: &str| Frame {
        id: id.into(),
        captured_ms: 1_234,
        ..frame()
    };
    run(&provider, settings, false, |session| async move {
        session.send(Signal::Frame(old("frame-120"))).await;
        session.send(instruction(TASK, 1)).await;
        session.send(Signal::Observation(observation())).await;
        assert!(matches!(
            session.next().await,
            Event::Begin {
                captured_ms: Some(1_234),
                ..
            }
        ));
        session.next().await;
        assert!(ready(&session.next().await).is_some());
        session
            .send(Signal::Pause {
                reason: "user_takeover".into(),
            })
            .await;
        session.send(Signal::Frame(old("frame-121"))).await;
        session.send(Signal::Resume { intent: 2 }).await;
        session.send(instruction(TASK, 2)).await;
        let mut fresh = observation();
        fresh.revision = 9;
        session.send(Signal::Observation(fresh)).await;
        assert_eq!(
            session.next().await,
            Event::Begin {
                proposal: 2,
                intent: 2,
                revision: 9,
                captured_ms: None,
            }
        );
        session.next().await;
        assert!(ready(&session.next().await).is_some());
        session
            .send(Signal::Frame(Frame {
                id: "frame-1".into(),
                captured_ms: 9_000,
                epoch: 1,
                ..frame()
            }))
            .await;
        let mut next = observation();
        next.revision = 10;
        session.send(Signal::Observation(next)).await;
        assert!(matches!(
            session.next().await,
            Event::Begin {
                proposal: 3,
                captured_ms: Some(9_000),
                ..
            }
        ));
        session.next().await;
        assert!(ready(&session.next().await).is_some());
        session.send(Signal::Stop).await;
        assert!(session.rest().await.is_empty());
    })
    .await;
    let bodies = provider
        .bodies()
        .iter()
        .map(stringify_json)
        .collect::<Vec<_>>();
    assert_eq!(bodies.len(), 3);
    assert!(bodies[0].contains("frame-120"));
    assert!(!bodies[1].contains("frame-12"), "{}", bodies[1]);
    assert!(!bodies[1].contains(PNG));
    assert!(bodies[2].contains("frame-1"));
    assert!(!bodies[2].contains("frame-12"));
}

fn picture(id: &str, epoch: u64, captured_ms: u64) -> Signal {
    Signal::Frame(Frame {
        id: id.into(),
        captured_ms,
        epoch,
        ..frame()
    })
}

fn planner_sees_pictures() -> Settings {
    Settings {
        visual: Visual::Planner,
        ..Settings::default()
    }
}

async fn pause_and_resume_at_the_end_of_a_stream(session: &Session) {
    session.send(instruction(TASK, 1)).await;
    session.send(picture("frame-120", 0, 5_000)).await;
    session
        .send(Signal::Pause {
            reason: "user_takeover".into(),
        })
        .await;
    session.send(Signal::Resume { intent: 2 }).await;
}

#[compio::test]
async fn a_delayed_fresh_frame_never_lets_the_planner_see_the_picture_from_before_the_pause() {
    let provider = Provider::with(vec![Reply::Frames(reply("drag", Some(2), 9))]);
    run(
        &provider,
        planner_sees_pictures(),
        false,
        |session| async move {
            pause_and_resume_at_the_end_of_a_stream(&session).await;
            session.send(picture("frame-120", 0, 5_000)).await;
            let mut fresh = observation();
            fresh.revision = 9;
            session.send(Signal::Observation(fresh)).await;
            assert_eq!(
                session.next().await,
                Event::Begin {
                    proposal: 1,
                    intent: 2,
                    revision: 9,
                    captured_ms: None,
                }
            );
            session.send(Signal::Stop).await;
            session.rest().await;
        },
    )
    .await;
    assert!(!stringify_json(&provider.bodies()[0]).contains("frame-120"));
}

#[compio::test]
async fn the_restarted_stream_is_accepted_and_a_late_callback_from_the_old_one_is_ignored() {
    let provider = Provider::with(vec![Reply::Frames(reply("drag", Some(2), 9))]);
    run(
        &provider,
        planner_sees_pictures(),
        false,
        |session| async move {
            pause_and_resume_at_the_end_of_a_stream(&session).await;
            session.send(picture("frame-1", 1, 6_000)).await;
            session.send(picture("frame-120", 0, 5_000)).await;
            let mut fresh = observation();
            fresh.revision = 9;
            session.send(Signal::Observation(fresh)).await;
            assert_eq!(
                session.next().await,
                Event::Begin {
                    proposal: 1,
                    intent: 2,
                    revision: 9,
                    captured_ms: Some(6_000),
                }
            );
            session.send(Signal::Stop).await;
            session.rest().await;
        },
    )
    .await;
    let body = stringify_json(&provider.bodies()[0]);
    assert!(body.contains("frame-1"));
    assert!(!body.contains("frame-120"));
}

#[compio::test]
async fn an_old_generation_frame_with_a_newer_timestamp_never_replaces_the_fresh_frame() {
    let provider = Provider::with(vec![Reply::Frames(reply("drag", Some(2), 9))]);
    run(
        &provider,
        planner_sees_pictures(),
        false,
        |session| async move {
            pause_and_resume_at_the_end_of_a_stream(&session).await;
            session.send(picture("frame-late", 0, 9_999)).await;
            session.send(picture("frame-1", 1, 6_000)).await;
            session.send(picture("frame-later", 0, 99_999)).await;
            let mut fresh = observation();
            fresh.revision = 9;
            session.send(Signal::Observation(fresh)).await;
            assert_eq!(
                session.next().await,
                Event::Begin {
                    proposal: 1,
                    intent: 2,
                    revision: 9,
                    captured_ms: Some(6_000),
                }
            );
            session.send(Signal::Stop).await;
            session.rest().await;
        },
    )
    .await;
    let body = stringify_json(&provider.bodies()[0]);
    assert!(body.contains("frame-1"));
    assert!(!body.contains("frame-late"));
}
