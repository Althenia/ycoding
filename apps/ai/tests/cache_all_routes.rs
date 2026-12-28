use std::sync::Arc;

use serde_json::Value;
use ycoding_ai::{
    auth::{Auth, Credential, ProviderAuth, Secret},
    cache::{MessageStrategy, Policy, UNBOUNDED_TAIL},
    claude_code,
    llm::{
        Message, Part, Request, Response, Role, ToolCall, ToolDefinition, ToolResult,
        ToolResultValue,
    },
    openai_chat::OpenAIChat,
    openai_codex, providers,
    route::{Route, StreamParser},
};
use ycoding_schema::{LosslessString, parse_json, provider_usage::Observation};

fn request(mut route: Route, endpoint: Option<&str>, model: &str) -> Request {
    if let Some(endpoint) = endpoint {
        route.endpoint.base_url = endpoint.into();
    }
    Request::new(route.model(model))
}

fn options(extra: &str) -> ycoding_schema::JsonValue {
    parse_json(&format!(
        r#"{{"openai":{{"promptCacheKey":"session-key","sessionID":"provider-session"{extra}}},"openrouter":{{"prompt_cache_key":"session-key","session_id":"provider-session","promptCacheKey":"session-key","sessionID":"provider-session"}}}}"#
    ))
    .unwrap()
}

fn keyed(mut request: Request) -> Request {
    request.provider_options = Some(options(""));
    request
}

fn breakpointed(mut request: Request) -> Request {
    request.provider_options = Some(options(
        r#","promptCacheOptions":{"mode":"implicit","ttl":"30m"}"#,
    ));
    request.cache = Policy::Explicit {
        tools: false,
        system: true,
        messages: Some(MessageStrategy::Tail(UNBOUNDED_TAIL)),
        ttl_seconds: None,
    };
    request
}

fn anthropic_policy(mut request: Request) -> Request {
    request.cache = Policy::Explicit {
        tools: true,
        system: true,
        messages: Some(MessageStrategy::Tail(2)),
        ttl_seconds: Some(3600.0),
    };
    request
}

fn call(id: &str) -> Part {
    Part::ToolCall(ToolCall {
        id: id.into(),
        name: "lookup".into(),
        input: parse_json("{}").unwrap(),
        provider_executed: None,
        provider_metadata: None,
    })
}

fn answer(id: &str) -> Message {
    Message::new(
        Role::Tool,
        vec![Part::ToolResult(ToolResult {
            id: id.into(),
            name: "lookup".into(),
            result: ToolResultValue::Text(parse_json(&format!(r#""result of {id}""#)).unwrap()),
            cache: None,
            provider_executed: None,
            provider_metadata: None,
            output: None,
        })],
    )
}

fn step(history: &mut Vec<Message>, number: usize) {
    let first = format!("call_{number}");
    if number.is_multiple_of(7) {
        let second = format!("call_{number}_parallel");
        history.push(Message::assistant(vec![call(&first), call(&second)]));
        history.push(answer(&first));
        history.push(answer(&second));
    } else {
        history.push(Message::assistant(vec![call(&first)]));
        history.push(answer(&first));
    }
    if number.is_multiple_of(11) {
        history.push(Message::assistant(vec![Part::Text("done".into())]));
        history.push(Message::user(format!("continue {number}")));
    }
    if number.is_multiple_of(13) {
        history.push(Message::new(
            Role::System,
            vec![Part::Text(format!("state {number}").as_str().into())],
        ));
    }
}

fn lowered(request: &Request) -> Value {
    serde_json::from_str(&request.model.route.prepare(request).unwrap().encoded_body).unwrap()
}

fn without_marks(value: &Value) -> Value {
    match value {
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .filter(|(key, _)| {
                    !matches!(key.as_str(), "prompt_cache_breakpoint" | "cache_control")
                })
                .map(|(key, value)| (key.clone(), without_marks(value)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(without_marks).collect()),
        other => other.clone(),
    }
}

fn append_only(name: &str, field: &str, mut request: Request) -> Value {
    request.system = vec!["fixed instructions".into()];
    request.tools = vec![ToolDefinition {
        name: "lookup".into(),
        description: "Lookup data".into(),
        input_schema: parse_json(r#"{"type":"object"}"#).unwrap(),
        output_schema: None,
        cache: None,
        metadata: None,
        native: None,
    }];
    request.messages = vec![Message::user("start")];
    let mut previous: Option<(Vec<Value>, Value)> = None;
    let mut last = Value::Null;
    for number in 1..=80 {
        step(&mut request.messages, number);
        last = lowered(&request);
        let mut rest = without_marks(&last);
        let items = rest
            .as_object_mut()
            .unwrap()
            .remove(field)
            .unwrap_or_else(|| panic!("{name}: no {field}"));
        let items = items.as_array().unwrap().clone();
        if let Some((sent, fixed)) = previous {
            assert_eq!(rest, fixed, "{name}, step {number}: fixed fields");
            assert!(items.len() > sent.len(), "{name}, step {number}: items");
            for (position, item) in sent.iter().enumerate() {
                assert_eq!(
                    &items[position], item,
                    "{name}, step {number}, item {position}"
                );
            }
        }
        previous = Some((items, rest));
    }
    last
}

fn marks(body: &Value, key: &str) -> usize {
    body.to_string().matches(&format!("\"{key}\"")).count()
}

#[test]
fn openai_responses_http_and_websocket_keep_sent_input_and_mark_reusable_boundaries() {
    for (name, route) in [
        ("openai-responses", Route::openai_responses()),
        (
            "openai-responses-websocket",
            Route::openai_responses_websocket(),
        ),
    ] {
        let body = append_only(
            name,
            "input",
            breakpointed(request(route, None, "gpt-6-luna")),
        );
        assert_eq!(body["prompt_cache_key"], "session-key", "{name}");
        assert!(marks(&body, "prompt_cache_breakpoint") > 1, "{name}");
    }
}

#[test]
fn openai_responses_on_a_custom_address_keeps_sent_input() {
    let route = Route::openai_responses();
    let body = append_only(
        "custom openai-responses",
        "input",
        breakpointed(request(
            route,
            Some("https://gateway.invalid/v1"),
            "gpt-6-luna",
        )),
    );
    assert_eq!(body["prompt_cache_key"], "session-key");
}

#[test]
fn codex_http_and_websocket_keep_sent_input_with_a_key_and_no_markers() {
    for websocket in [false, true] {
        let mut config = openai_codex::Config::new(Credential::value("fixture"));
        config.websocket = websocket;
        let model = openai_codex::model("gpt-6-luna", config).unwrap();
        let body = append_only("codex", "input", keyed(Request::new(model)));
        assert_eq!(body["prompt_cache_key"], "session-key");
        assert_eq!(marks(&body, "prompt_cache_breakpoint"), 0);
        assert_eq!(body.get("prompt_cache_options"), None);
    }
}

fn router(model: &str) -> Request {
    Request::new(providers::openrouter(
        model,
        providers::OpenRouterConfig {
            common: providers::Config::new(Auth::bearer(Credential::value("fixture"))),
            reasoning: None,
        },
    ))
}

#[test]
fn openrouter_qwen_marks_the_newest_input_so_alibaba_explicit_caching_reuses_the_history() {
    let body = append_only(
        "openrouter qwen",
        "input",
        keyed(router("qwen/qwen3.6-plus")),
    );
    assert_eq!(body["session_id"], "provider-session");
    assert_eq!(body.get("cache_control"), None);
    assert_eq!(body.get("prompt_cache_options"), None);
    assert!(
        (2..=4).contains(&marks(&body, "prompt_cache_breakpoint")),
        "{body}"
    );
    let newest = body["input"].as_array().unwrap().last().unwrap();
    assert_eq!(
        newest["output"][0]["prompt_cache_breakpoint"]["mode"], "explicit",
        "{body}"
    );

    let mut updated = keyed(router("qwen/qwen3.6-plus"));
    updated.messages = vec![
        Message::user("start"),
        Message::new(Role::System, vec![Part::Text("state".into())]),
    ];
    let body = lowered(&updated);
    assert_eq!(
        body["input"][1]["content"][0]["prompt_cache_breakpoint"]["mode"], "explicit",
        "{body}"
    );

    let mut uncached = keyed(router("qwen/qwen3.6-plus"));
    uncached.cache = Policy::None;
    uncached.messages = vec![Message::user("start")];
    step(&mut uncached.messages, 1);
    let body = lowered(&uncached);
    assert_eq!(marks(&body, "prompt_cache_breakpoint"), 0, "{body}");
    assert_eq!(
        body["input"].as_array().unwrap().last().unwrap()["output"],
        "result of call_1"
    );
}

#[test]
fn openrouter_keeps_sent_input_with_key_session_and_model_specific_cache_control() {
    let body = append_only(
        "openrouter anthropic",
        "input",
        anthropic_policy(keyed(router("anthropic/claude-sonnet-4.5"))),
    );
    assert_eq!(body["session_id"], "provider-session");
    assert_eq!(body["prompt_cache_key"], "session-key");
    assert_eq!(body["cache_control"]["ttl"], "1h");
    let body = append_only(
        "openrouter openai",
        "input",
        breakpointed(router("openai/gpt-6-luna")),
    );
    assert_eq!(body["session_id"], "provider-session");
    assert!(marks(&body, "prompt_cache_breakpoint") > 1);
    for model in ["google/gemini-3.8-flash", "deepseek/deepseek-v4-pro"] {
        let body = append_only(model, "input", keyed(router(model)));
        assert_eq!(body["session_id"], "provider-session", "{model}");
        assert_eq!(body.get("cache_control"), None, "{model}");
        assert_eq!(marks(&body, "prompt_cache_breakpoint"), 0, "{model}");
    }
}

#[test]
fn anthropic_messages_direct_and_compatible_keep_sent_input_within_the_marker_budget() {
    let direct = request(Route::anthropic(), None, "claude-sonnet-4-5");
    let compatible = Request::new(
        Route::anthropic_compatible(
            "https://gateway.invalid/v1",
            None,
            ProviderAuth::Override(Auth::None),
        )
        .unwrap()
        .model("MiniMax-M2"),
    );
    for (name, request) in [("anthropic", direct), ("anthropic-compatible", compatible)] {
        let body = append_only(name, "messages", anthropic_policy(request));
        assert!(
            (3..=4).contains(&marks(&body, "cache_control")),
            "{name}: {body}"
        );
    }
}

struct Account;
impl claude_code::Account for Account {
    fn resolve(&self, _: bool) -> claude_code::Resolution<'_> {
        Box::pin(async {
            Ok(claude_code::Credentials {
                access_token: Secret::new("fixture"),
                subscription_type: None,
            })
        })
    }
    fn billing_sample(&self, _: &str) -> Option<LosslessString> {
        Some("abc".into())
    }
    fn observe(&self, _: Observation) -> Result<(), claude_code::ObservationError> {
        Ok(())
    }
}

#[test]
fn claude_code_sign_in_keeps_sent_input_and_billing_block_across_steps() {
    let route = claude_code::route(Arc::new(Account), claude_code::Settings::default());
    let mut request = anthropic_policy(Request::new(route.model("claude-sonnet-4-5")));
    request
        .http
        .headers
        .insert("x-ycoding-session".into(), "ses_fixture".into());
    let body = append_only("claude code", "messages", request);
    assert!((3..=4).contains(&marks(&body, "cache_control")), "{body}");
}

#[test]
fn gemini_and_antigravity_keep_sent_input_without_cache_markers() {
    let gemini = Request::new(
        ycoding_ai::google::route(ycoding_ai::google::Config {
            api_key: Some(Credential::value("fixture")),
            ..Default::default()
        })
        .model("gemini-3.8-flash"),
    );
    let antigravity = Request::new(
        ycoding_ai::google_interactions::route(ycoding_ai::google_interactions::Config {
            access_token: Credential::value("fixture"),
            identity: ycoding_ai::google_interactions::Identity {
                user_agent: "fixture".into(),
                google_api_client: "fixture".into(),
            },
            defaults: Default::default(),
        })
        .model("gemini-4-neon"),
    );
    for (name, field, request) in [
        ("gemini", "contents", gemini),
        ("antigravity interactions", "input", antigravity),
    ] {
        let body = append_only(name, field, request);
        assert_eq!(marks(&body, "cache_control"), 0, "{name}");
    }
}

#[test]
fn openai_compatible_chat_and_responses_keep_sent_input_with_a_key_and_no_markers() {
    for (name, field, api) in [
        ("compatible chat", "messages", providers::Api::Chat),
        ("compatible responses", "input", providers::Api::Responses),
    ] {
        let mut config = providers::Config::new(Auth::bearer(Credential::value("fixture")));
        config.base_url = Some("https://gateway.invalid/v1".into());
        let model = providers::compatible(
            "kimi-k3",
            ycoding_schema::provider::Id("moonshotai".into()),
            config,
            api,
        )
        .unwrap();
        let body = append_only(name, field, keyed(Request::new(model)));
        assert_eq!(body["prompt_cache_key"], "session-key", "{name}");
        assert_eq!(marks(&body, "prompt_cache_breakpoint"), 0, "{name}");
    }
}

#[test]
fn openai_chat_marks_tool_results_so_a_long_tool_session_can_reuse_them() {
    let body = append_only(
        "openai-chat",
        "messages",
        breakpointed(request(Route::openai_chat(), None, "gpt-5.6")),
    );
    let tools: Vec<_> = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "tool")
        .collect();
    assert!(
        tools
            .iter()
            .all(|message| message["content"][0]["type"] == "text"),
        "{body}"
    );
    assert_eq!(
        tools.last().unwrap()["content"][0]["prompt_cache_breakpoint"]["mode"],
        "explicit"
    );
    assert!((2..=50).contains(&marks(&body, "prompt_cache_breakpoint")));
}

#[test]
fn openai_chat_without_cache_options_keeps_plain_text_tool_results() {
    let mut request = request(Route::openai_chat(), None, "gpt-5.6");
    request.messages = vec![Message::user("start")];
    step(&mut request.messages, 1);
    let body = lowered(&request);
    let tool = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool")
        .unwrap();
    assert_eq!(tool["content"], "result of call_1", "{body}");
}

#[test]
fn chat_usage_reports_the_cache_read_in_every_documented_shape_and_stays_unreported_without_one() {
    let request = Request::new(Route::openai_chat().model("fixture"));
    for (usage, read) in [
        (r#""cached_tokens":512"#, Some(512.0)),
        (r#""prompt_cache_hit_tokens":512"#, Some(512.0)),
        (
            r#""prompt_tokens_details":{"cached_tokens":512}"#,
            Some(512.0),
        ),
        (r#""total_tokens":711"#, None),
    ] {
        let mut parser = OpenAIChat::parser(&request);
        let frame = format!(
            r#"{{"choices":[{{"index":0,"delta":{{"content":"ok"}},"finish_reason":"stop"}}],"usage":{{"prompt_tokens":591,"completion_tokens":120,{usage}}}}}"#
        );
        let mut events = parser.push(&parse_json(&frame).unwrap()).unwrap();
        events.extend(parser.finish().unwrap());
        let reported = Response::from_events(events).unwrap().usage.unwrap();
        assert_eq!(reported.cache_read_input_tokens, read, "{usage}");
        assert_eq!(reported.cache_write_input_tokens, None, "{usage}");
    }
}

fn settled_usage(request: &Request, frames: &[&str]) -> ycoding_ai::llm::Usage {
    let mut parser = request.model.route.protocol.parser(request);
    let mut events = Vec::new();
    for frame in frames {
        events.extend(parser.push(&parse_json(frame).unwrap()).unwrap());
    }
    let reported = parser.reported_usage();
    events.extend(parser.finish().unwrap());
    let result = Response::from_events(events).unwrap().usage.unwrap();
    assert_eq!(reported.as_ref(), Some(&result));
    result
}

#[test]
fn input_denominators_follow_the_provider_not_output_or_context_totals() {
    let codex = openai_codex::model(
        "gpt-6.3-astra",
        openai_codex::Config::new(Credential::value("fixture")),
    )
    .unwrap();
    let sign_in = claude_code::route(Arc::new(Account), claude_code::Settings::default());
    let responses = [
        r#"{"type":"response.completed","response":{"status":"completed","usage":{"input_tokens":100,"input_tokens_details":{"cached_tokens":60,"cache_write_tokens":10},"output_tokens":25,"total_tokens":125}}}"#,
    ];
    let messages = [
        r#"{"type":"message_start","message":{"usage":{"input_tokens":30,"cache_read_input_tokens":60,"cache_creation_input_tokens":10}}}"#,
        r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":25}}"#,
        r#"{"type":"message_stop"}"#,
    ];
    let chat = [
        r#"{"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":100,"prompt_tokens_details":{"cached_tokens":60,"cache_write_tokens":10},"completion_tokens":25,"total_tokens":125}}"#,
    ];
    for (request, frames) in [
        (Request::new(codex), responses.as_slice()),
        (
            request(Route::openai_responses(), None, "gpt-6.3-astra"),
            responses.as_slice(),
        ),
        (router("openai/gpt-6-luna"), responses.as_slice()),
        (
            request(Route::openai_chat(), None, "fixture"),
            chat.as_slice(),
        ),
        (
            request(Route::anthropic(), None, "claude-opus-5"),
            messages.as_slice(),
        ),
        (request(sign_in, None, "claude-opus-5"), messages.as_slice()),
    ] {
        let usage = settled_usage(&request, frames);
        assert_eq!(
            (
                usage.input_tokens,
                usage.non_cached_input_tokens,
                usage.cache_read_input_tokens,
                usage.cache_write_input_tokens,
                usage.output_tokens,
                usage.total_tokens
            ),
            (
                Some(100.0),
                Some(30.0),
                Some(60.0),
                Some(10.0),
                Some(25.0),
                Some(125.0)
            ),
            "{}",
            request.model.route.id
        );
    }
}

#[test]
fn a_reported_cache_count_alone_is_not_an_input_denominator() {
    let interactions = Request::new(
        ycoding_ai::google_interactions::route(ycoding_ai::google_interactions::Config {
            access_token: Credential::value("fixture"),
            identity: ycoding_ai::google_interactions::Identity {
                user_agent: "fixture".into(),
                google_api_client: "fixture".into(),
            },
            defaults: Default::default(),
        })
        .model("gemini-4-neon"),
    );
    for (request, frame) in [
        (
            request(Route::openai_responses(), None, "gpt-6.3-astra"),
            r#"{"type":"response.completed","response":{"usage":{"input_tokens_details":{"cached_tokens":6}}}}"#,
        ),
        (
            request(Route::openai_chat(), None, "fixture"),
            r#"{"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_cache_hit_tokens":6}}"#,
        ),
        (
            request(
                ycoding_ai::google::route(Default::default()),
                None,
                "gemini-3.8-flash",
            ),
            r#"{"candidates":[{"finishReason":"STOP"}],"usageMetadata":{"cachedContentTokenCount":6}}"#,
        ),
        (
            interactions,
            r#"{"event_type":"interaction.completed","interaction":{"status":"completed","usage":{"total_cached_tokens":6}}}"#,
        ),
    ] {
        let usage = settled_usage(&request, &[frame]);
        assert_eq!(
            usage.cache_read_input_tokens,
            Some(6.0),
            "{}",
            request.model.route.id
        );
        assert_eq!(usage.cache_write_input_tokens, None);
        assert_eq!(usage.input_tokens, None, "{}", request.model.route.id);
        assert_eq!(usage.non_cached_input_tokens, None);
    }
}

#[test]
fn interrupted_cache_only_reports_keep_the_count_without_implying_a_complete_input() {
    for (route, frame) in [
        (
            Route::anthropic(),
            r#"{"type":"message_start","message":{"usage":{"cache_read_input_tokens":6,"cache_creation_input_tokens":2}}}"#,
        ),
        (
            Route::openai_responses(),
            r#"{"type":"response.in_progress","response":{"usage":{"input_tokens_details":{"cached_tokens":6,"cache_write_tokens":2}}}}"#,
        ),
    ] {
        let request = Request::new(route.model("fixture"));
        let mut parser = route.protocol.parser(&request);
        parser.push(&parse_json(frame).unwrap()).unwrap();
        assert!(parser.finish().is_err());
        let observed = parser.reported_usage().unwrap();
        assert_eq!(observed.cache_read_input_tokens, Some(6.0));
        assert_eq!(observed.cache_write_input_tokens, Some(2.0));
        assert_eq!(observed.input_tokens, None);
        assert_eq!(observed.non_cached_input_tokens, None);
        assert_eq!(observed.total_tokens, None);
    }
}

#[test]
fn failed_and_following_attempts_keep_missing_zero_and_reported_usage_separate() {
    let request = request(Route::openai_responses(), None, "gpt-6.3-astra");
    let mut first = request.model.route.protocol.parser(&request);
    first.push(&parse_json(r#"{"type":"response.in_progress","response":{"usage":{"input_tokens":80,"input_tokens_details":{"cached_tokens":60}}}}"#).unwrap()).unwrap();
    assert!(first.push(&parse_json(r#"{"type":"response.failed","response":{"status":"failed","error":{"code":"server_error","message":"unavailable"}}}"#).unwrap()).is_err());
    let partial = first.reported_usage().unwrap();
    assert_eq!(
        (partial.input_tokens, partial.cache_read_input_tokens),
        (Some(80.0), Some(60.0))
    );
    for (details, read) in [
        ("{}", None),
        (r#"{"cached_tokens":0}"#, Some(0.0)),
        (r#"{"cached_tokens":30}"#, Some(30.0)),
    ] {
        let details: Value = serde_json::from_str(details).unwrap();
        let frame = serde_json::json!({"type":"response.completed","response":{"usage":{"input_tokens":50,"input_tokens_details":details}}}).to_string();
        let next = settled_usage(&request, &[&frame]);
        assert_eq!(
            (next.input_tokens, next.cache_read_input_tokens),
            (Some(50.0), read)
        );
        assert_eq!(next.cache_write_input_tokens, None);
        assert_eq!(first.reported_usage().as_ref(), Some(&partial));
    }
}

#[test]
fn chat_cache_hits_and_misses_supply_a_total_only_when_both_are_reported() {
    let request = request(Route::openai_chat(), None, "deepseek-chat");
    for (raw, total, uncached, read) in [
        (
            r#"{"prompt_cache_hit_tokens":60,"prompt_cache_miss_tokens":40}"#,
            Some(100.0),
            Some(40.0),
            Some(60.0),
        ),
        (
            r#"{"prompt_cache_hit_tokens":0,"prompt_cache_miss_tokens":40}"#,
            Some(40.0),
            Some(40.0),
            Some(0.0),
        ),
        (r#"{"prompt_cache_miss_tokens":40}"#, None, Some(40.0), None),
        (
            r#"{"prompt_tokens":100,"prompt_cache_hit_tokens":60,"prompt_cache_miss_tokens":100}"#,
            Some(100.0),
            Some(40.0),
            Some(60.0),
        ),
    ] {
        let frame =
            format!(r#"{{"choices":[{{"delta":{{}},"finish_reason":"stop"}}],"usage":{raw}}}"#);
        let usage = settled_usage(&request, &[&frame]);
        assert_eq!(
            (
                usage.input_tokens,
                usage.non_cached_input_tokens,
                usage.cache_read_input_tokens
            ),
            (total, uncached, read),
            "{raw}"
        );
    }
}
