use super::*;
use crate::exec::CancellationToken;
use futures_channel::oneshot;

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

#[test]
fn claude_acp_prompt_errors_classify_typed_limit_failures_without_exposing_details() {
    use agent_client_protocol::{Error as AcpError, ErrorCode};
    use ycoding_ai::provider_error::Reason;

    for (kind, expected) in [
        ("rate_limit", Reason::RateLimit),
        ("billing_error", Reason::QuotaExceeded),
        ("account_on_hold", Reason::QuotaExceeded),
        ("future_kind", Reason::InvalidProviderOutput),
    ] {
        let failure = prompt_error(AcpError::new(ErrorCode::INTERNAL_ERROR, "private diagnostic")
            .data(json!({"errorKind":kind,"rateLimit":{"status":"rejected","private":"raw provider sample"}})));
        assert_eq!(failure.reason, expected);
        assert!(!failure.message.contains("private diagnostic"));
        assert!(failure.provider_metadata.is_none());
        assert!(failure.rate_limit.is_none());
    }
}

#[cfg(unix)]
#[compio::test]
async fn cancellation_retires_the_slot_and_waits_for_its_active_owner() {
    let sdk = sdk();
    let id = "ses_synthetic".into();
    let slot = sdk.session(&id).await.unwrap();
    let mut cancelled = slot.cancelled.subscribe();
    let worker_slot = slot.clone();
    let (started, ready) = oneshot::channel();
    let worker = crate::exec::spawn(async move {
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
#[compio::test]
async fn a_tool_result_can_only_settle_its_original_pending_call_once() {
    let name_map = NameMap::from_logical_names(ProviderKind::ClaudeCode, &["read"]).unwrap();
    for (id, name, trailing, has_steer, receiver_gone, expected) in [
        ("toolu_same", "read", None, false, false, true),
        ("toolu_same", "read", None, false, true, true),
        (
            "toolu_same",
            "read",
            Some("TeamView observation"),
            false,
            false,
            true,
        ),
        ("toolu_same", "read", Some("User steer"), true, false, false),
        (
            "toolu_other",
            "read",
            Some("TeamView observation"),
            false,
            false,
            false,
        ),
        (
            "toolu_same",
            "write",
            Some("TeamView observation"),
            false,
            false,
            false,
        ),
    ] {
        let (reply, received) = oneshot::channel();
        let received = if receiver_gone {
            drop(received);
            None
        } else {
            Some(received)
        };
        let mut awaiting = PendingBatch::default();
        awaiting.push(
            "toolu_same".into(),
            provider_mcp::Proposal {
                id: "1".into(),
                native_tool_use_id: Some("toolu_same".into()),
                name: "read".into(),
                arguments: json!({}),
                reply,
                cancelled: CancellationToken::new(),
            },
        );
        let mut turn = Turn {
            request: crate::exec::spawn(std::future::pending()),
            stream: Stream::default(),
            proposals: VecDeque::new(),
            awaiting,
        };
        let mut tail = vec![
            json!({"role":"tool","results":[{"id":id,"name":name,"text":"fixture","error":false}]}),
        ];
        if let Some(text) = trailing {
            tail.push(json!({"role":"user","text":text}));
        }
        let result = turn.resume(&tail, has_steer, &name_map);
        assert_eq!(result.is_ok(), expected);
        if receiver_gone {
            assert_eq!(result.unwrap(), None);
        } else if expected {
            assert_eq!(
                result.unwrap(),
                Some(trailing.into_iter().map(str::to_owned).collect())
            );
            assert_eq!(
                received.unwrap().await.unwrap(),
                ToolResultPayload::text("fixture")
            );
        } else {
            assert!(received.unwrap().await.is_err());
        }
        assert!(turn.resume(&tail, has_steer, &name_map).is_err());
        turn.request.abort();
    }
}

fn stream_frame(stream: &mut Stream, event: Value) -> Vec<Value> {
    let tools = BTreeMap::from([("mcp__ycoding__read".into(), "read".into())]);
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
    for (name, frame, expected, expected_status, expected_code) in [
        (
            "recognized field",
            recognized,
            "The Claude service rejected the thinking token budget (HTTP status: 400; upstream type: invalid_request_error; rejected field: thinking.enabled.budget_tokens)",
            Some(400u16),
            Some("invalid_request_error"),
        ),
        (
            "tool schema family",
            schema,
            "The Claude service rejected a tool input schema (HTTP status: 400; upstream type: invalid_request_error; rejected field: tools[].custom.input_schema)",
            Some(400),
            Some("invalid_request_error"),
        ),
        (
            "unlisted field",
            unlisted,
            "The Claude service rejected the request as invalid (HTTP status: 400; upstream type: invalid_request_error; rejected field: unknown)",
            Some(400),
            Some("invalid_request_error"),
        ),
        (
            "another HTTP status",
            oversized,
            "The Claude service rejected the output token budget (HTTP status: 413; upstream type: request_too_large; rejected field: max_tokens)",
            Some(413),
            Some("request_too_large"),
        ),
        (
            "result frame",
            result,
            "The Claude service rejected the request as invalid (HTTP status: 400; upstream type: invalid_request_error; rejected field: unknown)",
            Some(400),
            Some("invalid_request_error"),
        ),
        (
            "unflagged assistant",
            unflagged,
            "The Claude service rejected the request as invalid (HTTP status: 400; upstream type: invalid_request_error; rejected field: unknown)",
            Some(400),
            Some("invalid_request_error"),
        ),
        (
            "mismatched text status",
            mismatched,
            "The Claude service rejected the request as invalid (HTTP status: 422; upstream type: invalid_request_error; rejected field: unknown)",
            Some(422),
            Some("invalid_request_error"),
        ),
        (
            "non-text content",
            nontext,
            "The Claude service rejected the request as invalid (HTTP status: 400; upstream type: invalid_request_error; rejected field: unknown)",
            Some(400),
            Some("invalid_request_error"),
        ),
        (
            "missing upstream type",
            missing_type,
            "The Claude service rejected the thinking token budget (HTTP status: 400; upstream type: unknown; rejected field: thinking.enabled.budget_tokens)",
            Some(400),
            None,
        ),
        (
            "invalid metadata",
            invalid_metadata,
            "The Claude service rejected the request as invalid (HTTP status: unknown; upstream type: unknown; rejected field: unknown)",
            None,
            None,
        ),
        (
            "missing metadata",
            json!({"type":"result","is_error":true,"error":"invalid_request"}),
            "The Claude service rejected the request as invalid (HTTP status: unknown; upstream type: unknown; rejected field: unknown)",
            None,
            None,
        ),
        (
            "unrelated provider error",
            json!({"type":"result","is_error":true,"error":"rate_limit","api_error_status":429}),
            "The selected Claude subscription reached a usage limit",
            Some(429),
            Some("rate_limit"),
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
        let mut expected = if name == "unrelated provider error" {
            AiError::new(ycoding_ai::provider_error::Reason::RateLimit, expected)
        } else {
            AiError::invalid(expected)
        };
        expected.status = expected_status;
        expected.code = expected_code.map(str::to_owned);
        assert_eq!(error, expected, "{name}");
    }
}

#[test]
fn claude_invalid_requests_keep_safe_fields_from_structured_stream_errors() {
    let invalid_system = {
        let mut error = AiError::invalid(
            "The Claude service rejected the system prompt field (HTTP status: unknown; upstream type: invalid_request_error; rejected field: system)",
        );
        error.code = Some("invalid_request_error".into());
        error
    };
    let invalid_unknown = {
        let mut error = AiError::invalid(
            "The Claude service rejected the request as invalid (HTTP status: unknown; upstream type: invalid_request_error; rejected field: unknown)",
        );
        error.code = Some("invalid_request_error".into());
        error
    };
    let overloaded = {
        let mut error = AiError::new(
            ycoding_ai::provider_error::Reason::ProviderInternal,
            "The Claude service could not complete the request",
        );
        error.code = Some("overloaded_error".into());
        error
    };
    for (kind, message, expected) in [
        (
            "invalid_request_error",
            "system: fixture-private-body",
            invalid_system,
        ),
        (
            "invalid_request_error",
            "fixture_private_field: system: fixture-private-body",
            invalid_unknown,
        ),
        (
            "overloaded_error",
            "system: fixture-private-body",
            overloaded,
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
    let tools = BTreeMap::from([("mcp__ycoding__read".into(), "read".into())]);
    stream_frame(
        &mut stream,
        json!({"type":"system","subtype":"init","model":"claude-test","claude_code_version":"2.1.334","apiKeySource":"none","permissionMode":"default","tools":["mcp__ycoding__read"]}),
    );
    let raw = |event| json!({"type":"stream_event","event":event});
    let mut emitted = Vec::new();
    for event in [
        json!({"type":"message_start","message":{"id":"msg_fixture","model":"claude-test","usage":{"input_tokens":7,"cache_read_input_tokens":2}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"same"}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"same"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_fixture","name":"mcp__ycoding__read","input":{}}}),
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
                "mcp__ycoding__read",
                &json!({"path":"other"}),
                &tools
            )
            .is_err()
    );
    let literal = stream
        .admit(
            "toolu_fixture",
            "mcp__ycoding__read",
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
                "mcp__ycoding__read",
                &json!({"path":"fixture"}),
                &tools
            )
            .is_err()
    );
    for event in [
        json!({"type":"message_start","message":{"id":"msg_continue","model":"claude-test","usage":{"output_tokens":1}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":"continued"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}),
        json!({"type":"message_stop"}),
    ] {
        stream_frame(&mut stream, raw(event));
    }
    stream_frame(
        &mut stream,
        json!({"type":"result","subtype":"success","is_error":false,"usage":{"output_tokens":8}}),
    );
    let finished = stream.finish("end_turn").unwrap();
    assert_eq!(finished["usage"], json!({"output_tokens":5}));
    assert!(finished["contextUsed"].is_null());
}

#[test]
fn empty_tool_inputs_require_a_matching_receipt() {
    let mut stream = Stream::default();
    let tools = BTreeMap::from([("mcp__ycoding__read".into(), "read".into())]);
    stream_frame(
        &mut stream,
        json!({"type":"system","subtype":"init","model":"claude-test","claude_code_version":"2.1.334","apiKeySource":"none","permissionMode":"default","tools":["mcp__ycoding__read"]}),
    );
    for event in [
        json!({"type":"message_start","message":{"id":"msg_tool","model":"claude-test"}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_empty","name":"mcp__ycoding__read","input":{}}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}}),
        json!({"type":"message_stop"}),
    ] {
        stream_frame(&mut stream, json!({"type":"stream_event","event":event}));
    }
    assert!(!stream.matches("toolu_empty", "mcp__ycoding__read", &json!({}), &tools));
    stream_frame(
        &mut stream,
        json!({"type":"assistant","message":{"id":"msg_tool","model":"claude-test","content":[{"type":"tool_use","id":"toolu_empty","name":"mcp__ycoding__read","input":{}}]}}),
    );
    let frames = stream
        .admit("toolu_empty", "mcp__ycoding__read", &json!({}), &tools)
        .unwrap();
    assert_eq!(frames.last().unwrap()["calls"][0]["input"], json!({}));
}

#[test]
fn a_claude_segment_can_have_inclusive_output_without_a_complete_thinking_breakdown() {
    let mut stream = Stream::new(true);
    for (id, input, read, write, output, details) in [
        ("msg_reported", 8, 5, 4, 4, json!({"thinking_tokens":2})),
        ("msg_unreported", 5, 2, 1, 3, json!({"thinking_tokens":5})),
    ] {
        for event in [
            json!({"type":"message_start","message":{"id":id,"model":"claude-test","usage":{"input_tokens":input,"cache_read_input_tokens":read,"cache_creation_input_tokens":write,"output_tokens":1,"output_tokens_details":{"thinking_tokens":1}}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":"fixture"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":output,"output_tokens_details":details}}),
            json!({"type":"message_stop"}),
        ] {
            stream_frame(&mut stream, json!({"type":"stream_event","event":event}));
        }
    }
    stream_frame(
        &mut stream,
        json!({"type":"result","subtype":"success","is_error":false,"usage":{"output_tokens":7,"output_tokens_details":{"thinking_tokens":7}}}),
    );
    let frame = stream.finish("end_turn").unwrap();
    let events = AgentResult::default()
        .push(&ycoding_schema::parse_json(&frame.to_string()).unwrap())
        .unwrap();
    let Some(Event::Finish(Finish {
        usage: Some(usage),
        provider_metadata,
        ..
    })) = events.last()
    else {
        panic!("expected settled Claude usage");
    };
    assert_eq!(usage.input_tokens, Some(25.0));
    assert_eq!(usage.output_tokens, Some(7.0));
    assert_eq!(usage.reasoning_tokens, Some(2.0));
    assert_eq!(usage.output_may_include_unreported_reasoning, Some(true));
    assert_eq!(
        provider_metadata.as_ref(),
        Some(&ycoding_schema::parse_json(r#"{"claude":{"context":{"used":11}}}"#).unwrap())
    );
}

#[test]
fn claude_cache_creation_buckets_merge_and_sum_across_messages() {
    let mut stream = Stream::new(true);
    for (id, five_minute, one_hour) in [("msg_first", 600, 400), ("msg_second", 50, 150)] {
        for event in [
            json!({"type":"message_start","message":{"id":id,"model":"claude-test","usage":{"input_tokens":10,"cache_read_input_tokens":0,"cache_creation_input_tokens":five_minute + one_hour,"cache_creation":{"ephemeral_5m_input_tokens":five_minute},"output_tokens":1}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":"fixture"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":2,"cache_creation":{"ephemeral_1h_input_tokens":one_hour}}}),
            json!({"type":"message_stop"}),
        ] {
            stream_frame(&mut stream, json!({"type":"stream_event","event":event}));
        }
    }
    stream_frame(
        &mut stream,
        json!({"type":"result","subtype":"success","is_error":false,"usage":{"output_tokens":4}}),
    );
    let frame = stream.finish("end_turn").unwrap();
    let events = AgentResult::default()
        .push(&ycoding_schema::parse_json(&frame.to_string()).unwrap())
        .unwrap();
    let Some(Event::Finish(Finish {
        usage: Some(usage), ..
    })) = events.last()
    else {
        panic!("expected settled Claude usage");
    };
    assert_eq!(usage.cache_write_input_tokens, Some(1200.0));
    assert_eq!(
        usage.provider_metadata.as_ref(),
        Some(
            &ycoding_schema::parse_json(
                r#"{"anthropic":{"cache_creation":{"ephemeral_5m_input_tokens":650,"ephemeral_1h_input_tokens":550}}}"#
            )
            .unwrap()
        )
    );
}

#[test]
fn a_late_tool_receipt_cannot_confirm_a_call_from_another_message() {
    let mut stream = Stream::new(true);
    let tools = BTreeMap::from([("mcp__ycoding__read".into(), "read".into())]);
    stream_frame(
        &mut stream,
        json!({"type":"assistant","message":{"id":"msg_prior","model":"claude-test","content":[{"type":"text","text":"prior"}]}}),
    );
    for event in [
        json!({"type":"message_start","message":{"id":"msg_tool","model":"claude-test"}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_pending","name":"mcp__ycoding__read","input":{}}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}}),
        json!({"type":"message_stop"}),
    ] {
        stream_frame(&mut stream, json!({"type":"stream_event","event":event}));
    }
    let receipt = json!({"type":"assistant","message":{"id":"msg_prior","model":"claude-test","content":[{"type":"tool_use","id":"toolu_pending","name":"mcp__ycoding__read","input":{}}]}});
    assert!(
        stream
            .raw(&receipt, "claude-test", "2.1.334", &tools)
            .is_err()
    );
    assert!(!stream.matches("toolu_pending", "mcp__ycoding__read", &json!({}), &tools));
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
    let mut expected = AiError::new(
        ycoding_ai::provider_error::Reason::ProviderInternal,
        "The Claude service could not complete the request",
    );
    expected.code = Some("overloaded_error".into());
    assert_eq!(error, expected);
}

fn contains_key_recursive(value: &Value, needle: &str) -> bool {
    match value {
        Value::Array(items) => items
            .iter()
            .any(|item| contains_key_recursive(item, needle)),
        Value::Object(map) => {
            map.contains_key(needle)
                || map
                    .values()
                    .any(|item| contains_key_recursive(item, needle))
        }
        _ => false,
    }
}

#[test]
fn claude_tool_input_schema_flattens_root_unions_and_compiles_for_all_complex_tools() {
    let tools = [
        (
            "task_complete",
            include_str!("../../../tools/builtin/task-complete.tool.json"),
        ),
        (
            "question",
            include_str!("../../../tools/builtin/question.tool.json"),
        ),
        (
            "subagent",
            include_str!("../../../tools/builtin/subagent.tool.json"),
        ),
        (
            "subagent_report",
            include_str!("../../../tools/builtin/subagent-report.tool.json"),
        ),
        (
            "subagent_control",
            include_str!("../../../tools/builtin/subagent-control.tool.json"),
        ),
        (
            "project",
            include_str!("../../../tools/builtin/project.tool.json"),
        ),
        (
            "decision",
            include_str!("../../../tools/builtin/decision.tool.json"),
        ),
        (
            "interaction",
            include_str!("../../../tools/builtin/interaction.tool.json"),
        ),
        (
            "browser",
            include_str!("../../../tools/builtin/browser.tool.json"),
        ),
        (
            "computer",
            include_str!("../../../tools/builtin/computer.tool.json"),
        ),
    ];
    let mut schemas = tools
        .into_iter()
        .map(|(name, raw)| {
            let parsed: Value = serde_json::from_str(raw).unwrap();
            (name, parsed["inputSchema"].clone())
        })
        .collect::<Vec<_>>();
    schemas.push((
        "worktree",
        json!({"oneOf":[{"type":"object","properties":{"action":{"type":"string","const":"list"}},"required":["action"],"additionalProperties":false},{"type":"object","properties":{"action":{"type":"string","const":"create"},"name":{"type":"string","pattern":"^[a-z0-9][a-z0-9-]{0,62}$"}},"required":["action","name"],"additionalProperties":false}],"discriminator":{"propertyName":"action"}}),
    ));
    for (name, input) in schemas {
        let json_input = ycoding_schema::parse_json(&input.to_string()).unwrap();
        let lowered = super::claude_tool_input_schema(&json_input).unwrap();
        let value: Value = serde_json::from_str(&ycoding_schema::stringify_json(&lowered)).unwrap();
        let root = value.as_object().unwrap();
        assert_eq!(
            root.get("type").and_then(Value::as_str),
            Some("object"),
            "{name}"
        );
        assert!(
            root.get("properties").is_some_and(Value::is_object),
            "{name}"
        );
        for forbidden in ["$ref", "anyOf", "oneOf", "allOf", "discriminator"] {
            assert!(!root.contains_key(forbidden), "{name} root had {forbidden}");
        }
        assert!(
            !contains_key_recursive(&value, "prefixItems"),
            "{name} still contains prefixItems"
        );
        assert!(
            !contains_key_recursive(&value, "discriminator"),
            "{name} still contains discriminator"
        );
        let validator = jsonschema::options().offline().build(&value);
        assert!(validator.is_ok(), "{name} failed jsonschema: {validator:?}");
        if name == "task_complete" {
            assert!(validator.unwrap().is_valid(&json!({})));
        }
    }
}

#[test]
fn claude_agent_protocol_injects_downstream_contract_defaults_to_override_and_unwraps_json_400_diagnostics()
 {
    let mut default_request = Request::new(Route::anthropic().model("claude-sonnet-4-6"));
    default_request.system = vec!["CLAUDE_SYNTHETIC_SYSTEM".into()];
    default_request.messages = vec![llm::Message::user("hello")];
    let default_lowered: Value = serde_json::from_str(&ycoding_schema::stringify_json(
        &AgentProtocol.lower(&default_request).unwrap(),
    ))
    .unwrap();
    assert!(default_lowered.get("systemMode").is_none());
    let default_system = default_lowered["system"].as_str().unwrap();
    assert!(default_system.contains(downstream::DOWNSTREAM_CONTRACT));
    assert!(default_system.contains("CLAUDE_SYNTHETIC_SYSTEM"));

    let mut request = default_request;
    request.provider_options = Some(
        ycoding_schema::parse_json(r#"{"claudeAgent":{"systemPromptMode":"preset"}}"#).unwrap(),
    );
    let lowered: Value = serde_json::from_str(&ycoding_schema::stringify_json(
        &AgentProtocol.lower(&request).unwrap(),
    ))
    .unwrap();
    assert_eq!(lowered["systemMode"], "preset");
    let system = lowered["system"].as_str().unwrap();
    assert!(system.contains(downstream::DOWNSTREAM_CONTRACT));
    assert!(system.contains("<runtime_info>"));
    assert!(system.contains("CLAUDE_SYNTHETIC_SYSTEM"));

    let mut stream = Stream::default();
    stream_frame(
        &mut stream,
        json!({"type":"system","subtype":"init","model":"claude-test","claude_code_version":"2.1.334","apiKeySource":"none","permissionMode":"default","tools":[]}),
    );
    let error = stream
        .raw(
            &json!({
                "type":"result",
                "subtype":"success",
                "is_error":true,
                "api_error_status":400,
                "api_error_type":"invalid_request_error",
                "result":r#"API Error: 400 {"type":"error","error":{"type":"invalid_request_error","message":"thinking.display: Extra inputs are not permitted (fixture-private)"}}"#
            }),
            "claude-test",
            "2.1.334",
            &BTreeMap::new(),
        )
        .unwrap_err();
    let mut expected = AiError::invalid(
        "The Claude service rejected the thinking configuration (HTTP status: 400; upstream type: invalid_request_error; rejected field: thinking)",
    );
    expected.status = Some(400);
    expected.code = Some("invalid_request_error".into());
    assert_eq!(error, expected);
}

#[test]
fn claude_stream_always_rejects_native_tools_and_subagent_frames() {
    let tools = BTreeMap::from([("mcp__ycoding__read".into(), "read".into())]);
    let mut init_stream = Stream::new(false);
    let init_err = init_stream
        .raw(
            &json!({"type":"system","subtype":"init","model":"claude-test","claude_code_version":"2.1.334","apiKeySource":"none","permissionMode":"default","tools":["Bash","Read","mcp__ycoding__read"]}),
            "claude-test",
            "2.1.334",
            &tools,
        )
        .unwrap_err();
    assert!(init_err.message.contains("outside the YCoding registry"));

    let mut active = Stream::new(false);
    active
        .raw(
            &json!({"type":"system","subtype":"init","model":"claude-test","claude_code_version":"2.1.334","apiKeySource":"none","permissionMode":"default","tools":["mcp__ycoding__read"]}),
            "claude-test",
            "2.1.334",
            &tools,
        )
        .unwrap();
    let subagent_err = active
        .raw(
            &json!({"type":"stream_event","parent_tool_use_id":"toolu_parent","event":{"type":"message_start","message":{"id":"msg_child","model":"claude-test"}}}),
            "claude-test",
            "2.1.334",
            &tools,
        )
        .unwrap_err();
    assert_eq!(subagent_err, invalid());

    active
        .raw(
            &json!({"type":"stream_event","parent_tool_use_id":null,"event":{"type":"message_start","message":{"id":"msg_1","model":"claude-test","usage":{"input_tokens":10}}}}),
            "claude-test",
            "2.1.334",
            &tools,
        )
        .unwrap();
    let native_call_err = active
        .raw(
            &json!({"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_bash","name":"Bash","input":{}}}}),
            "claude-test",
            "2.1.334",
            &tools,
        )
        .unwrap_err();
    assert_eq!(native_call_err, invalid());
}

#[cfg(unix)]
#[compio::test]
async fn claude_parallel_tool_calls_admit_in_one_batch_and_deliver_both_results() {
    let name_map =
        NameMap::from_logical_names(ProviderKind::ClaudeCode, &["read", "grep"]).unwrap();
    let tools = name_map.qualified_to_logical();
    assert_eq!(
        tools.get("mcp__ycoding__read").map(String::as_str),
        Some("read")
    );
    assert_eq!(
        tools.get("mcp__ycoding__grep").map(String::as_str),
        Some("grep")
    );

    let mut stream = Stream::default();
    stream
        .raw(
            &json!({"type":"system","subtype":"init","model":"claude-test","claude_code_version":"2.1.334","apiKeySource":"none","permissionMode":"default","tools":["mcp__ycoding__read","mcp__ycoding__grep"]}),
            "claude-test",
            "2.1.334",
            &tools,
        )
        .unwrap();
    let raw = |event| json!({"type":"stream_event","event":event});
    for event in [
        json!({"type":"message_start","message":{"id":"msg_parallel","model":"claude-test","usage":{"input_tokens":10}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_a","name":"mcp__ycoding__read","input":{}}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"a.rs\"}"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_b","name":"mcp__ycoding__grep","input":{}}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"pattern\":\"foo\"}"}}),
        json!({"type":"content_block_stop","index":1}),
        json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":6}}),
    ] {
        stream
            .raw(&raw(event), "claude-test", "2.1.334", &tools)
            .unwrap();
    }
    // Before message_stop, pending_tool_ids stays empty so the batch size is exact.
    assert!(stream.pending_tool_ids().is_empty());
    stream
        .raw(
            &raw(json!({"type":"message_stop"})),
            "claude-test",
            "2.1.334",
            &tools,
        )
        .unwrap();
    assert_eq!(stream.pending_tool_ids(), vec!["toolu_a", "toolu_b"]);

    let input_a = json!({"path":"a.rs"});
    let input_b = json!({"pattern":"foo"});
    let frames = stream
        .admit_batch(
            &[
                ("toolu_a", "mcp__ycoding__read", &input_a),
                ("toolu_b", "mcp__ycoding__grep", &input_b),
            ],
            &tools,
        )
        .unwrap();
    assert!(stream.pending_tool_ids().is_empty());
    let mut parser = AgentResult::default();
    let mut parsed = Vec::new();
    for frame in &frames {
        parsed.extend(
            parser
                .push(&ycoding_schema::parse_json(&frame.to_string()).unwrap())
                .unwrap(),
        );
    }
    let tool_calls: Vec<_> = parsed
        .iter()
        .filter_map(|event| match event {
            Event::ToolCall(call) => Some((call.id.as_str(), call.name.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        tool_calls,
        vec![
            (Some("toolu_a"), Some("read")),
            (Some("toolu_b"), Some("grep"))
        ]
    );
    assert!(matches!(
        parsed.last(),
        Some(Event::Finish(Finish {
            reason: FinishReason::ToolCalls,
            ..
        }))
    ));

    let (tx_a, rx_a) = oneshot::channel();
    let (tx_b, rx_b) = oneshot::channel();
    let mut awaiting = PendingBatch::default();
    awaiting.push(
        "toolu_a".into(),
        provider_mcp::Proposal {
            id: "1".into(),
            native_tool_use_id: Some("toolu_a".into()),
            name: "read".into(),
            arguments: input_a,
            reply: tx_a,
            cancelled: CancellationToken::new(),
        },
    );
    awaiting.push(
        "toolu_b".into(),
        provider_mcp::Proposal {
            id: "2".into(),
            native_tool_use_id: Some("toolu_b".into()),
            name: "grep".into(),
            arguments: input_b,
            reply: tx_b,
            cancelled: CancellationToken::new(),
        },
    );
    let mut turn = Turn {
        request: crate::exec::spawn(std::future::pending()),
        stream,
        proposals: VecDeque::new(),
        awaiting,
    };
    // Deliver across two separate role="tool" entries (matching YCoding runner's
    // message layout) and out of order to prove atomic call-ID matching.
    let tail = vec![
        json!({"role":"tool","results":[{"id":"toolu_b","name":"grep","text":"match-b","error":false}]}),
        json!({"role":"tool","results":[{"id":"toolu_a","name":"read","text":"file-a","error":false}]}),
    ];
    let observations = turn.resume(&tail, false, &name_map).unwrap().unwrap();
    assert!(observations.is_empty());
    assert_eq!(rx_a.await.unwrap(), ToolResultPayload::text("file-a"));
    assert_eq!(rx_b.await.unwrap(), ToolResultPayload::text("match-b"));
    turn.request.abort();
}

#[cfg(unix)]
#[compio::test]
async fn claude_protocol_preserves_output_schema_and_multimodal_tool_results() {
    use ycoding_schema::llm::{ToolContent, ToolFileContent, ToolTextContent};

    let mut request = Request::new(Route::anthropic().model("claude-sonnet-4-6"));
    request.system = vec!["Workspace instructions".into()];
    request.tools = vec![llm::ToolDefinition {
        name: "browser".into(),
        description: "Inspect a page".into(),
        input_schema: ycoding_schema::parse_json(
            r#"{"type":"object","properties":{"url":{"type":"string"}},"required":["url"]}"#,
        )
        .unwrap(),
        output_schema: Some(
            ycoding_schema::parse_json(
                r#"{"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"]}"#,
            )
            .unwrap(),
        ),
        cache: None,
        metadata: None,
        native: None,
    }];
    request.messages = vec![
        llm::Message::user("Capture page"),
        llm::Message::new(
            llm::Role::Assistant,
            vec![llm::Part::ToolCall(llm::ToolCall {
                id: "toolu_img".into(),
                name: "browser".into(),
                input: ycoding_schema::parse_json(r#"{"url":"https://example.test"}"#).unwrap(),
                provider_executed: Some(false),
                provider_metadata: None,
            })],
        ),
        llm::Message::new(
            llm::Role::Tool,
            vec![llm::Part::ToolResult(llm::ToolResult {
                id: "toolu_img".into(),
                name: "browser".into(),
                result: llm::ToolResultValue::Content(vec![
                    ToolContent::Text(ToolTextContent {
                        text: "Captured screenshot".into(),
                    }),
                    ToolContent::File(ToolFileContent {
                        uri: "data:image/png;base64,iVBORw0KGgo=".into(),
                        mime: "image/png".into(),
                        name: Some("shot.png".into()),
                    }),
                ]),
                cache: None,
                provider_executed: Some(false),
                provider_metadata: None,
                output: Some(llm::ToolOutput {
                    structured: ycoding_schema::parse_json(r#"{"ok":true}"#).unwrap(),
                    content: Vec::new(),
                }),
            })],
        ),
    ];
    let lowered: Value = serde_json::from_str(&ycoding_schema::stringify_json(
        &AgentProtocol.lower(&request).unwrap(),
    ))
    .unwrap();
    assert_eq!(lowered["tools"][0]["outputSchema"]["type"], json!("object"));
    let (name_map, tools, definitions) = build_bridged_tools(&lowered).unwrap();
    assert_eq!(definitions.len(), 1);
    assert_eq!(definitions[0].0, "browser");
    assert_eq!(definitions[0].1.name.as_str(), Some("browser"));
    assert!(definitions[0].1.output_schema.is_some());
    assert_eq!(
        tools.get("mcp__ycoding__browser").map(String::as_str),
        Some("browser")
    );

    let (tx, rx) = oneshot::channel();
    let mut awaiting = PendingBatch::default();
    awaiting.push(
        "toolu_img".into(),
        provider_mcp::Proposal {
            id: "1".into(),
            native_tool_use_id: Some("toolu_img".into()),
            name: "browser".into(),
            arguments: json!({"url":"https://example.test"}),
            reply: tx,
            cancelled: CancellationToken::new(),
        },
    );
    let mut turn = Turn {
        request: crate::exec::spawn(std::future::pending()),
        stream: Stream::default(),
        proposals: VecDeque::new(),
        awaiting,
    };
    let tail = lowered["history"].as_array().unwrap()[2..].to_vec();
    assert!(turn.resume(&tail, false, &name_map).unwrap().is_some());
    match rx.await.unwrap() {
        ToolResultPayload::Success {
            value,
            structured,
            media,
        } => {
            assert_eq!(value, Value::String("Captured screenshot".into()));
            assert_eq!(structured, Some(json!({"ok": true})));
            assert_eq!(media.len(), 1);
            assert_eq!(media[0].mime_type, "image/png");
            assert_eq!(media[0].data, "iVBORw0KGgo=");
        }
        other => panic!("expected multimodal structured payload, got {other:?}"),
    }
    turn.request.abort();
}

#[cfg(unix)]
#[compio::test]
async fn claude_mid_tool_steer_reopens_on_canonical_history_with_tool_result_and_steer() {
    let mut request = Request::new(Route::anthropic().model("claude-sonnet-4-6"));
    request.messages = vec![
        llm::Message::user("Inspect the repo"),
        llm::Message::new(
            llm::Role::Assistant,
            vec![llm::Part::ToolCall(llm::ToolCall {
                id: "toolu_read".into(),
                name: "read".into(),
                input: ycoding_schema::parse_json(r#"{"path":"README.md"}"#).unwrap(),
                provider_executed: Some(false),
                provider_metadata: None,
            })],
        ),
        llm::Message::new(
            llm::Role::Tool,
            vec![llm::Part::ToolResult(llm::ToolResult {
                id: "toolu_read".into(),
                name: "read".into(),
                result: llm::ToolResultValue::Text(JsonValue::String("readme contents".into())),
                cache: None,
                provider_executed: Some(false),
                provider_metadata: None,
                output: None,
            })],
        ),
        llm::Message::user("Actually stop and summarize"),
    ];
    let lowered: Value = serde_json::from_str(&ycoding_schema::stringify_json(
        &AgentProtocol.lower(&request).unwrap(),
    ))
    .unwrap();
    let history = lowered["history"].as_array().unwrap();
    let prompt = crate::resources::acp::current_user_prompt(
        history,
        &[1],
        |message| message["text"].as_str().map(str::to_owned),
        usize::MAX,
    )
    .expect("mid-tool steer history should construct a fresh-session reopen prompt");
    assert!(prompt.contains("toolu_read"), "{prompt}");
    assert!(prompt.contains("readme contents"), "{prompt}");
    assert!(
        prompt.ends_with("Current user request:\nActually stop and summarize"),
        "{prompt}"
    );
}

#[test]
fn claude_stream_maps_provider_errors_to_typed_reasons_with_status_and_code() {
    use ycoding_ai::provider_error::{AuthenticationKind, Reason};

    for (frame, expected_reason, expected_status, expected_code, expected_auth) in [
        (
            json!({"type":"result","is_error":true,"error":"authentication_failed","api_error_status":401}),
            Reason::Authentication,
            Some(401),
            Some("authentication_failed"),
            Some(AuthenticationKind::Invalid),
        ),
        (
            json!({"type":"result","is_error":true,"error":"permission_error","api_error_status":403}),
            Reason::Authentication,
            Some(403),
            Some("permission_error"),
            Some(AuthenticationKind::InsufficientPermissions),
        ),
        (
            json!({"type":"result","is_error":true,"error":"billing_error","api_error_status":402}),
            Reason::QuotaExceeded,
            Some(402),
            Some("billing_error"),
            None,
        ),
        (
            json!({"type":"result","is_error":true,"error":"model_not_found","api_error_status":404}),
            Reason::InvalidRequest,
            Some(404),
            Some("model_not_found"),
            None,
        ),
        (
            json!({"type":"result","is_error":true,"error":"rate_limit_error","api_error_status":429}),
            Reason::RateLimit,
            Some(429),
            Some("rate_limit_error"),
            None,
        ),
        (
            json!({"type":"result","is_error":true,"error":"server_error","api_error_status":503}),
            Reason::ProviderInternal,
            Some(503),
            Some("server_error"),
            None,
        ),
    ] {
        let error = Stream::new(true)
            .raw(&frame, "claude-test", "2.1.334", &BTreeMap::new())
            .unwrap_err();
        assert_eq!(error.reason, expected_reason, "{frame}");
        assert_eq!(error.status, expected_status, "{frame}");
        assert_eq!(error.code.as_deref(), expected_code, "{frame}");
        assert_eq!(error.authentication_kind, expected_auth, "{frame}");
    }
}

#[test]
fn claude_result_replaces_non_streamed_output_placeholder() {
    for total in [Some(11), None] {
        let mut stream = Stream::new(true);
        for frame in [
            json!({"type":"assistant","message":{"id":"msg","model":"test","stop_reason":"end_turn","content":[{"type":"text","text":"answer"}],"usage":{"input_tokens":7,"output_tokens":1}}}),
            json!({"type":"result","subtype":"success","is_error":false,"usage":{"output_tokens":total}}),
        ] {
            stream
                .raw(&frame, "test", "2.1.334", &BTreeMap::new())
                .unwrap();
        }
        let finished = stream.finish("end_turn").unwrap();
        assert_eq!(finished["usage"]["input_tokens"], 7);
        assert_eq!(finished["usage"]["output_tokens"], json!(total));
        assert_eq!(
            finished["contextUsed"],
            json!(total.map(|output| output + 7))
        );
    }
}

#[test]
fn non_streamed_assistant_frame_preserves_output_and_bounded_thinking_tokens() {
    let mut stream = Stream::new(true);
    let tools = BTreeMap::new();
    stream
        .raw(
            &json!({
                "type": "assistant",
                "message": {
                    "id": "msg_non_streamed",
                    "model": "claude-test",
                    "stop_reason": "end_turn",
                    "content": [{"type": "text", "text": "direct answer"}],
                    "usage": {
                        "input_tokens": 120,
                        "cache_read_input_tokens": 30,
                        "output_tokens": 1,
                        "output_tokens_details": {"thinking_tokens": 20}
                    }
                }
            }),
            "claude-test",
            "2.1.334",
            &tools,
        )
        .unwrap();
    stream
        .raw(
            &json!({"type": "result", "subtype": "success", "is_error": false, "usage":{"output_tokens":55}}),
            "claude-test",
            "2.1.334",
            &tools,
        )
        .unwrap();
    let finished = stream.finish("end_turn").unwrap();
    assert_eq!(finished["usage"]["input_tokens"], json!(120));
    assert_eq!(finished["usage"]["output_tokens"], json!(55));
    assert_eq!(
        finished["usage"]["output_tokens_details"]["thinking_tokens"],
        json!(20)
    );
    assert_eq!(finished["contextUsed"], json!(205));
}

#[cfg(unix)]
#[compio::test]
async fn sdk_session_lru_evicts_oldest_idle_slot_at_capacity_and_rejects_when_all_active() {
    let idle_sdk = sdk();
    let mut idle_ids = Vec::new();
    for index in 0..32 {
        let id: ycoding_schema::LosslessString = format!("ses_idle_{index}").into();
        let _ = idle_sdk.session(&id).await.unwrap();
        idle_ids.push(id);
    }
    let overflow = idle_sdk.session(&"ses_overflow_idle".into()).await;
    assert!(
        overflow.is_ok(),
        "capacity cap should evict an idle slot instead of failing"
    );

    let active_sdk = sdk();
    let mut active_holders = Vec::new();
    for index in 0..32 {
        let id: ycoding_schema::LosslessString = format!("ses_active_{index}").into();
        let slot = active_sdk.session(&id).await.unwrap();
        active_holders.push(slot);
    }
    let blocked = active_sdk.session(&"ses_overflow_active".into()).await;
    assert!(
        blocked
            .err()
            .is_some_and(|err| err.message.contains("Claude Code session capacity reached"))
    );
    drop(active_holders);
}

#[cfg(unix)]
#[compio::test]
async fn claude_warm_reuse_recheck_blocks_shell_deny() {
    use crate::{
        process::guardrails::{Guardrails, Limits, Settings},
        tools::policy::{Authority, permissions::Permissions},
    };
    use std::sync::atomic::{AtomicBool, Ordering};
    use ycoding_schema::{DomainDecode, parse_json, permission, project_id::ProjectId};

    let store = crate::test_support::store();
    store
        .submit(|tx| {
            let mut row = crate::test_support::record("ses_claude_deny");
            row.directory = "/tmp".into();
            row.agent = Some("build".into());
            ycoding_store::session::SessionTable::put(tx, &row)?;
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let allow_rules = permission::Ruleset::decode(
        &parse_json(r#"[{"action":"*","resource":"*","effect":"allow"}]"#).unwrap(),
    )
    .unwrap();
    let deny_rules = permission::Ruleset::decode(
        &parse_json(r#"[{"action":"shell","resource":"*","effect":"deny"}]"#).unwrap(),
    )
    .unwrap();
    let denied = Arc::new(AtomicBool::new(false));
    let flag = denied.clone();
    let authority = Authority {
        store: store.client(),
        agents: Arc::new(move |_| {
            Some((
                "build".into(),
                if flag.load(Ordering::Acquire) {
                    deny_rules.clone()
                } else {
                    allow_rules.clone()
                },
            ))
        }),
    };
    let publish: crate::tools::policy::Publisher = Arc::new(|_| Ok(()));
    let policy = LeafPolicy {
        permissions: Permissions::new(
            authority.clone(),
            ProjectId::new("prj_claude").unwrap(),
            publish.clone(),
        ),
        guardrails: Guardrails::new(
            authority,
            Settings {
                workdir: "/tmp".into(),
                custom: Arc::new(Vec::new),
                enabled: false,
                limits: Limits::default(),
            },
            publish,
        ),
    };
    let ctx = Context::new("ses_claude_deny", "build", "msg_1", "call_1").unwrap();
    assert!(
        ensure_reuse_not_denied(
            &policy,
            &ctx,
            std::path::Path::new("/usr/bin/claude-agent-acp")
        )
        .is_ok()
    );
    denied.store(true, Ordering::Release);
    assert!(
        ensure_reuse_not_denied(
            &policy,
            &ctx,
            std::path::Path::new("/usr/bin/claude-agent-acp")
        )
        .is_err()
    );
}

#[cfg(unix)]
#[compio::test]
async fn claude_idle_sweep_removes_unowned_slots_without_new_acquisition() {
    let sdk = sdk();
    let active = sdk.session(&"active".into()).await.unwrap();
    drop(sdk.session(&"idle".into()).await.unwrap());
    sdk.prune_idle().await;
    let slots = sdk.sessions.lock().await;
    assert_eq!(slots.len(), 1);
    assert!(Arc::ptr_eq(slots.values().next().unwrap(), &active));
}

#[compio::test]
async fn claude_account_read_rejects_replaced_generation() {
    let store = crate::test_support::store();
    let credentials = credential::Service::new(store.client());
    let secret = super::super::managed_secret("synthetic").unwrap();
    let selected = credentials
        .create("test".into(), "anthropic".into(), None, secret, 1)
        .await
        .unwrap();
    assert_eq!(
        current_account(&credentials, &selected).await.unwrap(),
        selected
    );
    credentials
        .update(
            selected.id().clone(),
            None,
            Some(super::super::managed_secret("replacement").unwrap()),
            2,
        )
        .await
        .unwrap();
    assert!(current_account(&credentials, &selected).await.is_err());
}
