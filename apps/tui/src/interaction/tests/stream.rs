use super::*;
use futures_util::FutureExt;
use ycoding_client::voice_device::{LiveVoiceEvent, SpeechInput, SpeechOutput};

fn press(action: &str, id: &str) -> Value {
    let mut event = changed(action);
    event["id"] = id.into();
    event
}

fn capabilities() -> Value {
    json!({"pill":true,"speech":{
        "input":"local","local_model":"/synthetic/streaming","output":"silent",
        "language":"th-TH","stop_phrases":["หยุดควบคุม"]
    }})
}

fn listen(app: &mut App, status: &Value) -> voice::Fake {
    let device = voice::fake(app);
    observe_live(app, &press("listen", "evt_start"));
    read_with(app, status.clone());
    if status["state"] == "unavailable" {
        detail(app, FIRST);
    }
    let caps = due(app).unwrap();
    assert_eq!(call(&caps).0, "session.interaction.capabilities");
    assert!(!take_listen(app));
    settle(app, caps, capabilities());
    assert!(device.started.is_empty());
    audio(app, status, "preparing");
    assert!(take_listen(app));
    assert!(!take_listen(app));
    assert!(!app.voice.is_active());
    assert!(due(app).is_none());
    device
}

fn event(app: &mut App, device: &voice::Fake, update: LiveVoiceEvent) {
    device.events.try_send(update).unwrap();
    let event = voice::next(&app.interaction).now_or_never().unwrap();
    voice::apply(app, event);
}

fn audio(app: &mut App, status: &Value, phase: &str) -> String {
    if status["state"] == "unavailable" {
        detail(app, FIRST);
    }
    let job = due(app).expect("audio status");
    let (operation, scope, request) = call(&job);
    assert_eq!(operation, "session.interaction.request");
    assert_eq!(scope, &Scope::Session("ses_live".into()));
    let caption = request["pillAudio"]["text"].as_str().unwrap().to_owned();
    assert!(caption.chars().count() <= 160 && !caption.chars().any(char::is_control));
    let mut audio = json!({"phase":phase,"text":caption});
    if status["state"] != "unavailable" {
        audio["generation"] = FIRST.into();
    }
    assert_eq!(
        request,
        &json!({"params":{"sessionID":"ses_live"},"payload":{"platform":"macos","control":"attended"},"pillAudio":audio})
    );
    settle(app, job, status.clone());
    caption
}

fn detail(app: &mut App, revealed: &str) {
    let check = due(app).unwrap();
    assert_eq!(
        call(&check),
        (
            "session.interaction.detail",
            &Scope::Session("ses_live".into()),
            &json!({"params":{"sessionID":"ses_live"}})
        )
    );
    settle(app, check, json!({"revealed":revealed}));
}

fn attached(name: &str, status: &Value) -> App {
    let mut app = session("ses_live");
    app.interaction.claims = Some(claims(name));
    app.draft.insert("Preserve the typed prompt");
    read_with(&mut app, status.clone());
    app
}

fn spoken(utterance: u64, text: &str) -> LiveVoiceEvent {
    LiveVoiceEvent::Instruction {
        utterance,
        text: text.into(),
    }
}

#[test]
fn an_explicit_press_uses_the_local_device_and_only_stable_utterances_steer_once() {
    for (mode, paused_grant) in [
        (None, true),
        (None, false),
        (Some("attended"), false),
        (Some("show_me"), false),
    ] {
        let mut status = paused();
        if !paused_grant {
            status["state"] = "active".into();
            status.as_object_mut().unwrap().remove("reason");
        }
        if let Some(mode) = mode {
            status["control"] = mode.into();
        }
        let mut app = attached(&format!("local-{mode:?}"), &status);
        let device = listen(&mut app, &status);
        let (settings, safety) = device.started.try_recv().unwrap();
        assert_eq!(settings.language, "th-TH");
        assert_eq!(settings.stop_phrases, ["หยุดควบคุม"]);
        assert_eq!(settings.output, SpeechOutput::Silent);
        assert_eq!(
            settings.input,
            SpeechInput::Local {
                model: "/synthetic/streaming".into()
            }
        );
        event(&mut app, &device, spoken(0, "not ready"));
        assert!(due(&mut app).is_none());
        event(&mut app, &device, LiveVoiceEvent::Listening);
        audio(&mut app, &status, "listening");
        safety.inhibit();
        let onset = voice::next(&app.interaction).now_or_never().unwrap();
        voice::apply(&mut app, onset);
        let inhibit = due(&mut app).unwrap();
        assert_eq!(
            control(&inhibit),
            &json!({"action":"inhibit","generation":FIRST})
        );
        settle(&mut app, inhibit, status.clone());
        event(
            &mut app,
            &device,
            LiveVoiceEvent::Partial {
                utterance: 1,
                text: "draft".into(),
            },
        );
        event(&mut app, &device, spoken(1, "   "));
        assert!(due(&mut app).is_none());
        let mut ids = Vec::new();
        for (utterance, instruction) in [(2, "Set eight jobs"), (3, "เพิ่มอีกหนึ่ง")]
        {
            event(&mut app, &device, spoken(utterance, instruction));
            let steer = due(&mut app).expect("one spoken correction");
            let id = control(&steer)["requestID"].as_str().unwrap().to_owned();
            assert!((1..=128).contains(&id.len()) && !ids.contains(&id));
            assert_eq!(
                call(&steer),
                (
                    "session.interaction.control",
                    &Scope::Session("ses_live".into()),
                    &json!({"params":{"sessionID":"ses_live"},"payload":{"action":"steer","generation":FIRST,"text":instruction,"source":"spoken","requestID":id}})
                )
            );
            ids.push(id);
            event(&mut app, &device, spoken(utterance, instruction));
            assert!(due(&mut app).is_none());
            settle(&mut app, steer, status.clone());
            assert!(due(&mut app).is_none());
        }
        assert_eq!(app.draft.text(), "Preserve the typed prompt");
        assert!(!app.voice.is_active());
        assert_eq!(can_resume(&app), paused_grant);
        observe_live(&mut app, &press("end_voice", "evt_end"));
        assert!(device.events.is_closed());
        read_with(&mut app, status.clone());
        assert!(due(&mut app).is_none());
        observe_live(&mut app, &press("listen", "evt_start"));
        read_with(&mut app, status.clone());
        assert!(due(&mut app).is_none());
    }
}

#[test]
fn permission_failure_and_unexpected_end_are_visible_and_release_the_device() {
    for (label, update) in [
        (
            "denied",
            LiveVoiceEvent::Failed("Microphone denied by macOS.\nCheck access.".into()),
        ),
        ("ended", LiveVoiceEvent::Ended),
    ] {
        let status = paused();
        let mut app = attached(label, &status);
        let device = listen(&mut app, &status);
        event(&mut app, &device, update);
        assert!(device.events.is_closed());
        let message = audio(&mut app, &status, "failed");
        assert!(!message.is_empty());
        if label == "denied" {
            assert!(message.contains("Microphone denied"));
        }
        app.modal = Modal::Interaction;
        for size in [NARROW, WIDE] {
            let rendered = text(&app, size);
            assert!(
                rendered.contains("macOS control paused") && rendered.contains("x Stop control")
            );
        }
        assert!(due(&mut app).is_none());
    }
}

#[test]
fn a_changed_owner_stop_or_disconnect_discards_queued_speech_and_late_events() {
    for end in [
        "stop",
        "disconnect",
        "generation",
        "opener",
        "session",
        "decision",
        "remote",
        "end_voice",
    ] {
        let status = paused();
        let mut app = attached(&format!("retire-{end}"), &status);
        let device = listen(&mut app, &status);
        event(&mut app, &device, LiveVoiceEvent::Listening);
        let updating = due(&mut app).unwrap();
        event(&mut app, &device, spoken(0, "Do not send"));
        let late = {
            device.events.try_send(spoken(1, "Late")).unwrap();
            voice::next(&app.interaction).now_or_never().unwrap()
        };
        match end {
            "stop" => assert_stop_is_sendable(&mut app),
            "disconnect" => disconnected(&mut app),
            "opener" => ycoding_client::interaction::claim_pill(
                app.interaction.claims.as_ref().unwrap(),
                "ses_live",
                "desktop:1",
            )
            .unwrap(),
            "session" => app.switch("ses_elsewhere".into()),
            "remote" => app.remote_runtime = true,
            "end_voice" => observe_live(&mut app, &press("end_voice", "evt_end")),
            _ => {
                invalidate(&mut app, None);
                let next = if end == "decision" {
                    attended("paused")
                } else {
                    json!({"state":"active","platform":"macos","generation":SECOND,"label":"New"})
                };
                read_with(&mut app, next);
            }
        }
        settle(&mut app, updating, status.clone());
        voice::apply(&mut app, late);
        if let Some(job) = due(&mut app) {
            assert_eq!(job.call.operation, "session.interaction.status", "{end}");
            settle(&mut app, job, status);
        }
        assert!(due(&mut app).is_none(), "{end}");
        assert!(device.events.is_closed(), "{end}");
    }
}

#[test]
fn stop_phrase_preempts_an_audio_update_and_never_becomes_a_prompt() {
    let status = paused();
    let mut app = attached("stop-phrase", &status);
    let device = listen(&mut app, &status);
    event(&mut app, &device, LiveVoiceEvent::Listening);
    let updating = due(&mut app).unwrap();
    let (_, safety) = device.started.try_recv().unwrap();
    safety.inhibit();
    safety.stop_control();
    let event = voice::next(&app.interaction).now_or_never().unwrap();
    voice::apply(&mut app, event);
    let stop = due(&mut app).unwrap();
    assert_eq!(stop.call.operation, "session.interaction.stop");
    assert_eq!(stop.call.request["payload"], json!({"generation":FIRST}));
    assert!(device.events.is_closed());
    settle(&mut app, updating, status);
    assert!(due(&mut app).is_none());
}

#[test]
fn a_lost_steer_reply_never_replays_the_prompt_even_after_reconnect() {
    let status = paused();
    let mut app = attached("lost-steer", &status);
    let device = listen(&mut app, &status);
    event(&mut app, &device, LiveVoiceEvent::Listening);
    audio(&mut app, &status, "listening");
    event(&mut app, &device, spoken(3, "Set the limit"));
    let steer = due(&mut app).unwrap();
    assert_eq!(control(&steer)["source"], "spoken");
    apply(
        &mut app,
        Outcome {
            serial: steer.serial,
            pill: steer.pill,
            lost: true,
            result: Err("timeout".into()),
        },
    );
    assert!(device.events.is_closed());
    if let Some(job) = due(&mut app) {
        assert_ne!(job.call.operation, "session.interaction.control");
        assert!(job.is_read() || job.call.request["pillAudio"]["phase"] == "failed");
    }
    disconnected(&mut app);
    read_with(&mut app, status);
    assert!(due(&mut app).is_none());
    assert_eq!(app.draft.text(), "Preserve the typed prompt");
}

#[test]
fn an_idle_press_rechecks_the_revealed_instance_before_first_spoken() {
    for revealed in [FIRST, SECOND] {
        let directory = claims(&format!("idle-{revealed}"));
        let mut app = pill_app(&directory);
        open(&mut app, json!({"pill":true}));
        let reveal = due(&mut app).unwrap();
        let status = json!({"state":"unavailable"});
        settle(&mut app, reveal, status.clone());
        let device = listen(&mut app, &status);
        event(&mut app, &device, LiveVoiceEvent::Listening);
        audio(&mut app, &status, "listening");
        event(&mut app, &device, spoken(0, "Show me the slider"));
        detail(&mut app, revealed);
        if revealed == FIRST {
            let first = due(&mut app).unwrap();
            assert_eq!(first.call.operation, "session.interaction.request");
            assert_eq!(
                first.call.request,
                json!({"params":{"sessionID":"ses_live"},"payload":{"platform":"macos","control":"attended"},"firstSpoken":"Show me the slider"})
            );
            settle(
                &mut app,
                first,
                json!({"state":"pending","platform":"macos","generation":SECOND}),
            );
        }
        assert!(device.events.is_closed());
        assert!(due(&mut app).is_none());
    }
}

#[test]
fn neither_durable_history_nor_a_missing_malformed_or_unknown_identity_requests_audio() {
    for kind in [
        "no-id",
        "bad-id",
        "durable",
        "bad-generation",
        "voice-off",
        "unknown-control",
        "expired",
        "non-mac",
    ] {
        let mut status = paused();
        let mut app = attached(&format!("not-live-{kind}"), &status);
        let mut event = press("listen", kind);
        match kind {
            "no-id" => event["id"] = Value::Null,
            "bad-id" => event["id"] = "\u{7}".into(),
            "durable" => event["durable"] = json!({"seq":2,"aggregateID":"ses_live"}),
            "bad-generation" => event["data"]["generation"] = "garbage".into(),
            "voice-off" => {
                status["task"] = json!({"intent":1,"pendingDecisions":0,"voice":"off"});
            }
            "unknown-control" => status["control"] = "unknown".into(),
            "expired" => {
                status = json!({"state":"stopped","platform":"macos","generation":FIRST,"cleanup":"complete","reason":"expired"})
            }
            _ => status["platform"] = "chrome".into(),
        }
        observe_live(&mut app, &event);
        if let Some(read) = due(&mut app) {
            assert_eq!(read.call.operation, "session.interaction.status");
            settle(&mut app, read, status);
        }
        assert!(due(&mut app).is_none(), "{kind}");
    }
}

#[test]
fn compio_keeps_the_microphone_exclusive_and_revokes_a_not_yet_dispatched_steer() {
    let status = paused();
    let mut app = attached("real-claim", &status);
    let device = voice::fake(&mut app);
    let directory = app.interaction.claims.clone().unwrap();
    compio::runtime::Runtime::new()
        .unwrap()
        .block_on(async move {
            observe_live(&mut app, &press("listen", "evt_start"));
            read_with(&mut app, status.clone());
            assert!(due(&mut app).is_none(), "wait for the blocking claim");
            let claimed = compio::time::timeout(
                std::time::Duration::from_secs(5),
                voice::next(&app.interaction),
            )
            .await
            .unwrap();
            voice::apply(&mut app, claimed);
            let caps = due(&mut app).unwrap();
            assert!(caps.permit.as_ref().unwrap().current().await);
            settle(&mut app, caps, capabilities());
            audio(&mut app, &status, "preparing");
            assert!(take_listen(&mut app));
            event(&mut app, &device, LiveVoiceEvent::Listening);
            audio(&mut app, &status, "listening");
            event(
                &mut app,
                &device,
                spoken(0, "Do not dispatch after owner change"),
            );
            let steer = due(&mut app).unwrap();
            assert_eq!(control(&steer)["source"], "spoken");
            let permit = steer.permit.as_ref().unwrap();
            assert!(permit.current().await);
            compio::runtime::spawn_blocking(move || {
                use ycoding_client::interaction::{claim_pill, claim_pill_voice};
                assert!(
                    claim_pill_voice(&directory, "ses_live", FIRST, "desktop:1")
                        .unwrap()
                        .is_none()
                );
                claim_pill(&directory, "ses_live", "desktop:1").unwrap();
            })
            .await
            .unwrap();
            assert!(!permit.current().await);
            let lost = compio::time::timeout(
                std::time::Duration::from_secs(5),
                voice::next(&app.interaction),
            )
            .await
            .unwrap();
            voice::apply(&mut app, lost);
            assert!(device.events.is_closed());
            settle(&mut app, steer, status);
            assert!(due(&mut app).is_none());
        });
}
