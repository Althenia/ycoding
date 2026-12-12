use serde_json::json;
use ycoding_client::executor::{Error, Operation, PromptDelivery, codex};

#[test]
fn codex_calls_preserve_the_requested_target_and_reject_unfenced_writes() {
    let request = codex::decode(
        "turn/start",
        json!({"threadId":"ses_fixture","clientUserMessageId":"msg_fixture","input":[{"type":"text","text":"hello","text_elements":[]}]}),
    )
    .unwrap();
    assert!(matches!(request, Operation::Prompt {
        session_id, input_id, text, delivery: PromptDelivery::Continue
    } if session_id == "ses_fixture" && input_id == "msg_fixture" && text == "hello"));

    for (method, params) in [
        (
            "turn/steer",
            json!({"threadId":"ses_fixture","expectedTurnId":"old","input":[{"type":"text","text":"hello"}]}),
        ),
        (
            "turn/interrupt",
            json!({"threadId":"ses_fixture","turnId":"old"}),
        ),
        (
            "thread/resume",
            json!({"threadId":"ses_fixture","path":"/different/history"}),
        ),
        (
            "thread/start",
            json!({"cwd":"/fixture","approvalPolicy":"never"}),
        ),
        ("thread/list", json!({"projectId":"proj_fixture"})),
        ("thread/list", json!({"parentThreadId":"ses_fixture"})),
        ("thread/resume", json!({"threadId":"ses_fixture"})),
        ("initialize", json!({})),
        ("account/login/start", json!({})),
    ] {
        assert!(
            matches!(codex::decode(method, params), Err(Error::Unsupported(_))),
            "{method}"
        );
    }
    assert!(matches!(
        codex::decode("thread/resume", json!({"threadId":"ses_fixture","excludeTurns":true})),
        Ok(Operation::ReadSession { session_id, .. }) if session_id == "ses_fixture"
    ));
    assert!(matches!(
        codex::decode("thread/read", json!({"threadId":false})),
        Err(Error::InvalidRequest(_))
    ));
}

#[test]
fn codex_decision_requests_cannot_widen_native_authority() {
    use ycoding_client::executor::{Decision, DecisionTarget};
    let decode = |decision| {
        codex::command_approval("ses_fixture", "per_fixture", json!({"decision":decision}))
    };
    assert!(matches!(decode("accept").unwrap(), Operation::Decide {
        session_id, target: DecisionTarget::Permission { id }, decision: Decision::AllowOnce
    } if session_id == "ses_fixture" && id == "per_fixture"));
    assert!(matches!(
        decode("acceptForSession"),
        Err(Error::Unsupported(_))
    ));
    assert!(matches!(decode("cancel"), Err(Error::Unsupported(_))));
}

#[test]
fn codex_stream_coordinates_and_payload_are_preserved_without_a_replay_position() {
    use ycoding_client::executor::EventKind;
    let params = json!({"threadId":"thread_fixture","turnId":"turn_fixture","itemId":"item_fixture","delta":"line\n"});
    let event = codex::decode_event("item/commandExecution/outputDelta", params.clone()).unwrap();
    assert_eq!(event.kind, EventKind::Output);
    assert_eq!(event.session_id, "thread_fixture");
    assert_eq!(event.turn_id.as_deref(), Some("turn_fixture"));
    assert_eq!(event.item_id.as_deref(), Some("item_fixture"));
    assert!(event.checkpoint.is_none());
    let payload = ycoding_schema::stringify_json(&ycoding_client::to_json(event.payload).unwrap());
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&payload).unwrap(),
        params
    );
    assert!(matches!(
        codex::decode_event(
            "turn/diff/updated",
            json!({"threadId":"thread_fixture","turnId":"turn_fixture","diff":7})
        ),
        Err(Error::InvalidRequest(_))
    ));
}
