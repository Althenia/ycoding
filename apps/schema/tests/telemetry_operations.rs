use std::collections::BTreeSet;
use ycoding_schema::{DomainDecode, DomainEncode, JsonValue, telemetry::Operation};

const PLATFORM_PROTO: &str = include_str!("../../../protocol/ycoding/v5/platform.proto");
const PREFIX: &str = "TELEMETRY_REQUESTSAMPLE_OPERATION_";
const LABEL_OPTION: &str = "(ycoding.v5.domain_label) = \"";

#[test]
fn every_wire_operation_round_trips_through_the_canonical_schema() {
    let labels: BTreeSet<_> = PLATFORM_PROTO
        .lines()
        .filter(|line| line.trim_start().starts_with(PREFIX))
        .map(|line| {
            line.split(LABEL_OPTION)
                .nth(1)
                .unwrap()
                .split('"')
                .next()
                .unwrap()
        })
        .collect();
    assert_eq!(labels, Operation::LABELS.iter().copied().collect());
    for label in labels {
        let value = JsonValue::String(label.into());
        let operation = Operation::decode(&value).unwrap();
        assert_eq!(operation.as_str(), label);
        assert_eq!(operation.encode(), value);
    }
}

#[test]
fn current_operations_reject_retired_requests() {
    for label in [
        "artifact.demo.export",
        "local.app.list",
        "session.dots.send",
    ] {
        assert!(Operation::decode(&JsonValue::String(label.into())).is_err());
    }
}

#[test]
fn terminal_render_round_trips_as_a_content_free_client_sample() {
    use ycoding_schema::telemetry::Sample;
    let decode = |json: &str| {
        let value = ycoding_schema::parse_json(json).unwrap();
        Sample::<Operation>::decode(&value).map(|sample| sample.encode())
    };
    let sample = r#"{"kind":"client","at":"2026-12-11T12:00:00.000Z","surface":"tui","metric":"terminal.render","durationMs":0}"#;
    assert_eq!(
        decode(sample).unwrap(),
        ycoding_schema::parse_json(sample).unwrap()
    );
    assert!(
        decode(&sample.replace("\"durationMs\":0", "\"durationMs\":0,\"text\":\"screen\""))
            .is_err()
    );
    assert!(PLATFORM_PROTO.contains("TELEMETRY_CLIENTSAMPLE_METRIC_TERMINAL_RENDER = 4"));
}
