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
        fact_of(json!({"kind":"pause","reason":"foreground_required","summary":""})),
        Some((
            "Live control · Paused".into(),
            "Window needs attention".into()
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
fn attached_mic_uses_resolved_local_input_even_with_a_saved_chat_route() {
    let prefs = crate::voice_audio::Prefs::default();
    let report = Report::parse(&json!({
        "pill":true,
        "speech":{"input":"local","local_model":"/synthetic/zipformer","output":"silent","language":"th-TH","stop_phrases":["หยุด"]}
    }));
    assert_eq!(
        report.speech_for(&prefs).unwrap(),
        LiveVoiceSettings {
            input: SpeechInput::Local {
                model: "/synthetic/zipformer".into()
            },
            output: SpeechOutput::Silent,
            language: "th-TH".into(),
            stop_phrases: vec!["หยุด".into()]
        }
    );
    let off = Report::parse(&json!({"pill":true,"speech":{"input":"off","output":"system"}}));
    assert!(
        off.speech_for(&prefs)
            .unwrap_err()
            .contains("live_control.speech.input")
    );
}

#[test]
fn attached_mic_a_new_listener_discards_partial_and_late_speech_after_failure() {
    let mut transcript = Transcript::default();
    let instruction = |utterance, text: &str| LiveVoiceEvent::Instruction {
        utterance,
        text: text.into(),
    };
    assert_eq!(
        transcript.observe(
            4,
            &LiveVoiceEvent::Partial {
                utterance: 0,
                text: "Not final".into()
            }
        ),
        None
    );
    assert_eq!(
        transcript.observe(
            4,
            &LiveVoiceEvent::Failed("Microphone permission denied".into())
        ),
        None
    );
    assert!(transcript.partial().is_empty() && transcript.stable().is_empty());
    assert_eq!(transcript.observe(5, &LiveVoiceEvent::Listening), None);
    assert_eq!(transcript.observe(4, &instruction(1, "Old target")), None);
    assert_eq!(transcript.observe(5, &instruction(0, " \t")), None);
    assert_eq!(
        transcript.observe(5, &instruction(1, "  Keep paused  ")),
        Some("Keep paused".into())
    );
    assert_eq!(transcript.observe(5, &instruction(1, "Repeated")), None);
    assert_eq!(transcript.stable(), "Keep paused");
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
fn report_missing_capabilities_maps_only_missing_entries_to_system_settings_urls() {
    let report = Report::parse(&json!({
        "capabilities": {
            "accessibility": "granted",
            "screenRecording": "missing",
            "microphone": "unknown"
        }
    }));
    let missing = report.missing_capabilities();
    assert_eq!(missing, vec![Capability::ScreenRecording]);
    assert_eq!(missing[0].label(), "Screen Recording");
    assert_eq!(
        missing[0].settings_url(),
        Some("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
    );
    assert_eq!(
        Capability::Accessibility.settings_url(),
        Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
    );
    assert_eq!(
        Capability::Microphone.settings_url(),
        Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")
    );
}

#[test]
fn pill_geometry_matches_v2_bounds_and_clamps_across_display_changes() {
    let wide = (1280.0_f32, 800.0_f32);
    assert_eq!(PillGeometry::size(false, wide.0), (302.0, 46.0));
    assert_eq!(PillGeometry::size(true, wide.0), (444.0, 110.0));
    assert_eq!(PillGeometry::place(None, wide, false), (640.0, 16.0));
    let saved = PillAnchor::from_point(1200.0, 700.0, wide);
    let clamped = PillGeometry::place(Some(saved), (600.0, 400.0), true);
    assert!((clamped.0 - 366.0).abs() < 0.01);
    assert!((clamped.1 - 281.0).abs() < 0.01);
    let nudged = PillGeometry::nudge(None, 0.0, 16.0, wide, false);
    assert!((PillGeometry::place(nudged, wide, false).1 - 32.0).abs() < 0.01);
}

#[test]
fn ink_tracks_bounded_strokes_undo_clear_and_resets_when_scope_changes() {
    let mut ink = Ink::default();
    assert!(ink.set_scope(Some("gen-1|640x400".into())));
    ink.begin(Point { x: 0.1, y: 0.2 });
    ink.extend(Point { x: 0.4, y: 0.5 });
    ink.end();
    ink.begin(Point { x: 0.7, y: 0.3 });
    ink.end();
    assert_eq!(ink.strokes.len(), 2);
    ink.undo();
    assert_eq!(ink.strokes.len(), 1);
    assert!(!ink.set_scope(Some("gen-1|640x400".into())));
    assert_eq!(ink.strokes.len(), 1);
    assert!(ink.set_scope(Some("gen-1|320x200".into())));
    assert!(ink.strokes.is_empty());
    ink.begin(Point { x: 0.2, y: 0.2 });
    ink.end();
    ink.clear();
    assert!(ink.strokes.is_empty());
    ink.begin(Point { x: 0.2, y: 0.2 });
    ink.end();
    assert!(ink.set_scope(None));
    assert!(ink.strokes.is_empty());
}

#[test]
fn required_capabilities_filter_to_selected_features() {
    assert_eq!(
        Capability::required_for(true, false, false),
        vec![Capability::Accessibility, Capability::ScreenRecording]
    );
    assert_eq!(
        Capability::required_for(false, true, false),
        vec![Capability::Microphone]
    );
    assert_eq!(
        Capability::required_for(false, false, true),
        vec![Capability::ChromeExtension]
    );
    let report = Report::parse(&json!({
        "pill": true,
        "capabilities": {
            "accessibility": "granted",
            "screenRecording": "missing",
            "microphone": "missing"
        }
    }));
    let rows = report.rows_for(true, false, false);
    assert_eq!(
        rows.iter()
            .map(|(cap, access)| (*cap, *access))
            .collect::<Vec<_>>(),
        vec![
            (Capability::Accessibility, Access::Granted),
            (Capability::ScreenRecording, Access::Missing),
        ]
    );
}

#[test]
fn pill_v3_geometry_timing_and_palette_match_measured_reference() {
    let wide = (1280.0_f32, 800.0_f32);
    let narrow = (800.0_f32, 800.0_f32);
    let tiny = (360.0_f32, 300.0_f32);

    assert_eq!(PillGeometry::size_v3(false, wide.0), (302.0, 46.0));
    assert_eq!(PillGeometry::size_v3(true, wide.0), (444.0, 110.0));
    assert_eq!(PillGeometry::size_v3(true, tiny.0), (336.0, 110.0));

    assert_eq!(
        PillGeometry::place_v3(None, wide, false, false),
        (640.0, 48.0)
    );
    assert_eq!(
        PillGeometry::place_v3(None, narrow, false, false),
        (400.0, 81.0)
    );
    assert_eq!(
        PillGeometry::top_left_v3(None, wide, false, false),
        (489.0, 48.0)
    );

    let clamped = PillGeometry::place_v3(
        Some(PillAnchor { x: 0.99, y: 0.99 }),
        (600.0, 220.0),
        true,
        true,
    );
    assert!((clamped.0 - 366.0).abs() < 0.01);
    assert!((clamped.1 - (220.0 - 110.0 - 15.0 - 46.0)).abs() < 0.01);

    let saved = PillAnchor::from_point(100.0, 120.0, wide);
    let mut store = AnchorStore::default();
    store.set("display-a", saved);
    assert_eq!(store.get("display-a"), Some(saved));
    assert_eq!(store.get("display-missing"), Some(saved));
    store.reset("display-a");
    assert_eq!(store.get("display-a"), None);

    assert_eq!(PillGeometry::DRAG_THRESHOLD, 4.0);
    assert!(!PillGeometry::drag_exceeds_threshold(
        (10.0, 10.0),
        (13.0, 12.0)
    ));
    assert!(PillGeometry::drag_exceeds_threshold(
        (10.0, 10.0),
        (14.0, 10.0)
    ));

    assert_eq!(PillTiming::ORBIT_MS, 2700);
    assert_eq!(PillTiming::WIDTH_MS, 440);
    assert_eq!(PillTiming::HEIGHT_MS, 400);
    assert_eq!(PillTiming::MOVE_MS, 330);
    assert_eq!(PillTiming::APPEAR_MS, 370);
    assert_eq!(PillTiming::DRAW_TOOLS_POP_MS, 250);
    assert_eq!(PillTiming::DONE_DISMISS_MS, 1400);
    assert_eq!(PillTiming::DONE_HOLD_MS, 3000);
    assert_eq!(PillTiming::CURVE, [0.2, 0.82, 0.26, 1.0]);

    assert_eq!(PillPaletteV3::conic_hue(0.0), 0xFC91CF);
    assert_eq!(PillPaletteV3::conic_hue(1.0), 0xFC91CF);
    assert_eq!(PillPaletteV3::BLOCKED, 0xFF9089);
    assert_eq!(PillPaletteV3::INK_STROKE, 0x73E3BD);
    assert_eq!(PillPaletteV3::INK_WIDTH, 3.0);
    assert_eq!(PillPaletteV3::RADIUS, 26.0);
}

#[test]
fn ink_scope_tracks_display_origin_scale_and_viewport_and_converts_points() {
    let mut ink = Ink::default();
    let scope_a = Ink::scope_key(Some("gen-1"), (0.0, 0.0), 1.0, (1280.0, 800.0));
    let scope_origin = Ink::scope_key(Some("gen-1"), (1440.0, 0.0), 1.0, (1280.0, 800.0));
    let scope_scale = Ink::scope_key(Some("gen-1"), (0.0, 0.0), 2.0, (1280.0, 800.0));
    let scope_size = Ink::scope_key(Some("gen-1"), (0.0, 0.0), 1.0, (1024.0, 768.0));
    assert_ne!(scope_a, scope_origin);
    assert_ne!(scope_a, scope_scale);
    assert_ne!(scope_a, scope_size);

    assert!(ink.set_scope(Some(scope_a)));
    let p0 = Point::from_canvas((1760.0, 200.0), (1440.0, 0.0), (1280.0, 800.0));
    assert!((p0.x - 0.25).abs() < 0.001);
    assert!((p0.y - 0.25).abs() < 0.001);
    assert_eq!(
        p0.to_canvas((1440.0, 0.0), (1280.0, 800.0)),
        (1760.0, 200.0)
    );
    let clamped = Point::from_canvas((50.0, 1200.0), (100.0, 0.0), (500.0, 400.0));
    assert_eq!(clamped, Point { x: 0.0, y: 1.0 });

    ink.begin(p0);
    ink.extend(Point { x: 0.5, y: 0.5 });
    ink.end();
    assert_eq!(ink.strokes.len(), 1);
    assert!(ink.set_scope(Some(scope_scale)));
    assert!(ink.strokes.is_empty());
    assert!(!ink.drawing);
}

#[test]
fn anchor_store_reset_clears_display_even_when_sibling_display_is_saved() {
    let wide = (1280.0_f32, 800.0_f32);
    let saved_a = PillAnchor::from_point(100.0, 120.0, wide);
    let saved_b = PillAnchor::from_point(900.0, 400.0, wide);
    let mut store = AnchorStore::default();
    store.set("display-a", saved_a);
    store.set("display-b", saved_b);
    assert_eq!(store.get("display-b"), Some(saved_b));
    store.reset("display-b");
    assert_eq!(
        store.get("display-b"),
        None,
        "resetting display-b must return top-center default instead of falling back to display-a"
    );
    assert_eq!(store.get("display-a"), Some(saved_a));
    store.reset("display-c");
    assert_eq!(
        store.get("display-c"),
        None,
        "explicitly resetting an unvisited display must not fall back to another display"
    );
    assert_eq!(
        store.get("display-new"),
        Some(saved_a),
        "a newly seen display still inherits a saved anchor until reset"
    );
}

#[test]
fn the_pill_position_survives_a_restart_until_recentered() {
    let directory = std::env::temp_dir().join(format!("ycoding-pill-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("live-control.json");
    assert_eq!(AnchorStore::load(&path).position_label(), "Top center");

    let mut anchors = AnchorStore::default();
    anchors.set("display-1", PillAnchor { x: 0.25, y: 0.5 });
    anchors.save(&path).unwrap();
    let mut restored = AnchorStore::load(&path);
    assert_eq!(restored.position_label(), "Custom position");
    assert_eq!(
        restored.get("display-gone"),
        Some(PillAnchor { x: 0.25, y: 0.5 })
    );

    restored.recenter();
    restored.save(&path).unwrap();
    assert_eq!(AnchorStore::load(&path).position_label(), "Top center");
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn screen_highlights_default_on_and_stay_off_across_a_restart() {
    let directory = std::env::temp_dir().join(format!("ycoding-marks-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("live-control.json");
    let mut stored = AnchorStore::load(&path);
    assert!(stored.highlights());
    stored.set_highlights(false);
    stored.recenter();
    stored.save(&path).unwrap();
    assert!(!AnchorStore::load(&path).highlights());
    stored.set_highlights(true);
    stored.save(&path).unwrap();
    assert!(AnchorStore::load(&path).highlights());
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn an_older_helper_is_reported_and_a_current_one_receives_on_and_off() {
    let directory = std::env::temp_dir().join(format!("ycoding-helper-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let domain = directory
        .join("helper.plist")
        .to_string_lossy()
        .into_owned();
    let helper = HighlightHelper(domain.clone());
    let read = |domain: &str| {
        std::process::Command::new("/usr/bin/defaults")
            .args(["read", domain, "ScreenHighlights"])
            .output()
            .unwrap()
            .stdout
    };
    assert!(!helper.supports());
    assert!(helper.apply(false));
    assert!(read(&domain).starts_with(b"0"));
    assert!(helper.apply(true));
    assert!(read(&domain).starts_with(b"1"));
    assert!(
        std::process::Command::new("/usr/bin/defaults")
            .args([
                "write",
                &domain,
                "ScreenHighlightsSupported",
                "-bool",
                "true"
            ])
            .status()
            .unwrap()
            .success()
    );
    assert!(helper.supports());
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn a_pill_left_on_a_disappeared_display_lands_inside_a_remaining_one() {
    let mut anchors = AnchorStore::default();
    anchors.set("display-gone", PillAnchor { x: 1.0, y: 1.0 });
    let anchor = anchors.get("display-remaining");
    assert_eq!(anchor, Some(PillAnchor { x: 1.0, y: 1.0 }));
    for viewport in [(1280.0, 720.0), (800.0, 600.0)] {
        for open in [false, true] {
            let (width, height) = PillGeometry::size_v3(open, viewport.0);
            let (left, top) = PillGeometry::top_left_v3(anchor, viewport, open, false);
            assert!(left >= 0.0 && left + width <= viewport.0, "{left} {width}");
            assert!(top >= 0.0 && top + height <= viewport.1, "{top} {height}");
        }
    }
}
