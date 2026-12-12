use ycoding_schema::{DomainDecode, DomainEncode, JsonValue, parse_json, provider_request};

fn field<'a>(value: &'a JsonValue, name: &str) -> &'a JsonValue {
    match value {
        JsonValue::Object(object) => object.get(&name.into()).unwrap(),
        _ => panic!("expected object"),
    }
}

#[test]
fn received_output_timing_round_trips_without_becoming_provider_tokens() {
    let value = parse_json(
        r#"{"totalMs":100,"receivedOutput":{"estimatedTokens":4,"durationNs":100000000}}"#,
    )
    .unwrap();
    let encoded = provider_request::Timing::decode(&value).unwrap().encode();
    assert_eq!(
        field(&encoded, "receivedOutput"),
        field(&value, "receivedOutput")
    );
    for received in [
        r#"{"estimatedTokens":0,"durationNs":1}"#,
        r#"{"estimatedTokens":1,"durationNs":0}"#,
    ] {
        let value =
            parse_json(&format!(r#"{{"totalMs":100,"receivedOutput":{received}}}"#)).unwrap();
        assert!(provider_request::Timing::decode(&value).is_err());
    }
}

#[test]
fn speed_keeps_the_tail_percentiles_and_mean() {
    let value = parse_json(r#"{"samples":1,"generationSamples":1,"providerTimedSamples":1,"observedSamples":0,"generationP95TokensPerSecond":8,"meanTokensPerSecond":4,"firstOutputP99Ms":20,"totalP99Ms":100}"#).unwrap();
    let encoded = provider_request::Speed::decode(&value).unwrap().encode();
    for key in [
        "generationP95TokensPerSecond",
        "meanTokensPerSecond",
        "firstOutputP99Ms",
        "totalP99Ms",
    ] {
        assert_eq!(field(&encoded, key), field(&value, key));
    }
}

#[test]
fn usage_summary_scope_round_trips_and_rejects_unknown_scopes() {
    let tokens = r#""tokens":{"input":1,"output":2,"reasoning":0,"cache":{"read":3,"write":4}}"#;
    for scope in ["session", "family", "subtree", "backend"] {
        let value = parse_json(&format!(
            r#"{{"scope":"{scope}","logical":1,"physical":1,"helpers":0,"continued":0,"fallback":0,{tokens}}}"#
        ))
        .unwrap();
        let summary = provider_request::Summary::decode(&value).unwrap();
        assert_eq!(
            summary.scope.as_ref().map(|scope| scope.0.clone()),
            Some(scope.into())
        );
        assert_eq!(summary.encode(), value);
    }
    let unscoped = parse_json(&format!(
        r#"{{"logical":0,"physical":0,"helpers":0,"continued":0,"fallback":0,{tokens}}}"#
    ))
    .unwrap();
    assert_eq!(
        provider_request::Summary::decode(&unscoped).unwrap().scope,
        None
    );
    let unknown = parse_json(&format!(
        r#"{{"scope":"location","logical":0,"physical":0,"helpers":0,"continued":0,"fallback":0,{tokens}}}"#
    ))
    .unwrap();
    assert!(provider_request::Summary::decode(&unknown).is_err());
}

#[test]
fn usage_reports_name_their_scope_and_session_selection_accepts_only_own_or_subtree() {
    let metrics = r#""logical":1,"physical":2,"helpers":0,"continued":0,"fallback":0,"tokens":{"input":1,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}"#;
    for scope in ["session", "family", "subtree", "backend"] {
        let value = parse_json(&format!(
            r#"{{"scope":"{scope}","group":"model","rows":[],"total":{{{metrics}}},"rowCount":0}}"#
        ))
        .unwrap();
        let report = provider_request::Report::decode(&value).unwrap();
        assert_eq!(
            report.scope.as_ref().map(|scope| scope.0.clone()),
            Some(scope.into())
        );
        assert_eq!(report.encode(), value);
    }
    let unscoped = parse_json(&format!(
        r#"{{"group":"model","rows":[],"total":{{{metrics}}},"rowCount":0}}"#
    ))
    .unwrap();
    assert_eq!(
        provider_request::Report::decode(&unscoped).unwrap().scope,
        None
    );
    for (label, selection) in [
        ("session", provider_request::Selection::Session),
        ("subtree", provider_request::Selection::Subtree),
    ] {
        let value = ycoding_schema::JsonValue::String(label.into());
        assert_eq!(
            provider_request::Selection::decode(&value).unwrap(),
            selection
        );
        assert_eq!(selection.encode(), value);
    }
    for label in ["family", "backend", ""] {
        assert!(
            provider_request::Selection::decode(&ycoding_schema::JsonValue::String(label.into()))
                .is_err()
        );
    }
}
