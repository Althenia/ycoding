use ycoding_ai::llm;
use ycoding_core::session::{cache_diagnostics, store::Service};
use ycoding_schema::{parse_json, session, session_message};
use ycoding_store::{
    Store,
    session::{Message, MessageTable},
};

#[path = "session_support/mod.rs"]
mod support;

fn id(value: &str) -> session::Id {
    session::Id::new(value).unwrap()
}

fn message_id(value: &str) -> session_message::Id {
    session_message::Id::new(value).unwrap()
}

fn put(store: &Store, message: &str, type_: &str, seq: i64, data: &str) {
    store
        .submit({
            let (message, type_, data) = (message.to_string(), type_.to_string(), data.to_string());
            move |tx| {
                MessageTable::insert(
                    tx,
                    &Message {
                        id: message.into(),
                        session_id: "ses_one".into(),
                        type_: type_.into(),
                        seq,
                        time_created: 1,
                        time_updated: 1,
                        data: parse_json(&data).unwrap(),
                    },
                )
            }
        })
        .unwrap()
        .wait()
        .unwrap();
}

fn assistant(measured: &str, provider: &str, model: &str) -> String {
    format!(
        r#"{{"time":{{"created":1}},"agent":"build","model":{{"providerID":"{provider}","id":"{model}"}},"content":[{{"type":"text","text":"{}"}}]{measured}}}"#,
        "x".repeat(2_000)
    )
}

fn measured(input: u32, cost: Option<&str>, diagnostics: Option<&str>) -> String {
    format!(
        r#","tokens":{{"input":{input},"output":2,"reasoning":1,"cache":{{"read":3,"write":4}}}}{}{}"#,
        cost.map_or(String::new(), |cost| format!(r#","cost":{cost}"#)),
        diagnostics.map_or(String::new(), |value| format!(r#","diagnostics":{value}"#)),
    )
}

fn compaction(seq: i64, store: &Store) {
    put(
        store,
        &format!("msg_compaction_{seq}"),
        "compaction",
        seq,
        r#"{"status":"completed","reason":"manual","summary":"summary","recent":"recent","time":{"created":1}}"#,
    );
}

fn setup() -> (Store, Service) {
    let store = support::store();
    let service = Service::new(store.client());
    (store, service)
}

fn total(service: &Service, boundary: Option<&str>) -> Option<(i64, Option<f64>)> {
    service
        .diagnostics(
            &id("ses_one"),
            boundary.map(message_id).as_ref(),
            &ycoding_core::generation_activity::Service::new(0, 0),
        )
        .unwrap()
        .map(|info| {
            (
                info.context.total.get(),
                info.estimated_cost.map(|cost| cost.get()),
            )
        })
}

#[test]
fn subscription_routes_preserve_cache_reporting_without_claiming_local_cache_controls() {
    for (route, provider) in [
        ("claude-agent", "anthropic"),
        ("antigravity-acp", "antigravity"),
    ] {
        for (read, write) in [
            (None, None),
            (Some(0.0), None),
            (None, Some(0.0)),
            (Some(30.0), Some(10.0)),
        ] {
            let usage = llm::Usage {
                cache_read_input_tokens: read,
                cache_write_input_tokens: write,
                ..Default::default()
            };
            let reported = cache_diagnostics::reported(route, provider, Some(&usage));
            assert_eq!(
                (reported.mechanism, reported.read, reported.write),
                ("provider-reported", read.is_some(), write.is_some()),
                "{route}"
            );
        }
    }
}

#[test]
fn antigravity_cost_distinguishes_missing_and_zero() {
    let (store, service) = setup();
    put(
        &store,
        "msg_missing_cost",
        "assistant",
        0,
        &assistant(
            &measured(10, None, Some(r#"{"contextLimit":100,"contextUsed":20}"#)),
            "antigravity",
            "gemini-4-neon",
        ),
    );
    let activity = ycoding_core::generation_activity::Service::new(0, 0);
    assert_eq!(
        service
            .diagnostics(&id("ses_one"), None, &activity)
            .unwrap()
            .unwrap()
            .estimated_cost,
        None
    );
    put(
        &store,
        "msg_zero_cost",
        "assistant",
        1,
        &assistant(
            &measured(
                10,
                Some("0"),
                Some(r#"{"contextLimit":100,"contextUsed":20}"#),
            ),
            "antigravity",
            "gemini-4-neon",
        ),
    );
    assert_eq!(
        service
            .diagnostics(&id("ses_one"), None, &activity)
            .unwrap()
            .unwrap()
            .estimated_cost
            .unwrap()
            .get(),
        0.0
    );
}

#[test]
fn subscription_context_does_not_treat_prompt_totals_as_window_occupancy() {
    for (provider, model, used) in [
        ("antigravity", "gemini-4-neon", 0),
        ("anthropic", "claude-sonnet-5-5", 16),
    ] {
        let (store, service) = setup();
        let details = format!(
            r#"{{"contextLimit":100,"contextUsed":{used},"providerCache":{{"mechanism":"provider-reported","readReported":false,"writeReported":false}}}}"#
        );
        put(
            &store,
            "msg_sampled",
            "assistant",
            0,
            &assistant(&measured(1000, None, Some(&details)), provider, model),
        );
        let activity = ycoding_core::generation_activity::Service::new(0, 0);
        let sampled = service
            .diagnostics(&id("ses_one"), None, &activity)
            .unwrap()
            .unwrap();
        assert_eq!(sampled.context.total.get(), used, "{provider}");
        assert_eq!(sampled.context.remaining.unwrap().get(), 100 - used);
        assert_eq!(sampled.tokens.uncached_input.get(), 1000);
        put(
            &store,
            "msg_unsampled",
            "assistant",
            1,
            &assistant(
                &measured(
                    1000,
                    None,
                    Some(
                        r#"{"contextLimit":100,"providerCache":{"mechanism":"provider-reported","readReported":false,"writeReported":false}}"#,
                    ),
                ),
                provider,
                model,
            ),
        );
        let unsampled = service
            .diagnostics(&id("ses_one"), None, &activity)
            .unwrap()
            .unwrap();
        assert_eq!(
            unsampled.context.limit.map(|limit| limit.get()),
            None,
            "{provider}"
        );
        assert_eq!(unsampled.context.total.get(), 0, "{provider}");
        assert_eq!(
            (unsampled.context.percent, unsampled.context.remaining),
            (None, None),
            "{provider}"
        );
        assert_eq!(unsampled.tokens.uncached_input.get(), 1000, "{provider}");
        assert_eq!(unsampled.cache.hit_ratio, None, "{provider}");
    }
}

#[test]
fn selects_the_latest_measured_assistant_before_the_boundary() {
    let (store, service) = setup();
    put(
        &store,
        "msg_diagnostic",
        "assistant",
        0,
        &assistant(
            &measured(10, Some("0.25"), Some(r#"{"contextLimit":100}"#)),
            "local",
            "test",
        ),
    );
    put(
        &store,
        "msg_boundary",
        "user",
        1,
        r#"{"text":"boundary","time":{"created":1}}"#,
    );
    put(
        &store,
        "msg_newer",
        "assistant",
        2,
        &assistant(&measured(99, None, None), "local", "test"),
    );

    let info = service
        .diagnostics(
            &id("ses_one"),
            Some(&message_id("msg_boundary")),
            &ycoding_core::generation_activity::Service::new(0, 0),
        )
        .unwrap()
        .unwrap();

    assert_eq!(info.context.total.get(), 20);
    assert_eq!(info.context.limit.unwrap().get(), 100);
    assert_eq!(info.context.remaining.unwrap().get(), 80);
    assert_eq!(info.context.percent, Some(20.0));
    assert_eq!(info.estimated_cost.unwrap().get(), 0.25);
    assert_eq!(info.tokens.uncached_input.get(), 10);
    assert_eq!(total(&service, None), Some((109, None)));
    assert!(
        service
            .diagnostics(
                &id("ses_one"),
                Some(&message_id("msg_missing")),
                &ycoding_core::generation_activity::Service::new(0, 0)
            )
            .unwrap()
            .is_none()
    );
}

#[test]
fn current_diagnostics_take_the_revert_boundary_from_the_same_snapshot() {
    use ycoding_store::{project, session as rows, session::Document};
    let (store, service) = setup();
    let activity = ycoding_core::generation_activity::Service::new(0, 0);
    assert!(
        service
            .current_diagnostics(&id("ses_one"), &activity)
            .unwrap()
            .is_none(),
        "an unknown Session has no diagnostics"
    );
    let session = |revert: Option<&str>| rows::Session {
        id: "ses_one".into(),
        project_id: "p".into(),
        workspace_id: None,
        parent_id: None,
        fork_session_id: None,
        fork_message_id: None,
        fork_seq: None,
        directory: "".into(),
        path: None,
        title: "Diagnostics".into(),
        cost: 0.0,
        tokens_input: 0,
        tokens_output: 0,
        tokens_reasoning: 0,
        tokens_cache_read: 0,
        tokens_cache_write: 0,
        revert: revert.map(|message| {
            Document::from_domain(&ycoding_schema::session_revert::Revert {
                message_id: message_id(message),
                snapshot: None,
                files: None,
                skipped: None,
            })
            .unwrap()
        }),
        permission: None,
        autonomy: None,
        autonomy_revision: 0,
        orchestration_revision: 0,
        agent: None,
        model: None,
        profile_binding: None,
        daybreak: None,
        time_created: 0,
        time_updated: 0,
        time_archived: None,
        time_removed: None,
        time_active: None,
        time_pinned: None,
        time_suspended: None,
        usage_pruned_through: None,
        origin: None,
        scope: "bound".into(),
    };
    let reverted = session(Some("msg_boundary"));
    store
        .submit(move |tx| {
            project::ProjectTable::put(
                tx,
                &project::Project {
                    id: "p".into(),
                    worktree: "".into(),
                    vcs: None,
                    name: None,
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    time_created: 0,
                    time_updated: 0,
                    time_initialized: None,
                    sandboxes: vec![],
                    commands: None,
                },
            )?;
            rows::SessionTable::put(tx, &reverted)
        })
        .unwrap()
        .wait()
        .unwrap();
    put(
        &store,
        "msg_diagnostic",
        "assistant",
        0,
        &assistant(
            &measured(10, Some("0.25"), Some(r#"{"contextLimit":100}"#)),
            "local",
            "test",
        ),
    );
    put(
        &store,
        "msg_boundary",
        "user",
        1,
        r#"{"text":"boundary","time":{"created":1}}"#,
    );
    put(
        &store,
        "msg_newer",
        "assistant",
        2,
        &assistant(&measured(99, None, None), "local", "test"),
    );
    let reverted = service
        .current_diagnostics(&id("ses_one"), &activity)
        .unwrap()
        .unwrap();
    assert_eq!(
        reverted.context.total.get(),
        20,
        "a reverted Session reports the last measured Step before its boundary"
    );
    let restored = session(None);
    store
        .submit(move |tx| rows::SessionTable::put(tx, &restored))
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        service
            .current_diagnostics(&id("ses_one"), &activity)
            .unwrap()
            .unwrap()
            .context
            .total
            .get(),
        109
    );
}

#[test]
fn bounds_compaction_and_missing_measurements() {
    let (store, service) = setup();
    let plain = |tokens: bool| {
        assistant(
            &if tokens {
                measured(7, None, None)
            } else {
                String::new()
            },
            "local",
            "test",
        )
    };
    put(&store, "msg_before", "assistant", 0, &plain(true));
    assert_eq!(total(&service, None), Some((17, None)));

    compaction(1, &store);
    assert_eq!(total(&service, None), None);
    assert_eq!(total(&service, Some("msg_before")), None);

    put(&store, "msg_after", "assistant", 2, &plain(true));
    for seq in 3..30 {
        put(
            &store,
            &format!("msg_unmeasured_{seq}"),
            "assistant",
            seq,
            &plain(false),
        );
    }
    assert_eq!(total(&service, None), Some((17, None)));
    assert_eq!(total(&service, Some("msg_after")), None);
    assert_eq!(total(&service, Some("msg_unmeasured_29")), Some((17, None)));
}

#[test]
fn reports_provider_cache_mechanism_hit_ratio_and_minimum() {
    let (store, service) = setup();
    put(
        &store,
        "msg_anthropic",
        "assistant",
        0,
        &assistant(
            r#","tokens":{"input":100,"output":10,"reasoning":0,"cache":{"read":300,"write":100}}"#,
            "anthropic",
            "claude-opus-5",
        ),
    );
    let info = service
        .diagnostics(
            &id("ses_one"),
            None,
            &ycoding_core::generation_activity::Service::new(0, 0),
        )
        .unwrap()
        .unwrap();
    assert_eq!(info.cache.eligible.get(), 500);
    assert_eq!(info.cache.hit_ratio, Some(0.6));
    assert_eq!(
        info.cache.mechanism.0.to_utf8().unwrap(),
        "anthropic-cache-control"
    );
    assert_eq!(info.cache.minimum_tokens.unwrap().get(), 512);
    assert_eq!(info.cache.below_minimum, Some(true));
    assert!(info.context.limit.is_none());

    put(
        &store,
        "msg_reported",
        "assistant",
        1,
        &assistant(
            &measured(
                10,
                None,
                Some(
                    r#"{"contextUsed":10,"providerCache":{"mechanism":"provider-reported","readReported":false,"writeReported":true}}"#,
                ),
            ),
            "anthropic",
            "unlisted",
        ),
    );
    let info = service
        .diagnostics(
            &id("ses_one"),
            None,
            &ycoding_core::generation_activity::Service::new(0, 0),
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        info.cache.mechanism.0.to_utf8().unwrap(),
        "provider-reported"
    );
    assert!(info.cache.hit_ratio.is_none());
    assert!(info.cache.write_reported);
    assert!(info.cache.minimum_tokens.is_none());
}

#[test]
fn imported_history_retains_provider_mechanisms_and_explicit_public_literals() {
    for (provider, expected) in [
        ("openai", "openai-prefix-cache"),
        ("anthropic", "anthropic-cache-control"),
        ("openrouter", "openrouter-cache-control"),
        ("google", "gemini-prefix-cache"),
    ] {
        let (store, service) = setup();
        put(
            &store,
            "msg_historical",
            "assistant",
            0,
            &assistant(&measured(10, None, None), provider, "historical"),
        );
        let info = service
            .diagnostics(
                &id("ses_one"),
                None,
                &ycoding_core::generation_activity::Service::new(0, 0),
            )
            .unwrap()
            .unwrap();
        assert_eq!(info.cache.mechanism.0.as_str(), Some(expected));
        assert_eq!(info.cache.eligible.get(), 17);
        assert!(info.cache.read_reported);
        assert!(info.cache.write_reported);
    }
    for mechanism in ["bedrock-cache-point", "gemini-prefix-cache"] {
        let (store, service) = setup();
        put(
            &store,
            "msg_explicit",
            "assistant",
            0,
            &assistant(
                &measured(
                    10,
                    None,
                    Some(&format!(
                        r#"{{"providerCache":{{"mechanism":"{mechanism}","readReported":false,"writeReported":true}}}}"#
                    )),
                ),
                "custom",
                "historical",
            ),
        );
        let info = service
            .diagnostics(
                &id("ses_one"),
                None,
                &ycoding_core::generation_activity::Service::new(0, 0),
            )
            .unwrap()
            .unwrap();
        assert_eq!(info.cache.mechanism.0.as_str(), Some(mechanism));
        assert!(!info.cache.read_reported);
        assert!(info.cache.write_reported);
        assert!(info.cache.hit_ratio.is_none());
    }
}

#[test]
fn claude_55_cache_minimum_distinguishes_511_from_512_tokens() {
    for model in ["claude-sonnet-5-5", "claude-haiku-5-5"] {
        for (input, below) in [(511, true), (512, false)] {
            let (store, service) = setup();
            put(
                &store,
                "msg_claude_55",
                "assistant",
                0,
                &assistant(
                    &format!(
                        r#","tokens":{{"input":{input},"output":20,"reasoning":0,"cache":{{"read":0,"write":0}}}}"#
                    ),
                    "anthropic",
                    model,
                ),
            );
            let info = service
                .diagnostics(
                    &id("ses_one"),
                    None,
                    &ycoding_core::generation_activity::Service::new(0, 0),
                )
                .unwrap()
                .unwrap();
            assert_eq!(
                info.cache.minimum_tokens.unwrap().get(),
                512,
                "{model}/{input}"
            );
            assert_eq!(info.cache.below_minimum, Some(below), "{model}/{input}");
        }
    }
}

#[compio::test]
async fn helper_request_does_not_pollute_step_default_invalidation() {
    use ycoding_core::session::{generation_meter::Outcome, provider_request};
    use ycoding_schema::{DomainDecode, JsonValue, ObjectEncoder, model};
    use ycoding_store::session::NewEvent;

    let (_store, service) = setup();
    let make_begin =
        |model_id: &str, cache_key: &str, system: &str, tools: &str| provider_request::Begin {
            session: id("ses_one"),
            model: model::Ref::decode(
                &parse_json(&format!(r#"{{"providerID":"openai","id":"{model_id}"}}"#)).unwrap(),
            )
            .unwrap(),
            route_id: "openai-responses".into(),
            connection_identity_digest: None,
            prompt_cache_key: cache_key.into(),
            system_digest: system.into(),
            tool_digest: tools.into(),
        };
    let tokens =
        parse_json(r#"{"input":10,"output":2,"reasoning":0,"cache":{"read":0,"write":0}}"#)
            .unwrap();
    let record = |service: &Service,
                  begin: &provider_request::Begin,
                  pending: &provider_request::Pending,
                  source: &'static str,
                  event_id: &'static str,
                  time: i64| {
        let fields = provider_request::recorded_fields(
            begin,
            pending,
            &provider_request::Completion {
                outcome: Outcome::Completed,
                source,
                agent: &"build".into(),
                invalidation: pending.default_invalidation,
                continuation: "full",
                attempts: 1,
                usage_reported: true,
                cache_read_reported: None,
                cache_write_reported: None,
                timing: None,
                cost: None,
                tokens: &tokens,
                time,
            },
        )
        .unwrap();
        let JsonValue::Object(fields) = fields else {
            panic!("expected recorded_fields object");
        };
        let JsonValue::Object(mut data) = ObjectEncoder::new()
            .field("sessionID", &begin.session)
            .finish()
        else {
            panic!("expected event data object");
        };
        for (key, value) in fields.iter() {
            data.insert(key.clone(), value.clone());
        }
        let service = service.clone();
        async move {
            service
                .publish(NewEvent {
                    id: event_id.into(),
                    aggregate_id: "ses_one".into(),
                    type_: "session.provider.request.recorded.1".into(),
                    created: time,
                    data: JsonValue::Object(data),
                })
                .await
                .unwrap();
        }
    };

    let step_begin = make_begin("model-a", &"a".repeat(64), &"1".repeat(64), &"2".repeat(64));
    let first = service.begin_provider_request(&step_begin).await.unwrap();
    assert_eq!(first.default_invalidation, "first-request");
    record(&service, &step_begin, &first, "step", "evt_req_step_1", 1).await;

    let title_begin = make_begin("model-b", &"b".repeat(64), &"3".repeat(64), &"4".repeat(64));
    let title = service.begin_provider_request(&title_begin).await.unwrap();
    record(&service, &title_begin, &title, "title", "evt_req_title", 2).await;

    let next = service.begin_provider_request(&step_begin).await.unwrap();
    assert_eq!(
        next.default_invalidation, "provider-not-reported",
        "title helper request polluted next step default_invalidation"
    );

    let goal_system_begin =
        make_begin("model-a", &"a".repeat(64), &"9".repeat(64), &"2".repeat(64));
    let goal_system = service
        .begin_provider_request(&goal_system_begin)
        .await
        .unwrap();
    record(
        &service,
        &goal_system_begin,
        &goal_system,
        "goal",
        "evt_req_goal_system",
        3,
    )
    .await;

    let after_goal_system = service.begin_provider_request(&step_begin).await.unwrap();
    assert_eq!(
        after_goal_system.default_invalidation, "provider-not-reported",
        "goal helper with different system digest polluted next step default_invalidation"
    );

    let goal_tool_begin = make_begin("model-a", &"a".repeat(64), &"1".repeat(64), &"8".repeat(64));
    let goal_tool = service
        .begin_provider_request(&goal_tool_begin)
        .await
        .unwrap();
    record(
        &service,
        &goal_tool_begin,
        &goal_tool,
        "goal",
        "evt_req_goal_tool",
        4,
    )
    .await;

    let after_goal_tool = service.begin_provider_request(&step_begin).await.unwrap();
    assert_eq!(
        after_goal_tool.default_invalidation, "provider-not-reported",
        "goal helper with different tool digest polluted next step default_invalidation"
    );
}

#[test]
fn cache_diagnostics_mechanism_recognizes_all_cache_capable_routes() {
    let cases = [
        ("anthropic-messages", "anthropic"),
        ("openrouter-responses", "openrouter"),
        ("openai-responses", "openai"),
        ("openai-codex-responses", "openai"),
        ("openai-compatible-chat", "local"),
        ("gemini", "google"),
        ("antigravity-interactions", "antigravity"),
        ("claude-agent", "anthropic"),
        ("antigravity-acp", "antigravity"),
    ];
    let unrecognized: Vec<_> = cases
        .into_iter()
        .filter_map(|(route, provider)| {
            let mechanism = cache_diagnostics::reported(route, provider, None).mechanism;
            (mechanism == "none").then_some((route, mechanism))
        })
        .collect();
    assert!(
        unrecognized.is_empty(),
        "cache-capable routes reported mechanism \"none\": {unrecognized:?}"
    );
    assert_eq!(
        cache_diagnostics::reported("antigravity-interactions", "antigravity", None).mechanism,
        "gemini-prefix-cache"
    );
}

#[test]
fn antigravity_interactions_estimates_occupancy_without_context_sample() {
    let (store, service) = setup();
    put(
        &store,
        "msg_interactions",
        "assistant",
        0,
        &assistant(
            &measured(
                100,
                Some("0"),
                Some(
                    r#"{"contextLimit":1000,"providerCache":{"mechanism":"gemini-prefix-cache","readReported":true,"writeReported":false}}"#,
                ),
            ),
            "antigravity",
            "gemini-4-neon",
        ),
    );
    let info = service
        .diagnostics(
            &id("ses_one"),
            None,
            &ycoding_core::generation_activity::Service::new(0, 0),
        )
        .unwrap()
        .unwrap();
    assert_eq!(info.context.total.get(), 110);
    assert_eq!(info.context.limit.map(|limit| limit.get()), Some(1000));
    assert_eq!(info.cache.mechanism.0.as_str(), Some("gemini-prefix-cache"));
}

#[test]
fn cache_read_exceeding_context_window_is_marked_unreported() {
    for (msg_id, cache_read, context_used, context_limit, expected_reported) in [
        ("msg_over_limit", 2_238_922, 400_000, 1_000_000, false),
        ("msg_over_used", 600_000, 400_000, 1_000_000, false),
        ("msg_valid", 350_000, 400_000, 1_000_000, true),
    ] {
        let (store, service) = setup();
        let body = format!(
            r#","tokens":{{"input":1000,"output":200,"reasoning":0,"cache":{{"read":{cache_read},"write":0}}}},"cost":0,"diagnostics":{{"contextLimit":{context_limit},"contextUsed":{context_used},"providerCache":{{"mechanism":"provider-reported","readReported":true,"writeReported":false}}}}"#
        );
        put(
            &store,
            msg_id,
            "assistant",
            0,
            &assistant(&body, "antigravity", "gemini-4-neon"),
        );
        let info = service
            .diagnostics(
                &id("ses_one"),
                None,
                &ycoding_core::generation_activity::Service::new(0, 0),
            )
            .unwrap()
            .unwrap();
        assert_eq!(info.cache.read_reported, expected_reported, "{msg_id}");
        assert_eq!(
            info.cache.hit_ratio.is_some(),
            expected_reported,
            "{msg_id}"
        );
    }
}
