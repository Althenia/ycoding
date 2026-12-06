use ycoding_schema::{DomainDecode, DomainEncode, parse_json, permission, session_orchestration};

#[test]
fn permission_source_accepts_only_the_sanitized_external_invocation_identity() {
    let value = parse_json(r#"{"type":"external","invocationID":"inv_public_1"}"#).unwrap();
    let source = permission::Source::decode(&value);
    assert!(source.is_ok(), "external invocation source must decode");
    let encoded = source.unwrap().encode();
    let text = ycoding_schema::stringify_json(&encoded);
    assert!(text.contains("inv_public_1"));
    for private in [
        "credentialID",
        "accountID",
        "profile",
        "accessRevision",
        "connectionID",
    ] {
        assert!(!text.contains(private), "public source leaked {private}");
    }
}

#[test]
fn historical_assistant_source_decodes_to_the_canonical_typed_shape() {
    let value = parse_json(r#"{"messageID":"msg_one","callID":"call_one"}"#).unwrap();
    let source = permission::Source::decode(&value).unwrap();
    assert_eq!(
        ycoding_schema::stringify_json(&source.encode()),
        r#"{"type":"tool","messageID":"msg_one","callID":"call_one"}"#
    );
}

#[test]
fn external_source_rejects_an_empty_invocation_identity() {
    let value = parse_json(r#"{"type":"external","invocationID":""}"#).unwrap();
    assert!(permission::Source::decode(&value).is_err());
}

#[test]
fn launched_change_round_trips_without_the_historical_tool_call_field() {
    let historical = parse_json(&format!(
        r#"{{"type":"launched","parentID":"ses_parent","parentAssistantMessageID":"msg_parent","toolCallID":"call_one","inputID":"msg_input","description":"Explore","agent":"build","model":{{"providerID":"openai","id":"gpt"}},"promptDigest":"{}","background":true,"delivery":"steer"}}"#,
        "d".repeat(64)
    ))
    .unwrap();
    let change = session_orchestration::Change::decode(&historical).unwrap();
    let encoded = change.encode();
    assert!(!ycoding_schema::stringify_json(&encoded).contains("toolCallID"));
    assert_eq!(
        session_orchestration::Change::decode(&encoded).unwrap(),
        change
    );
}
