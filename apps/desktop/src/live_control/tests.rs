use super::*;
use serde_json::json;

#[test]
fn only_a_stable_instruction_becomes_steering_and_older_utterances_are_ignored() {
    let mut transcript = Transcript::default();
    let partial = |utterance, text: &str| LiveVoiceEvent::Partial {
        utterance,
        text: text.into(),
    };
    let stable = |utterance, text: &str| LiveVoiceEvent::Instruction {
        utterance,
        text: text.into(),
    };
    assert_eq!(transcript.observe(1, &partial(1, "Find the build")), None);
    assert_eq!(transcript.partial(), "Find the build");
    assert_eq!(transcript.stable(), "");
    assert_eq!(
        transcript.observe(1, &stable(1, " Find the build settings ")),
        Some("Find the build settings".into())
    );
    assert_eq!(transcript.partial(), "");
    assert_eq!(transcript.observe(1, &stable(1, "late duplicate")), None);
    assert_eq!(transcript.observe(1, &partial(0, "stale partial")), None);
    assert_eq!(transcript.partial(), "");
    assert_eq!(transcript.observe(1, &stable(2, "   ")), None);
    assert_eq!(transcript.stable(), "Find the build settings");
    transcript.observe(1, &partial(3, "Actually"));
    transcript.observe(1, &LiveVoiceEvent::Ended);
    assert_eq!(
        transcript.partial(),
        "",
        "End voice discards partial speech"
    );
    let boundary = "a".repeat(MAX_INSTRUCTION);
    assert_eq!(
        transcript.observe(1, &stable(4, &boundary)),
        Some(boundary.clone()),
        "an instruction at the limit is kept whole"
    );
    assert_eq!(
        transcript.observe(1, &stable(5, &"b".repeat(MAX_INSTRUCTION + 1))),
        None,
        "an oversized instruction is rejected, never cut into a different instruction"
    );
    assert_eq!(transcript.stable(), boundary);
}

#[test]
fn a_second_escape_within_one_second_stops_control_and_a_slow_one_does_not() {
    let start = Instant::now();
    let mut escapes = Escapes::default();
    assert!(!escapes.press(start));
    assert!(escapes.press(start + Duration::from_millis(900)));
    assert!(!escapes.press(start + Duration::from_millis(1000)));
    assert!(!escapes.press(start + Duration::from_millis(2500)));
    assert!(escapes.press(start + Duration::from_millis(3500)));
}

#[test]
fn first_run_names_each_missing_capability_and_keeps_typing_independent_of_voice() {
    let report = Report::parse(&json!({
        "capabilities": {
            "accessibility": "missing",
            "screenRecording": "granted",
            "helperAttended": "granted",
            "extensionAttended": "unsupported"
        },
        "destinations": {},
        "machine": "Synthetic Mac"
    }));
    let typed = gaps(&report, Access::Missing, Needs::default());
    assert_eq!(
        typed.iter().map(|gap| gap.capability).collect::<Vec<_>>(),
        [Capability::Accessibility]
    );
    assert!(typed[0].blocks_control);
    assert!(
        typed[0]
            .message
            .starts_with("Accessibility permission is missing")
    );
    let spoken = gaps(
        &report,
        Access::Missing,
        Needs {
            voice: true,
            ..Needs::default()
        },
    );
    let microphone = spoken.last().unwrap();
    assert_eq!(microphone.capability, Capability::Microphone);
    assert!(!microphone.blocks_control);
    assert!(microphone.message.contains("typed steering still works"));
    let chrome = gaps(
        &report,
        Access::Granted,
        Needs {
            target: Target::ChromeTab,
            ..Needs::default()
        },
    );
    assert_eq!(chrome.len(), 1);
    assert!(chrome[0].message.contains("is not supported here"));
    assert!(
        gaps(
            &report,
            Access::Granted,
            Needs {
                target: Target::ChromeTab,
                mode: Mode::Background,
                voice: true
            }
        )
        .is_empty()
    );
    let unreported = gaps(&Report::default(), Access::Unknown, Needs::default());
    assert!(unreported[0].message.contains("could not be checked"));
    assert_eq!(report.machine.as_deref(), Some("Synthetic Mac"));
}

#[test]
fn routes_name_where_each_component_sends_data() {
    let report = Report::parse(&json!({
        "destinations": {
            "planner": {"kind": "local", "name": "llama-server"},
            "visual": {"kind": "remote", "name": "Gemini"}
        }
    }));
    assert_eq!(
        report.routes(Some("on this Mac")),
        [
            "Planner · on this Mac",
            "Visual · sent to Gemini",
            "Voice · on this Mac"
        ]
    );
    assert_eq!(
        Report::default().routes(None),
        [
            "Planner · not reported",
            "Visual · not reported",
            "Voice · off"
        ]
    );
}

#[test]
fn status_extras_distinguish_modes_and_outcomes_and_unknown_modes_are_refused() {
    let status = json!({
        "state": "active",
        "control": "attended",
        "machine": "Synthetic\u{7}Mac",
        "task": {
            "intent": 3,
            "step": "highlight",
            "outcome": "dispatched",
            "summary": "Moved Parallel jobs",
            "anchor": {"messageID": "msg_prompt", "agent": "build"},
            "pendingDecisions": 1,
            "voice": "requested"
        }
    });
    let parsed = live(&status).unwrap();
    assert_eq!(parsed.mode, Mode::WorkWithMe);
    assert_eq!(parsed.machine.as_deref(), Some("Synthetic Mac"));
    let task = parsed.task.unwrap();
    assert_eq!(task.intent, 3);
    assert_eq!(task.outcome, Some(Phase::Dispatched));
    assert_eq!(task.anchor.as_deref(), Some("msg_prompt"));
    assert_eq!(task.decisions, 1);
    assert_eq!(task.voice, Some(true));
    let voice = |value: serde_json::Value| {
        live(&json!({"state": "active", "control": "attended", "task": {"intent": 1, "pendingDecisions": 0, "voice": value}}))
            .and_then(|live| live.task)
            .and_then(|task| task.voice)
    };
    assert_eq!(voice(json!("off")), Some(false));
    assert_eq!(voice(json!("loud")), None);
    assert_eq!(voice(serde_json::Value::Null), None);
    assert_eq!(
        live(&json!({"state": "active"})).unwrap().mode,
        Mode::Background
    );
    assert!(live(&json!({"state": "active", "control": "foreground"})).is_none());
    assert!(
        live(&json!({"state": "unavailable", "reason": "unsupported"}))
            .unwrap()
            .unsupported
    );
    let labels = [
        Phase::Offered,
        Phase::Dispatched,
        Phase::Verified,
        Phase::Unverified,
        Phase::Uncertain,
        Phase::Failed,
    ]
    .map(Phase::label);
    for (index, label) in labels.iter().enumerate() {
        assert!(!labels[index + 1..].contains(label));
    }
}

#[test]
fn durable_facts_become_one_concise_read_only_line_and_others_are_ignored() {
    let fact_of = |value| fact(&json!({ "liveControl": value }));
    assert_eq!(
        fact_of(json!({"kind":"outcome","outcome":"verified","summary":"Parallel jobs is 8"})),
        Some((
            "Live control · Verified".into(),
            "Parallel jobs is 8".into()
        ))
    );
    assert_eq!(
        fact_of(json!({"kind":"outcome","outcome":"dispatched","summary":"Moved slider"})),
        Some((
            "Live control · Sent, not verified".into(),
            "Moved slider".into()
        ))
    );
    assert_eq!(
        fact_of(json!({"kind":"pause","reason":"user_takeover","summary":""})),
        Some(("Live control · Paused".into(), "Stepped back".into()))
    );
    assert_eq!(
        fact_of(json!({"kind":"termination","scope":"action","summary":"Stopped"})),
        Some(("Live control · Action stopped".into(), "Stopped".into()))
    );
    assert_eq!(
        fact_of(json!({"kind":"termination","scope":"control","summary":"Stopped"}))
            .unwrap()
            .0,
        "Live control · Control ended"
    );
    assert_eq!(fact_of(json!({"kind":"frame"})), None);
    assert_eq!(fact_of(json!({"kind":"outcome","outcome":"guess"})), None);
    assert_eq!(fact(&json!({"autonomy": {"goal": true}})), None);
}

#[test]
fn each_listener_run_accepts_its_first_utterance_once() {
    let mut transcript = Transcript::default();
    let stable = |utterance, text: &str| LiveVoiceEvent::Instruction {
        utterance,
        text: text.into(),
    };
    assert_eq!(
        transcript.observe(1, &stable(0, "Open the build settings")),
        Some("Open the build settings".into())
    );
    assert_eq!(
        transcript.observe(1, &stable(0, "Open the build settings")),
        None
    );
    transcript.observe(2, &LiveVoiceEvent::Ended);
    assert_eq!(
        transcript.observe(2, &stable(0, "Set parallel jobs to 8")),
        Some("Set parallel jobs to 8".into()),
        "a new listener restarts its utterance count at zero"
    );
    assert_eq!(
        transcript.observe(2, &stable(0, "Set parallel jobs to 8")),
        None
    );
    assert_eq!(
        transcript.observe(1, &stable(1, "late reply from the first run")),
        None,
        "a delayed event from the previous listener is dropped"
    );
    assert_eq!(
        transcript.observe(
            1,
            &LiveVoiceEvent::Partial {
                utterance: 5,
                text: "stale".into()
            }
        ),
        None
    );
    assert_eq!(transcript.partial(), "");
    assert_eq!(
        transcript.observe(2, &stable(1, "Only show me")),
        Some("Only show me".into())
    );
}

fn speech(value: serde_json::Value) -> Result<LiveVoiceSettings, String> {
    Report::parse(&json!({ "speech": value })).speech()
}

#[test]
fn speech_settings_follow_the_reported_configuration() {
    assert_eq!(
        speech(json!({
            "input": "system",
            "output": "system",
            "language": "th-TH",
            "voice": "com.apple.voice.compact.th-TH.Kanya",
            "stop_phrases": ["หยุดควบคุม", "  ", "halt now"]
        })),
        Ok(LiveVoiceSettings {
            input: SpeechInput::System,
            output: SpeechOutput::System {
                voice: Some("com.apple.voice.compact.th-TH.Kanya".into())
            },
            language: "th-TH".into(),
            stop_phrases: vec!["หยุดควบคุม".into(), "halt now".into()],
        })
    );
    assert_eq!(
        speech(json!({
            "input": "local",
            "output": "silent",
            "local_model": "/models/streaming-zipformer",
            "stop_phrases": []
        })),
        Ok(LiveVoiceSettings {
            input: SpeechInput::Local {
                model: "/models/streaming-zipformer".into()
            },
            output: SpeechOutput::Silent,
            language: String::new(),
            stop_phrases: DEFAULT_STOP_PHRASES.map(String::from).to_vec(),
        })
    );
    let off = speech(json!({"input": "off", "output": "system"})).unwrap_err();
    assert!(off.contains("Speech input is off"), "{off}");
    let missing = speech(json!({"input": "local", "output": "system"})).unwrap_err();
    assert!(
        missing.contains("live_control.speech.local_model"),
        "{missing}"
    );
    let unknown = speech(json!({"input": "system", "output": "loud"})).unwrap_err();
    assert!(unknown.contains("live_control.speech.output"), "{unknown}");
}

#[test]
fn an_older_runtime_without_speech_uses_the_documented_defaults_and_no_pill() {
    let report = Report::parse(&json!({"capabilities": {}}));
    assert!(!report.pill);
    assert_eq!(
        report.speech(),
        Ok(LiveVoiceSettings {
            input: SpeechInput::System,
            output: SpeechOutput::System { voice: None },
            language: String::new(),
            stop_phrases: DEFAULT_STOP_PHRASES.map(String::from).to_vec(),
        })
    );
    assert!(Report::parse(&json!({"pill": true})).pill);
}

fn owner() -> Owner {
    Owner {
        revision: 4,
        session: crate::session_tools::Session {
            id: "ses_live".into(),
            directory: "/synthetic".into(),
            workspace_id: None,
            parent_id: None,
            btw: false,
            standalone: false,
        },
    }
}

#[test]
fn stop_latches_once_per_generation_and_retries_only_on_an_explicit_stop_after_failure() {
    let (safety, woken) = Safety::new();
    let first = Generation("gen_first".into());
    let second = Generation("gen_second".into());
    safety.inhibit(&owner(), &first);
    safety.inhibit(&owner(), &first);
    safety.stop(&owner(), &first);
    safety.stop(&owner(), &first);
    assert!(woken.try_recv().is_ok());
    assert!(woken.try_recv().is_err(), "wakes coalesce in a single slot");
    assert_eq!(
        safety.take(),
        [Urgent {
            owner: owner(),
            command: Command::Stop(first.clone())
        }],
        "the stop replaces pending inhibits and is sent once"
    );
    assert!(safety.stopped(&first));
    assert!(!safety.stopped(&second));
    safety.inhibit(&owner(), &first);
    assert!(
        safety.take().is_empty(),
        "a stopped generation takes no input"
    );
    let mut waiting = safety.settled(&owner(), &first);
    assert!(safety.take().is_empty(), "the UI waits for the sent stop");
    safety.settle(&first, Err(STOP_UNCONFIRMED));
    assert_eq!(waiting.try_recv(), Ok(Some(Err(STOP_UNCONFIRMED))));
    assert!(
        safety.stopped(&first),
        "a lost acknowledgement keeps the latch"
    );
    let mut late = safety.settled(&owner(), &first);
    assert_eq!(late.try_recv(), Ok(Some(Err(STOP_UNCONFIRMED))));
    assert!(safety.take().is_empty(), "no automatic retry");
    safety.stop(&owner(), &first);
    assert_eq!(safety.take().len(), 1, "an explicit Stop retries");
    safety.settle(&first, Ok(()));
    safety.stop(&owner(), &first);
    assert!(safety.take().is_empty());
}

#[test]
fn repeated_speech_onsets_keep_one_inhibit_in_flight_per_generation() {
    let (safety, _woken) = Safety::new();
    let generation = Generation("gen_live".into());
    for _ in 0..100 {
        safety.inhibit(&owner(), &generation);
    }
    assert_eq!(safety.take().len(), 1);
    for _ in 0..100 {
        safety.inhibit(&owner(), &generation);
    }
    assert!(safety.take().is_empty(), "one inhibit is in flight");
    safety.inhibited(&generation);
    assert_eq!(safety.take().len(), 1, "the coalesced onset follows");
    for n in 0..64 {
        safety.inhibit(&owner(), &Generation(format!("gen_{n}").into()));
    }
    assert!(safety.take().len() <= 16);
}

#[test]
fn a_spoken_restriction_beyond_the_limit_is_never_trimmed_into_an_action() {
    let mut transcript = Transcript::default();
    let text = "ก".repeat(MAX_INSTRUCTION) + " only show me";
    assert_eq!(
        transcript.observe(1, &LiveVoiceEvent::Instruction { utterance: 0, text }),
        None
    );
    assert!(transcript.stable().is_empty());
}

#[test]
fn a_saved_mac_speaker_fills_only_unpinned_system_output() {
    let mut prefs = crate::voice_audio::Prefs::default();
    prefs.set_source(crate::voice_audio::Source::Device);
    prefs.set_voice("installed");
    let resolve = |data| {
        Report::parse(&json!({"speech":data}))
            .speech_for(&prefs)
            .unwrap()
    };
    let saved = resolve(json!({"input":"system","output":"system"}));
    assert_eq!(
        saved.output,
        SpeechOutput::System {
            voice: Some("installed".into())
        }
    );
    assert_eq!(saved.language, "en-US");
    assert_eq!(
        resolve(json!({"output":"silent"})).output,
        SpeechOutput::Silent
    );
    let pinned = resolve(json!({"output":"system", "voice":"pinned", "language":"th-TH"}));
    assert_eq!(
        pinned.output,
        SpeechOutput::System {
            voice: Some("pinned".into())
        }
    );
    assert_eq!(pinned.language, "th-TH");
}

fn summary(intent: u64, text: &str) -> Task {
    Task {
        intent,
        step: None,
        outcome: Some(Phase::Verified),
        summary: Some(text.into()),
        anchor: None,
        agent: None,
        decisions: 0,
        voice: None,
    }
}

#[test]
fn spoken_summaries_play_once_per_task_and_cut_as_soon_as_they_lose_eligibility() {
    let generation = Generation("6f1d3c2a-8b4e-4f7a-9c1d-2e3f4a5b6c7d".into());
    let say = |intent, text: &str| Speech::Say {
        text: text.into(),
        generation: generation.clone(),
        intent,
    };
    let mut narrator = Narrator::default();
    let task = summary(3, "The limit is highlighted.");
    assert_eq!(
        narrator.next(Some(&generation), true, Some(&task)),
        [say(3, "The limit is highlighted.")]
    );
    assert!(
        narrator
            .next(Some(&generation), true, Some(&task))
            .is_empty()
    );
    assert_eq!(
        narrator.next(Some(&generation), false, Some(&task)),
        [Speech::Cut],
        "Pause cuts queued speech"
    );
    assert!(
        narrator
            .next(Some(&generation), false, Some(&task))
            .is_empty()
    );
    assert!(
        narrator
            .next(Some(&generation), true, Some(&task))
            .is_empty(),
        "Resume never replays or rebills an unchanged summary"
    );
    let corrected = Task {
        summary: None,
        outcome: Some(Phase::Dispatched),
        ..summary(4, "")
    };
    assert!(
        narrator
            .next(Some(&generation), true, Some(&corrected))
            .is_empty()
    );
    let task = summary(5, "Parallel jobs now reads 8.");
    assert_eq!(
        narrator.next(Some(&generation), true, Some(&task)),
        [say(5, "Parallel jobs now reads 8.")]
    );
    let other_client = Task {
        summary: None,
        ..summary(6, "")
    };
    assert_eq!(
        narrator.next(Some(&generation), true, Some(&other_client)),
        [Speech::Cut],
        "a correction from another client cuts the old summary at once"
    );
    let task = summary(7, "Check the stepper.");
    narrator.next(Some(&generation), true, Some(&task));
    let pending = Task {
        decisions: 1,
        ..summary(7, "Check the stepper.")
    };
    assert_eq!(
        narrator.next(Some(&generation), true, Some(&pending)),
        [Speech::Cut]
    );
    let next = summary(8, "Approved.");
    narrator.next(Some(&generation), true, Some(&next));
    let replaced = summary(9, "Showing the field instead.");
    assert_eq!(
        narrator.next(Some(&generation), true, Some(&replaced)),
        [Speech::Cut, say(9, "Showing the field instead.")]
    );
    let off = Task {
        voice: Some(false),
        ..summary(10, "Not spoken.")
    };
    assert_eq!(
        narrator.next(Some(&generation), true, Some(&off)),
        [Speech::Cut]
    );
    assert!(
        narrator
            .next(Some(&generation), true, Some(&off))
            .is_empty()
    );
    assert!(
        narrator
            .next(None, true, Some(&summary(11, "No grant.")))
            .is_empty()
    );
}

#[test]
fn listening_that_starts_mid_task_never_reads_the_summary_already_shown() {
    let generation = Generation("6f1d3c2a-8b4e-4f7a-9c1d-2e3f4a5b6c7d".into());
    let shown = summary(3, "The limit is highlighted.");
    let mut narrator = Narrator::after(Some(&generation), Some(&shown));
    assert!(
        narrator
            .next(Some(&generation), true, Some(&shown))
            .is_empty()
    );
    assert_eq!(
        narrator.next(Some(&generation), true, Some(&summary(4, "Now 8."))),
        [Speech::Say {
            text: "Now 8.".into(),
            generation: generation.clone(),
            intent: 4
        }]
    );
}

#[test]
fn a_correction_draft_clears_only_when_unchanged_and_confirmed() {
    use crate::interaction::Mutation;
    let settle = |edit: Option<&str>, notice: bool, interrupted: bool| {
        let mut draft = Draft::default();
        draft.submit("Find the build settings");
        assert!(!draft.observe(None, false, "Find the build settings"));
        assert!(!draft.observe(Some(Mutation::Steer), false, "Find the build settings"));
        let current = edit.unwrap_or("Find the build settings");
        if interrupted {
            assert!(!draft.observe(Some(Mutation::Pause), false, current));
        }
        let cleared = draft.observe(None, notice, current);
        assert!(!draft.observe(None, false, current), "a draft clears once");
        cleared
    };
    assert!(
        settle(None, false, false),
        "an unchanged draft clears on confirmed success"
    );
    assert!(
        !settle(Some("Find the build settings now"), false, false),
        "text typed while sending survives acceptance"
    );
    assert!(
        !settle(None, true, false),
        "a rejected correction keeps the draft"
    );
    assert!(
        !settle(None, false, true),
        "an interrupt abandons the submission"
    );
}
