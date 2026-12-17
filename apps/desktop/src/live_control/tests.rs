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
    assert_eq!(transcript.observe(&partial(1, "Find the build")), None);
    assert_eq!(transcript.partial(), "Find the build");
    assert_eq!(transcript.stable(), "");
    assert_eq!(
        transcript.observe(&stable(1, " Find the build settings ")),
        Some("Find the build settings".into())
    );
    assert_eq!(transcript.partial(), "");
    assert_eq!(transcript.observe(&stable(1, "late duplicate")), None);
    assert_eq!(transcript.observe(&partial(0, "stale partial")), None);
    assert_eq!(transcript.partial(), "");
    assert_eq!(transcript.observe(&stable(2, "   ")), None);
    assert_eq!(transcript.stable(), "Find the build settings");
    transcript.observe(&partial(3, "Actually"));
    transcript.observe(&LiveVoiceEvent::Ended);
    assert_eq!(
        transcript.partial(),
        "",
        "End voice discards partial speech"
    );
    let kept = transcript
        .observe(&stable(4, &"a".repeat(MAX_INSTRUCTION + 20)))
        .unwrap();
    assert_eq!(kept.chars().count(), MAX_INSTRUCTION);
    assert!(kept.ends_with('…'));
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
