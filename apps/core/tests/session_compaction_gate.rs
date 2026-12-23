use ycoding_ai::{llm, route::Route};
use ycoding_core::session::{
    compaction_gate::{can_reduce, estimated_provider_input_tokens, target_input_tokens},
    compaction_policy::resolve,
    context_pressure::{
        Capabilities, Downstream, Level, Usage, Window, calibrated_input_pressure,
        downstream_budget, estimated_input_tokens, hard_input_cap_tokens, level,
    },
};
use ycoding_schema::{
    DomainDecode, LosslessString, parse_json, provider, schema::DateTimeUtcFromMillis,
    session_message,
};

fn policy(json: &str) -> ycoding_core::session::compaction_policy::Resolved {
    resolve(&[
        ycoding_core::session::compaction_policy::Info::decode(&parse_json(json).unwrap()).unwrap(),
    ])
}

fn model(route: Route) -> llm::Model {
    llm::Model {
        id: "gpt-test".into(),
        provider: provider::Id("openai".into()),
        route: std::sync::Arc::new(route),
        defaults: Default::default(),
        tool_schema: None,
        supports_temperature: true,
    }
}

fn request(messages: &[llm::Message]) -> llm::Request {
    let mut request = llm::Request::new(model(Route::openai_chat()));
    request.messages = messages.to_vec();
    request
}

fn time(millis: i64) -> DateTimeUtcFromMillis {
    DateTimeUtcFromMillis::new(millis as f64).unwrap()
}

fn user(message: &str, consumed: Option<i64>) -> session_message::Info {
    session_message::Info::User(session_message::User {
        id: session_message::Id::new(message).unwrap(),
        metadata: None,
        time: session_message::UserTime {
            created: time(1),
            consumed: consumed.map(time),
        },
        text: "history".into(),
        files: None,
        agents: None,
    })
}

fn assistant(message: &str, completed: Option<i64>) -> session_message::Info {
    session_message::Info::Assistant(Box::new(session_message::Assistant {
        id: session_message::Id::new(message).unwrap(),
        metadata: None,
        time: session_message::CompletedTime {
            created: time(3),
            completed: completed.map(time),
        },
        agent: "agt_test".into(),
        model: ycoding_schema::model::Ref {
            id: "gpt-test".into(),
            provider_id: provider::Id("openai".into()),
            variant: None,
            profile: None,
        },
        content: Vec::new(),
        skill_deactivations: None,
        snapshot: None,
        finish: None,
        cost: None,
        tokens: None,
        diagnostics: None,
        error: None,
        retry: None,
        reroutes: None,
        rating: None,
    }))
}

fn identified(role: llm::Role, id: Option<&str>, text: &str) -> llm::Message {
    let mut message = match role {
        llm::Role::User => llm::Message::user(text),
        llm::Role::Assistant => {
            llm::Message::assistant(vec![llm::Part::Text(llm::TextPart::from(text))])
        }
        llm::Role::System => llm::Message::system(text),
        llm::Role::Tool => llm::Message::new(
            llm::Role::Tool,
            vec![llm::Part::Text(llm::TextPart::from(text))],
        ),
    };
    message.id = id.map(LosslessString::from);
    message
}

#[test]
fn targets_use_the_consider_threshold_with_a_disabled_fallback() {
    assert_eq!(target_input_tokens(1000, &resolve(&[])), 700);
    assert_eq!(
        target_input_tokens(1000, &policy(r#"{"advisory":false}"#)),
        700
    );
    assert_eq!(
        target_input_tokens(
            1000,
            &policy(r#"{"advisory":{"consider_percent":50,"strongly_advised_percent":80}}"#)
        ),
        500
    );
}

#[test]
fn reduction_keeps_system_volatile_and_unremovable_messages() {
    let history = vec![
        user("msg_a", Some(2)),
        assistant("msg_b", Some(4)),
        user("msg_c", Some(6)),
    ];
    let long_a = "a".repeat(400);
    let long_b = "b".repeat(400);
    let messages = vec![
        identified(llm::Role::System, None, "system"),
        identified(llm::Role::User, Some("msg_a"), &long_a),
        identified(llm::Role::Assistant, Some("msg_b"), &long_b),
        identified(llm::Role::User, Some("msg_c"), "keep"),
        llm::Message {
            volatile: true,
            ..identified(llm::Role::User, Some("msg_a"), &long_a)
        },
    ];
    let kept = vec![
        messages[0].clone(),
        messages[3].clone(),
        messages[4].clone(),
    ];
    let expected = estimated_input_tokens(Usage {
        system: &[],
        tools: &[],
        messages: &kept,
    });
    let full = estimated_input_tokens(Usage {
        system: &[],
        tools: &[],
        messages: &messages,
    });
    assert!(full > expected);
    assert!(expected > 0);
    let request = request(&messages);
    assert!(can_reduce(&request, &history, expected + 1));
    assert!(!can_reduce(&request, &history, expected));
}

#[test]
fn reduction_counts_the_request_system_prompt_and_tools() {
    let history = vec![user("msg_a", Some(2)), user("msg_c", Some(6))];
    let messages = vec![
        identified(llm::Role::User, Some("msg_a"), &"a".repeat(400)),
        identified(llm::Role::User, Some("msg_c"), "keep"),
    ];
    let bare = request(&messages);
    let mut loaded = request(&messages);
    loaded.system = vec!["s".repeat(4_000).as_str().into()];
    loaded.tools = vec![llm::ToolDefinition {
        name: "lookup".into(),
        description: "x".repeat(4_000).as_str().into(),
        input_schema: parse_json(r#"{"type":"object"}"#).unwrap(),
        output_schema: None,
        cache: None,
        metadata: None,
        native: None,
    }];
    let kept = vec![messages[1].clone()];
    let without_overhead = estimated_input_tokens(Usage {
        system: &[],
        tools: &[],
        messages: &kept,
    });
    let with_overhead = estimated_input_tokens(Usage {
        system: &loaded.system,
        tools: &loaded.tools,
        messages: &kept,
    });
    assert!(with_overhead > without_overhead + 1_500);
    assert!(can_reduce(&bare, &history, without_overhead + 1));
    assert!(!can_reduce(&loaded, &history, without_overhead + 1));
    assert!(can_reduce(&loaded, &history, with_overhead + 1));
    assert!(!can_reduce(&loaded, &history, with_overhead));
}

#[test]
fn reduction_needs_a_consumed_user_or_a_completed_assistant() {
    let history = vec![user("msg_a", None), user("msg_c", Some(6))];
    let messages = vec![
        identified(llm::Role::User, Some("msg_a"), &"a".repeat(400)),
        identified(llm::Role::User, Some("msg_c"), "keep"),
    ];
    let request = request(&messages);
    assert!(!can_reduce(&request, &history, i64::MAX));
    let pending = vec![user("msg_a", None)];
    assert!(!can_reduce(&request, &pending, i64::MAX));
}

#[test]
fn provider_estimates_match_the_pressure_estimator_on_plain_routes() {
    let mut chat = llm::Request::new(model(Route::openai_chat()));
    chat.messages = vec![llm::Message::user("hello"), llm::Message::system("system")];
    assert_eq!(
        estimated_provider_input_tokens(&chat),
        estimated_input_tokens(Usage {
            system: &chat.system,
            tools: &chat.tools,
            messages: &chat.messages,
        })
    );
    let mut responses = llm::Request::new(model(Route::openai_responses()));
    responses.messages = chat.messages.clone();
    assert_eq!(
        estimated_provider_input_tokens(&responses),
        estimated_provider_input_tokens(&chat)
    );
}

#[test]
fn responses_replay_bytes_do_not_push_300k_input_into_advisory_compaction() {
    let policy = policy(r#"{"advisory":{"consider_percent":95,"strongly_advised_percent":99}}"#);
    let capabilities = Capabilities {
        context_safety_margin_tokens: 4096,
        ..live(1_000_000)
    };
    let mut request = llm::Request::new(model(Route::openai_responses()));
    let replay = "A".repeat(2_640_000);
    let state = parse_json(&format!(
        r#"{{"openai":{{"itemId":"rs_1","reasoningEncryptedContent":"{replay}"}}}}"#
    ))
    .unwrap();
    request.messages = vec![
        llm::Message::user("word".repeat(300_000).as_str()),
        llm::Message::assistant(vec![llm::Part::Reasoning(llm::Reasoning {
            text: "summary".into(),
            encrypted: None,
            provider_metadata: Some(state),
        })]),
    ];
    let estimate = estimated_provider_input_tokens(&request);
    assert_eq!(
        level(&capabilities, &policy, estimate),
        Level::Normal,
        "{estimate}"
    );
    assert!((300_000..301_000).contains(&estimate));
    for (reported, expected) in [
        (949_999, Level::Normal),
        (950_000, Level::Consider),
        (990_000, Level::Advised),
        (995_904, Level::Mandatory),
    ] {
        let pressure =
            calibrated_input_pressure(Window::Request, estimate, Some(reported), Some(estimate));
        assert_eq!(level(&capabilities, &policy, pressure), expected);
    }
}

fn synthetic(message: &str, text: &str, metadata: Option<&str>) -> session_message::Info {
    session_message::Info::Synthetic(session_message::Synthetic {
        id: session_message::Id::new(message).unwrap(),
        metadata: metadata.map(|json| match parse_json(json).unwrap() {
            ycoding_schema::JsonValue::Object(object) => object,
            _ => panic!("metadata must be an object"),
        }),
        time: session_message::BaseTime { created: time(1) },
        text: text.into(),
        description: None,
    })
}

fn skill_message(message: &str, text: &str) -> session_message::Info {
    session_message::Info::Skill(session_message::Skill {
        id: session_message::Id::new(message).unwrap(),
        metadata: None,
        time: session_message::BaseTime { created: time(1) },
        skill: "audit".into(),
        name: "Audit".into(),
        text: text.into(),
        directory: None,
        conflicts: None,
        skill_deactivations: None,
    })
}

fn shell_message(message: &str, completed: Option<i64>) -> session_message::Info {
    session_message::Info::Shell(session_message::Shell {
        id: session_message::Id::new(message).unwrap(),
        metadata: None,
        time: session_message::CompletedTime {
            created: time(1),
            completed: completed.map(time),
        },
        shell_id: ycoding_schema::shell::Id::decode(&ycoding_schema::JsonValue::String(
            "sh_one".into(),
        ))
        .unwrap(),
        command: "cat large.log".into(),
        status: if completed.is_some() {
            ycoding_schema::shell::Status::Exited
        } else {
            ycoding_schema::shell::Status::Running
        },
        exit: completed.map(|_| 0.0),
        output: None,
    })
}

#[test]
fn reduction_treats_completed_shell_synthetic_and_skill_messages_as_removable() {
    let large = "s".repeat(2_000);
    let kept = vec![identified(llm::Role::User, Some("msg_current"), "keep")];
    let expected = estimated_input_tokens(Usage {
        system: &[],
        tools: &[],
        messages: &kept,
    });
    for (name, entry, id) in [
        (
            "completed shell synthetic",
            synthetic(
                "msg_shell_syn",
                &large,
                Some(r#"{"source":"shell","state":"completed"}"#),
            ),
            "msg_shell_syn",
        ),
        ("skill", skill_message("msg_skill", &large), "msg_skill"),
        (
            "completed shell",
            shell_message("msg_shell", Some(2)),
            "msg_shell",
        ),
    ] {
        let history = vec![entry, user("msg_current", None)];
        let messages = vec![
            identified(llm::Role::User, Some(id), &large),
            kept[0].clone(),
        ];
        let req = request(&messages);
        assert!(
            can_reduce(&req, &history, expected + 1),
            "{name} should be removable"
        );
        assert!(
            !can_reduce(&req, &history, expected),
            "{name} should still retain unconsumed current user"
        );
    }
    let running_history = vec![
        shell_message("msg_shell_running", None),
        user("msg_current", None),
    ];
    let running_messages = vec![
        identified(llm::Role::User, Some("msg_shell_running"), &large),
        kept[0].clone(),
    ];
    let running_req = request(&running_messages);
    assert!(!can_reduce(&running_req, &running_history, i64::MAX));
}

#[test]
fn antigravity_acp_pressure_follows_the_downstream_window_not_the_retained_transcript() {
    let transcript = 716_000;
    let reported = 330_000;
    let before_sample = 700_000;
    assert_eq!(
        calibrated_input_pressure(
            Window::of("antigravity-acp"),
            transcript,
            Some(reported),
            Some(before_sample),
        ),
        346_000
    );
    assert_eq!(
        calibrated_input_pressure(
            Window::of("openai-responses"),
            transcript,
            Some(reported),
            Some(before_sample),
        ),
        transcript
    );
    assert_eq!(
        calibrated_input_pressure(Window::of("antigravity-acp"), transcript, None, None),
        transcript
    );
}

fn live(window: i64) -> Capabilities {
    Capabilities {
        context_window_tokens: window,
        max_output_tokens: 8_000,
        context_safety_margin_tokens: 10_000,
    }
}

#[test]
fn acp_measured_zero_keeps_only_the_growth_since_the_sample() {
    let transcript = 716_000;
    assert_eq!(
        calibrated_input_pressure(
            Window::of("antigravity-acp"),
            transcript,
            Some(0),
            Some(700_000)
        ),
        16_000
    );
    let (pressure, _) = downstream_budget(
        live(1_000_000),
        transcript,
        Some(Downstream::Continued {
            used: 0,
            size: 1_000_000,
            added: Some(16_000),
        }),
    );
    assert_eq!(pressure, 16_000);
    assert_eq!(
        downstream_budget(live(1_000_000), transcript, None).0,
        transcript
    );
}

#[test]
fn acp_sample_without_a_history_anchor_never_adds_zero_growth() {
    assert_eq!(
        calibrated_input_pressure(Window::of("antigravity-acp"), 716_000, Some(330_000), None),
        716_000
    );
    let (pressure, _) = downstream_budget(
        live(1_000_000),
        716_000,
        Some(Downstream::Continued {
            used: 330_000,
            size: 1_000_000,
            added: None,
        }),
    );
    assert_eq!(pressure, 716_000);
}

#[test]
fn acp_fresh_conversation_budgets_its_bootstrap_payload_not_an_old_sample() {
    for transcript in [40_000, 716_000] {
        let (pressure, capabilities) = downstream_budget(
            live(500_000),
            transcript,
            Some(Downstream::Fresh { bootstrap: 52_000 }),
        );
        assert_eq!(pressure, 52_000);
        assert_eq!(capabilities, live(500_000));
    }
}

#[test]
fn acp_gate_uses_the_live_window_for_cap_and_advisory_levels() {
    let policy = policy(r#"{"advisory":{"consider_percent":50,"strongly_advised_percent":70}}"#);
    let sample = |size| {
        Some(Downstream::Continued {
            used: 330_000,
            size,
            added: Some(16_000),
        })
    };
    let (pressure, smaller) = downstream_budget(live(500_000), 716_000, sample(350_000));
    assert_eq!(pressure, 346_000);
    assert_eq!(smaller.context_window_tokens, 350_000);
    assert_eq!(hard_input_cap_tokens(&smaller), 340_000);
    assert_eq!(level(&smaller, &policy, pressure), Level::Mandatory);

    let (_, larger) = downstream_budget(live(500_000), 716_000, sample(900_000));
    assert_eq!(larger.context_window_tokens, 500_000);
    assert_eq!(level(&larger, &policy, pressure), Level::Consider);

    let (pressure, exact) = downstream_budget(
        live(500_000),
        716_000,
        Some(Downstream::Continued {
            used: 336_000,
            size: 346_000,
            added: Some(0),
        }),
    );
    assert_eq!(hard_input_cap_tokens(&exact), 336_000);
    assert_eq!(level(&exact, &policy, pressure), Level::Mandatory);
    assert_eq!(level(&exact, &policy, pressure - 1), Level::Advised);
}

#[test]
fn acp_without_any_downstream_sample_budgets_the_transcript_estimate() {
    let (pressure, capabilities) = downstream_budget(live(500_000), 400_000, None);
    assert_eq!(pressure, 400_000);
    assert_eq!(capabilities.context_window_tokens, 500_000);

    assert_eq!(
        calibrated_input_pressure(Window::of("openai-responses"), 400_000, None, None),
        400_000
    );
}

#[test]
fn acp_window_never_reaches_a_non_acp_route_whatever_the_build_identity() {
    assert_eq!(Window::of("antigravity-acp"), Window::Downstream);
    for route in ["openai-responses", "antigravity-interactions"] {
        assert_eq!(Window::of(route), Window::Request, "{route}");
        assert_eq!(
            calibrated_input_pressure(Window::of(route), 400_000, None, None),
            400_000,
            "{route}"
        );
    }
}

#[test]
fn each_antigravity_build_identity_applies_its_own_window_rule_to_the_same_transcript() {
    use ycoding_core::tools::builtin::antigravity::{PACKAGE, Route as Build};
    let oauth = ycoding_ai::google_interactions::route(ycoding_ai::google_interactions::Config {
        access_token: ycoding_ai::auth::Credential::value("fixture-plan-access"),
        identity: ycoding_ai::google_interactions::Identity {
            user_agent: "fixture-user-agent".into(),
            google_api_client: "fixture-api-client".into(),
        },
        defaults: Default::default(),
    });
    assert_eq!(Build::default(), Build::Acp);
    assert_eq!(Build::Acp.package(), Some(PACKAGE));
    assert_eq!(Build::OAuth.package(), None);

    let transcript = 716_000;
    for (build, route_id, window, measured_350k, measured_zero) in [
        (
            Build::Acp,
            Build::Acp.package().unwrap(),
            Window::Downstream,
            346_000,
            16_000,
        ),
        (
            Build::OAuth,
            oauth.id.as_str(),
            Window::Request,
            transcript,
            transcript,
        ),
    ] {
        assert_eq!(Window::of(route_id), window, "{build:?}");
        for (provider_input, expected) in [
            (Some(330_000), measured_350k),
            (Some(0), measured_zero),
            (None, transcript),
        ] {
            assert_eq!(
                calibrated_input_pressure(
                    Window::of(route_id),
                    transcript,
                    provider_input,
                    Some(700_000)
                ),
                expected,
                "{build:?} {provider_input:?}"
            );
        }
    }
}

#[test]
fn an_unknown_window_has_no_input_cap_and_no_pressure_level() {
    let policy = policy("{}");
    let unknown = live(0);
    assert_eq!(hard_input_cap_tokens(&unknown), i64::MAX);
    assert_eq!(level(&unknown, &policy, 1_000_000), Level::Normal);
    let tiny = live(1_000);
    assert_eq!(hard_input_cap_tokens(&tiny), -9_000);
    assert_eq!(level(&tiny, &policy, 1), Level::Mandatory);
}
