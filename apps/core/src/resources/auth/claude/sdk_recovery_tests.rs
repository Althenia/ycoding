use super::*;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

fn sdk() -> Sdk {
    let environment = BTreeMap::from([
        ("YCODING_CLAUDE_AGENT_ACP".into(), "/bin/sh".into()),
        ("YCODING_CLAUDE_EXECUTABLE".into(), "/bin/sh".into()),
    ]);
    Sdk {
        adapter: Adapter::locate(&environment).unwrap(),
        sessions: Default::default(),
    }
}

#[cfg(unix)]
#[tokio::test]
async fn cancellation_retires_the_slot_and_waits_for_its_active_owner() {
    let sdk = sdk();
    let id = "ses_synthetic".into();
    let slot = sdk.session(&id).await.unwrap();
    let mut cancelled = slot.cancelled.subscribe();
    let worker_slot = slot.clone();
    let (started, ready) = oneshot::channel();
    let worker = tokio::spawn(async move {
        let _state = worker_slot.state.lock().await;
        started.send(()).unwrap();
        wait_cancelled(&mut cancelled).await;
    });
    ready.await.unwrap();
    sdk.cancel(&id).await;
    worker.await.unwrap();
    assert!(*slot.cancelled.borrow());
    let next = sdk.session(&id).await.unwrap();
    assert!(!Arc::ptr_eq(&slot, &next));
    assert!(!*next.cancelled.borrow());
}

#[cfg(unix)]
#[tokio::test]
async fn a_tool_result_can_only_settle_its_original_pending_call_once() {
    let tools = BTreeMap::from([("mcp__ycoding__tool_0".into(), "read".into())]);
    for (id, name, expected) in [
        ("toolu_same", "read", true),
        ("toolu_other", "read", false),
        ("toolu_same", "write", false),
    ] {
        let (reply, received) = oneshot::channel();
        let mut turn = Turn {
            request: tokio::spawn(std::future::pending()),
            stream: Stream::default(),
            proposals: VecDeque::new(),
            awaiting: Some(provider_mcp::Proposal {
                id: "1".into(),
                native_tool_use_id: Some("toolu_same".into()),
                name: "tool_0".into(),
                arguments: json!({}),
                reply,
                cancelled: CancellationToken::new(),
            }),
        };
        let tail = [
            json!({"role":"tool","results":[{"id":id,"name":name,"text":"fixture","error":false}]}),
        ];
        assert_eq!(turn.resume(&tail, &tools).is_ok(), expected);
        if expected {
            assert_eq!(received.await.unwrap().unwrap(), json!("fixture"));
        } else {
            assert!(received.await.is_err());
        }
        assert!(turn.resume(&tail, &tools).is_err());
        turn.request.abort();
    }
}

fn stream_frame(stream: &mut Stream, event: Value) -> Vec<Value> {
    let tools = BTreeMap::from([("mcp__ycoding__tool_0".into(), "read".into())]);
    stream
        .raw(&event, "claude-test", "2.1.334", &tools)
        .unwrap()
}

#[test]
fn claude_invalid_requests_keep_only_safe_diagnostics() {
    let frame = |status, upstream_type: &str, field: &str| {
        json!({
            "type":"assistant", "error":"invalid_request", "is_api_error_message":true,
            "api_error_status":status, "api_error_type":upstream_type,
            "headers":{"x-upstream-detail":"fixture-private-header"},
            "message":{"content":[{"type":"text","text":format!("API Error: {status} {field}: fixture-private-body")}]}
        })
    };
    let recognized = frame(
        400,
        "invalid_request_error",
        "thinking.enabled.budget_tokens",
    );
    let schema = frame(
        400,
        "invalid_request_error",
        "tools.7.custom.input_schema.properties.fixture_private_key",
    );
    let unlisted = frame(400, "invalid_request_error", "fixture_private_field");
    let oversized = frame(413, "request_too_large", "max_tokens");
    let mut result = recognized.clone();
    result["type"] = json!("result");
    let mut unflagged = recognized.clone();
    unflagged["is_api_error_message"] = json!(false);
    let mut mismatched = recognized.clone();
    mismatched["api_error_status"] = json!(422);
    let mut nontext = recognized.clone();
    nontext["message"]["content"][0]["type"] = json!("thinking");
    let mut missing_type = recognized.clone();
    missing_type
        .as_object_mut()
        .unwrap()
        .remove("api_error_type");
    let invalid_metadata = frame(999, "fixture_private_type", "system");
    for (name, frame, expected) in [
        (
            "recognized field",
            recognized,
            "The Claude service rejected the thinking token budget (HTTP status: 400; upstream type: invalid_request_error; rejected field: thinking.enabled.budget_tokens)",
        ),
        (
            "tool schema family",
            schema,
            "The Claude service rejected a tool input schema (HTTP status: 400; upstream type: invalid_request_error; rejected field: tools[].custom.input_schema)",
        ),
        (
            "unlisted field",
            unlisted,
            "The Claude service rejected the request as invalid (HTTP status: 400; upstream type: invalid_request_error; rejected field: unknown)",
        ),
        (
            "another HTTP status",
            oversized,
            "The Claude service rejected the output token budget (HTTP status: 413; upstream type: request_too_large; rejected field: max_tokens)",
        ),
        (
            "result frame",
            result,
            "The Claude service rejected the request as invalid (HTTP status: 400; upstream type: invalid_request_error; rejected field: unknown)",
        ),
        (
            "unflagged assistant",
            unflagged,
            "The Claude service rejected the request as invalid (HTTP status: 400; upstream type: invalid_request_error; rejected field: unknown)",
        ),
        (
            "mismatched text status",
            mismatched,
            "The Claude service rejected the request as invalid (HTTP status: 422; upstream type: invalid_request_error; rejected field: unknown)",
        ),
        (
            "non-text content",
            nontext,
            "The Claude service rejected the request as invalid (HTTP status: 400; upstream type: invalid_request_error; rejected field: unknown)",
        ),
        (
            "missing upstream type",
            missing_type,
            "The Claude service rejected the thinking token budget (HTTP status: 400; upstream type: unknown; rejected field: thinking.enabled.budget_tokens)",
        ),
        (
            "invalid metadata",
            invalid_metadata,
            "The Claude service rejected the request as invalid (HTTP status: unknown; upstream type: unknown; rejected field: unknown)",
        ),
        (
            "missing metadata",
            json!({"type":"result","is_error":true,"error":"invalid_request"}),
            "The Claude service rejected the request as invalid (HTTP status: unknown; upstream type: unknown; rejected field: unknown)",
        ),
        (
            "unrelated provider error",
            json!({"type":"result","is_error":true,"error":"rate_limit","api_error_status":429}),
            "The selected Claude subscription reached a usage limit",
        ),
    ] {
        let mut stream = Stream::default();
        stream_frame(
            &mut stream,
            json!({"type":"system","subtype":"init","model":"claude-test","claude_code_version":"2.1.334","apiKeySource":"none","permissionMode":"default","tools":[]}),
        );
        let error = stream
            .raw(&frame, "claude-test", "2.1.334", &BTreeMap::new())
            .unwrap_err();
        let expected = if name == "unrelated provider error" {
            AiError::output(expected)
        } else {
            AiError::invalid(expected)
        };
        assert_eq!(error, expected, "{name}");
    }
}

#[test]
fn claude_invalid_requests_keep_safe_fields_from_structured_stream_errors() {
    for (kind, message, expected) in [
        (
            "invalid_request_error",
            "system: fixture-private-body",
            AiError::invalid(
                "The Claude service rejected the system prompt field (HTTP status: unknown; upstream type: invalid_request_error; rejected field: system)",
            ),
        ),
        (
            "invalid_request_error",
            "fixture_private_field: system: fixture-private-body",
            AiError::invalid(
                "The Claude service rejected the request as invalid (HTTP status: unknown; upstream type: invalid_request_error; rejected field: unknown)",
            ),
        ),
        (
            "overloaded_error",
            "system: fixture-private-body",
            AiError::output("The Claude service could not complete the request"),
        ),
    ] {
        let error = Stream::new(true)
            .raw(
                &json!({"type":"stream_event","event":{"type":"error","error":{"type":kind,"message":message},"request_id":"fixture-private-id"}}),
                "claude-test",
                "2.1.334",
                &BTreeMap::new(),
            )
            .unwrap_err();
        assert_eq!(error, expected);
    }
}

#[test]
fn claude_stream_keeps_literal_fragments_and_only_admits_the_matching_tool() {
    let mut stream = Stream::default();
    let tools = BTreeMap::from([("mcp__ycoding__tool_0".into(), "read".into())]);
    stream_frame(
        &mut stream,
        json!({"type":"system","subtype":"init","model":"claude-test","claude_code_version":"2.1.334","apiKeySource":"none","permissionMode":"default","tools":["mcp__ycoding__tool_0"]}),
    );
    let raw = |event| json!({"type":"stream_event","event":event});
    let mut emitted = Vec::new();
    for event in [
        json!({"type":"message_start","message":{"id":"msg_fixture","model":"claude-test","usage":{"input_tokens":7,"cache_read_input_tokens":2}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"same"}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"same"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_fixture","name":"mcp__ycoding__tool_0","input":{}}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"path\": "}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"\"fixture\"}"}}),
        json!({"type":"content_block_stop","index":1}),
        json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":3}}),
        json!({"type":"message_stop"}),
    ] {
        emitted.extend(stream_frame(&mut stream, raw(event)));
    }
    assert_eq!(
        emitted
            .iter()
            .filter_map(|frame| frame["delta"].as_str())
            .collect::<Vec<_>>(),
        ["same", "same"]
    );
    assert!(emitted.iter().all(|frame| frame["kind"] != "tool-start"));
    assert!(
        stream
            .admit(
                "toolu_fixture",
                "mcp__ycoding__tool_0",
                &json!({"path":"other"}),
                &tools
            )
            .is_err()
    );
    let literal = stream
        .admit(
            "toolu_fixture",
            "mcp__ycoding__tool_0",
            &json!({"path":"fixture"}),
            &tools,
        )
        .unwrap();
    assert_eq!(
        literal
            .iter()
            .filter_map(|frame| frame["delta"].as_str())
            .collect::<Vec<_>>(),
        ["{\"path\": ", "\"fixture\"}"]
    );
    assert_eq!(
        literal.last().unwrap()["usage"],
        json!({"input_tokens":7,"cache_read_input_tokens":2,"output_tokens":3})
    );
    assert!(
        stream
            .admit(
                "toolu_fixture",
                "mcp__ycoding__tool_0",
                &json!({"path":"fixture"}),
                &tools
            )
            .is_err()
    );
}

#[test]
fn empty_tool_inputs_require_a_matching_receipt() {
    let mut stream = Stream::default();
    let tools = BTreeMap::from([("mcp__ycoding__tool_0".into(), "read".into())]);
    stream_frame(
        &mut stream,
        json!({"type":"system","subtype":"init","model":"claude-test","claude_code_version":"2.1.334","apiKeySource":"none","permissionMode":"default","tools":["mcp__ycoding__tool_0"]}),
    );
    for event in [
        json!({"type":"message_start","message":{"id":"msg_tool","model":"claude-test"}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_empty","name":"mcp__ycoding__tool_0","input":{}}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}}),
        json!({"type":"message_stop"}),
    ] {
        stream_frame(&mut stream, json!({"type":"stream_event","event":event}));
    }
    assert!(!stream.matches("toolu_empty", "mcp__ycoding__tool_0", &json!({}), &tools));
    stream_frame(
        &mut stream,
        json!({"type":"assistant","message":{"id":"msg_tool","model":"claude-test","content":[{"type":"tool_use","id":"toolu_empty","name":"mcp__ycoding__tool_0","input":{}}]}}),
    );
    let frames = stream
        .admit("toolu_empty", "mcp__ycoding__tool_0", &json!({}), &tools)
        .unwrap();
    assert_eq!(frames.last().unwrap()["calls"][0]["input"], json!({}));
}

#[test]
fn claude_stream_ignores_ping_keepalives_and_citations_delta() {
    let mut stream = Stream::default();
    let tools = BTreeMap::new();
    stream
        .raw(
            &json!({"type":"system","subtype":"init","model":"claude-test","claude_code_version":"2.1.334","apiKeySource":"none","permissionMode":"default","tools":[]}),
            "claude-test",
            "2.1.334",
            &tools,
        )
        .unwrap();
    let raw = |event| json!({"type":"stream_event","event":event});
    let mut emitted = Vec::new();
    for event in [
        json!({"type":"ping"}),
        json!({"type":"message_start","message":{"id":"msg_ping","model":"claude-test","usage":{"input_tokens":4}}}),
        json!({"type":"ping"}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hello"}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"citations_delta","citation":{"type":"char_location","cited_text":"hello"}}}),
        json!({"type":"ping"}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":2}}),
        json!({"type":"message_stop"}),
        json!({"type":"ping"}),
    ] {
        emitted.extend(
            stream
                .raw(&raw(event), "claude-test", "2.1.334", &tools)
                .unwrap(),
        );
    }
    stream
        .raw(
            &json!({"type":"result","subtype":"success","is_error":false}),
            "claude-test",
            "2.1.334",
            &tools,
        )
        .unwrap();
    let finished = stream.finish("end_turn").unwrap();
    assert_eq!(finished["text"], "hello");
    assert_eq!(finished["stop"], "end_turn");
    assert_eq!(
        emitted
            .iter()
            .filter_map(|frame| frame["delta"].as_str())
            .collect::<Vec<_>>(),
        ["hello"]
    );
}

#[test]
fn claude_stream_surfaces_stream_event_errors() {
    let mut stream = Stream::default();
    let tools = BTreeMap::new();
    stream
        .raw(
            &json!({"type":"system","subtype":"init","model":"claude-test","claude_code_version":"2.1.334","apiKeySource":"none","permissionMode":"default","tools":[]}),
            "claude-test",
            "2.1.334",
            &tools,
        )
        .unwrap();
    let error = stream
        .raw(
            &json!({"type":"stream_event","event":{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}}),
            "claude-test",
            "2.1.334",
            &tools,
        )
        .unwrap_err();
    assert_eq!(
        error,
        AiError::output("The Claude service could not complete the request")
    );
}
