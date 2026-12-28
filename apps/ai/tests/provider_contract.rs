#[path = "provider_contract_support/openai_http.rs"]
mod openai_http;
#[path = "provider_contract_support/replay.rs"]
mod replay;
#[path = "provider_contract_support/structured.rs"]
mod structured;

fn structured_frames(family: &str) -> &'static str {
    match family {
        "messages" => concat!(
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"structured-call\",\"name\":\"generate_object\"}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"value\\\":\"}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"\\\"result\\\"}\"}}\n\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        ),
        "chat" => concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"structured-call\",\"type\":\"function\",\"function\":{\"name\":\"generate_object\",\"arguments\":\"{\\\"value\\\":\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"result\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n",
        ),
        "responses" => concat!(
            "data: {\"type\":\"response.output_item.added\",\"item\":{\"type\":\"function_call\",\"id\":\"fc_fixture\",\"call_id\":\"structured-call\",\"name\":\"generate_object\"}}\n\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc_fixture\",\"delta\":\"{\\\"value\\\":\"}\n\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc_fixture\",\"delta\":\"\\\"result\\\"}\"}\n\n",
            "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"function_call\",\"id\":\"fc_fixture\",\"call_id\":\"structured-call\",\"name\":\"generate_object\"}}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r_structured\",\"status\":\"completed\"}}\n\n",
        ),
        _ => panic!("structured-output route lacks a replay oracle"),
    }
}

use replay::{Replay, Reply};
use std::sync::{Arc, Mutex};
use ycoding_ai::{
    auth::{Auth, Credential, ProviderAuth},
    cache::{Hint, MessageStrategy, Policy},
    llm::{
        Event, Media, MediaData, Message, Model, Part, Request, Role, ToolCall, ToolDefinition,
        ToolResult, ToolResultValue,
    },
    providers::{self, Api, Config, OpenAIConfig, OpenRouterConfig, Transport},
    route::{Attempt, AttemptPhase, Executor, Route},
};
use ycoding_schema::{parse_json, stringify_json};

#[test]
fn interactions_local_calls_require_action_completion() {
    let route = ycoding_ai::google_interactions::route(ycoding_ai::google_interactions::Config {
        access_token: Credential::value("fixture"),
        identity: ycoding_ai::google_interactions::Identity {
            user_agent: "fixture".into(),
            google_api_client: "fixture".into(),
        },
        defaults: Default::default(),
    });
    let request = Request::new(route.model("fixture"));
    let mut parser = request.model.route.protocol.parser(&request);
    let mut events = Vec::new();
    for frame in [
        r#"{"event_type":"step.start","index":0,"step":{"type":"function_call","id":"one","name":"lookup"}}"#,
        r#"{"event_type":"step.delta","index":0,"delta":{"arguments":"{}"}}"#,
        r#"{"event_type":"step.stop","index":0}"#,
        r#"{"event_type":"step.start","index":1,"step":{"type":"function_call","id":"two","name":"lookup"}}"#,
        r#"{"event_type":"interaction.completed","interaction":{"status":"requires_action","usage":{"total_input_tokens":7}}}"#,
    ] {
        events.extend(parser.push(&parse_json(frame).unwrap()).unwrap());
    }
    let result = ycoding_ai::llm::Response::from_events(events).unwrap();
    assert_eq!(
        result.finish_reason,
        ycoding_ai::llm::FinishReason::Incomplete
    );
    assert_eq!(result.usage.unwrap().input_tokens, Some(7.0));
    assert!(
        !result
            .events
            .iter()
            .any(|event| matches!(event, Event::ToolCall(_)))
    );
    for status in [
        None,
        Some("incomplete"),
        Some("completed"),
        Some("requires_action"),
    ] {
        let mut parser = request.model.route.protocol.parser(&request);
        let mut events = Vec::new();
        for frame in [
            r#"{"event_type":"step.start","index":0,"step":{"type":"function_call","id":"call","name":"lookup"}}"#,
            r#"{"event_type":"step.delta","index":0,"delta":{"arguments":"{}"}}"#,
            r#"{"event_type":"step.stop","index":0}"#,
        ] {
            events.extend(parser.push(&parse_json(frame).unwrap()).unwrap());
        }
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Event::ToolCall(_)))
        );
        if let Some(status) = status {
            events.extend(parser.push(&parse_json(&format!(r#"{{"event_type":"interaction.completed","interaction":{{"status":"{status}"}}}}"#)).unwrap()).unwrap());
            assert_eq!(
                events
                    .iter()
                    .any(|event| matches!(event, Event::ToolCall(_))),
                status == "requires_action"
            );
        } else {
            assert!(parser.finish().is_err());
        }
    }
}

const ROUTES: &[(&str, &str, &str)] = &[
    ("openai-responses", "responses", "/v1/responses"),
    ("openai-compatible-responses", "responses", "/v1/responses"),
    ("openai-compatible-chat", "chat", "/v1/chat/completions"),
    ("openrouter-responses", "responses", "/v1/responses"),
    ("anthropic-messages", "messages", "/v1/messages"),
    ("anthropic-compatible", "messages", "/v1/messages"),
    ("openai-codex-responses", "responses", "/v1/responses"),
    (
        "anthropic-claude-code",
        "messages",
        "/v1/messages?beta=true",
    ),
];

struct SyntheticClaudeAccount;
impl ycoding_ai::claude_code::Account for SyntheticClaudeAccount {
    fn resolve(&self, _force_refresh: bool) -> ycoding_ai::claude_code::Resolution<'_> {
        Box::pin(async {
            Ok(ycoding_ai::claude_code::Credentials {
                access_token: ycoding_ai::auth::Secret::new("synthetic-key"),
                subscription_type: None,
            })
        })
    }
    fn billing_sample(&self, _session: &str) -> Option<ycoding_schema::LosslessString> {
        None
    }
    fn observe(
        &self,
        _observation: ycoding_schema::provider_usage::Observation,
    ) -> Result<(), ycoding_ai::claude_code::ObservationError> {
        Ok(())
    }
}

fn model(route: &str, base: &str, id: &str) -> Model {
    let mut common = Config::new(Auth::bearer(Credential::value("synthetic-key")));
    common.base_url = Some(format!("{base}/v1"));
    match route {
        "openai-responses" => providers::openai(
            id,
            OpenAIConfig {
                common,
                organization: None,
                project: None,
                transport: Transport::Http,
            },
        ),
        "openai-compatible-responses" | "openai-compatible-chat" => providers::compatible(
            id,
            ycoding_schema::provider::Id("local".into()),
            common,
            if route.ends_with("-chat") {
                Api::Chat
            } else {
                Api::Responses
            },
        )
        .unwrap(),
        "openrouter-responses" => providers::openrouter(
            id,
            OpenRouterConfig {
                common,
                reasoning: None,
            },
        ),
        "anthropic-messages" | "anthropic-compatible" => {
            let mut native = if route == "anthropic-compatible" {
                Route::anthropic_compatible(
                    format!("{base}/v1"),
                    None,
                    ProviderAuth::ApiKey(Credential::value("synthetic-key")),
                )
                .unwrap()
            } else {
                Route::anthropic_provider(ProviderAuth::ApiKey(Credential::value("synthetic-key")))
            };
            native.endpoint.base_url = format!("{base}/v1");
            native.model(id)
        }
        "openai-codex-responses" => {
            let mut config =
                ycoding_ai::openai_codex::Config::new(Credential::value("synthetic-key"));
            config.account_id = Some("synthetic-account".into());
            let mut native = ycoding_ai::openai_codex::model(id, config).unwrap();
            Arc::make_mut(&mut native.route).endpoint.base_url = format!("{base}/v1");
            native
        }
        "anthropic-claude-code" => {
            let mut route = ycoding_ai::claude_code::route(
                Arc::new(SyntheticClaudeAccount),
                ycoding_ai::claude_code::Settings {
                    beta_flags: String::new(),
                    debug_file: None,
                    ..Default::default()
                },
            );
            route.endpoint.base_url = format!("{base}/v1");
            route.model(id)
        }
        _ => panic!("route lacks a contract oracle: {route}"),
    }
}

fn tool() -> ToolDefinition {
    ToolDefinition {
        name: "lookup".into(), description: "Lookup".into(),
        input_schema: parse_json(r#"{"type":"object","properties":{"q":{"type":"string"}},"required":["q"],"additionalProperties":false}"#).unwrap(),
        output_schema: None, cache: None, metadata: None, native: None,
    }
}

fn request(native: Model) -> Request {
    let mut request = Request::new(native);
    request.cache = Policy::None;
    request.system.push("Follow the contract.".into());
    request.messages.push(Message::user("Return a value."));
    request.http.body = Some(parse_json(r#"{"metadata":{"fixture":"contract"}}"#).unwrap());
    request
}

fn frames(family: &str, usage_after: bool) -> String {
    match family {
        "messages" => concat!(
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":7,\"cache_read_input_tokens\":0}}}\r\n\r\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\r\n\r\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"answer ไทย\"}}\n\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":3}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        ).into(),
        "responses" => concat!(
            "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg\",\"delta\":\"answer ไทย\"}\r\n\r\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r_fixture\",\"status\":\"completed\",\"usage\":{\"input_tokens\":7,\"output_tokens\":3,\"input_tokens_details\":{\"cached_tokens\":0},\"output_tokens_details\":{\"reasoning_tokens\":0}}}}\n\n",
        ).into(),
        "chat" => {
            let usage = r#""usage":{"prompt_tokens":7,"completion_tokens":3,"prompt_tokens_details":{"cached_tokens":0},"completion_tokens_details":{"reasoning_tokens":0}}"#;
            format!(
                "data: {{\"id\":\"r_fixture\",\"choices\":[{{\"index\":0,\"delta\":{{\"thought\":\"plan\",\"content\":\"answer ไทย\"}},\"finish_reason\":null}}]}}\r\n\r\ndata: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]{}}}\n\n{}data: [DONE]\n\n",
                if usage_after { String::new() } else { format!(",{usage}") },
                if usage_after { format!("data: {{\"choices\":[],{usage}}}\n\n") } else { String::new() },
            )
        }
        _ => panic!("unplanned framing family"),
    }
}

fn observed_executor(replay: &Replay) -> (Executor, Arc<Mutex<Vec<Attempt>>>) {
    let attempts = Arc::new(Mutex::new(Vec::new()));
    let mut executor = Executor::new(replay.client());
    let observed = attempts.clone();
    executor.observer = Some(Arc::new(move |attempt| {
        observed.lock().unwrap().push(attempt);
        Ok(())
    }));
    (executor, attempts)
}

#[test]
fn canonical_acp_language_route_prepares_without_enabling_legacy_http() {
    struct Acp;
    impl ycoding_ai::route::LanguageAttempt for Acp {
        fn attempt(
            &self,
            _: ycoding_ai::route::ProcessInput,
        ) -> ycoding_ai::route::LanguageFuture<'_> {
            Box::pin(async { Err(ycoding_ai::Error::invalid("not invoked")) })
        }
    }
    let mut route = Route::openai_chat();
    route.id = "antigravity-acp".into();
    route.provider = ycoding_schema::provider::Id("antigravity".into());
    route.protocol = Arc::new(ycoding_ai::ai_sdk::Protocol);
    route.transport = ycoding_ai::route::Transport::Language(Arc::new(Acp));
    let request = Request::new(route.model("fixture-model"));
    assert!(request.model.route.prepare(&request).is_ok());
    let mut altered = request.clone();
    altered.model.provider = ycoding_schema::provider::Id("muse".into());
    assert!(altered.model.route.prepare(&altered).is_err());
    let mut altered = request.clone();
    Arc::make_mut(&mut altered.model.route).id = "untrusted-plugin".into();
    assert!(altered.model.route.prepare(&altered).is_err());
    let mut altered = request.clone();
    Arc::make_mut(&mut altered.model.route).endpoint.base_url = "https://fixture.example".into();
    assert!(altered.model.route.prepare(&altered).is_err());
    let mut altered = request.clone();
    Arc::make_mut(&mut altered.model.route).auth = Auth::bearer(Credential::value("fixture"));
    assert!(altered.model.route.prepare(&altered).is_err());
}

#[compio::test]
async fn antigravity_interactions_uses_direct_identity_body_and_sse() {
    let frames = concat!(
        "data: {\"event_type\":\"step.start\",\"index\":0,\"step\":{\"type\":\"thought\"}}\n\n",
        "data: {\"event_type\":\"step.delta\",\"index\":0,\"delta\":{\"type\":\"thought_summary\",\"content\":{\"type\":\"text\",\"text\":\"considering\"}}}\n\n",
        "data: {\"event_type\":\"step.delta\",\"index\":0,\"delta\":{\"type\":\"thought_signature\",\"signature\":\"signed-thought\"}}\n\n",
        "data: {\"event_type\":\"step.stop\",\"index\":0}\n\n",
        "data: {\"event_type\":\"step.start\",\"index\":1,\"step\":{\"type\":\"model_output\"}}\n\n",
        "data: {\"event_type\":\"step.delta\",\"index\":1,\"delta\":{\"type\":\"text\",\"text\":\"direct answer\"}}\n\n",
        "data: {\"event_type\":\"step.stop\",\"index\":1}\n\n",
        "data: {\"event_type\":\"interaction.completed\",\"interaction\":{\"id\":\"i_fixture\",\"status\":\"completed\",\"usage\":{\"total_input_tokens\":7,\"total_output_tokens\":3,\"total_cached_tokens\":2,\"total_thought_tokens\":1,\"total_tokens\":11}}}\n\n",
        "data: [DONE]\n\n",
    );
    let usage_cases = [
        (r#""total_cached_tokens":2,"#, Some(2.0), 5.0),
        (r#""total_cached_tokens":0,"#, Some(0.0), 7.0),
        (r#""total_cached_tokens":null,"#, None, 7.0),
        ("", None, 7.0),
    ];
    let replay = Replay::start(
        usage_cases
            .iter()
            .map(|(field, _, _)| {
                Reply::stream(
                    "/v1beta/interactions:createPerUserQuota",
                    frames.replace(r#""total_cached_tokens":2,"#, field),
                )
            })
            .collect(),
    )
    .await;
    let mut route =
        ycoding_ai::google_interactions::route(ycoding_ai::google_interactions::Config {
            access_token: Credential::value("fixture-access"),
            identity: ycoding_ai::google_interactions::Identity {
                user_agent: "fixture-user-agent".into(),
                google_api_client: "fixture-api-client".into(),
            },
            defaults: Default::default(),
        });
    route.endpoint.base_url = format!("{}/v1beta", replay.base);
    let mut input = Request::new(route.model("gemini-4-neon"));
    input.system.push("Follow the contract.".into());
    input.messages.push(Message::user("Use the tool."));
    input
        .messages
        .push(Message::assistant(vec![Part::ToolCall(ToolCall {
            id: "call_fixture".into(),
            name: "lookup".into(),
            input: parse_json(r#"{"query":"fixture"}"#).unwrap(),
            provider_executed: None,
            provider_metadata: None,
        })]));
    input.messages.push(Message::new(
        Role::Tool,
        vec![Part::ToolResult(ToolResult {
            id: "call_fixture".into(),
            name: "lookup".into(),
            result: ToolResultValue::Text(parse_json(r#""result""#).unwrap()),
            cache: None,
            provider_executed: None,
            provider_metadata: None,
            output: None,
        })],
    ));
    input.messages.push(Message::user("Return a value."));
    input.tools.push(tool());
    input
        .http
        .headers
        .insert("x-goog-api-key".into(), "must-not-leak".into());
    input
        .http
        .headers
        .insert("x-goog-user-project".into(), "must-not-leak".into());
    input
        .http
        .headers
        .insert("dpop".into(), "must-not-leak".into());
    let executor = Executor::new(replay.client());
    for (_, read, uncached) in usage_cases {
        let response = executor.generate(&input).await.unwrap();
        assert_eq!(response.text().as_str(), Some("direct answer"));
        let usage = response.usage.unwrap();
        assert_eq!(usage.input_tokens, Some(7.0));
        assert_eq!(usage.non_cached_input_tokens, Some(uncached));
        assert_eq!(usage.cache_read_input_tokens, read);
        assert_eq!(usage.cache_write_input_tokens, None);
        assert!(response.events.iter().any(|event| matches!(
            event,
            ycoding_ai::llm::Event::ReasoningEnd(block)
                if block.provider_metadata == Some(ycoding_schema::parse_json(
                    r#"{"google":{"thoughtSignature":"signed-thought"}}"#
                ).unwrap())
        )));
    }
    let captured = replay.finish().await;
    assert_eq!(captured.len(), usage_cases.len());
    assert!(captured.iter().all(|call| call.body == captured[0].body));
    let body: serde_json::Value = serde_json::from_str(&captured[0].body).unwrap();
    assert_eq!(body["model"], "gemini-4-neon");
    assert_eq!(body["store"], false);
    assert_eq!(body["stream"], true);
    assert_eq!(body["system_instruction"], "Follow the contract.");
    assert_eq!(body["input"][0]["type"], "user_input");
    assert_eq!(body["input"][1]["type"], "thought");
    assert_eq!(
        body["input"][1]["signature"],
        "skip_thought_signature_validator"
    );
    assert_eq!(body["input"][2]["type"], "function_call");
    assert_eq!(body["input"][3]["type"], "function_result");
    assert_eq!(body["input"][4]["type"], "user_input");
    assert_eq!(body["tools"][0]["name"], "lookup");
    let headers = captured[0].headers.to_lowercase();
    for expected in [
        "authorization: bearer fixture-access",
        "user-agent: fixture-user-agent",
        "x-goog-api-client: fixture-api-client",
        "accept: text/event-stream",
    ] {
        assert!(headers.contains(expected), "missing {expected}: {headers}");
    }
    for forbidden in ["x-goog-api-key", "x-goog-user-project", "dpop:"] {
        assert!(
            !headers.contains(forbidden),
            "leaked {forbidden}: {headers}"
        );
    }
    assert!(!headers.contains("x-openclaw-"));
}

#[compio::test]
async fn antigravity_plan_billing_failure_is_terminal_authentication_without_api_key_fallback() {
    let replay = Replay::start(vec![Reply::json(
        "POST",
        "/v1beta/interactions:createPerUserQuota",
        402,
        r#"{"error":{"message":"AI Ultra plan required"}}"#,
    )])
    .await;
    let mut route =
        ycoding_ai::google_interactions::route(ycoding_ai::google_interactions::Config {
            access_token: Credential::value("fixture-access"),
            identity: ycoding_ai::google_interactions::Identity {
                user_agent: "fixture-user-agent".into(),
                google_api_client: "fixture-api-client".into(),
            },
            defaults: Default::default(),
        });
    route.endpoint.base_url = format!("{}/v1beta", replay.base);
    let error = Executor::new(replay.client())
        .generate(&Request::new(route.model("gemini-4-neon")))
        .await
        .unwrap_err();
    assert_eq!(
        error.reason,
        ycoding_ai::provider_error::Reason::Authentication
    );
    assert_eq!(error.status, Some(402));
    assert!(error.http.is_some());
    let captured = replay.finish().await;
    assert_eq!(captured.len(), 1);
    let body: serde_json::Value = serde_json::from_str(&captured[0].body).unwrap();
    assert!(body.get("system_instruction").is_none());
}

#[compio::test]
async fn antigravity_interactions_preserves_error_metadata_thinking_level_usage_and_sse_errors() {
    let frames = concat!(
        "data: {\"event_type\":\"step.start\",\"index\":0,\"step\":{\"type\":\"model_output\"}}\n\n",
        "data: {\"event_type\":\"step.delta\",\"index\":0,\"delta\":{\"type\":\"text\",\"text\":\"ok\"}}\n\n",
        "data: {\"event_type\":\"step.stop\",\"index\":0}\n\n",
        "data: {\"event_type\":\"interaction.completed\",\"interaction\":{\"id\":\"i_fixture\",\"status\":\"completed\",\"usage\":{\"total_input_tokens\":10,\"total_output_tokens\":4,\"total_thought_tokens\":2,\"total_tokens\":16}}}\n\n",
        "data: [DONE]\n\n",
    );
    let sse_error = "data: {\"event_type\":\"error\",\"error\":{\"code\":429,\"status\":\"RESOURCE_EXHAUSTED\",\"message\":\"Quota exceeded for requests per minute\",\"details\":[{\"retryDelay\":\"5s\"}]}}\n\n";
    let replay = Replay::start(vec![
        Reply::stream("/v1beta/interactions:createPerUserQuota", frames),
        Reply {
            headers: "X-Request-ID: ag-req-429\r\nRetry-After: 20\r\n",
            ..Reply::json(
                "POST",
                "/v1beta/interactions:createPerUserQuota",
                429,
                r#"{"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"Reached today's PerDay quota"}}"#,
            )
        },
        Reply::stream("/v1beta/interactions:createPerUserQuota", sse_error),
    ])
    .await;
    let mut route =
        ycoding_ai::google_interactions::route(ycoding_ai::google_interactions::Config {
            access_token: Credential::value("fixture-access"),
            identity: ycoding_ai::google_interactions::Identity {
                user_agent: "fixture-user-agent".into(),
                google_api_client: "fixture-api-client".into(),
            },
            defaults: Default::default(),
        });
    route.endpoint.base_url = format!("{}/v1beta", replay.base);

    let mut input = Request::new(route.model("gemini-4-neon"));
    input.provider_options =
        Some(parse_json(r#"{"antigravity":{"thinkingLevel":"high"}}"#).unwrap());
    input.messages.push(Message::user("check"));

    let executor = Executor::new(replay.client());
    let mut stream = executor.stream(&input).await.unwrap();
    let mut events = Vec::new();
    while let Some(event) = stream.next().await.unwrap() {
        events.push(event);
    }
    let reported = stream.reported_usage().expect("reported usage on stream");
    assert_eq!(reported.input_tokens, Some(10.0));
    assert_eq!(reported.non_cached_input_tokens, Some(10.0));
    assert_eq!(reported.cache_read_input_tokens, None);
    assert_eq!(reported.output_tokens, Some(6.0));
    assert_eq!(reported.reasoning_tokens, Some(2.0));
    let response = ycoding_ai::llm::Response::from_events(events).unwrap();
    assert_eq!(response.usage, Some(reported));

    let daily_err = executor.generate(&input).await.unwrap_err();
    assert_eq!(
        daily_err.reason,
        ycoding_ai::provider_error::Reason::QuotaExceeded
    );
    assert_eq!(daily_err.status, Some(429));
    assert_eq!(daily_err.code.as_deref(), Some("resource_exhausted"));
    assert_eq!(daily_err.retry_after_ms, Some(20_000.0));
    assert_eq!(
        daily_err
            .http
            .as_ref()
            .and_then(|http| http.request_id.as_deref()),
        Some("ag-req-429")
    );

    let stream_err = executor.generate(&input).await.unwrap_err();
    assert_eq!(
        stream_err.reason,
        ycoding_ai::provider_error::Reason::RateLimit
    );
    assert_eq!(stream_err.status, Some(429));
    assert_eq!(stream_err.code.as_deref(), Some("RESOURCE_EXHAUSTED"));
    assert_eq!(stream_err.retry_after_ms, Some(5_000.0));

    let captured = replay.finish().await;
    assert_eq!(captured.len(), 3);
    let body: serde_json::Value = serde_json::from_str(&captured[0].body).unwrap();
    assert_eq!(body["generation_config"]["thinking_level"], "high");
    assert_eq!(body["generation_config"]["thinking_summaries"], "auto");
}

#[test]
fn antigravity_interactions_keeps_mid_conversation_system_chronological_without_mutating_system_instruction()
 {
    let route = ycoding_ai::google_interactions::route(ycoding_ai::google_interactions::Config {
        access_token: Credential::value("fixture-access"),
        identity: ycoding_ai::google_interactions::Identity {
            user_agent: "fixture-user-agent".into(),
            google_api_client: "fixture-api-client".into(),
        },
        defaults: Default::default(),
    });

    let mut first_request = Request::new(route.model("gemini-4-neon"));
    first_request.system = vec!["Base".into()];
    first_request.messages = vec![Message::user("u1")];
    let first: serde_json::Value =
        serde_json::from_str(&route.prepare(&first_request).unwrap().encoded_body).unwrap();
    assert_eq!(first["system_instruction"], "Base");

    let mut second_request = Request::new(route.model("gemini-4-neon"));
    second_request.system = vec!["Base".into()];
    second_request.messages = vec![
        Message::user("u1"),
        Message::assistant(vec![Part::Text("a1".into())]),
        Message::system("SessionState updated"),
        Message::user("u2"),
    ];
    let second: serde_json::Value =
        serde_json::from_str(&route.prepare(&second_request).unwrap().encoded_body).unwrap();
    assert_eq!(
        second["system_instruction"], "Base",
        "mid-conversation system message mutated system_instruction: {second}"
    );
    let input = second["input"].as_array().unwrap();
    assert_eq!(input[0], first["input"][0]);
    let a1_pos = input
        .iter()
        .position(|item| item.to_string().contains("\"a1\""))
        .unwrap();
    let sys_pos = input
        .iter()
        .position(|item| item.to_string().contains("SessionState updated"))
        .expect("mid-conversation system update missing from chronological input");
    let u2_pos = input
        .iter()
        .position(|item| item.to_string().contains("\"u2\""))
        .unwrap();
    assert!(
        a1_pos < sys_pos && sys_pos < u2_pos,
        "expected chronological order a1 ({a1_pos}) < system ({sys_pos}) < u2 ({u2_pos}): {input:?}"
    );
}

#[test]
fn route_admission_rejects_retired_providers_but_keeps_forwarded_models() {
    let base = "http://127.0.0.1:1";
    for provider in [
        "muse",
        "cursor",
        "github-copilot",
        "amazon-bedrock",
        "google-vertex",
        "google-vertex-anthropic",
        "xai",
        "opencode",
        "runpod",
    ] {
        for route_id in ["openai-compatible-responses", "anthropic-compatible"] {
            let mut model = model(route_id, base, "fixture-model");
            let retired = ycoding_schema::provider::Id(provider.into());
            if route_id == "openai-compatible-responses" {
                Arc::make_mut(&mut model.route).provider = retired;
            } else {
                model.provider = retired;
            }
            let request = Request::new(model);
            let error = request.model.route.prepare(&request).unwrap_err();
            assert_eq!(
                error.reason,
                ycoding_ai::provider_error::Reason::InvalidRequest,
                "{route_id}/{provider}"
            );
            assert_eq!(error.message, "Provider no longer supported");
        }
    }

    for id in ["muse-spark-1.3", "google/gemini-4-hydrogen"] {
        let request = Request::new(model("openrouter-responses", base, id));
        let prepared = request.model.route.prepare(&request).unwrap();
        let body: serde_json::Value = serde_json::from_str(&prepared.encoded_body).unwrap();
        assert_eq!(body["model"], id);
    }
}

#[compio::test]
async fn test_039_route_entrypoints_encode_native_requests_at_the_socket() {
    for (route, family, path) in ROUTES {
        let replay = Replay::start(
            (0..4)
                .map(|index| {
                    Reply::stream(
                        path,
                        if index == 3 {
                            structured_frames(family).into()
                        } else {
                            frames(family, false)
                        },
                    )
                })
                .collect(),
        )
        .await;
        let (executor, attempts) = observed_executor(&replay);
        let base = request(model(route, &replay.base, "contract-model"));
        let expected_text = match *family {
            "messages" => {
                r#"{"model":"contract-model","system":[{"type":"text","text":"Follow the contract."}],"messages":[{"role":"user","content":[{"type":"text","text":"Return a value."}]}],"stream":true,"max_tokens":4096,"metadata":{"fixture":"contract"}}"#.to_owned()
            }
            "chat" => {
                r#"{"model":"contract-model","messages":[{"role":"system","content":"Follow the contract."},{"role":"user","content":"Return a value."}],"stream":true,"stream_options":{"include_usage":true},"metadata":{"fixture":"contract"}}"#.to_owned()
            }
            "responses" => {
                format!(r#"{{"model":"contract-model","input":[{{"role":"system","content":"Follow the contract."}},{{"role":"user","content":[{{"type":"input_text","text":"Return a value."}}]}}],"store":{},"stream":true,"metadata":{{"fixture":"contract"}}}}"#, *route == "openai-responses")
            }
            _ => unreachable!(),
        };
        let mut prepared = Vec::new();
        for capability in ["text", "media", "tool", "structured"] {
            let mut input = base.clone();
            match capability {
                "media" => input.messages[0].content.push(Part::Media(Media {
                    mime: "image/png".into(),
                    data: MediaData::Bytes(vec![1, 2, 3]),
                    filename: None,
                })),
                "tool" => input.tools.push(tool()),
                "structured" => {
                    input.tools = vec![structured::definition()];
                    input.tool_choice =
                        Some(ycoding_ai::llm::ToolChoice::Tool("generate_object".into()));
                }
                "text" => {}
                _ => unreachable!(),
            }
            let native = input.model.route.prepare(&input).unwrap();
            assert_eq!(
                native.url.as_str(),
                format!("{}{}", replay.base, path.split('?').next().unwrap())
            );
            let response = if capability == "structured" {
                let (object, response) = executor
                    .generate_object(&base, structured::schema())
                    .await
                    .unwrap();
                assert_eq!(
                    object,
                    parse_json(r#"{"value":"result"}"#).unwrap(),
                    "{route}: structured result"
                );
                response
            } else {
                let response = executor.generate(&input).await.unwrap();
                assert_eq!(
                    response.text().as_str(),
                    Some("answer ไทย"),
                    "{route}/{capability}"
                );
                response
            };
            assert_eq!(
                response
                    .events
                    .iter()
                    .filter(|event| event.terminal())
                    .count(),
                1
            );
            prepared.push(native.encoded_body);
        }
        let captured = replay.finish().await;
        assert_eq!(captured.len(), 4, "{route}");
        for (actual, expected) in captured.iter().zip(&prepared) {
            assert_eq!(
                &actual.body, expected,
                "{route}: lowering did not reach wire"
            );
            assert!(actual.headers.to_lowercase().contains(
                if *family == "messages" && *route != "anthropic-claude-code" {
                    "x-api-key: synthetic-key"
                } else {
                    "authorization: bearer synthetic-key"
                }
            ));
            assert!(!actual.body.contains("protobuf"));
        }
        if !matches!(
            *route,
            "openai-codex-responses" | "openrouter-responses" | "anthropic-claude-code"
        ) {
            assert_eq!(
                captured[0].body, expected_text,
                "{route}: TS native request contract"
            );
        }
        assert!(captured[1].body.contains("AQID"), "{route}: media missing");
        assert!(
            captured[2]
                .body
                .contains(if *route == "anthropic-claude-code" {
                    "Lookup"
                } else {
                    "lookup"
                }),
            "{route}: local tool missing"
        );
        assert!(
            captured[3].body.contains("value"),
            "{route}: structured schema missing"
        );
        assert_eq!(
            attempts
                .lock()
                .unwrap()
                .iter()
                .filter(|attempt| attempt.phase == AttemptPhase::Started)
                .count(),
            4
        );
    }
}

#[compio::test]
async fn test_040_route_stream_error_usage_and_physical_accounting() {
    for (route, family, path) in ROUTES {
        for usage_after in if *family == "chat" {
            &[false, true][..]
        } else {
            &[false][..]
        } {
            let replay =
                Replay::start(vec![Reply::stream(path, frames(family, *usage_after))]).await;
            let (executor, attempts) = observed_executor(&replay);
            let response = executor
                .generate(&request(model(route, &replay.base, "contract-model")))
                .await
                .unwrap();
            let usage = response.usage.as_ref().unwrap();
            assert_eq!(
                (
                    usage.input_tokens,
                    usage.output_tokens,
                    usage.cache_read_input_tokens
                ),
                (Some(7.0), Some(3.0), Some(0.0)),
                "{route}/{usage_after}"
            );
            assert_eq!(
                response
                    .events
                    .iter()
                    .filter(|event| event.terminal())
                    .count(),
                1
            );
            assert_eq!(
                response
                    .events
                    .iter()
                    .filter(|event| matches!(event, Event::StepFinish { .. }))
                    .count(),
                1
            );
            if *family == "chat" {
                assert_eq!(response.reasoning().as_str(), Some("plan"));
                assert!(!response.text().as_str().unwrap().contains("plan"));
            }
            assert_eq!(replay.finish().await.len(), 1);
            let attempts = attempts.lock().unwrap();
            assert_eq!(attempts.len(), 2, "{route}: hidden request/retry");
            assert_eq!(attempts[0].phase, AttemptPhase::Started);
            assert_eq!(attempts[1].phase, AttemptPhase::Succeeded);
        }
        for (case, reply) in [
            ("sentinel", Reply::stream(path, "data: [DONE]\n\n")),
            (
                "partial",
                Reply::stream(
                    path,
                    match *family {
                        "messages" => {
                            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"partial\"}}\n\n"
                        }
                        "chat" => {
                            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"partial\"}}]}\n\n"
                        }
                        _ => {
                            "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg\",\"delta\":\"partial\"}\n\n"
                        }
                    },
                ),
            ),
            (
                "retry-hint",
                Reply {
                    headers: "Retry-After: 0\r\n",
                    ..Reply::json(
                        "POST",
                        path,
                        429,
                        r#"{"error":{"type":"rate_limit_error","message":"synthetic failure"}}"#,
                    )
                },
            ),
        ] {
            let replay = Replay::start(vec![reply]).await;
            let (executor, attempts) = observed_executor(&replay);
            let result = executor
                .generate(&request(model(route, &replay.base, "contract-model")))
                .await;
            assert!(result.is_err(), "{route}/{case}: false success");
            if case == "retry-hint" {
                let error = result.unwrap_err();
                assert_eq!(error.status, Some(429));
                assert_eq!(error.retry_after_ms, Some(0.0));
            }
            assert_eq!(replay.finish().await.len(), 1);
            let attempts = attempts.lock().unwrap();
            assert_eq!(attempts.len(), 2, "{route}/{case}: replay hidden");
            assert_eq!(attempts[0].phase, AttemptPhase::Started);
            assert_eq!(
                attempts[1].phase,
                if case == "retry-hint" {
                    AttemptPhase::Failed
                } else {
                    AttemptPhase::Succeeded
                }
            );
        }
    }
}

#[compio::test]
async fn direct_chat_carries_the_prefix_over_http_and_isolates_changed_tools_and_accounts() {
    use serde_json::{Value, json};

    const PATH: &str = "/v1/chat/completions";
    let call = concat!(
        r#"data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"lookup-1","type":"function","function":{"name":"lookup","arguments":"{\"q\":\"alpha\"}"}}]},"finish_reason":"tool_calls"}]}"#,
        "\n\ndata: [DONE]\n\n"
    );
    let replay = Replay::start(
        std::iter::once(Reply::stream(PATH, call))
            .chain((0..4).map(|_| Reply::stream(PATH, frames("chat", true))))
            .collect(),
    )
    .await;
    let executor = Executor::new(replay.client());
    let mut route = Route::openai_chat();
    route.endpoint.base_url = format!("{}/v1", replay.base);
    route.auth = Auth::bearer(Credential::value("fixture-a"));
    let mut input = request(route.model("gpt-5.6"));
    input.tools.push(tool());
    input.cache = Policy::Explicit {
        tools: false,
        system: true,
        messages: Some(MessageStrategy::Tail(50)),
        ttl_seconds: None,
    };
    let options = |key: &str| {
        Some(
            parse_json(
                &json!({"openai": {
                    "promptCacheKey": key, "promptCacheOptions": {"mode":"explicit","ttl":"30m"}
                }})
                .to_string(),
            )
            .unwrap(),
        )
    };
    input.provider_options = options("key-a");
    let first = executor.generate(&input).await.unwrap();
    assert!(first.usage.is_none());
    input.messages.push(first.message);
    input.messages.push(Message::new(
        Role::Tool,
        vec![Part::ToolResult(ToolResult {
            id: "lookup-1".into(),
            name: "lookup".into(),
            result: ToolResultValue::Text(parse_json(r#""found""#).unwrap()),
            cache: None,
            provider_executed: None,
            provider_metadata: None,
            output: None,
        })],
    ));
    let second = executor.generate(&input).await.unwrap();
    let usage = second.usage.unwrap();
    assert_eq!(usage.cache_read_input_tokens, Some(0.0));
    assert_eq!(usage.cache_write_input_tokens, None);
    input
        .messages
        .extend([second.message, Message::user("Next")]);
    executor.generate(&input).await.unwrap();
    input.tools[0].description = "Revised lookup".into();
    executor.generate(&input).await.unwrap();
    Arc::make_mut(&mut input.model.route).auth = Auth::bearer(Credential::value("fixture-b"));
    input.provider_options = options("key-b");
    executor.generate(&input).await.unwrap();

    let captured = replay.finish().await;
    assert_eq!(captured.len(), 5);
    for pair in captured[..3].windows(2) {
        let (prefix, _) = pair[0].body.split_once(r#"],"tools":"#).unwrap();
        assert!(pair[1].body.starts_with(&format!("{prefix},")));
    }
    let mut bodies = Vec::new();
    for (index, sent) in captured.iter().enumerate() {
        let account = if index == 4 { "b" } else { "a" };
        let headers: Vec<_> = sent
            .headers
            .lines()
            .filter_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("authorization")
                    .then(|| value.trim())
            })
            .collect();
        let expected = format!("Bearer fixture-{account}");
        assert_eq!(headers, [expected.as_str()]);
        let body: Value = serde_json::from_str(&sent.body).unwrap();
        assert_eq!(body["model"], "gpt-5.6");
        assert_eq!(body["prompt_cache_key"], format!("key-{account}"));
        assert_eq!(
            body["prompt_cache_options"],
            json!({"mode":"explicit","ttl":"30m"})
        );
        assert_eq!(
            body["messages"].as_array().unwrap().len(),
            [2, 4, 6, 6, 6][index]
        );
        assert_eq!(body["tools"].as_array().unwrap().len(), 1);
        assert_eq!(body["tools"][0]["function"]["name"], "lookup");
        assert_eq!(
            body["tools"][0]["function"]["description"],
            if index < 3 {
                "Lookup"
            } else {
                "Revised lookup"
            }
        );
        bodies.push(body);
    }
    assert_eq!(bodies[0]["tools"], bodies[1]["tools"]);
    assert_eq!(bodies[1]["tools"], bodies[2]["tools"]);
    let messages = &bodies[2]["messages"];
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(messages[0]["content"][0]["text"], "Follow the contract.");
    assert_eq!(messages[1]["content"][0]["text"], "Return a value.");
    assert_eq!(messages[2]["tool_calls"][0]["id"], "lookup-1");
    assert_eq!(messages[3]["tool_call_id"], "lookup-1");
    assert_eq!(messages[3]["content"][0]["text"], "found");
    assert_eq!(messages[4]["content"][0]["text"], "answer ไทย");
    assert_eq!(messages[5]["content"][0]["text"], "Next");
    for index in [0, 1, 3, 4, 5] {
        assert_eq!(
            messages[index]["content"][0]["prompt_cache_breakpoint"]["mode"],
            "explicit"
        );
    }
    let mut changed = bodies[2].clone();
    changed["tools"][0]["function"]["description"] = json!("Revised lookup");
    assert_eq!(bodies[3], changed);
    changed["prompt_cache_key"] = json!("key-b");
    assert_eq!(bodies[4], changed);
}

#[test]
fn test_041_gpt_family_and_anthropic_direct_compatible_cache_wire() {
    for id in ["gpt-5.5", "gpt-5.6", "gpt-6", "gpt-daybreak-blue-latest"] {
        let mut input = request(model("openai-responses", "http://127.0.0.1:1", id));
        input.provider_options = Some(parse_json(r#"{"openai":{"promptCacheKey":"stable-key","promptCacheRetention":"24h","promptCacheOptions":{"mode":"explicit","ttl":"30m"}}}"#).unwrap());
        input.cache = Policy::Explicit {
            tools: true,
            system: true,
            messages: Some(MessageStrategy::Tail(1)),
            ttl_seconds: None,
        };
        let body = input.model.route.prepare(&input).unwrap().encoded_body;
        assert!(body.contains(r#""prompt_cache_key":"stable-key""#));
        let modern = id != "gpt-5.5";
        assert_eq!(body.contains("prompt_cache_options"), modern, "{id}");
        assert_eq!(body.contains("prompt_cache_breakpoint"), modern, "{id}");
        assert_eq!(body.contains("prompt_cache_retention"), !modern, "{id}");
    }
    for route in ["anthropic-messages", "anthropic-compatible"] {
        let mut input = request(model(route, "http://127.0.0.1:1", "claude-sonnet-4-5"));
        input.tools.push(tool());
        input.cache = Policy::Explicit {
            tools: true,
            system: true,
            messages: Some(MessageStrategy::Tail(1)),
            ttl_seconds: Some(3600.0),
        };
        let prepared = input.model.route.prepare(&input).unwrap();
        let body: serde_json::Value = serde_json::from_str(&prepared.encoded_body).unwrap();
        for marker in [
            &body["tools"][0]["cache_control"],
            &body["system"][0]["cache_control"],
            &body["messages"][0]["content"][0]["cache_control"],
        ] {
            assert_eq!(
                marker,
                &serde_json::json!({"type":"ephemeral","ttl":"1h"}),
                "{route}"
            );
        }
        input.messages.push(Message::new(
            Role::User,
            vec![Part::Text("volatile".into())],
        ));
        input.messages.last_mut().unwrap().volatile = true;
        let actual: serde_json::Value =
            serde_json::from_str(&input.model.route.prepare(&input).unwrap().encoded_body).unwrap();
        let mut expected = body;
        expected["messages"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"role":"user","content":[{"type":"text","text":"volatile"}]}));
        assert_eq!(actual, expected);
    }
}

#[test]
fn test_041_lossless_canonical_request_bytes_and_digest_restore_after_overlay_changes() {
    let route = Route::anthropic();
    let mut input = Request::new(route.model("claude-contract"));
    input.cache = Policy::None;
    input.system.push(ycoding_ai::llm::TextPart::from("stable"));
    input.messages.push(Message::user("suffix"));
    input.http.body = Some(parse_json(r#"{"metadata":{"2":"two","10":"ten","a\ud800":"mixed","\udfff":"lone","pair":"\ud83d\ude80","number":1e+21}}"#).unwrap());
    let expected = r#"{"model":"claude-contract","system":[{"type":"text","text":"stable"}],"messages":[{"role":"user","content":[{"type":"text","text":"suffix"}]}],"stream":true,"max_tokens":4096,"metadata":{"2":"two","10":"ten","a\ud800":"mixed","\udfff":"lone","pair":"🚀","number":1e+21}}"#;
    let baseline = route.prepare(&input).unwrap().encoded_body;
    assert_eq!(baseline, expected);
    let digest = |text: &str| {
        ring::digest::digest(&ring::digest::SHA256, text.as_bytes())
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    assert_eq!(digest(&baseline), digest(expected));
    input.system[0].cache = Some(Hint::ephemeral(None));
    assert_ne!(route.prepare(&input).unwrap().encoded_body, baseline);
    input.system[0].cache = None;
    assert_eq!(route.prepare(&input).unwrap().encoded_body, baseline);
    input.tools.push(tool());
    assert_ne!(route.prepare(&input).unwrap().encoded_body, baseline);
    input.tools.clear();
    assert_eq!(route.prepare(&input).unwrap().encoded_body, baseline);
    assert_eq!(stringify_json(&parse_json(&baseline).unwrap()), baseline);
}

#[compio::test]
async fn openai_websocket_reuses_assistant_output_from_terminal_snapshot() {
    use compio_ws::{accept_async, tungstenite::Message as Frame};
    use futures_util::StreamExt;

    compio::time::timeout(std::time::Duration::from_secs(5), async {
        let listener = compio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut common = Config::new(Auth::bearer(Credential::value("synthetic-key")));
        common.base_url = Some(format!("http://{}/v1", listener.local_addr().unwrap()));
        let server = compio::runtime::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(socket).await.unwrap();
            let initial = socket.next().await.unwrap().unwrap().into_text().unwrap();
            assert!(!initial.contains("previous_response_id"));
            socket.send(Frame::Text(r#"{"type":"response.completed","response":{"id":"resp_1","status":"completed","output":[{"type":"message","id":"msg","status":"completed","role":"assistant","content":[{"type":"output_text","text":"answer"}]}]}}"#.into())).await.unwrap();
            let followup = socket.next().await.unwrap().unwrap().into_text().unwrap();
            let body: serde_json::Value = serde_json::from_str(&followup).unwrap();
            assert_eq!(body["previous_response_id"], "resp_1");
            assert_eq!(body["input"].as_array().unwrap().len(), 1);
            assert_eq!(body["input"][0]["content"][0]["text"], "next");
            socket.send(Frame::Text(r#"{"type":"response.completed","response":{"id":"resp_2"}}"#.into())).await.unwrap();
        });
        let mut request = Request::new(providers::openai("gpt-5.6", OpenAIConfig {
            common, organization: None, project: None, transport: Transport::WebSocket,
        }));
        let options = |boundary| Some(parse_json(&format!(r#"{{"openai":{{"store":false,"responsesWebSocket":{{"sessionKey":"fixture-session","fingerprint":"same","messageBoundary":{boundary}}}}}}}"#)).unwrap());
        request.messages.push(Message::user("hello"));
        request.provider_options = options(1);
        let executor = Executor::new(Executor::http_client().unwrap());
        let response = executor.generate(&request).await.unwrap();
        assert_eq!(response.text().as_str(), Some("answer"));
        request.messages.push(response.message);
        request.messages.push(Message::user("next"));
        request.provider_options = options(3);
        executor.generate(&request).await.unwrap();
        server.await.unwrap();
    }).await.unwrap();
}

#[compio::test]
async fn test_039_040_websocket_entrypoint_matrix_native_body_and_terminal_accounting() {
    use compio_ws::{accept_async, tungstenite::Message};
    use futures_util::StreamExt;
    for codex in [false, true] {
        for outcome in ["complete", "partial", "error"] {
            compio::time::timeout(std::time::Duration::from_secs(15), async {
                let listener = compio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let address = listener.local_addr().unwrap();
                let server = compio::runtime::spawn(async move {
                    let (socket, _) = listener.accept().await.unwrap();
                    let mut socket = accept_async(socket).await.unwrap();
                    let request = socket.next().await.unwrap().unwrap().into_text().unwrap();
                    let body: serde_json::Value = serde_json::from_str(&request).unwrap();
                    assert_eq!(body["type"], "response.create");
                    assert_eq!(body["model"], "gpt-5.6");
                    assert!(request.contains("generate_object"));
                    assert!(request.contains("data:image/png;base64,AQID"));
                    assert!(request.contains("additionalProperties"));
                    if outcome == "complete" {
                        for frame in structured_frames("responses").lines().filter_map(|line| line.strip_prefix("data: ")) {
                            let mut event: serde_json::Value = serde_json::from_str(frame).unwrap();
                            if event["type"] == "response.completed" {
                                event["response"]["usage"] = serde_json::json!({"input_tokens":0,"output_tokens":0,"input_tokens_details":{"cached_tokens":0}});
                            }
                            socket.send(Message::Text(event.to_string().into())).await.unwrap();
                        }
                        socket.close(None).await.unwrap();
                        return request;
                    }
                    let reply = match outcome {
                        "partial" => r#"{"type":"response.output_text.delta","item_id":"msg","delta":"partial"}"#,
                        "error" => r#"{"type":"error","error":{"code":"invalid_api_key","message":"synthetic rejection"}}"#,
                        _ => unreachable!(),
                    };
                    socket.send(Message::Text(reply.into())).await.unwrap();
                    socket.close(None).await.unwrap();
                    request
                });
                let mut native = if codex {
                    let mut config = ycoding_ai::openai_codex::Config::new(Credential::value("synthetic-key"));
                    config.websocket = true;
                    config.account_id = Some("synthetic-account".into());
                    ycoding_ai::openai_codex::model("gpt-5.6", config).unwrap()
                } else {
                    providers::openai("gpt-5.6", OpenAIConfig {
                        common: Config::new(Auth::bearer(Credential::value("synthetic-key"))),
                        organization: None, project: None, transport: Transport::WebSocket,
                    })
                };
                Arc::make_mut(&mut native.route).endpoint.base_url = format!("http://{address}/v1");
                let mut input = request(native);
                input.http.body = None;
                input.tools.push(tool());
                input.messages[0].content.push(Part::Media(Media { mime: "image/png".into(), data: MediaData::Bytes(vec![1,2,3]), filename: None }));
                let attempts = Arc::new(Mutex::new(Vec::new()));
                let recorded = attempts.clone();
                let mut executor = Executor::new(Executor::http_client().unwrap());
                executor.observer = Some(Arc::new(move |attempt| { recorded.lock().unwrap().push(attempt); Ok(()) }));
                let result = executor.generate_object(&input, structured::schema()).await;
                if outcome == "complete" {
                    let (object, response) = result.unwrap();
                    assert_eq!(object, parse_json(r#"{"value":"result"}"#).unwrap());
                    assert_eq!(response.events.iter().filter(|event| event.terminal()).count(), 1);
                    assert_eq!(response.usage.unwrap().cache_read_input_tokens, Some(0.0));
                } else {
                    assert!(result.is_err(), "{codex}/{outcome}: false settlement");
                }
                server.await.unwrap();
                let recorded = attempts.lock().unwrap();
                assert_eq!(recorded.len(), 2, "{codex}/{outcome}: physical request accounting");
                assert_eq!(recorded[0].phase, AttemptPhase::Started);
                assert_eq!(recorded[1].phase, AttemptPhase::Succeeded);
            }).await.unwrap();
        }
    }
}
