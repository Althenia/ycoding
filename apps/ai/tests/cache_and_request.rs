use ycoding_ai::{
    auth::{Auth, Credential, ProviderAuth},
    cache::{self, Hint, Policy},
    llm::{
        Message, Part, Request, Role, TextPart, ToolCall, ToolChoice, ToolDefinition, ToolResult,
        ToolResultValue,
    },
    route::Route,
};
use ycoding_schema::{parse_json, stringify_json};

fn tool(name: &str) -> ToolDefinition {
    ToolDefinition {
        name: name.into(),
        description: "Lookup data".into(),
        input_schema: parse_json(r#"{"type":"object"}"#).unwrap(),
        output_schema: None,
        cache: None,
        metadata: None,
        native: None,
    }
}
fn result(id: &str) -> Part {
    Part::ToolResult(ToolResult {
        id: id.into(),
        name: "lookup".into(),
        result: ToolResultValue::Text(parse_json(r#""result""#).unwrap()),
        cache: None,
        provider_executed: None,
        provider_metadata: None,
        output: None,
    })
}
fn markers(body: &ycoding_schema::JsonValue) -> usize {
    stringify_json(body).matches("cache_control").count()
}

#[test]
fn openai_fast_model_preserves_effort_and_other_model_ids() {
    for family in ["sol", "astra"] {
        let base = format!("gpt-6.2-{family}");
        for effort in ["low", "medium", "high", "xhigh", "max"] {
            let route = Route::openai_responses();
            let mut request = Request::new(route.model(format!("{base}-fast")));
            request.provider_options = Some(
                parse_json(&format!(r#"{{"openai":{{"reasoningEffort":"{effort}"}}}}"#)).unwrap(),
            );
            let body = route.prepare(&request).unwrap().encoded_body;
            assert!(body.contains(&format!("\"model\":\"{base}\"")), "{body}");
            assert!(body.contains("\"service_tier\":\"priority\""), "{body}");
            assert!(body.contains(&format!("\"effort\":\"{effort}\"")), "{body}");
        }
        for suffix in ["", "-pro", "-ultrafast"] {
            let route = Route::openai_responses();
            let id = format!("{base}{suffix}");
            let body = route
                .prepare(&Request::new(route.model(id.clone())))
                .unwrap()
                .encoded_body;
            assert!(body.contains(&format!("\"model\":\"{id}\"")), "{body}");
            assert!(!body.contains("\"service_tier\":\"priority\""), "{body}");
        }
    }
    for id in ["other-fast", "gpt-6.2-other-fast", "gpt-6.2-sol-pro-fast"] {
        let route = Route::openai_responses();
        let body = route
            .prepare(&Request::new(route.model(id)))
            .unwrap()
            .encoded_body;
        assert!(body.contains(&format!("\"model\":\"{id}\"")), "{body}");
        assert!(!body.contains("\"service_tier\":\"priority\""), "{body}");
    }
    let mut route = Route::openai_responses();
    route.id = "openai-codex-responses".into();
    let mut request = Request::new(route.model("gpt-6.1-terra-fast"));
    request.provider_options = Some(parse_json(r#"{"openai":{"serviceTier":"flex"}}"#).unwrap());
    let body = route.prepare(&request).unwrap().encoded_body;
    assert!(body.contains("\"model\":\"gpt-6.1-terra\""), "{body}");
    assert!(body.contains("\"service_tier\":\"flex\""), "{body}");
    let mut route = Route::openai_responses();
    route.id = "openai-compatible-responses".into();
    let body = route
        .prepare(&Request::new(route.model("gpt-6.2-sol-fast")))
        .unwrap()
        .encoded_body;
    assert!(body.contains("\"model\":\"gpt-6.2-sol-fast\""), "{body}");
    assert!(!body.contains("\"service_tier\":\"priority\""), "{body}");
}

#[test]
fn gpt_62_responses_effort_updates_respect_mode_and_provider() {
    for family in ["sol", "astra"] {
        let base = format!("gpt-6.2-{family}");
        assert_eq!(ycoding_ai::effort::default_effort(&base), None);
        assert_eq!(
            ycoding_ai::effort::default_effort(&format!("{base}-fast")),
            None
        );
        for suffix in ["", "-fast"] {
            for next in ["low", "medium", "high", "xhigh", "max"] {
                let route = Route::openai_responses();
                let mut request = Request::new(route.model(format!("{base}{suffix}")));
                request.provider_options =
                    Some(parse_json(r#"{"openai":{"reasoningEffort":"low"}}"#).unwrap());
                let mut update = Message::new(Role::System, vec![]);
                update.native = Some(
                    parse_json(&format!(r#"{{"openai":{{"reasoningEffort":"{next}"}}}}"#)).unwrap(),
                );
                request.messages = vec![Message::user("first"), update, Message::user("second")];
                let body = route.prepare(&request).unwrap().encoded_body;
                assert!(
                    body.contains(&format!(
                        r#""type":"configuration_update","reasoning":{{"effort":"{next}"}}"#
                    )),
                    "{body}"
                );
                assert!(body.contains(r#""reasoning":{"effort":"low""#), "{body}");
                assert!(!body.contains("context_management"), "{body}");
            }
        }
        let route = Route::openai_responses();
        let mut request = Request::new(route.model(base));
        let mut update = Message::new(Role::System, vec![]);
        update.native = Some(parse_json(r#"{"openai":{"reasoningEffort":"high"}}"#).unwrap());
        request.messages = vec![Message::user("first"), update, Message::user("second")];
        request.http.body = Some(parse_json(r#"{"service_tier":"ultrafast"}"#).unwrap());
        assert!(
            route
                .prepare(&request)
                .unwrap()
                .encoded_body
                .contains("configuration_update")
        );
        request.http.body = Some(parse_json(r#"{"reasoning":{"mode":"pro"}}"#).unwrap());
        assert!(route.prepare(&request).is_err());
        request.http.body = None;
        request.model = ycoding_ai::providers::openrouter(
            format!("openai/gpt-6.2-{family}"),
            ycoding_ai::providers::OpenRouterConfig {
                common: ycoding_ai::providers::Config::new(Auth::None),
                reasoning: None,
            },
        );
        assert!(request.model.route.prepare(&request).is_err());
    }
}

#[test]
fn cache_direct_compatible_auto_manual_cap_and_order() {
    let mut request = Request::new(Route::anthropic().model("claude-sonnet-4-5"));
    request.tools = vec![tool("lookup")];
    request.system = vec!["fixed".into()];
    request.messages = vec![
        Message::user("start"),
        Message::assistant(vec![Part::Text("answer".into())]),
        Message::new(Role::Tool, vec![result("call")]),
        Message::user("next"),
    ];
    let mut volatile = Message::user("volatile");
    volatile.volatile = true;
    request.messages.push(volatile);
    let direct = request.model.route.prepare(&request).unwrap();
    assert_eq!(markers(&direct.body), 4);
    assert_eq!(direct.encoded_body.matches("\"ttl\":\"1h\"").count(), 2);
    assert!(
        direct
            .encoded_body
            .contains(r#"{"type":"text","text":"volatile"}"#)
    );
    let compatible = Route::anthropic_compatible(
        "https://fixture.invalid/v1",
        None,
        ProviderAuth::ApiKey(Credential::value("fixture")),
    )
    .unwrap();
    request.model = compatible.model("claude-sonnet-4-5");
    assert_eq!(compatible.prepare(&request).unwrap().body, direct.body);
    request.cache = Policy::None;
    assert_eq!(markers(&compatible.prepare(&request).unwrap().body), 0);
    for part in &mut request.system {
        part.cache = Some(Hint::ephemeral(Some(3600.0)));
    }
    for tool in &mut request.tools {
        tool.cache = Some(Hint::ephemeral(None));
    }
    request.messages[0].content.push(Part::Text(TextPart {
        cache: Some(Hint::ephemeral(None)),
        .."manual".into()
    }));
    assert_eq!(markers(&compatible.prepare(&request).unwrap().body), 3);
    request.tools = (0..5)
        .map(|index| {
            let mut tool = tool(&format!("t{index}"));
            tool.cache = Some(Hint::ephemeral(None));
            tool
        })
        .collect();
    assert_eq!(markers(&compatible.prepare(&request).unwrap().body), 4);
    assert!(
        !compatible
            .prepare(&request)
            .unwrap()
            .encoded_body
            .contains("\"ttl\":\"1h\"")
    );
}

#[test]
fn cache_manual_budget_and_ttl_conflicts() {
    let mut request = Request::new(Route::anthropic().model("claude-opus-4-8"));
    request.tools = vec![tool("lookup")];
    request.tools[0].cache = Some(Hint::ephemeral(None));
    request.system = vec!["prefix".into()];
    request.messages = vec![Message::user("tail")];
    let body = request.model.route.prepare(&request).unwrap().encoded_body;
    assert!(!body.contains("\"ttl\":\"1h\""));
    assert_eq!(body.matches("cache_control").count(), 2);
    request.tools[0].cache = Some(Hint::ephemeral(Some(3600.0)));
    request.cache = Policy::Explicit {
        tools: true,
        system: true,
        messages: Some(cache::MessageStrategy::LatestUser),
        ttl_seconds: Some(3600.0),
    };
    let body = request.model.route.prepare(&request).unwrap().encoded_body;
    assert_eq!(body.matches("\"ttl\":\"1h\"").count(), 3);
}

#[test]
fn profiles_model_gating_and_defaults() {
    for (model, min) in [
        ("anthropic/claude-opus-4.8", 1024),
        ("us.anthropic.claude-opus-4-7-v2:0", 2048),
        ("claude-haiku-4-5-20251001", 4096),
        ("anthropic--claude-opus-5", 512),
        ("claude-sonnet-5-5", 512),
        ("claude-haiku-5-5", 512),
        ("claude-sonnet-5.5", 512),
        ("claude-haiku-5.5", 512),
        ("claude-4-sonnet", 1024),
    ] {
        assert_eq!(
            cache::profile(model).unwrap(),
            cache::Profile {
                minimum_tokens: min,
                extended_ttl: true
            }
        );
    }
    assert!(cache::profile("unknown").is_none());
    assert!(!cache::profile("llama-4-maverick").unwrap().extended_ttl);
    for (model, minimum) in [
        ("google/gemini-2.5-pro", 4096),
        ("google/gemini-2.5-flash", 1024),
        ("google/gemini-3-pro", 4096),
        ("google/gemini-3-flash", 1024),
    ] {
        let mut request = Request::new(ycoding_ai::providers::openrouter(
            model,
            ycoding_ai::providers::OpenRouterConfig {
                common: ycoding_ai::providers::Config::new(Auth::None),
                reasoning: None,
            },
        ));
        request.system = vec!["fixed".into()];
        request.messages = vec![Message::user("tail")];
        assert_eq!(
            cache::profile(model),
            Some(cache::Profile {
                minimum_tokens: minimum,
                extended_ttl: false,
            })
        );
        assert!(
            !request
                .model
                .route
                .prepare(&request)
                .unwrap()
                .encoded_body
                .contains("\"ttl\":\"1h\"")
        );
    }
    for (model, adaptive, native) in [
        ("claude-opus-5", true, true),
        ("claude-fable-5-1", true, true),
        ("claude-sonnet-5", true, false),
        ("claude-opus-4-8", false, true),
        ("claude-opus-4-7", false, false),
        ("not-claude-opus-5-preview", false, false),
    ] {
        let mut route = Route::anthropic();
        route.defaults.output_limit = Some(100.0);
        route.defaults.generation.temperature = Some(0.5);
        let mut request = Request::new(route.model(model));
        request.model.defaults.output_limit = Some(200.0);
        request.generation.max_tokens = Some(300.0);
        let capabilities = cache::anthropic_capabilities(&request.model.id);
        assert_eq!(capabilities.mid_conversation_system, native);
        let body = route.prepare(&request).unwrap().encoded_body;
        assert_eq!(
            body.contains("\"thinking\":{\"type\":\"adaptive\"}"),
            adaptive
        );
        assert!(body.contains("\"max_tokens\":300"));
        assert_eq!(
            body.contains("temperature"),
            !capabilities.default_only_sampling
        );
    }
    let route = Route::anthropic();
    let mut request = Request::new(route.model("claude-fable-5"));
    request.provider_options =
        Some(parse_json(r#"{"anthropic":{"thinking":{"type":"disabled"}}}"#).unwrap());
    assert!(route.prepare(&request).is_err());
    request.model = route.model("claude-opus-5");
    request.provider_options = Some(
        parse_json(r#"{"anthropic":{"thinking":{"type":"enabled","budgetTokens":1024}}}"#).unwrap(),
    );
    assert!(route.prepare(&request).is_err());
    request.provider_options = Some(
        parse_json(r#"{"anthropic":{"thinking":{"type":"disabled"},"effort":"max"}}"#).unwrap(),
    );
    assert!(route.prepare(&request).is_err());
    request.provider_options = Some(
        parse_json(r#"{"anthropic":{"thinking":{"type":"disabled"},"effort":"high"}}"#).unwrap(),
    );
    assert!(route.prepare(&request).is_ok());
}

#[test]
fn chronological_system_updates_and_local_tool_fence() {
    let route = Route::anthropic();
    let mut request = Request::new(route.model("claude-opus-4-8"));
    request.cache = Policy::None;
    request.messages = vec![
        Message::user("user"),
        Message::system("<&>"),
        Message::assistant(Vec::new()),
    ];
    assert!(
        route
            .prepare(&request)
            .unwrap()
            .encoded_body
            .contains(r#"{"role":"system","content":[{"type":"text","text":"<&>"}]}"#)
    );
    request.model = route.model("claude-sonnet-4-5");
    assert!(
        route
            .prepare(&request)
            .unwrap()
            .encoded_body
            .contains("<system-update>\\n&lt;&amp;&gt;\\n</system-update>")
    );
    request.messages = vec![
        Message::assistant(vec![Part::ToolCall(ToolCall {
            id: "call".into(),
            name: "lookup".into(),
            input: parse_json("{}").unwrap(),
            provider_executed: None,
            provider_metadata: None,
        })]),
        Message::system("update"),
        Message::new(Role::Tool, vec![result("call")]),
    ];
    assert!(
        route
            .prepare(&request)
            .unwrap_err()
            .message
            .contains("cannot split")
    );
}

#[test]
fn anthropic_none_keeps_tool_definitions_and_cache_breakpoints() {
    let route = Route::anthropic();
    let mut request = Request::new(route.model("claude-opus-5"));
    request.tools = vec![tool("lookup")];
    request.messages = vec![Message::user("Hello")];
    let ordinary: serde_json::Value =
        serde_json::from_str(&route.prepare(&request).unwrap().encoded_body).unwrap();
    request.tool_choice = Some(ToolChoice::None);
    let disabled: serde_json::Value =
        serde_json::from_str(&route.prepare(&request).unwrap().encoded_body).unwrap();
    assert_eq!(ordinary["tools"], disabled["tools"]);
    assert_eq!(ordinary["system"], disabled["system"]);
    assert_eq!(disabled["tool_choice"], serde_json::json!({"type":"none"}));
    request.tools.clear();
    let empty: serde_json::Value =
        serde_json::from_str(&route.prepare(&request).unwrap().encoded_body).unwrap();
    assert!(empty.get("tools").is_none());
    assert!(empty.get("tool_choice").is_none());
}

#[test]
fn tool_choice_schema_projection_and_overlays() {
    let mut route = Route::anthropic();
    route.auth = Auth::header("x-api-key", Credential::value("test-secret"));
    let mut request = Request::new(route.model("claude-opus-5"));
    request.cache = Policy::None;
    request.tools = vec![tool("lookup")];
    request.tool_choice = Some(ToolChoice::Required);
    request.tools[0].input_schema=parse_json(r#"{"anyOf":[{"type":"object","properties":{"action":{"const":"read"},"path":{"type":"string"}},"required":["action","path"]},{"type":"object","properties":{"action":{"const":"write"},"text":{"type":"string"}},"required":["action","text"]}]}"#).unwrap();
    let prepared = route.prepare(&request).unwrap();
    let body = stringify_json(&prepared.body);
    assert!(body.contains("\"$ref\":\"#/$defs/__ycoding_root\""));
    assert!(body.contains("\"tool_choice\":{\"type\":\"any\"}"));
    request.http.body =
        Some(parse_json(r#"{"metadata":{"user_id":"u"},"custom":{"a":2}}"#).unwrap());
    route.defaults.http.body = Some(parse_json(r#"{"custom":{"b":1}}"#).unwrap());
    request.model = route.model("claude-opus-5");
    let prepared = route.prepare(&request).unwrap();
    assert!(prepared.encoded_body.contains(r#""custom":{"b":1,"a":2}"#));
    assert!(!stringify_json(&prepared.body).contains("custom"));
    request.http.body = Some(parse_json(r#"{"messages":[]}"#).unwrap());
    assert!(route.prepare(&request).is_err());
    request.http.body = None;
    request.tool_choice = Some(ToolChoice::None);
    let disabled = route.prepare(&request).unwrap().encoded_body;
    assert!(disabled.contains("\"tools\""));
    assert!(disabled.contains("\"tool_choice\":{\"type\":\"none\"}"));
    request.tool_choice = Some(ToolChoice::Tool("".into()));
    assert!(route.prepare(&request).is_err());
    let debug = format!("{prepared:?} {:?}", route.auth);
    assert!(!debug.contains("test-secret"));
}

#[test]
fn media_content_and_user_merge() {
    use ycoding_ai::llm::{Media, MediaData};
    let route = Route::anthropic();
    let mut request = Request::new(route.model("claude-sonnet-4-5"));
    request.cache = Policy::None;
    request.messages = vec![
        Message::user("a"),
        Message::user("b"),
        Message::new(
            Role::User,
            vec![Part::Media(Media {
                mime: "image/png".into(),
                data: MediaData::Bytes(vec![1, 2, 3]),
                filename: None,
            })],
        ),
    ];
    let body = route.prepare(&request).unwrap().encoded_body;
    assert_eq!(body.matches("\"role\":\"user\"").count(), 1);
    assert!(body.contains(r#""data":"AQID""#));
    request.messages[2].content = vec![Part::Media(Media {
        mime: "image/png".into(),
        data: MediaData::Encoded("AB==".into()),
        filename: Some("fixture.png".into()),
    })];
    let body = route.prepare(&request).unwrap().encoded_body;
    assert!(body.contains("fixture.png"));
    assert!(body.contains("canonical base64"));
    request.messages[2].content = vec![Part::Media(Media {
        mime: "application/pdf".into(),
        data: MediaData::Encoded("AQID".into()),
        filename: None,
    })];
    assert!(
        route
            .prepare(&request)
            .unwrap()
            .encoded_body
            .contains("omitted")
    );
}

#[test]
fn gpt_cache_gate_and_explicit_volatility_are_model_namespaced() {
    assert!(cache::supports_prompt_cache_breakpoints(
        "openai-responses",
        "openai/gpt-5.6"
    ));
    assert!(cache::supports_prompt_cache_breakpoints(
        "openai-responses",
        "gpt-daybreak-blue-latest"
    ));
    assert!(!cache::supports_prompt_cache_breakpoints(
        "openai-responses",
        "not-gpt-5.6"
    ));
    assert!(!cache::supports_prompt_cache_breakpoints(
        "custom-route",
        "gpt-5.6"
    ));
    assert!(!cache::supports_prompt_cache_breakpoints(
        "openai-chat",
        "gpt-5.5"
    ));
    let mut route = Route::anthropic();
    route.id = "openai-responses".into();
    let mut request = Request::new(route.model("gpt-5.6"));
    request.provider_options = Some(
        parse_json(r#"{"openai":{"promptCacheOptions":{"mode":"implicit","ttl":"30m"}}}"#).unwrap(),
    );
    request.system = vec!["fixed".into()];
    request.messages = (0..70)
        .map(|index| Message::user(format!("m{index}")))
        .collect();
    request.cache = Policy::Explicit {
        tools: true,
        system: true,
        messages: Some(cache::MessageStrategy::Tail(50)),
        ttl_seconds: None,
    };
    cache::apply(&mut request);
    assert_eq!(
        request
            .messages
            .iter()
            .flat_map(|message| message.content.iter())
            .filter(|part| part.cache().is_some())
            .count(),
        48
    );
    assert!(request.messages[0].content[0].cache().is_some());
    assert!(request.messages[1].content[0].cache().is_some());
    assert!(request.messages[20].content[0].cache().is_none());
    let mut volatile = Message::user("volatile");
    volatile.volatile = true;
    request.messages.push(volatile);
    request.cache = Policy::Auto;
    cache::apply(&mut request);
    assert!(
        stringify_json(request.provider_options.as_ref().unwrap()).contains(r#""mode":"explicit""#)
    );
    assert!(
        request.messages.last().unwrap().content[0]
            .cache()
            .is_none()
    );
}

fn gpt_request(mut route: Route, base_url: Option<&str>, messages: usize, mode: &str) -> Request {
    if let Some(base_url) = base_url {
        route.endpoint.base_url = base_url.into();
    }
    let mut request = Request::new(route.model("gpt-5.6"));
    request.provider_options = Some(
        parse_json(&format!(
            r#"{{"openai":{{"promptCacheOptions":{{"mode":"{mode}","ttl":"30m"}}}}}}"#
        ))
        .unwrap(),
    );
    request.system = vec!["fixed".into()];
    request.messages = (0..messages)
        .map(|index| Message::user(format!("m{index}")))
        .collect();
    request.cache = Policy::Explicit {
        tools: false,
        system: true,
        messages: Some(cache::MessageStrategy::Tail(cache::UNBOUNDED_TAIL)),
        ttl_seconds: None,
    };
    request
}

fn marked(request: &Request) -> Vec<usize> {
    request
        .messages
        .iter()
        .enumerate()
        .filter(|(_, message)| message.content.iter().any(|part| part.cache().is_some()))
        .map(|(index, _)| index)
        .collect()
}

#[test]
fn public_openai_responses_endpoint_marks_every_candidate_without_prefix_reserve() {
    for route in [
        Route::openai_responses(),
        Route::openai_responses_websocket(),
    ] {
        for mode in ["implicit", "explicit"] {
            let mut request = gpt_request(route.clone(), None, 70, mode);
            cache::apply(&mut request);
            assert_eq!(marked(&request), (0..70).collect::<Vec<_>>());
            assert!(request.system[0].cache.is_some());
        }
    }
}

#[test]
fn public_responses_keeps_early_wire_breakpoints_when_recall_changes() {
    let route = Route::openai_responses();
    let mut request = gpt_request(route.clone(), None, 70, "implicit");
    request.tools.push(tool("lookup"));
    let wire = |request: &Request| -> serde_json::Value {
        serde_json::from_str(&route.prepare(request).unwrap().encoded_body).unwrap()
    };
    let mut recall = Message::user("First repository reference");
    recall.volatile = true;
    request.messages.push(recall);
    let first = wire(&request);
    request.messages.pop();
    request.messages.extend([
        Message::assistant(vec![Part::Text("First answer".into())]),
        Message::user("Next question"),
    ]);
    let mut recall = Message::user("Second repository reference");
    recall.volatile = true;
    request.messages.push(recall);
    let second = wire(&request);
    let prior = first["input"].as_array().unwrap();
    assert_eq!(prior.len(), 72);
    assert_eq!(&second["input"].as_array().unwrap()[..71], &prior[..71]);
    assert!(prior[70].to_string().contains("prompt_cache_breakpoint"));
    assert!(!prior[71].to_string().contains("prompt_cache_breakpoint"));
    assert_eq!(first["tools"], second["tools"]);
    assert_eq!(second["prompt_cache_options"]["mode"], "explicit");
}

#[test]
fn volatile_system_text_stays_after_the_encoded_cache_prefix_on_kept_routes() {
    use ycoding_ai::providers;

    let config = providers::Config::new(Auth::bearer(Credential::value("fixture")));
    let routes = [
        (Route::openai_responses().model("gpt-5.5"), "input"),
        (Route::openai_responses().model("gpt-6-luna"), "input"),
        (Route::anthropic().model("claude-sonnet-4-5"), "messages"),
        (
            providers::openrouter(
                "openai/gpt-6-luna",
                providers::OpenRouterConfig {
                    common: config.clone(),
                    reasoning: None,
                },
            ),
            "input",
        ),
        (
            providers::compatible(
                "fixture-model",
                ycoding_schema::provider::Id("custom-fixture".into()),
                providers::Config {
                    base_url: Some("https://fixture.invalid/v1".into()),
                    ..config
                },
                providers::Api::Chat,
            )
            .unwrap(),
            "messages",
        ),
    ];
    for (model, field) in routes {
        let mut request = Request::new(model);
        request.system = vec!["Required startup instructions".into()];
        request.messages = vec![Message::user("Reusable task context")];
        let route = request.model.route.clone();
        let prepare = |request: &Request| {
            let prepared = route.prepare(request).unwrap();
            let body = serde_json::from_str::<serde_json::Value>(&prepared.encoded_body).unwrap();
            body[field].as_array().unwrap().clone()
        };
        let prefix = prepare(&request);
        for suffix in ["Current state: first", "Current state: changed"] {
            let mut observation = Message::system(suffix);
            observation.volatile = true;
            request.messages.truncate(1);
            request.messages.push(observation);
            let wire = prepare(&request);
            assert_eq!(wire.len(), prefix.len() + 1, "{}: {wire:?}", route.id);
            assert_eq!(&wire[..prefix.len()], &prefix, "{}", route.id);
            assert!(wire.last().unwrap().to_string().contains(suffix));
        }
    }
}

#[test]
fn direct_responses_stored_chain_contains_one_system_item_and_keeps_its_key() {
    use ycoding_ai::providers;

    for transport in [providers::Transport::Http, providers::Transport::WebSocket] {
        let mut request = Request::new(providers::openai(
            "gpt-6-luna",
            providers::OpenAIConfig {
                common: providers::Config::new(Auth::bearer(Credential::value("fixture"))),
                organization: None,
                project: None,
                transport,
            },
        ));
        request.system = vec!["Required startup instructions".into()];
        request.messages = vec![Message::user("First turn")];
        request.tools = vec![tool("lookup")];
        request.provider_options = Some(parse_json(r#"{"openai":{"store":true,"promptCacheKey":"session-fixture","promptCacheOptions":{"mode":"implicit","ttl":"30m"},"instructions":"Keep answers brief"}}"#).unwrap());
        let shape = |request: &Request| {
            let wire = request.model.route.prepare(request).unwrap();
            assert_eq!(wire.url.host_str(), Some("api.openai.com"));
            assert_eq!(wire.headers["authorization"], "Bearer fixture");
            serde_json::from_str::<serde_json::Value>(&wire.encoded_body).unwrap()
        };
        let first = shape(&request);
        request
            .messages
            .push(Message::assistant(vec![Part::Text("Reply".into())]));
        request.messages.push(Message::user("Second turn"));
        request.provider_options = Some(parse_json(r#"{"openai":{"store":true,"previousResponseId":"resp_fixture","continuationInputStart":2,"promptCacheKey":"session-fixture","promptCacheOptions":{"mode":"implicit","ttl":"30m"},"instructions":"Keep answers brief"}}"#).unwrap());
        let second = shape(&request);
        assert_eq!(second["previous_response_id"], "resp_fixture");
        assert_eq!(first["input"][0]["role"], "system");
        assert_eq!(second["input"].as_array().unwrap().len(), 1);
        assert_eq!(second["input"][0]["content"][0]["text"], "Second turn");
        assert_eq!(second["prompt_cache_key"], first["prompt_cache_key"]);
        assert_eq!(
            second["prompt_cache_options"],
            first["prompt_cache_options"]
        );
        assert_eq!(second["tools"], first["tools"]);
        assert_eq!(second["instructions"], "Keep answers brief");
    }
}

#[test]
fn newer_gemini_cache_profiles_and_variants() {
    for id in [
        "gemini-3.1-pro",
        "gemini-3.1-pro-high",
        "gemini-3.8-flash",
        "gemini-3.8-flash-high",
        "gemini-4",
        "gemini-4-argon",
        "gemini-4-argon-low",
        "gemini-4-argon-medium",
        "gemini-4-argon-high",
    ] {
        assert_eq!(
            cache::profile(id),
            Some(cache::Profile {
                minimum_tokens: 4096,
                extended_ttl: false,
            }),
            "{id}"
        );
    }
    assert_eq!(
        cache::profile("gemini-3.1-flash"),
        Some(cache::Profile {
            minimum_tokens: 1024,
            extended_ttl: false,
        })
    );
}

fn system_update_request(route: Route, base_url: Option<&str>) -> Request {
    let mut request = gpt_request(route, base_url, 0, "explicit");
    request.messages = vec![
        Message::user("Inspect the repository instructions before changing code."),
        Message::system("Durable instruction update."),
    ];
    let mut volatile = Message::system("Pending your review: 1 item(s).");
    volatile.volatile = true;
    request.messages.push(volatile);
    request
}

#[test]
fn public_responses_marks_durable_system_updates_but_other_routes_do_not() {
    let mut request = system_update_request(Route::openai_responses(), None);
    cache::apply(&mut request);
    assert_eq!(marked(&request), vec![0, 1]);
    let mut request = system_update_request(
        Route::openai_responses(),
        Some("https://gateway.example/v1"),
    );
    cache::apply(&mut request);
    assert_eq!(marked(&request), vec![0]);
}

#[test]
fn responses_system_update_breakpoint_requires_a_supporting_route() {
    let hinted = |route: Route| {
        let mut request = Request::new(route.model("gpt-5.6"));
        request.cache = Policy::None;
        request.messages = vec![
            Message::user("Read the instructions."),
            Message::new(
                Role::System,
                vec![Part::Text(TextPart {
                    cache: Some(Hint::ephemeral(None)),
                    .."Durable instruction update.".into()
                })],
            ),
        ];
        request
    };
    let public = hinted(Route::openai_responses());
    let body = public.model.route.prepare(&public).unwrap().encoded_body;
    assert!(
        body.contains(
            r#"{"role":"system","content":[{"type":"input_text","text":"Durable instruction update.","prompt_cache_breakpoint":{"mode":"explicit"}}]}"#
        ),
        "{body}"
    );
    let mut codex = Route::openai_responses();
    codex.id = "openai-codex-responses".into();
    let codex = hinted(codex);
    let body = codex.model.route.prepare(&codex).unwrap().encoded_body;
    assert!(
        body.contains(
            r#"{"role":"system","content":[{"type":"input_text","text":"Durable instruction update."}]}"#
        ),
        "{body}"
    );
    assert!(!body.contains("prompt_cache_breakpoint"), "{body}");
}

#[test]
fn nonpublic_gpt_endpoints_and_providers_keep_the_fifty_candidate_bound() {
    let mut other_provider = Route::openai_responses();
    other_provider.provider = ycoding_schema::provider::Id("other".into());
    for (route, base_url) in [
        (
            Route::openai_responses(),
            Some("https://api.openai.test/v1"),
        ),
        (
            Route::openai_responses(),
            Some("https://api.openai.com/v1?proxy=1"),
        ),
        (Route::openai_responses(), Some("http://api.openai.com/v1")),
        (other_provider, None),
        (Route::openai_chat(), None),
    ] {
        let mut request = gpt_request(route, base_url, 60, "explicit");
        cache::apply(&mut request);
        let selected = marked(&request);
        assert_eq!(selected.len(), 49);
        assert_eq!(selected[..2], [0, 1]);
        assert!(!selected.contains(&2));
        assert_eq!(selected.last(), Some(&59));
    }
}

fn strip_cache_control(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Array(items) => items.iter_mut().for_each(strip_cache_control),
        serde_json::Value::Object(fields) => {
            fields.remove("cache_control");
            fields.values_mut().for_each(strip_cache_control);
        }
        _ => {}
    }
}

fn wire_messages(route: &Route, request: &Request) -> Vec<serde_json::Value> {
    let mut body: serde_json::Value =
        serde_json::from_str(&route.prepare(request).unwrap().encoded_body).unwrap();
    strip_cache_control(&mut body);
    body["messages"].as_array().unwrap().clone()
}

#[test]
fn anthropic_mid_conversation_system_keeps_prefix_while_valid_and_authority_when_moved() {
    let route = Route::anthropic();
    let prepare = |messages: Vec<Message>| {
        let mut request = Request::new(route.model("claude-opus-5-5"));
        request.messages = messages;
        wire_messages(&route, &request)
    };

    let base = prepare(vec![
        Message::user("u1"),
        Message::system("session-state-1"),
    ]);
    assert_eq!(base.len(), 2, "{base:?}");
    assert_eq!(base[1]["role"], "system", "{base:?}");

    let followed_by_system = prepare(vec![
        Message::user("u1"),
        Message::system("session-state-1"),
        Message::system("step-limit"),
    ]);
    assert_eq!(&followed_by_system[..base.len()], base.as_slice());

    let with_assistant = prepare(vec![
        Message::user("u1"),
        Message::system("session-state-1"),
        Message::assistant(vec![Part::Text("a1".into())]),
    ]);
    assert_eq!(&with_assistant[..base.len()], base.as_slice());

    let mut recall = Message::user("recall");
    recall.volatile = true;
    for (next, users) in [(Message::user("TeamView update"), 1), (recall, 2)] {
        let followed_by_user = prepare(vec![
            Message::user("u1"),
            Message::system("session-state-1"),
            next,
        ]);
        assert_eq!(followed_by_user.len(), users + 1, "{followed_by_user:?}");
        assert!(
            followed_by_user[..users]
                .iter()
                .all(|message| message["role"] == "user"),
            "{followed_by_user:?}"
        );
        assert_eq!(followed_by_user[users], base[1], "{followed_by_user:?}");
        assert!(
            !followed_by_user
                .iter()
                .any(|message| message.to_string().contains("<system-update>")),
            "{followed_by_user:?}"
        );
    }
}

#[test]
fn anthropic_does_not_merge_durable_message_into_preceding_volatile_user_message() {
    let route = Route::anthropic();
    let mut volatile_recall = Message::user("volatile recall");
    volatile_recall.volatile = true;

    let mut first_request = Request::new(route.model("claude-sonnet-4-5"));
    first_request.messages = vec![Message::user("u1"), volatile_recall.clone()];
    let first_wire = wire_messages(&route, &first_request);

    let mut second_request = Request::new(route.model("claude-sonnet-4-5"));
    second_request.messages = vec![
        Message::user("u1"),
        volatile_recall,
        Message::user("durable steer"),
    ];
    let second_raw: serde_json::Value =
        serde_json::from_str(&route.prepare(&second_request).unwrap().encoded_body).unwrap();
    let second_messages = second_raw["messages"].as_array().unwrap();
    assert_eq!(second_messages.len(), 3, "{second_messages:?}");
    assert_eq!(
        second_messages[1]["content"].as_array().unwrap().len(),
        1,
        "{second_messages:?}"
    );
    assert!(second_messages[1].to_string().contains("volatile recall"));
    assert!(!second_messages[1].to_string().contains("durable steer"));
    assert!(!second_messages[1].to_string().contains("cache_control"));
    assert!(second_messages[2].to_string().contains("durable steer"));

    let second_wire = wire_messages(&route, &second_request);
    assert_eq!(&second_wire[..first_wire.len()], first_wire.as_slice());
}

#[test]
fn anthropic_does_not_spend_breakpoint_slot_on_provider_executed_tool_result() {
    let route = Route::anthropic();
    let server_call = || {
        Part::ToolCall(ToolCall {
            id: "srv_1".into(),
            name: "web_search".into(),
            input: parse_json(r#"{"query":"prompt cache"}"#).unwrap(),
            provider_executed: Some(true),
            provider_metadata: None,
        })
    };
    let server_result = || {
        Part::ToolResult(ToolResult {
            id: "srv_1".into(),
            name: "web_search".into(),
            result: ToolResultValue::Json(parse_json("[]").unwrap()),
            cache: None,
            provider_executed: Some(true),
            provider_metadata: None,
            output: None,
        })
    };

    let mut assistant_with_text = Request::new(route.model("claude-sonnet-4-5"));
    assistant_with_text.tools = vec![tool("lookup")];
    assistant_with_text.system = vec!["stable system".into()];
    assistant_with_text.messages = vec![
        Message::user("u1"),
        Message::assistant(vec![
            Part::Text("Searching now".into()),
            server_call(),
            server_result(),
        ]),
    ];
    let mut applied = assistant_with_text.clone();
    cache::apply(&mut applied);
    assert!(
        applied.messages[1].content[2].cache().is_none(),
        "provider-executed tool result must not be marked"
    );
    assert!(
        applied.messages[1].content[0].cache().is_some(),
        "real assistant text block must receive the cache breakpoint"
    );
    let prepared = route.prepare(&assistant_with_text).unwrap();
    assert_eq!(markers(&prepared.body), 4, "{}", prepared.encoded_body);

    let mut assistant_ending_on_server = Request::new(route.model("claude-sonnet-4-5"));
    assistant_ending_on_server.tools = vec![tool("lookup")];
    assistant_ending_on_server.system = vec!["stable system".into()];
    assistant_ending_on_server.messages = vec![
        Message::user("u0"),
        Message::assistant(vec![Part::Text("a0".into())]),
        Message::user("u1"),
        Message::assistant(vec![server_call(), server_result()]),
    ];
    let mut applied = assistant_ending_on_server.clone();
    cache::apply(&mut applied);
    assert!(
        applied.messages[3].content[1].cache().is_none(),
        "provider-executed tool result must not consume a tail slot"
    );
    let prepared = route.prepare(&assistant_ending_on_server).unwrap();
    assert_eq!(markers(&prepared.body), 4, "{}", prepared.encoded_body);

    let mut followed_by_user = Request::new(route.model("claude-sonnet-4-5"));
    followed_by_user.system = vec!["stable system".into()];
    followed_by_user.cache = Policy::Explicit {
        tools: false,
        system: true,
        messages: Some(cache::MessageStrategy::Tail(3)),
        ttl_seconds: None,
    };
    followed_by_user.messages = vec![
        Message::user("u0"),
        Message::assistant(vec![Part::Text("a0".into())]),
        Message::user("u1"),
        Message::assistant(vec![server_call(), server_result()]),
        Message::user("u2"),
    ];
    let mut applied = followed_by_user.clone();
    cache::apply(&mut applied);
    assert!(
        applied.messages[3].content[1].cache().is_none(),
        "provider-executed tool result must not consume a tail slot"
    );
    let prepared = route.prepare(&followed_by_user).unwrap();
    assert_eq!(markers(&prepared.body), 4, "{}", prepared.encoded_body);
}

#[test]
fn anthropic_system_update_with_trailing_blank_text_keeps_cache_breakpoint() {
    let route = Route::anthropic();
    let mut request = Request::new(route.model("claude-sonnet-4-5"));
    request.messages = vec![
        Message::user("u1"),
        Message::new(
            Role::System,
            vec![
                Part::Text("Important state".into()),
                Part::Text("   ".into()),
            ],
        ),
    ];
    let prepared = route.prepare(&request).unwrap();
    let body: serde_json::Value = serde_json::from_str(&prepared.encoded_body).unwrap();
    let blocks = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| message["content"].as_array().unwrap().iter())
        .collect::<Vec<_>>();
    let update = blocks
        .iter()
        .find(|block| {
            block["text"]
                .as_str()
                .is_some_and(|text| text.contains("Important state"))
        })
        .unwrap();
    assert_eq!(
        update.get("cache_control"),
        Some(&serde_json::json!({"type": "ephemeral"})),
        "{}",
        prepared.encoded_body
    );
}

#[test]
fn anthropic_split_signature_delta_concatenates_all_chunks_and_reads_start_signature() {
    use ycoding_ai::llm::Event;

    let route = Route::anthropic();
    let request = Request::new(route.model("claude-sonnet-4-5"));

    let mut parser = ycoding_ai::anthropic::AnthropicMessages::parser(&request);
    let mut events = Vec::new();
    for frame in [
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}"#,
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"step"}}"#,
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig_part_1"}}"#,
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig_part_2"}}"#,
        r#"{"type":"content_block_stop","index":0}"#,
        r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"}}"#,
        r#"{"type":"message_stop"}"#,
    ] {
        events.extend(parser.push(frame).unwrap());
    }
    parser.finish().unwrap();
    let reasoning_ends: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::ReasoningEnd(block) => Some(block),
            _ => None,
        })
        .collect();
    assert_eq!(reasoning_ends.len(), 1, "{reasoning_ends:?}");
    assert_eq!(
        reasoning_ends[0].provider_metadata,
        Some(parse_json(r#"{"anthropic":{"signature":"sig_part_1sig_part_2"}}"#).unwrap())
    );

    let mut parser = ycoding_ai::anthropic::AnthropicMessages::parser(&request);
    let mut events = Vec::new();
    for frame in [
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"inline thought","signature":"sig_inline"}}"#,
        r#"{"type":"content_block_stop","index":0}"#,
        r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"}}"#,
        r#"{"type":"message_stop"}"#,
    ] {
        events.extend(parser.push(frame).unwrap());
    }
    parser.finish().unwrap();
    let reasoning_ends: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::ReasoningEnd(block) => Some(block),
            _ => None,
        })
        .collect();
    assert_eq!(reasoning_ends.len(), 1, "{reasoning_ends:?}");
    assert_eq!(
        reasoning_ends[0].provider_metadata,
        Some(parse_json(r#"{"anthropic":{"signature":"sig_inline"}}"#).unwrap())
    );
}

#[test]
fn gpt_cache_eviction_does_not_count_disallowed_assistant_marks() {
    let mut route = Route::openai_responses();
    route.endpoint.base_url = "https://gateway.example/v1".into();
    let mut request = Request::new(route.model("gpt-6-sol"));
    request.provider_options = Some(
        parse_json(r#"{"openai":{"promptCacheOptions":{"mode":"explicit","ttl":"30m"}}}"#).unwrap(),
    );
    request.cache = Policy::Explicit {
        tools: false,
        system: false,
        messages: Some(cache::MessageStrategy::Tail(50)),
        ttl_seconds: None,
    };
    let mut messages = Vec::new();
    for index in 0..50 {
        messages.push(Message::user(format!("u{index}")));
        if index < 5 {
            messages.push(Message::assistant(vec![Part::Text(TextPart {
                cache: Some(Hint::ephemeral(None)),
                ..TextPart::from(format!("a{index}").as_str())
            })]));
        }
    }
    request.messages = messages;
    cache::apply(&mut request);
    let marked_users = request
        .messages
        .iter()
        .filter(|message| {
            message.role == Role::User && message.content.iter().any(|part| part.cache().is_some())
        })
        .count();
    assert_eq!(
        marked_users, 50,
        "disallowed assistant marks must not evict eligible user breakpoints"
    );
}

#[test]
fn gemini_3_6_flash_profile_responses_12h_ttl_ultrafast_and_gpt62_stripping() {
    assert_eq!(
        cache::profile("gemini-3.6-flash"),
        Some(cache::Profile {
            minimum_tokens: 4096,
            extended_ttl: false,
        })
    );

    for route in [
        Route::openai_responses(),
        Route::openai_responses_websocket(),
    ] {
        let mut request = Request::new(route.model("gpt-5.6"));
        request.provider_options = Some(
            parse_json(
                r#"{"openai":{"promptCacheOptions":{"mode":"explicit","ttl":"12h"},"serviceTier":"ultrafast"}}"#,
            )
            .unwrap(),
        );
        let body = route.prepare(&request).unwrap().encoded_body;
        assert!(
            body.contains(r#""prompt_cache_options":{"mode":"explicit","ttl":"12h"}"#),
            "{body}"
        );
        assert!(body.contains(r#""service_tier":"ultrafast""#), "{body}");
    }

    let chat = Route::openai_chat();
    let mut chat_req = Request::new(chat.model("gpt-5.6"));
    chat_req.provider_options = Some(
        parse_json(r#"{"openai":{"promptCacheOptions":{"mode":"explicit","ttl":"12h"}}}"#).unwrap(),
    );
    let chat_body = chat.prepare(&chat_req).unwrap().encoded_body;
    assert!(
        chat_body.contains(r#""prompt_cache_options":{"mode":"explicit"}"#),
        "{chat_body}"
    );
    assert!(!chat_body.contains("\"12h\""), "{chat_body}");

    let responses = Route::openai_responses();
    let mut gpt62 = Request::new(responses.model("gpt-6.2-sol"));
    gpt62.generation.temperature = Some(0.4);
    gpt62.generation.top_p = Some(0.9);
    gpt62.provider_options = Some(
        parse_json(
            r#"{"openai":{"reasoningEffort":"none","include":["reasoning.encrypted_content","message.output_text.logprobs"]}}"#,
        )
        .unwrap(),
    );
    let gpt62_body = responses.prepare(&gpt62).unwrap().encoded_body;
    assert!(!gpt62_body.contains("\"temperature\""), "{gpt62_body}");
    assert!(!gpt62_body.contains("\"top_p\""), "{gpt62_body}");
    assert!(
        !gpt62_body.contains("message.output_text.logprobs"),
        "{gpt62_body}"
    );
    assert!(
        gpt62_body.contains("reasoning.encrypted_content"),
        "{gpt62_body}"
    );

    let mut gpt56 = Request::new(responses.model("gpt-5.6"));
    gpt56.generation.temperature = Some(0.4);
    gpt56.generation.top_p = Some(0.9);
    gpt56.provider_options = Some(
        parse_json(
            r#"{"openai":{"reasoningEffort":"none","include":["reasoning.encrypted_content","message.output_text.logprobs"]}}"#,
        )
        .unwrap(),
    );
    let gpt56_body = responses.prepare(&gpt56).unwrap().encoded_body;
    assert!(gpt56_body.contains("\"temperature\":0.4"), "{gpt56_body}");
    assert!(gpt56_body.contains("\"top_p\":0.9"), "{gpt56_body}");
    assert!(
        gpt56_body.contains("message.output_text.logprobs"),
        "{gpt56_body}"
    );
}

#[test]
fn anthropic_breakpoints_downgrade_1h_after_5m_and_sonnet_5_5_disabled_thinking() {
    let route = Route::anthropic();
    let mut request = Request::new(route.model("claude-sonnet-4-5"));
    request.cache = Policy::None;
    request.tools = vec![tool("lookup")];
    request.tools[0].cache = Some(Hint::ephemeral(None));
    request.system = vec!["prefix".into()];
    request.system[0].cache = Some(Hint::ephemeral(Some(3600.0)));
    request.messages = vec![Message::user("hello")];
    let body = route.prepare(&request).unwrap().encoded_body;
    assert_eq!(body.matches("cache_control").count(), 2, "{body}");
    assert!(!body.contains(r#""ttl":"1h""#), "{body}");

    let mut sonnet = Request::new(route.model("claude-sonnet-5-5"));
    sonnet.provider_options =
        Some(parse_json(r#"{"anthropic":{"thinking":{"type":"disabled"}}}"#).unwrap());
    let body = route.prepare(&sonnet).unwrap().encoded_body;
    assert!(
        body.contains(r#""thinking":{"type":"between_tools"}"#),
        "{body}"
    );
}

#[test]
fn astra_63_fast_preserves_wire_prefix_and_effort_changes() {
    for route in [
        Route::openai_responses(),
        Route::openai_responses_websocket(),
    ] {
        let mut request = Request::new(route.model("gpt-6.3-astra"));
        request.provider_options = Some(parse_json(r#"{"openai":{"serviceTier":"fast","instructions":"Be precise","promptCacheKey":"stable","reasoningEffort":"low","include":["reasoning.encrypted_content","message.output_text.logprobs"]}}"#).unwrap());
        request.generation.temperature = Some(0.2);
        request.generation.top_p = Some(0.92);
        request.tools.push(tool("lookup"));
        request.messages.push(Message::user("First"));
        let wire = |request: &Request| -> serde_json::Value {
            serde_json::from_str(&route.prepare(request).unwrap().encoded_body).unwrap()
        };
        let first = wire(&request);
        assert_eq!(first["service_tier"], "fast");
        assert_eq!(first["instructions"], "Be precise");
        assert_eq!(first["prompt_cache_key"], "stable");
        assert_eq!(
            first["include"],
            serde_json::json!(["reasoning.encrypted_content"])
        );
        for key in ["temperature", "top_p", "context_management"] {
            assert!(first.get(key).is_none(), "{key}");
        }
        let mut update = Message::new(Role::System, vec![]);
        update.native = Some(parse_json(r#"{"openai":{"reasoningEffort":"max"}}"#).unwrap());
        request.messages.extend([
            Message::assistant(vec![Part::Text("Answer".into())]),
            update,
            Message::user("Next"),
        ]);
        let second = wire(&request);
        let prior = first["input"].as_array().unwrap();
        assert!(!prior.is_empty());
        let next = second["input"].as_array().unwrap();
        assert_eq!(&next[..prior.len()], prior);
        assert_eq!(
            next[next.len() - 2],
            serde_json::json!({"type":"configuration_update","reasoning":{"effort":"max"}})
        );
        for key in [
            "instructions",
            "tools",
            "prompt_cache_key",
            "reasoning",
            "service_tier",
        ] {
            assert_eq!(first[key], second[key]);
        }
    }
}

#[test]
fn astra_63_rejects_unsupported_direct_modes_after_overlays() {
    let route = Route::openai_responses();
    let alias = Request::new(route.model("gpt-6.3-astra-fast"));
    let wire = route.prepare(&alias).unwrap();
    assert!(wire.encoded_body.contains(r#""model":"gpt-6.3-astra""#));
    assert!(wire.encoded_body.contains(r#""service_tier":"priority""#));
    assert_eq!(ycoding_ai::effort::default_effort("gpt-6.3-astra"), None);
    for body in [
        r#"{"service_tier":"ultrafast"}"#,
        r#"{"service_tier":"flex"}"#,
        r#"{"reasoning":{"mode":"pro"}}"#,
    ] {
        let mut request = Request::new(route.model("gpt-6.3-astra"));
        request.http.body = Some(parse_json(body).unwrap());
        assert_eq!(
            route.prepare(&request).unwrap_err().reason,
            ycoding_ai::provider_error::Reason::InvalidRequest
        );
    }
    let mut request = Request::new(route.model("gpt-6.3-astra"));
    request.provider_options =
        Some(parse_json(r#"{"openai":{"serviceTier":"ultrafast"}}"#).unwrap());
    assert!(route.prepare(&request).is_err());
    let mut custom = route.clone();
    custom.endpoint.base_url = "https://example.invalid/v1".into();
    request = Request::new(custom.model("gpt-6.3-astra"));
    request.http.body = Some(parse_json(r#"{"service_tier":"ultrafast"}"#).unwrap());
    assert!(custom.prepare(&request).is_ok());
}
