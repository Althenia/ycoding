use ycoding_schema::{
    DomainDecode, DomainEncode,
    interaction::{Capabilities, ControlRequest, Detail, Report, Selection, Status},
    parse_json,
};

const GENERATION: &str = "10000000-0000-4000-8000-000000000001";

fn round_trip<T: DomainDecode + DomainEncode>(json: &str) -> Result<(), String> {
    let value = parse_json(json).unwrap();
    let decoded = T::decode(&value).map_err(|e| format!("{e:?}"))?;
    assert_eq!(decoded.encode(), value, "{json}");
    Ok(())
}

#[test]
fn live_status_round_trips_and_legacy_status_stays_readable() {
    let active = format!(
        r#"{{"state":"active","platform":"macos","generation":"{GENERATION}","label":"Selected macOS window","control":"attended","machine":"Studio","task":{{"intent":3,"step":"drag 80%","outcome":"verified","summary":"drag 80% verified","pendingDecisions":0}}}}"#
    );
    round_trip::<Report>(&active).unwrap();
    round_trip::<Report>(r#"{"state":"unavailable","reason":"unsupported"}"#).unwrap();
    round_trip::<Report>(&format!(
        r#"{{"state":"paused","platform":"chrome","generation":"{GENERATION}","label":"Selected Chrome tab","reason":"planner_offline"}}"#
    ))
    .unwrap();
    let legacy = Status::decode(&parse_json(&active).unwrap()).unwrap();
    assert!(matches!(legacy, Status::Active { .. }));
    assert!(round_trip::<Report>(&format!(
        r#"{{"state":"pending","platform":"macos","generation":"{GENERATION}","task":{{"intent":1,"pendingDecisions":0}}}}"#
    ))
    .is_err());
    assert!(round_trip::<Report>(&format!(
        r#"{{"state":"active","platform":"macos","generation":"{GENERATION}","label":"x","control":"foreground"}}"#
    ))
    .is_err());
}

#[test]
fn a_control_mode_applies_only_to_an_exact_window_or_tab() {
    round_trip::<Selection>(r#"{"platform":"macos","control":"attended"}"#).unwrap();
    round_trip::<Selection>(r#"{"platform":"chrome","mode":"tab","control":"show_me"}"#).unwrap();
    round_trip::<Selection>(r#"{"platform":"macos"}"#).unwrap();
    assert!(
        round_trip::<Selection>(
            r#"{"platform":"chrome","mode":"owned","url":"https://example.test/","control":"attended"}"#
        )
        .is_err()
    );
}

#[test]
fn steering_carries_text_and_pause_or_stop_action_carry_none() {
    round_trip::<ControlRequest>(&format!(
        r#"{{"generation":"{GENERATION}","action":"steer","text":"Actually, just show me","source":"spoken"}}"#
    ))
    .unwrap();
    round_trip::<ControlRequest>(&format!(
        r#"{{"generation":"{GENERATION}","action":"stop_action"}}"#
    ))
    .unwrap();
    round_trip::<ControlRequest>(&format!(
        r#"{{"generation":"{GENERATION}","action":"inhibit"}}"#
    ))
    .unwrap();
    let steer = |size| {
        format!(
            r#"{{"generation":"{GENERATION}","action":"steer","text":"{}"}}"#,
            "🎙".repeat(size)
        )
    };
    round_trip::<ControlRequest>(&steer(4096)).unwrap();
    assert!(round_trip::<ControlRequest>(&steer(4097)).is_err());
    for invalid in [
        format!(r#"{{"generation":"{GENERATION}","action":"steer"}}"#),
        format!(r#"{{"generation":"{GENERATION}","action":"steer","text":""}}"#),
        format!(r#"{{"generation":"{GENERATION}","action":"pause","text":"x"}}"#),
        format!(r#"{{"generation":"{GENERATION}","action":"pause","source":"typed"}}"#),
        format!(r#"{{"generation":"{GENERATION}","action":"steer","text":"a\u0007b"}}"#),
    ] {
        assert!(round_trip::<ControlRequest>(&invalid).is_err(), "{invalid}");
    }
}

#[test]
fn capabilities_name_every_component_destination() {
    round_trip::<Capabilities>(
        r#"{"capabilities":{"accessibility":"granted","screenRecording":"missing","helperAttended":"granted","extensionAttended":"unsupported"},"destinations":{"planner":{"kind":"local","name":"llama-server"},"visual":{"kind":"off"}},"machine":"Studio"}"#,
    )
    .unwrap();
}

#[test]
fn task_voice_is_requested_or_off() {
    let task = |voice: &str| {
        format!(
            r#"{{"state":"active","platform":"macos","generation":"{GENERATION}","label":"Selected macOS window","control":"attended","task":{{"intent":2,"pendingDecisions":0,"voice":"{voice}"}}}}"#
        )
    };
    round_trip::<Report>(&task("requested")).unwrap();
    round_trip::<Report>(&task("off")).unwrap();
    assert!(round_trip::<Report>(&task("listening")).is_err());
}

#[test]
fn the_task_anchor_names_the_admitted_prompt() {
    let task = |anchor: &str| {
        format!(
            r#"{{"state":"active","platform":"macos","generation":"{GENERATION}","label":"Selected macOS window","control":"attended","task":{{"intent":2,"pendingDecisions":0,"anchor":{anchor}}}}}"#
        )
    };
    round_trip::<Report>(&task(r#"{"messageID":"msg_0001","agent":"build"}"#)).unwrap();
    round_trip::<Report>(&task(r#"{"messageID":"msg_0001"}"#)).unwrap();
    assert!(round_trip::<Report>(&task(r#"{"agent":"build"}"#)).is_err());
}

#[test]
fn local_capabilities_preserve_speech_choices_without_defaulting_missing_peers() {
    let local = r#"{"capabilities":{"accessibility":"granted","screenRecording":"missing","helperAttended":"granted","extensionAttended":"unknown"},"destinations":{"planner":{"kind":"local"},"visual":{"kind":"off"}},"machine":"Studio","speech":{"input":"local","output":"silent","language":"th-TH","local_model":"/fixture/asr","stop_phrases":["หยุด"]}}"#;
    round_trip::<Capabilities>(local).unwrap();
    assert!(
        Capabilities::decode(&parse_json(&local.replace("silent", "unknown")).unwrap()).is_err()
    );
}

#[test]
fn an_interaction_detail_names_each_target_kind_and_may_be_empty() {
    for kind in [
        "chrome-tab",
        "chrome-owned",
        "chrome-isolated",
        "macos-window",
    ] {
        round_trip::<Detail>(&format!(
            r#"{{"generation":"{GENERATION}","target":"{kind}"}}"#
        ))
        .unwrap();
    }
    round_trip::<Detail>(&format!(r#"{{"revealed":"{GENERATION}"}}"#)).unwrap();
    round_trip::<Detail>("{}").unwrap();
    assert!(
        Detail::decode(
            &parse_json(&format!(
                r#"{{"generation":"{GENERATION}","target":"firefox-tab"}}"#
            ))
            .unwrap()
        )
        .is_err()
    );
}

#[test]
fn an_interaction_status_carries_no_field_that_0_4_6_lacks() {
    let status = Report::decode(
        &parse_json(&format!(
            r#"{{"state":"unavailable","revealed":"{GENERATION}","target":"chrome-tab"}}"#
        ))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        status.encode(),
        parse_json(r#"{"state":"unavailable"}"#).unwrap()
    );
}
