use serde_json::Value;
use ycoding_ai::{
    anthropic,
    cache::{Hint, Policy},
    claude_code::{self, Settings},
    llm::{
        Message, Part, Reasoning, Request, Role, TextPart, ToolCall, ToolResult, ToolResultValue,
    },
    route::Route,
};
use ycoding_schema::{parse_json, stringify_json};

const MODEL: &str = "claude-opus-5-5";

#[test]
fn async_shell_wait_is_exclusive_to_direct_supported_key_requests() {
    use ycoding_ai::{
        auth::{Auth, Credential, ProviderAuth},
        llm::{Caller, ToolDefinition},
    };
    let mut req = request(vec![Message::user("Run tests")]);
    req.caller = Some(Caller {
        session_id: "ses_one".into(),
        agent: "build".into(),
        message_id: "msg_one".into(),
    });
    req.tools.push(ToolDefinition {
        name: "shell".into(),
        description: "Run a command".into(),
        input_schema: parse_json(
            r#"{"type":"object","properties":{"background":{"type":"boolean"}}}"#,
        )
        .unwrap(),
        output_schema: None,
        cache: None,
        native: None,
        metadata: None,
    });
    let direct = Route::anthropic_provider(ProviderAuth::ApiKey(Credential::value("fixture")));
    let wire = |request: &Request| -> Value {
        let prepared = request.model.route.prepare(request).unwrap();
        serde_json::from_str(&prepared.encoded_body).unwrap()
    };
    for id in [
        "claude-opus-4-8",
        "claude-opus-5-5",
        "claude-fable-5-2",
        "claude-sonnet-5",
        "claude-haiku-5-5",
        "claude-mythos-5-1",
    ] {
        req.model = direct.model(id);
        assert_eq!(
            wire(&req)["tools"][1],
            serde_json::json!({"name":"wait", "type":"wait_20261101", "max_wait_seconds":600}),
            "{id}"
        );
    }
    for id in [
        "claude-opus-4-7",
        "claude-haiku-5",
        "claude-opus-5-6",
        "anthropic/claude-opus-5-5",
    ] {
        req.model = direct.model(id);
        assert_eq!(wire(&req)["tools"].as_array().unwrap().len(), 1);
    }
    let mut proxy = direct.clone();
    proxy.endpoint.base_url = "https://example.invalid/v1".into();
    let mut bearer = direct.clone();
    bearer.auth = Auth::bearer(Credential::value("fixture"));
    for route in [proxy, bearer, Route::anthropic()] {
        req.model = route.model(MODEL);
        assert_eq!(wire(&req)["tools"].as_array().unwrap().len(), 1);
    }
    req.model = direct.model(MODEL);
    let mut custom = req.tools[0].clone();
    custom.name = "wait".into();
    req.tools.push(custom);
    assert!(wire(&req)["tools"][1].get("input_schema").is_some());
    assert_eq!(wire(&req)["tools"].as_array().unwrap().len(), 2);
}

fn request(messages: Vec<Message>) -> Request {
    let route = Route::anthropic();
    let mut request = Request::new(route.model(MODEL));
    request.cache = Policy::None;
    request.messages = messages;
    request
}

fn public(messages: Vec<Message>) -> Vec<Value> {
    let request = request(messages);
    let body: Value =
        serde_json::from_str(&request.model.route.prepare(&request).unwrap().encoded_body).unwrap();
    body["messages"].as_array().unwrap().clone()
}

fn subscription(messages: Vec<Message>) -> Vec<Value> {
    let body = claude_code::transform_body(
        anthropic::lower(&request(messages)).unwrap(),
        &Settings {
            version: "2.1.335".into(),
            entrypoint: "sdk-cli".into(),
            user_agent: "claude-cli/2.1.335 (external, sdk-cli)".into(),
            beta_flags: String::new(),
            debug_file: None,
        },
        None,
    );
    let body: Value = serde_json::from_str(&stringify_json(&body)).unwrap();
    body["messages"].as_array().unwrap().clone()
}

fn shape(messages: &[Value]) -> Vec<String> {
    messages
        .iter()
        .map(|message| {
            let blocks = message["content"]
                .as_array()
                .unwrap()
                .iter()
                .map(|block| block["type"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
                .join(",");
            let directive = if message.get("output_config").is_some() {
                "+output_config"
            } else {
                ""
            };
            format!("{}[{blocks}]{directive}", message["role"].as_str().unwrap())
        })
        .collect()
}

fn assert_valid(messages: &[Value]) {
    let shape = shape(messages);
    let mut index = 0;
    while index < messages.len() {
        if messages[index]["role"] != "system" {
            index += 1;
            continue;
        }
        let start = index;
        while messages.get(index).is_some_and(|m| m["role"] == "system") {
            index += 1;
        }
        let carries_content = messages[start..index]
            .iter()
            .any(|message| !message["content"].as_array().unwrap().is_empty());
        if !carries_content {
            continue;
        }
        let previous = start.checked_sub(1).map(|previous| &messages[previous]);
        assert!(
            previous.is_some_and(|previous| previous["role"] == "user"
                || previous["role"] == "assistant"
                    && previous["content"]
                        .as_array()
                        .unwrap()
                        .last()
                        .and_then(|block| block["type"].as_str())
                        .is_some_and(|kind| kind.ends_with("_tool_result"))),
            "system group at {start} must follow a user turn: {shape:?}"
        );
        assert!(
            messages
                .get(index)
                .is_none_or(|next| next["role"] == "assistant"),
            "messages.{}: role 'system' must precede an 'assistant' message or end the array: {shape:?}",
            index - 1
        );
    }
    for (index, message) in messages.iter().enumerate() {
        for block in message["content"].as_array().unwrap() {
            if block["type"] == "tool_use" {
                let paired = messages.get(index + 1).is_some_and(|next| {
                    next["content"].as_array().unwrap().iter().any(|result| {
                        result["type"] == "tool_result" && result["tool_use_id"] == block["id"]
                    })
                });
                assert!(paired, "tool_use at {index} lost its result: {shape:?}");
            }
        }
    }
}

fn texts(messages: &[Value]) -> Vec<String> {
    messages
        .iter()
        .flat_map(|message| message["content"].as_array().unwrap())
        .filter_map(|block| block["text"].as_str().map(str::to_owned))
        .collect()
}

fn effort(value: &str) -> Message {
    let mut message = Message::new(Role::System, vec![]);
    message.native =
        Some(parse_json(&format!(r#"{{"anthropic":{{"effort":"{value}"}}}}"#)).unwrap());
    message
}

fn text(value: &str) -> Message {
    Message::assistant(vec![Part::Text(value.into())])
}

fn tool_round(id: &str) -> Vec<Message> {
    vec![
        Message::assistant(vec![
            Part::Reasoning(Reasoning {
                text: "Plan".into(),
                encrypted: Some(format!("sig_{id}").as_str().into()),
                provider_metadata: None,
            }),
            Part::ToolCall(ToolCall {
                id: id.into(),
                name: "lookup".into(),
                input: parse_json("{}").unwrap(),
                provider_executed: None,
                provider_metadata: None,
            }),
        ]),
        Message::new(
            Role::Tool,
            vec![Part::ToolResult(ToolResult {
                id: id.into(),
                name: "lookup".into(),
                result: ToolResultValue::Text(parse_json(r#""done""#).unwrap()),
                cache: None,
                provider_executed: None,
                provider_metadata: None,
                output: None,
            })],
        ),
    ]
}

fn server_round(with_result: bool) -> Message {
    let mut parts = vec![Part::ToolCall(ToolCall {
        id: "srv_1".into(),
        name: "web_search".into(),
        input: parse_json(r#"{"query":"x"}"#).unwrap(),
        provider_executed: Some(true),
        provider_metadata: None,
    })];
    if with_result {
        parts.push(Part::ToolResult(ToolResult {
            id: "srv_1".into(),
            name: "web_search".into(),
            result: ToolResultValue::Json(parse_json("[]").unwrap()),
            cache: None,
            provider_executed: Some(true),
            provider_metadata: None,
            output: None,
        }));
    }
    Message::assistant(parts)
}

fn system_texts(messages: &[Value]) -> Vec<String> {
    texts(
        &messages
            .iter()
            .filter(|message| message["role"] == "system")
            .cloned()
            .collect::<Vec<_>>(),
    )
}

fn assert_native(messages: &[Value]) {
    assert!(
        !texts(messages)
            .iter()
            .any(|text| text.contains("<system-update>")),
        "system guidance was demoted to user text: {:?}",
        shape(messages)
    );
}

fn cached_system(value: &str) -> Message {
    Message::new(
        Role::System,
        vec![Part::Text(TextPart {
            text: value.into(),
            cache: Some(Hint::ephemeral(None)),
            metadata: None,
            provider_metadata: None,
        })],
    )
}

fn lowered(messages: Vec<Message>) -> Vec<Value> {
    let body: Value = serde_json::from_str(&stringify_json(
        &anthropic::lower(&request(messages)).unwrap(),
    ))
    .unwrap();
    body["messages"].as_array().unwrap().clone()
}

#[test]
fn fresh_requests_keep_native_system_where_it_precedes_assistant_or_ends() {
    let ended = public(vec![Message::user("u1"), Message::system("state")]);
    assert_eq!(shape(&ended), ["user[text]", "system[text]"]);
    assert_valid(&ended);

    let answered = public(vec![
        Message::user("u1"),
        Message::system("state"),
        text("a1"),
    ]);
    assert_eq!(&answered[..ended.len()], ended.as_slice());
    assert_valid(&answered);

    let mut history = vec![Message::user("u1")];
    history.extend(tool_round("call_1"));
    history.push(Message::system("state"));
    let after_results = public(history.clone());
    assert_eq!(
        shape(&after_results),
        [
            "user[text]",
            "assistant[thinking,tool_use]",
            "user[tool_result]",
            "system[text]"
        ]
    );
    history.push(text("a2"));
    let continued = public(history);
    assert_eq!(&continued[..after_results.len()], after_results.as_slice());
    assert_valid(&continued);
}

#[test]
fn updates_followed_by_reports_move_after_them_and_keep_system_authority() {
    let mut history = vec![Message::user("u1")];
    history.extend(tool_round("call_1"));
    history.push(Message::system("Session state: one child running"));
    history.push(Message::user("TeamView update: child finished"));
    history.push(Message::system("Step limit notice"));
    let wire = public(history.clone());
    assert_valid(&wire);
    assert_native(&wire);
    assert_eq!(
        shape(&wire),
        [
            "user[text]",
            "assistant[thinking,tool_use]",
            "user[tool_result,text]",
            "system[text]",
            "system[text]"
        ]
    );
    assert_eq!(wire[1]["content"][0]["signature"], "sig_call_1");
    assert_eq!(wire[2]["content"][0]["tool_use_id"], "call_1");
    assert_eq!(
        wire[2]["content"][1]["text"],
        "TeamView update: child finished"
    );
    assert_eq!(
        system_texts(&wire),
        ["Session state: one child running", "Step limit notice"]
    );

    history.push(text("a2"));
    let answered = public(history);
    assert_eq!(&answered[..wire.len()], wire.as_slice());
    assert_valid(&answered);

    let mut volatile = Message::user("recalled memory");
    volatile.volatile = true;
    let wire = public(vec![
        Message::user("u1"),
        Message::system("state"),
        volatile,
    ]);
    assert_valid(&wire);
    assert_native(&wire);
    assert_eq!(shape(&wire), ["user[text]", "user[text]", "system[text]"]);
    assert_eq!(system_texts(&wire), ["state"]);
}

#[test]
fn resumed_and_compacted_history_with_stranded_updates_recovers_without_replay() {
    let checkpoint = "<conversation-checkpoint>summary</conversation-checkpoint>";
    let mut history = vec![
        Message::user(checkpoint),
        Message::system("Session state after compaction"),
        Message::user("TeamView update"),
        Message::user("next prompt"),
    ];
    history.extend(tool_round("call_2"));
    history.push(Message::system("Session state: idle"));
    history.push(Message::user("Subagent report"));
    let wire = public(history.clone());
    assert_valid(&wire);
    assert_native(&wire);
    assert_eq!(
        shape(&wire),
        [
            "user[text,text,text]",
            "system[text]",
            "assistant[thinking,tool_use]",
            "user[tool_result,text]",
            "system[text]"
        ]
    );
    assert_eq!(
        texts(&wire)[..3],
        [checkpoint, "TeamView update", "next prompt"]
    );
    assert_eq!(
        system_texts(&wire),
        ["Session state after compaction", "Session state: idle"]
    );
    assert_eq!(wire[2]["content"][0]["signature"], "sig_call_2");
    let uses = wire
        .iter()
        .flat_map(|message| message["content"].as_array().unwrap())
        .filter(|block| block["type"] == "tool_use")
        .count();
    assert_eq!(uses, 1);

    history.push(text("resumed answer"));
    let resumed = public(history.clone());
    assert_eq!(&resumed[..wire.len()], wire.as_slice());
    assert_valid(&resumed);

    let subscribed = subscription(history);
    assert_valid(&subscribed);
    assert_native(&subscribed);
    assert_eq!(subscribed[2]["content"][1]["name"], "mcp_Lookup");
    assert_eq!(subscribed[2]["content"][0]["signature"], "sig_call_2");
}

#[test]
fn effort_only_directives_are_placed_apart_from_content_rules() {
    let directive = public(vec![
        Message::user("u1"),
        text("a1"),
        effort("high"),
        Message::user("u2"),
    ]);
    assert_valid(&directive);
    assert_eq!(
        shape(&directive),
        [
            "user[text]",
            "assistant[text]",
            "system[]+output_config",
            "user[text]"
        ]
    );

    let after_assistant = public(vec![
        Message::user("u1"),
        text("a1"),
        effort("high"),
        Message::system("state"),
    ]);
    assert_valid(&after_assistant);
    assert_eq!(
        shape(&after_assistant),
        [
            "user[text]",
            "assistant[text]",
            "system[]+output_config",
            "user[text]"
        ]
    );

    let stranded = public(vec![
        Message::user("u1"),
        Message::system("state"),
        effort("low"),
        Message::user("u2"),
    ]);
    assert_valid(&stranded);
    assert_native(&stranded);
    assert_eq!(
        shape(&stranded),
        [
            "user[text]",
            "system[]+output_config",
            "user[text]",
            "system[text]"
        ]
    );
    assert_eq!(stranded[1]["output_config"]["effort"], "low");

    let grouped = public(vec![
        Message::user("u1"),
        effort("low"),
        Message::system("state"),
    ]);
    assert_valid(&grouped);
    assert_eq!(
        shape(&grouped),
        ["user[text]", "system[]+output_config", "system[text]"]
    );
}

#[test]
fn adjacent_and_repeated_updates_are_judged_as_one_group() {
    let ended = public(vec![
        Message::user("u1"),
        Message::system("state 1"),
        Message::system("state 2"),
    ]);
    assert_valid(&ended);
    assert_eq!(
        shape(&ended),
        ["user[text]", "system[text]", "system[text]"]
    );

    let stranded = public(vec![
        Message::user("u1"),
        Message::system("state 1"),
        Message::system("state 2"),
        Message::user("u2"),
    ]);
    assert_valid(&stranded);
    assert_native(&stranded);
    assert_eq!(
        shape(&stranded),
        ["user[text,text]", "system[text]", "system[text]"]
    );
    assert_eq!(system_texts(&stranded), ["state 1", "state 2"]);

    let after_assistant = vec![
        Message::user("u1"),
        text("a1"),
        Message::system("state 1"),
        Message::system("state 2"),
    ];
    let wire = public(after_assistant.clone());
    assert_valid(&wire);
    assert_eq!(
        shape(&wire),
        [
            "user[text]",
            "assistant[text]",
            "user[text]",
            "system[text]"
        ]
    );
    let mut answered = after_assistant;
    answered.push(text("a2"));
    let answered = public(answered);
    assert_eq!(&answered[..wire.len()], wire.as_slice());
}

#[test]
fn updates_after_an_assistant_turn_keep_their_sent_wrapped_form() {
    let wire = public(vec![
        Message::user("u1"),
        text("a1"),
        Message::system("state <b>"),
        Message::user("u2"),
        text("a2"),
    ]);
    assert_valid(&wire);
    assert_eq!(
        wire[2],
        serde_json::json!({"role": "user", "content": [
            {"type": "text", "text": "<system-update>\nstate &lt;b&gt;\n</system-update>"},
            {"type": "text", "text": "u2"}
        ]})
    );
}

#[test]
fn system_updates_after_server_tools_stay_wrapped() {
    for with_result in [true, false] {
        let wire = public(vec![
            Message::user("u1"),
            server_round(with_result),
            Message::system("state"),
        ]);
        assert_valid(&wire);
        assert_eq!(wire.last().unwrap()["role"], "user", "{:?}", shape(&wire));
    }
}

#[test]
fn moved_and_wrapped_updates_keep_their_cache_boundaries() {
    let moved = lowered(vec![
        Message::user("u1"),
        cached_system("state"),
        Message::user("TeamView update"),
    ]);
    assert_eq!(shape(&moved), ["user[text,text]", "system[text]"]);
    assert_eq!(moved[1]["content"][0]["cache_control"]["type"], "ephemeral");
    assert!(
        moved[0]["content"]
            .as_array()
            .unwrap()
            .iter()
            .all(|block| block.get("cache_control").is_none())
    );

    let wrapped = lowered(vec![
        Message::user("u1"),
        text("a1"),
        cached_system("state"),
    ]);
    assert_eq!(wrapped[2]["role"], "user");
    assert_eq!(
        wrapped[2]["content"][0]["cache_control"]["type"],
        "ephemeral"
    );
}

#[test]
fn subscription_transport_keeps_valid_placement_and_effort_directives() {
    let mut history = vec![Message::user("u1")];
    history.extend(tool_round("call_1"));
    history.push(Message::system("Session state"));
    history.push(Message::user("TeamView update"));
    let wire = subscription(history);
    assert_valid(&wire);
    assert_native(&wire);
    assert_eq!(wire[1]["content"][1]["name"], "mcp_Lookup");

    let wire = subscription(vec![
        Message::user("u1"),
        text("a1"),
        effort("high"),
        Message::user("u2"),
        Message::assistant(vec![Part::ToolCall(ToolCall {
            id: "orphan".into(),
            name: "lookup".into(),
            input: parse_json("{}").unwrap(),
            provider_executed: None,
            provider_metadata: None,
        })]),
    ]);
    assert_eq!(
        shape(&wire),
        [
            "user[text]",
            "assistant[text]",
            "system[]+output_config",
            "user[text]"
        ]
    );
    assert_eq!(wire[2]["output_config"]["effort"], "high");
}

#[test]
fn subscription_pair_repair_keeps_updates_it_strands_valid() {
    let orphan = || {
        Message::assistant(vec![Part::ToolCall(ToolCall {
            id: "orphan".into(),
            name: "lookup".into(),
            input: parse_json("{}").unwrap(),
            provider_executed: None,
            provider_metadata: None,
        })])
    };
    let mut history = vec![Message::user("u1")];
    history.extend(tool_round("call_1"));
    history.push(Message::system("Session state"));
    history.push(orphan());
    history.push(Message::user("next prompt"));
    assert_eq!(
        shape(&public(history.clone()))[3..],
        ["system[text]", "assistant[tool_use]", "user[text]"]
    );
    let wire = subscription(history);
    assert_valid(&wire);
    assert_native(&wire);
    assert_eq!(
        shape(&wire),
        [
            "user[text]",
            "assistant[thinking,tool_use]",
            "user[tool_result]",
            "user[text]",
            "system[text]"
        ]
    );
    assert_eq!(wire[1]["content"][0]["signature"], "sig_call_1");
    assert_eq!(system_texts(&wire), ["Session state"]);

    let mut history = vec![Message::user("u1")];
    history.extend(tool_round("call_2"));
    history.push(Message::system("Session state"));
    history.push(effort("low"));
    history.push(orphan());
    let wire = subscription(history);
    assert_valid(&wire);
    assert_eq!(
        shape(&wire)[2..],
        [
            "user[tool_result]",
            "system[text]",
            "system[]+output_config"
        ]
    );

    let ghost = Message::new(
        Role::Tool,
        vec![Part::ToolResult(ToolResult {
            id: "ghost".into(),
            name: "lookup".into(),
            result: ToolResultValue::Text(parse_json(r#""late""#).unwrap()),
            cache: None,
            provider_executed: None,
            provider_metadata: None,
            output: None,
        })],
    );
    let wire = subscription(vec![
        Message::user("u1"),
        text("a1"),
        ghost,
        Message::system("Session state"),
        text("a2"),
    ]);
    assert_valid(&wire);
    assert_eq!(
        shape(&wire),
        [
            "user[text]",
            "assistant[text]",
            "user[text]",
            "assistant[text]"
        ]
    );
    assert_eq!(
        wire[2]["content"][0]["text"],
        "<system-update>\nSession state\n</system-update>"
    );
}

#[test]
fn auto_cache_places_rolling_breakpoints_on_moved_system_updates() {
    let prepare = |messages: Vec<Message>| {
        let route = Route::anthropic();
        let mut req = Request::new(route.model(MODEL));
        req.cache = Policy::Auto;
        req.messages = messages;
        let body: Value =
            serde_json::from_str(&req.model.route.prepare(&req).unwrap().encoded_body).unwrap();
        body["messages"].as_array().unwrap().clone()
    };
    let marked = |messages: &[Value]| -> Vec<usize> {
        messages
            .iter()
            .enumerate()
            .filter_map(|(index, message)| {
                message["content"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|block| block.get("cache_control").is_some())
                    .then_some(index)
            })
            .collect()
    };
    let mut recall = Message::user("Recall hit");
    recall.volatile = true;
    let mut turn1 = vec![
        Message::user("Prompt"),
        Message::system("Session state"),
        recall,
    ];
    let w1 = prepare(turn1.clone());
    assert_valid(&w1);
    assert_eq!(shape(&w1), ["user[text]", "user[text]", "system[text]"]);
    assert_eq!(marked(&w1), vec![0, 2]);

    turn1.extend(tool_round("call_1"));
    turn1.push(Message::system("Updated guidance"));
    turn1.push(Message::user("Subagent notice"));
    turn1.push(Message::system("Todo update"));
    turn1.push(Message::user("TeamView"));
    let w2 = prepare(turn1);
    assert_valid(&w2);
    assert_eq!(
        shape(&w2),
        [
            "user[text]",
            "user[text]",
            "system[text]",
            "assistant[thinking,tool_use]",
            "user[tool_result,text,text]",
            "system[text]",
            "system[text]"
        ]
    );
    assert_eq!(marked(&w2), vec![2, 6]);
}

#[test]
fn input_and_output_limit_never_exceed_the_window_together() {
    const THINKING: &str = r#"{"anthropic":{"thinking":{"type":"enabled","budgetTokens":32000}}}"#;
    const ADAPTIVE: &str = r#"{"anthropic":{"thinking":{"type":"adaptive","budgetTokens":32000}}}"#;
    let sized = |limit: Option<f64>, window: Option<f64>| {
        let mut request = request(vec![Message::user("Question")]);
        request.model.defaults.output_limit = limit;
        request.model.defaults.context_limit = window;
        request
    };
    let sent = |mut request: Request, input: i64| {
        request.fit_output(input).ok()?;
        let prepared = request.model.route.prepare(&request).unwrap();
        let wire: Value = serde_json::from_str(&prepared.encoded_body).unwrap();
        wire["max_tokens"].as_f64()
    };
    let large = || sized(Some(64_000.0), Some(200_000.0));
    assert_eq!(sent(large(), 100_000), Some(64_000.0));
    assert_eq!(sent(large(), 180_000), Some(20_000.0));
    assert_eq!(sent(large(), 199_999), Some(1.0));
    assert_eq!(sent(large(), 200_000), None);
    assert_eq!(sent(sized(None, Some(200_000.0)), 10), Some(4_096.0));
    assert_eq!(sent(sized(Some(64_000.0), None), 180_000), Some(64_000.0));

    let options = |place: usize, options: &str| {
        let mut request = large();
        let options = Some(parse_json(options).unwrap());
        match place {
            0 => {
                std::sync::Arc::make_mut(&mut request.model.route)
                    .defaults
                    .provider_options = options
            }
            1 => request.model.defaults.provider_options = options,
            _ => request.provider_options = options,
        }
        request
    };
    for place in 0..3 {
        assert_eq!(options(place, THINKING).most_input_tokens(), Some(167_999));
        assert_eq!(options(place, ADAPTIVE).most_input_tokens(), Some(199_999));
        assert!(options(place, THINKING).fit_output(167_999).is_ok());
        let failure = options(place, THINKING).fit_output(168_000).unwrap_err();
        assert!(failure.context_overflow);
        assert!(failure.message.contains("lower thinking level"));
    }
    let mut disabled = options(1, THINKING);
    disabled.provider_options =
        Some(parse_json(r#"{"anthropic":{"thinking":{"type":"disabled"}}}"#).unwrap());
    assert_eq!(disabled.most_input_tokens(), Some(199_999));

    let mut fixed = large();
    fixed.http.body = Some(parse_json(r#"{"max_tokens":50000}"#).unwrap());
    assert!(fixed.fit_output(150_000).is_ok());
    assert!(fixed.fit_output(150_001).is_err());

    let refused = |request: &Request| {
        let failure = request.fitted_output_tokens(10).unwrap_err();
        assert!(!failure.context_overflow);
        failure
            .message
            .contains("must be larger than the thinking budget of 32000")
    };
    for window in [Some(200_000.0), None] {
        for (tokens, fits) in [(20_000, false), (32_000, false), (32_001, true)] {
            let mut body = options(1, THINKING);
            body.model.defaults.context_limit = window;
            body.http.body = Some(parse_json(&format!(r#"{{"max_tokens":{tokens}}}"#)).unwrap());
            let mut model = options(1, THINKING);
            model.model.defaults.context_limit = window;
            model.model.defaults.output_limit = Some(f64::from(tokens));
            let mut asked = options(1, THINKING);
            asked.model.defaults.context_limit = window;
            asked.generation.max_tokens = Some(f64::from(tokens));
            for request in [body, model, asked] {
                match fits {
                    true => assert!(request.fitted_output_tokens(10).is_ok()),
                    false => assert!(refused(&request), "{tokens} {window:?}"),
                }
            }
        }
        let mut unset = options(1, THINKING);
        unset.model.defaults.context_limit = window;
        unset.model.defaults.output_limit = None;
        assert!(refused(&unset));
    }
    let mut equal = options(1, THINKING);
    equal.http.body = Some(parse_json(r#"{"max_tokens":32001}"#).unwrap());
    assert!(equal.fit_output(167_999).is_ok());
    assert!(equal.fit_output(168_000).unwrap_err().context_overflow);
}
