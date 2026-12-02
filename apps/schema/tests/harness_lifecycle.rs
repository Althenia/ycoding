use ycoding_schema::{
    DomainDecode, durable_event_manifest, event_manifest, parse_json, session_event,
};

#[test]
fn harness_lifecycle_replays_only_bounded_internal_records() {
    let before = "session.harness.before";
    let after = "session.harness.after";
    let envelope = |kind: &str, data: &str| {
        parse_json(&format!(
            r#"{{"id":"evt_1","created":0,"type":"{kind}","durable":{{"aggregateID":"ses_1","seq":0,"version":1}},"data":{data}}}"#
        ))
        .unwrap()
    };
    let started = envelope(before, r#"{"sessionID":"ses_1","runID":"evt_1"}"#);
    assert!(session_event::DurableEvent::decode(&started).is_ok());
    assert!(session_event::PublicDurableEvent::decode(&started).is_err());
    for outcome in ["succeeded", "preparation-failed", "failed", "interrupted"] {
        let finished = envelope(
            after,
            &format!(r#"{{"sessionID":"ses_1","runID":"evt_1","outcome":"{outcome}"}}"#),
        );
        assert!(session_event::DurableEvent::decode(&finished).is_ok());
        assert!(session_event::PublicDurableEvent::decode(&finished).is_err());
    }
    for data in [
        r#"{"sessionID":"ses_1","runID":"evt_1"}"#.to_owned(),
        r#"{"sessionID":"ses_1","runID":"evt_1","outcome":"error text"}"#.to_owned(),
        r#"{"sessionID":"ses_1","runID":"unprefixed","outcome":"failed"}"#.to_owned(),
        format!(
            r#"{{"sessionID":"ses_1","runID":"evt_{}","outcome":"failed"}}"#,
            "a".repeat(125)
        ),
    ] {
        assert!(
            session_event::DurableEvent::decode(&envelope(after, &data)).is_err(),
            "{data}"
        );
    }
    for kind in [before, after] {
        assert!(durable_event_manifest::DURABLE.contains(&format!("{kind}.1").as_str()));
        assert!(!event_manifest::SERVER.contains(&kind));
    }
}
