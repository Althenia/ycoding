use ycoding_core::resources::config::decode_document;
use ycoding_core::session::harness_config::{Resolved, resolve};
use ycoding_schema::{JsonValue, parse_json};

fn layers(documents: &[&str]) -> Vec<JsonValue> {
    documents
        .iter()
        .map(|document| parse_json(document).unwrap())
        .collect()
}

#[test]
fn absent_configuration_leaves_the_harness_off() {
    assert_eq!(resolve(Vec::new().iter()).unwrap(), None);
}

#[test]
fn a_strategy_or_limits_alone_never_opt_in_to_learning() {
    for document in [
        "{}",
        r#"{"mode":"adaptive"}"#,
        r#"{"mode":"parallel"}"#,
        r#"{"mode":"sequential"}"#,
        r#"{"max_depth":2}"#,
        r#"{"trials":true}"#,
        r#"{"trials":false}"#,
    ] {
        let config = layers(&[document]);
        assert!(
            !resolve(config.iter()).unwrap().unwrap().active(),
            "{document}"
        );
    }
}

#[test]
fn explicit_switch_controls_the_harness_independently_of_mode() {
    let values = layers(&[
        r#"{"enabled":false,"mode":"parallel"}"#,
        r#"{"enabled":true}"#,
        r#"{"mode":"disabled"}"#,
    ]);
    let after = |count| resolve(values.iter().take(count)).unwrap().unwrap();
    assert!(!after(1).active());
    assert!(after(2).active());
    assert!(!after(3).active());
    assert!(resolve(layers(&[r#"{"enabled":"yes"}"#]).iter()).is_err());
    assert!(resolve(layers(&[r#"{"mode":"eager"}"#]).iter()).is_err());
}

#[test]
fn settings_removed_with_the_task_loop_are_accepted_and_change_nothing() {
    let values = layers(&[
        r#"{"mode":"adaptive","steps":3,"max_concurrency":4,"max_depth":2,"max_tokens":9,"max_latency_ms":9,"min_signals":0,"recall_limit":1,"ceiling":{"skills":["a"],"max_items":8}}"#,
    ]);
    assert_eq!(
        resolve(values.iter()).unwrap().unwrap(),
        Resolved::default()
    );
    assert!(!Resolved::default().active());
    let decoded = decode_document(
        r#"{"harness":{"mode":"adaptive","steps":3,"max_concurrency":4,"max_depth":2,"max_tokens":9,"max_latency_ms":9,"min_signals":0,"recall_limit":1,"ceiling":{"skills":["a"],"max_items":8}}}"#,
        "fixture.jsonc",
    );
    assert!(decoded.diagnostics.is_empty());
}

#[test]
fn configuration_validation_reports_each_invalid_harness_field() {
    let decoded = decode_document(
        r#"{"harness":{"mode":"eager","steps":0,"max_depth":300,"ceiling":{"max_items":0,"skills":[""]},"unknown":true}}"#,
        "fixture.jsonc",
    );
    let mut paths = decoded
        .diagnostics
        .iter()
        .map(|item| {
            item.json_path
                .as_ref()
                .unwrap()
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect::<Vec<_>>();
    paths.sort();
    assert_eq!(
        paths,
        [
            "$.harness.ceiling.max_items",
            "$.harness.ceiling.skills[0]",
            "$.harness.max_depth",
            "$.harness.mode",
            "$.harness.steps",
            "$.harness.unknown",
        ]
    );
    let valid = decode_document(
        r#"{"harness":{"mode":"sequential","steps":2,"ceiling":{"skills":["x"]}}}"#,
        "fixture.jsonc",
    );
    assert!(valid.diagnostics.is_empty());
}
