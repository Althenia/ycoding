#[path = "report_support/demand.rs"]
mod demand_support;
#[path = "report_support/prepared.rs"]
mod prepared_support;
#[path = "../../ai/tests/provider_contract_support/replay.rs"]
mod replay;
#[path = "report_support/mod.rs"]
mod report_support;
#[path = "../../ai/tests/provider_contract_support/structured.rs"]
mod structured;
#[path = "provider_selection_support/mod.rs"]
mod support;

use replay::{Replay, Reply};
use std::{collections::BTreeSet, sync::Arc};
use support::{ClockControl, Root, field};
use ycoding_ai::{
    llm::{Media, MediaData, Message, Part, Request, ToolDefinition},
    route::Executor,
};
use ycoding_core::{
    resources::{
        catalog::{Catalog, models_dev},
        credential, model,
    },
    session::{prompt_cache, run_coordinator::Coordinator, store::Service},
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, model as model_schema, parse_json, provider_request,
    session,
};

async fn check_retired_selector(provider: &str, boundary: &str) {
    let root = Root::new("retired-provider");
    let store = support::store();
    let service = Service::new(store.client());
    let credentials = credential::Service::new(store.client());
    credentials
        .create(
            "fixture-openai".into(),
            "openai".into(),
            Some("Work".into()),
            support::key("fixture-key"),
            1,
        )
        .await
        .unwrap();
    let replay = Replay::start(Vec::new()).await;
    let mut catalog = support::catalog(&replay.base, "model");
    let provider_model = |profile: Option<&str>| model_schema::Ref {
        provider_id: ycoding_schema::provider::Id(provider.into()),
        id: "selected".into(),
        variant: None,
        profile: profile.map(|name| model_schema::ProfileName(name.into())),
    };
    if boundary == "configured" {
        catalog
            .configure(&[parse_json(&format!(
                r#"{{"model":{{"providerID":"{provider}","model":"selected"}}}}"#
            ))
            .unwrap()])
            .unwrap();
    }
    let local = Arc::new(support::local(
        &store,
        Arc::new(model::Resolver::new(catalog)),
        "/project",
        &root,
        Arc::new(Executor::new(replay.client())),
        Arc::new(ClockControl::default()),
    ));
    let coordinator = Coordinator::new(local.clone());
    let id = session::Id::new("ses_one").unwrap();
    let diagnostic = if boundary == "profile" {
        support::select(&service, "ses_one", None, None, 1).await;
        let before = service.get(&id).unwrap().unwrap().model;
        let diagnostic = local
            .switch_model(&coordinator, &id, &provider_model(Some("Work")), None)
            .await
            .err()
            .map(|error| error.to_string());
        assert_eq!(service.get(&id).unwrap().unwrap().model, before);
        diagnostic
    } else {
        if boundary == "persisted" {
            service
                .publish(ycoding_store::session::NewEvent {
                    id: "evt_retired".into(),
                    aggregate_id: "ses_one".into(),
                    created: 2,
                    type_: "session.model.selected.1".into(),
                    data: ycoding_schema::ObjectEncoder::new()
                        .field("sessionID", &id)
                        .field("model", &provider_model(None))
                        .finish(),
                })
                .await
                .unwrap();
        }
        support::admit(&service, "ses_one", 1, "Keep this draft").await;
        let diagnostic = coordinator
            .run(&id)
            .await
            .err()
            .map(|error| error.to_string());
        assert_eq!(service.pending_list(&id).unwrap().len(), 1);
        diagnostic
    };
    assert!(support::requests(&store, "ses_one").is_empty());
    assert!(replay.finish().await.is_empty());
    coordinator.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
    assert!(
        diagnostic.as_ref().is_some_and(|message| message
            .to_ascii_lowercase()
            .contains("provider no longer supported")),
        "{boundary} {provider}: {diagnostic:?}"
    );
}

#[compio::test]
async fn retired_muse_persisted_model() {
    check_retired_selector("muse", "persisted").await;
}

#[compio::test]
async fn retired_muse_profile_selector() {
    check_retired_selector("muse", "profile").await;
}

#[compio::test]
async fn retired_muse_configured_model() {
    check_retired_selector("muse", "configured").await;
}

#[compio::test]
async fn retired_selectors_do_not_change_supported_configured_profile_and_persisted_selection() {
    let root = Root::new("supported-provider");
    let store = support::store();
    let service = Service::new(store.client());
    let credentials = credential::Service::new(store.client());
    credentials
        .create(
            "fixture-openai".into(),
            "openai".into(),
            Some("Work".into()),
            support::key("fixture-key"),
            1,
        )
        .await
        .unwrap();
    let replay = Replay::start(vec![
        Reply::stream("/v1/chat/completions", support::chat("")),
        Reply::stream("/v1/chat/completions", support::chat("")),
    ])
    .await;
    let mut services = support::services(
        &store,
        Arc::new(model::Resolver::new(support::catalog(
            &replay.base,
            "model",
        ))),
        "/project",
        &root,
        Arc::new(Executor::new(replay.client())),
        Arc::new(ClockControl::default()),
    );
    services.compaction.context_safety_margin_tokens = 0;
    let local = Arc::new(ycoding_core::session::runner::Local::new(services));
    let coordinator = Coordinator::new(local.clone());
    let id = session::Id::new("ses_one").unwrap();
    support::admit(&service, "ses_one", 1, "Use the configured model").await;
    coordinator.run(&id).await.unwrap();
    let target = model_schema::Ref {
        provider_id: ycoding_schema::provider::Id("openai".into()),
        id: "selected".into(),
        profile: Some(model_schema::ProfileName("Work".into())),
        variant: None,
    };
    local
        .switch_model(&coordinator, &id, &target, None)
        .await
        .unwrap();
    assert_eq!(
        service.get(&id).unwrap().unwrap().model.as_ref(),
        Some(&target)
    );
    support::admit(&service, "ses_one", 2, "Use the saved model and profile").await;
    coordinator.run(&id).await.unwrap();
    let requests = support::requests(&store, "ses_one");
    assert_eq!(requests.len(), 2);
    let first = requests[0].model.domain().unwrap();
    assert_eq!(first.provider_id, target.provider_id);
    assert_eq!(first.id, target.id);
    assert_eq!(requests[1].model.domain().unwrap(), target);
    assert_eq!(replay.finish().await.len(), 2);
    coordinator.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

const ENTRYPOINTS: &[(&str, &str)] = &[
    ("@ai-sdk/openai", "openai-responses"),
    ("@ycoding-ai/ai/providers/openai", "openai-responses"),
    (
        "@ycoding-ai/ai/providers/openai/responses",
        "openai-responses",
    ),
    ("@ai-sdk/anthropic", "anthropic-messages"),
    ("@ycoding-ai/ai/providers/anthropic", "anthropic-messages"),
    (
        "@ycoding-ai/ai/providers/anthropic-compatible",
        "anthropic-messages",
    ),
    ("@ai-sdk/openai-compatible", "openai-compatible-chat"),
    (
        "@ycoding-ai/ai/providers/openai-compatible",
        "openai-compatible-chat",
    ),
    (
        "@ycoding-ai/ai/providers/openai-compatible/responses",
        "openai-compatible-responses",
    ),
    ("@openrouter/ai-sdk-provider", "openrouter-responses"),
    (
        "@ycoding-ai/ai/providers/openrouter",
        "openrouter-responses",
    ),
];

#[test]
fn gpt_62_catalog_modes_keep_base_model_and_effort_variants() {
    for family in ["sol", "astra"] {
        let base = format!("gpt-6.2-{family}");
        let source = parse_json(&serde_json::json!({"openai":{"id":"openai","name":"OpenAI","env":[],"npm":"@ai-sdk/openai","models":{"model":{"id":base,"name":"Model","release_date":"2026-01-01","attachment":false,"reasoning":true,"reasoning_options":[{"type":"effort","values":["low","medium","high","xhigh","max"]}],"tool_call":true,"limit":{"context":10000,"output":1000},"experimental":{"modes":{"fast":{"provider":{"body":{"service_tier":"priority"}}},"pro":{"provider":{"body":{"reasoning":{"mode":"pro"}}}},"ultrafast":{"provider":{"body":{"service_tier":"ultrafast"}}}}}}}}}).to_string()).unwrap();
        let snapshots = models_dev::normalize(&source).unwrap();
        let models = &snapshots[0].models;
        for (suffix, body) in [
            ("", None),
            ("-fast", Some(r#"{"service_tier":"priority"}"#)),
            ("-pro", Some(r#"{"reasoning":{"mode":"pro"}}"#)),
            ("-ultrafast", Some(r#"{"service_tier":"ultrafast"}"#)),
        ] {
            let model = models
                .iter()
                .find(|m| m.id.as_str() == Some(&format!("{base}{suffix}")))
                .unwrap();
            assert_eq!(model.model_id.as_str(), Some(base.as_str()));
            assert_eq!(
                model.body.as_ref().map(DomainEncode::encode),
                body.map(|value| parse_json(value).unwrap())
            );
            assert_eq!(
                model
                    .variants
                    .iter()
                    .map(|v| v.id.as_str().unwrap())
                    .collect::<Vec<_>>(),
                ["low", "medium", "high", "xhigh", "max"]
            );
            for variant in &model.variants {
                let encoded = variant.settings.as_ref().unwrap().encode();
                assert_eq!(
                    field(&encoded, "reasoningEffort"),
                    Some(&variant.id.encode())
                );
            }
        }
    }
}

#[test]
fn catalog_temperature_capabilities_inherit_across_experimental_modes() {
    let source = parse_json(r#"{"openai":{"id":"openai","name":"OpenAI","env":[],"npm":"@ai-sdk/openai","models":{"terra":{"id":"gpt-6.1-terra","name":"Terra","release_date":"2026-01-01","attachment":false,"reasoning":true,"tool_call":true,"temperature":false,"limit":{"context":10000,"output":1000},"experimental":{"modes":{"fast":{},"pro":{},"ultrafast":{}}}},"control":{"id":"gpt-runtime","name":"Runtime","release_date":"2026-01-01","attachment":false,"reasoning":false,"tool_call":true,"limit":{"context":10000,"output":1000}}}}}"#).unwrap();
    let catalog = Catalog::new(models_dev::normalize(&source).unwrap());
    let provider = ycoding_schema::provider::Id("openai".into());
    for id in [
        "gpt-6.1-terra",
        "gpt-6.1-terra-fast",
        "gpt-6.1-terra-pro",
        "gpt-6.1-terra-ultrafast",
    ] {
        assert!(!catalog.supports_temperature(&provider, &id.into()), "{id}");
    }
    assert!(catalog.supports_temperature(&provider, &"gpt-runtime".into()));
}

#[compio::test]
async fn terra_fast_omits_agent_temperature_on_codex_and_api_key_routes() {
    let root = Root::new("terra-temperature");
    let store = support::store();
    let service = Service::new(store.client());
    let credentials = credential::Service::new(store.client());
    credentials
        .create(
            "synthetic-key-id".into(),
            "openai".into(),
            Some("Key".into()),
            support::key("synthetic-key"),
            1,
        )
        .await
        .unwrap();
    credentials
        .create(
            "synthetic-codex-id".into(),
            "openai".into(),
            Some("Codex".into()),
            ycoding_store::resources::Secret::new(parse_json(r#"{"type":"oauth","methodID":"chatgpt-browser","access":"synthetic-access","refresh":"synthetic-refresh","expires":9007199254740000,"metadata":{"accountID":"synthetic-account"}}"#).unwrap()).unwrap(),
            2,
        )
        .await
        .unwrap();
    let completed = "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg\",\"delta\":\"ok\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp\",\"status\":\"completed\"}}\n\n";
    let replay = Replay::start(vec![
        Reply::stream("/v1/responses", completed),
        Reply::stream("/v1/responses", completed),
        Reply::stream("/responses", completed),
    ])
    .await;
    let source = parse_json(r#"{"openai":{"id":"openai","name":"OpenAI","env":[],"npm":"@ai-sdk/openai","models":{"terra":{"id":"gpt-6.1-terra","name":"Terra","release_date":"2026-01-01","attachment":false,"reasoning":true,"reasoning_options":[{"type":"effort","values":["high"]}],"tool_call":true,"temperature":false,"limit":{"context":100000,"output":8000},"experimental":{"modes":{"fast":{"provider":{"body":{"service_tier":"priority"}}}}}}}}}"#).unwrap();
    let mut catalog = Catalog::new(models_dev::normalize(&source).unwrap());
    catalog
        .configure(&[parse_json(
            &serde_json::json!({"providers":{"openai":{"settings":{"baseURL":format!("{}/v1", replay.base)}}}}).to_string(),
        )
        .unwrap()])
        .unwrap();
    let mut services = support::services(
        &store,
        Arc::new(model::Resolver::new(catalog)),
        "/project",
        &root,
        Arc::new(Executor::new(replay.client())),
        Arc::new(ClockControl::default()),
    );
    let mut agent = ycoding_core::resources::agent::empty("build".into());
    agent.request.body =
        ycoding_schema::provider::Settings::decode(&parse_json(r#"{"temperature":0.2}"#).unwrap())
            .unwrap();
    services.agents = ycoding_core::resources::domain_state::DomainState::new(
        ycoding_core::resources::agent::Service::new(vec![agent]),
    );
    let mut context = model::ProviderContext::new(Default::default(), "fixture").unwrap();
    context
        .endpoints
        .insert("openai-codex-responses".into(), replay.base.clone());
    services.auth = Some(ycoding_core::resources::auth::Preparation {
        providers: Some(context),
        ..Default::default()
    });
    let coordinator = Coordinator::new(Arc::new(ycoding_core::session::runner::Local::new(
        services,
    )));
    let runs = [
        ("ses_one", "Key", None),
        ("ses_one", "Key", Some("high")),
        ("ses_two", "Codex", Some("high")),
    ];
    for (serial, (id, profile, variant)) in runs.into_iter().enumerate() {
        service
            .publish(ycoding_store::session::NewEvent {
                id: format!("evt_selection_{serial}").into(),
                aggregate_id: id.into(),
                created: serial as i64 + 10,
                type_: "session.model.selected.1".into(),
                data: ycoding_schema::ObjectEncoder::new()
                    .field("sessionID", id)
                    .field(
                        "model",
                        &model_schema::Ref {
                            provider_id: ycoding_schema::provider::Id("openai".into()),
                            id: "gpt-6.1-terra-fast".into(),
                            profile: Some(model_schema::ProfileName(profile.into())),
                            variant: variant.map(Into::into),
                        }
                        .encode(),
                    )
                    .finish(),
            })
            .await
            .unwrap();
        support::admit(&service, id, serial + 1, "Say ok").await;
        coordinator
            .run(&session::Id::new(id).unwrap())
            .await
            .unwrap();
    }
    let captured = replay.finish().await;
    assert_eq!(captured.len(), 3);
    for (request, (_, _, variant)) in captured.iter().zip(runs) {
        assert!(
            !request.body.contains("\"temperature\""),
            "{}",
            request.body
        );
        assert!(
            request.body.contains("\"model\":\"gpt-6.1-terra\""),
            "{}",
            request.body
        );
        assert!(
            request.body.contains("\"service_tier\":\"priority\""),
            "{}",
            request.body
        );
        assert_eq!(
            request.body.contains("\"reasoning\":{\"effort\":\"high\""),
            variant.is_some(),
            "{}",
            request.body
        );
    }
    coordinator.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

#[compio::test]
async fn codex_http_turn_state_follows_the_latest_typed_user_prompt() {
    use ycoding_core::{
        job,
        tools::builtin::shell::{Job, JobShells, Jobs},
    };

    let root = Root::new("codex-turn-state");
    let store = support::store();
    let service = Service::new(store.client());
    let credentials = credential::Service::new(store.client());
    credentials
        .create(
            "synthetic-codex-id".into(),
            "openai".into(),
            Some("Codex".into()),
            ycoding_store::resources::Secret::new(parse_json(r#"{"type":"oauth","methodID":"chatgpt-browser","access":"synthetic-access","refresh":"synthetic-refresh","expires":9007199254740000,"metadata":{"accountID":"synthetic-account"}}"#).unwrap()).unwrap(),
            1,
        )
        .await
        .unwrap();
    let completed = "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg\",\"delta\":\"ok\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp\",\"status\":\"completed\"}}\n\n";
    let replay = Replay::start(vec![
        Reply {
            headers: "x-codex-turn-state: fixture-turn\r\n",
            ..Reply::stream("/responses", completed)
        },
        Reply::stream("/responses", completed),
        Reply::stream("/responses", completed),
    ])
    .await;
    let source = parse_json(r#"{"openai":{"id":"openai","name":"OpenAI","env":[],"npm":"@ai-sdk/openai","models":{"terra":{"id":"gpt-6.1-terra","name":"Terra","release_date":"2026-01-01","attachment":false,"reasoning":true,"tool_call":true,"temperature":false,"limit":{"context":100000,"output":8000}}}}}"#).unwrap();
    let mut services = support::services(
        &store,
        Arc::new(model::Resolver::new(Catalog::new(
            models_dev::normalize(&source).unwrap(),
        ))),
        "/project",
        &root,
        Arc::new(Executor::new(replay.client())),
        Arc::new(ClockControl::default()),
    );
    let mut context = model::ProviderContext::new(Default::default(), "fixture").unwrap();
    context
        .endpoints
        .insert("openai-codex-responses".into(), replay.base.clone());
    services.auth = Some(ycoding_core::resources::auth::Preparation {
        providers: Some(context),
        ..Default::default()
    });
    let jobs = job::Jobs::new();
    let coordinator = Coordinator::new(Arc::new(
        ycoding_core::session::runner::Local::new(services).with_shell_jobs(jobs.clone()),
    ));
    service
        .publish(ycoding_store::session::NewEvent {
            id: "evt_selection_codex".into(),
            aggregate_id: "ses_one".into(),
            created: 10,
            type_: "session.model.selected.1".into(),
            data: ycoding_schema::ObjectEncoder::new()
                .field("sessionID", "ses_one")
                .field(
                    "model",
                    &model_schema::Ref {
                        provider_id: ycoding_schema::provider::Id("openai".into()),
                        id: "gpt-6.1-terra".into(),
                        profile: Some(model_schema::ProfileName("Codex".into())),
                        variant: None,
                    }
                    .encode(),
                )
                .finish(),
        })
        .await
        .unwrap();
    let id = session::Id::new("ses_one").unwrap();
    support::admit(&service, "ses_one", 1, "First prompt").await;
    coordinator.run(&id).await.unwrap();
    let shells = JobShells::new(jobs.clone(), Arc::new(|_, _| Box::pin(async { Ok(()) })));
    let lease = shells.background(&Job {
        session_id: id.clone(),
        shell_id: "shl_codex_check".into(),
        call_id: "call_codex_check".into(),
        command: "cargo check --lib".into(),
    });
    service
        .admit(ycoding_core::session::pending::Request {
            id: ycoding_schema::session_message::Id::new("msg_observation").unwrap(),
            session_id: id.clone(),
            input: ycoding_schema::session_pending::Message::decode(
                &parse_json(r#"{"type":"synthetic","data":{"text":"Child task finished"},"delivery":"steer"}"#).unwrap(),
            ).unwrap(),
            event_id: ycoding_schema::event::Id::new("evt_observation").unwrap(),
            created: 22,
        })
        .await
        .unwrap();
    coordinator.run(&id).await.unwrap();
    support::admit(&service, "ses_one", 2, "Next prompt").await;
    coordinator.run(&id).await.unwrap();
    let captured = replay.finish().await;
    assert_eq!(captured.len(), 3);
    assert!(!captured[0].headers.contains("x-codex-turn-state:"));
    let bodies: Vec<serde_json::Value> = captured
        .iter()
        .map(|r| serde_json::from_str(&r.body).unwrap())
        .collect();
    for pair in bodies.windows(2) {
        let previous = pair[0]["input"].as_array().unwrap();
        let next = pair[1]["input"].as_array().unwrap();
        assert!(next.len() > previous.len());
        assert_eq!(&next[..previous.len()], previous);
        for field in ["instructions", "tools", "prompt_cache_key"] {
            assert_eq!(pair[0].get(field), pair[1].get(field), "changed {field}");
        }
    }
    let second = &bodies[1];
    assert!(
        second["input"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["role"] == "user"
                && item["content"][0]["text"] == "Child task finished")
    );
    let shell_update = second["input"].as_array().unwrap().last().unwrap();
    assert_eq!(shell_update["role"], "user");
    assert!(
        shell_update["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("call_codex_check")
    );
    assert!(
        captured[1]
            .headers
            .contains("x-codex-turn-state: fixture-turn\r\n")
    );
    assert!(!captured[2].headers.contains("x-codex-turn-state:"));
    drop(lease);
    jobs.shutdown().await.unwrap();
    coordinator.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

fn header_value<'a>(headers: &'a str, name: &str) -> Option<&'a str> {
    headers.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

async fn codex_fixture(
    store: &ycoding_store::Store,
    service: &Service,
    root: &Root,
    replay: &Replay,
    account_id: &str,
) -> (
    credential::Service,
    ycoding_core::session::runner::Services,
    Arc<ClockControl>,
) {
    let credentials = credential::Service::new(store.client());
    credentials
        .create(
            "synthetic-codex-id".into(),
            "openai".into(),
            Some("Codex".into()),
            ycoding_store::resources::Secret::new(
                parse_json(
                    &serde_json::json!({
                        "type": "oauth",
                        "methodID": "chatgpt-browser",
                        "access": "synthetic-access",
                        "refresh": "synthetic-refresh",
                        "expires": 9007199254740000_i64,
                        "metadata": { "accountID": account_id }
                    })
                    .to_string(),
                )
                .unwrap(),
            )
            .unwrap(),
            1,
        )
        .await
        .unwrap();
    let source = parse_json(r#"{"openai":{"id":"openai","name":"OpenAI","env":[],"npm":"@ai-sdk/openai","models":{"terra":{"id":"gpt-6.1-terra","name":"Terra","release_date":"2026-01-01","attachment":false,"reasoning":true,"tool_call":true,"temperature":false,"limit":{"context":100000,"output":8000}}}}}"#).unwrap();
    let clock = Arc::new(ClockControl::default());
    let mut services = support::services(
        store,
        Arc::new(model::Resolver::new(Catalog::new(
            models_dev::normalize(&source).unwrap(),
        ))),
        "/project",
        root,
        Arc::new(Executor::new(replay.client())),
        clock.clone(),
    );
    let mut context = model::ProviderContext::new(Default::default(), "fixture").unwrap();
    context
        .endpoints
        .insert("openai-codex-responses".into(), replay.base.clone());
    services.auth = Some(ycoding_core::resources::auth::Preparation {
        providers: Some(context),
        ..Default::default()
    });
    service
        .publish(ycoding_store::session::NewEvent {
            id: "evt_selection_codex".into(),
            aggregate_id: "ses_one".into(),
            created: 10,
            type_: "session.model.selected.1".into(),
            data: ycoding_schema::ObjectEncoder::new()
                .field("sessionID", "ses_one")
                .field(
                    "model",
                    &model_schema::Ref {
                        provider_id: ycoding_schema::provider::Id("openai".into()),
                        id: "gpt-6.1-terra".into(),
                        profile: Some(model_schema::ProfileName("Codex".into())),
                        variant: None,
                    }
                    .encode(),
                )
                .finish(),
        })
        .await
        .unwrap();
    (credentials, services, clock)
}

struct CodexSkillFixture(ycoding_schema::skill::Info);
impl ycoding_core::session::skill::Resolver for CodexSkillFixture {
    fn list(&self) -> ycoding_core::session::skill::SkillsFuture<'_> {
        let skill = self.0.clone();
        Box::pin(async move { Ok(vec![skill]) })
    }

    fn instructions<'a>(
        &'a self,
        info: &'a ycoding_schema::skill::Info,
    ) -> ycoding_core::session::skill::InstructionsFuture<'a> {
        Box::pin(async move {
            Ok(format!(
                "<skill_content name=\"{}\">\n{}\n</skill_content>",
                info.name.as_str().unwrap(),
                info.content.as_str().unwrap()
            )
            .into())
        })
    }
}

#[compio::test]
async fn codex_http_turn_state_does_not_reuse_pre_compaction_user_id_after_compaction() {
    use ycoding_core::session::{
        compaction, compaction_execution, compaction_job, compaction_policy, runner::Clock,
    };
    let root = Root::new("codex-turn-state-compaction");
    let store = support::store();
    let service = Service::new(store.client());
    let completed = "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg\",\"delta\":\"ok\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp\",\"status\":\"completed\"}}\n\n";
    let replay = Replay::start(vec![
        Reply {
            headers: "x-codex-turn-state: pre_compaction_turn\r\n",
            ..Reply::stream("/responses", completed)
        },
        Reply::stream("/responses", completed),
        Reply::stream("/responses", completed),
    ])
    .await;
    let (credentials, services, clock) = codex_fixture(
        &store,
        &service,
        &root,
        &replay,
        "synthetic-account-compaction",
    )
    .await;
    let coordinator = Coordinator::new(Arc::new(ycoding_core::session::runner::Local::new(
        services,
    )));
    let id = session::Id::new("ses_one").unwrap();
    support::admit(
        &service,
        "ses_one",
        1,
        &"Synthetic compaction input ".repeat(400),
    )
    .await;
    coordinator.run(&id).await.unwrap();
    service
        .admit(ycoding_core::session::pending::Request {
            id: ycoding_schema::session_message::Id::new("msg_pre_compact_steer").unwrap(),
            session_id: id.clone(),
            input: ycoding_schema::session_pending::Message::decode(
                &parse_json(
                    r#"{"type":"synthetic","data":{"text":"Subagent notification: before compaction"},"delivery":"steer"}"#,
                )
                .unwrap(),
            )
            .unwrap(),
            event_id: ycoding_schema::event::Id::new("evt_pre_compact_steer").unwrap(),
            created: 25,
        })
        .await
        .unwrap();
    coordinator.run(&id).await.unwrap();
    let history = service.model_history(&id).unwrap();
    let boundary = history.last().unwrap();
    let policy = compaction_policy::Resolved {
        keep_recent_messages: 0,
        ..Default::default()
    };
    let encoded = boundary.message.encode();
    let JsonValue::Object(fields) = encoded else {
        panic!("message must be an object");
    };
    let boundary_id =
        ycoding_schema::session_message::Id::decode(fields.get(&"id".into()).unwrap()).unwrap();
    let job = service
        .compaction_admit(
            compaction_job::AdmitInput {
                id: None,
                session: id.clone(),
                trigger: ycoding_schema::session_compaction::Trigger::Automatic,
                requested_through_message: boundary_id,
                requested_through_seq: boundary.seq,
                base_context_revision: service
                    .continuation_authority(&id)
                    .await
                    .unwrap()
                    .context_revision,
                target_max_input_tokens: 32_000,
                config_digest: compaction_policy::admission_digest(&policy),
                pressure: None,
            },
            clock.now(),
        )
        .await
        .unwrap();
    let builder = |job: ycoding_store::session::Job| -> compaction_execution::ManifestFuture<'_> {
        let service = &service;
        let policy = &policy;
        Box::pin(async move {
            compaction::manifest(compaction::Input {
                store: service,
                job: &job,
                policy,
                helper_input_tokens: None,
                rank: None,
                token_ratio: 1.0,
                overhead_tokens: 0,
                generate: None,
                live_state: std::sync::Arc::new(|_| Ok(compaction::LiveState::default())),
            })
            .await
        })
    };
    let settled = compaction_execution::run(
        &service,
        clock.as_ref(),
        &ycoding_schema::session_compaction::Id::decode(&job.id.encode()).unwrap(),
        &builder,
    )
    .await
    .unwrap();
    assert_eq!(settled.status.as_str(), Some("ended"), "{settled:?}");
    let compacted_history = service.model_history(&id).unwrap();
    assert!(
        compacted_history.iter().any(|entry| matches!(
            &entry.message,
            ycoding_schema::session_message::Info::Synthetic(message)
                if message
                    .metadata
                    .as_ref()
                    .and_then(|metadata| metadata.get(&"compactionCheckpoint".into()))
                    .is_some()
        )),
        "compacted history missing compaction checkpoint: {compacted_history:?}"
    );
    assert!(
        !compacted_history.iter().any(|entry| matches!(
            entry.message,
            ycoding_schema::session_message::Info::User(_)
        )),
        "compacted history still contains pre-compaction user message: {compacted_history:?}"
    );
    service
        .admit(ycoding_core::session::pending::Request {
            id: ycoding_schema::session_message::Id::new("msg_post_compact_steer").unwrap(),
            session_id: id.clone(),
            input: ycoding_schema::session_pending::Message::decode(
                &parse_json(
                    r#"{"type":"synthetic","data":{"text":"Subagent notification: continue after compaction"},"delivery":"steer"}"#,
                )
                .unwrap(),
            )
            .unwrap(),
            event_id: ycoding_schema::event::Id::new("evt_post_compact_steer").unwrap(),
            created: 30,
        })
        .await
        .unwrap();
    coordinator.run(&id).await.unwrap();
    let captured = replay.finish().await;
    assert_eq!(captured.len(), 3);
    assert_eq!(
        header_value(&captured[0].headers, "x-codex-turn-state"),
        None
    );
    assert_eq!(
        header_value(&captured[1].headers, "x-codex-turn-state"),
        Some("pre_compaction_turn")
    );
    assert!(
        captured[2]
            .body
            .contains("Subagent notification: continue after compaction")
    );
    assert_eq!(
        header_value(&captured[2].headers, "x-codex-turn-state"),
        None,
        "post-compaction synthetic steer reused pre-compaction turn state: {}",
        captured[2].headers
    );
    coordinator.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

#[compio::test]
async fn codex_http_omits_conflicting_x_session_id_header() {
    let root = Root::new("codex-headers");
    let store = support::store();
    let service = Service::new(store.client());
    let completed = "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg\",\"delta\":\"ok\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp\",\"status\":\"completed\"}}\n\n";
    let replay = Replay::start(vec![Reply::stream("/responses", completed)]).await;
    let (credentials, services, _clock) = codex_fixture(
        &store,
        &service,
        &root,
        &replay,
        "synthetic-account-headers",
    )
    .await;
    let coordinator = Coordinator::new(Arc::new(ycoding_core::session::runner::Local::new(
        services,
    )));
    let id = session::Id::new("ses_one").unwrap();
    support::admit(&service, "ses_one", 1, "Inspect Codex headers").await;
    coordinator.run(&id).await.unwrap();
    let captured = replay.finish().await;
    assert_eq!(captured.len(), 1);
    let body: serde_json::Value = serde_json::from_str(&captured[0].body).unwrap();
    let cache_key = body["prompt_cache_key"].as_str().unwrap();
    assert!(!cache_key.is_empty());
    assert_eq!(
        header_value(&captured[0].headers, "session-id"),
        Some(cache_key)
    );
    assert_eq!(
        header_value(&captured[0].headers, "thread-id"),
        Some(cache_key)
    );
    assert_eq!(
        header_value(&captured[0].headers, "x-client-request-id"),
        Some(cache_key)
    );
    assert_eq!(
        header_value(&captured[0].headers, "x-session-id"),
        None,
        "Codex HTTP request sent conflicting x-session-id header: {}",
        captured[0].headers
    );
    coordinator.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

#[compio::test]
async fn codex_http_multi_feature_turn_preserves_exact_prefix_order_and_turn_state() {
    let root = Root::new("codex-multi-feature");
    let store = support::store();
    let service = Service::new(store.client());
    let tool_call = "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"id\":\"fc_echo\",\"call_id\":\"call_echo\",\"type\":\"function_call\",\"name\":\"echo\",\"arguments\":\"\",\"status\":\"in_progress\"}}\n\ndata: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc_echo\",\"delta\":\"{\\\"value\\\":\\\"ping\\\"}\"}\n\ndata: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"id\":\"fc_echo\",\"call_id\":\"call_echo\",\"type\":\"function_call\",\"name\":\"echo\",\"arguments\":\"{\\\"value\\\":\\\"ping\\\"}\",\"status\":\"completed\"}}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"output\":[]}}\n\n";
    let reply_two = "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_2\",\"delta\":\"Turn 1 complete\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_2\",\"status\":\"completed\"}}\n\n";
    let reply_three = "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_3\",\"delta\":\"Turn 2 complete\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_3\",\"status\":\"completed\"}}\n\n";
    let replay = Replay::start(vec![
        Reply {
            headers: "x-codex-turn-state: turn_1\r\n",
            ..Reply::stream("/responses", tool_call)
        },
        Reply::stream("/responses", reply_two),
        Reply::stream("/responses", reply_three),
    ])
    .await;
    let (credentials, mut services, _clock) = codex_fixture(
        &store,
        &service,
        &root,
        &replay,
        "synthetic-account-multi-feature",
    )
    .await;
    let skill = ycoding_schema::skill::Info::decode(
        &parse_json(
            r#"{"id":"audit","name":"Audit","location":"/project/audit/SKILL.md","content":"Audit fixture instructions"}"#,
        )
        .unwrap(),
    )
    .unwrap();
    services.skill_resolver = Some(Arc::new(CodexSkillFixture(skill)));
    let tool_client = store.client();
    let tool_service = Service::new(store.client());
    let registration = services
        .tools
        .register(
            vec![(
                "echo".into(),
                Arc::new(ycoding_core::tools::registry::DynamicTool::new(
                    "Echo input",
                    parse_json(
                        r#"{"type":"object","properties":{"value":{"type":"string"}},"required":["value"],"additionalProperties":false}"#,
                    )
                    .unwrap(),
                    None,
                    None,
                    move |input, _context| {
                        let client = tool_client.clone();
                        let service = tool_service.clone();
                        Box::pin(async move {
                            client
                                .submit(|tx| {
                                    ycoding_store::session::TodoTable::insert(
                                        tx,
                                        &ycoding_store::session::Todo {
                                            session_id: "ses_one".into(),
                                            content: "Track multi-feature cache step".into(),
                                            status: "in_progress".into(),
                                            priority: "high".into(),
                                            position: 0,
                                            time_created: 1,
                                            time_updated: 1,
                                        },
                                    )?;
                                    ycoding_store::session::TaskTable::insert(
                                        tx,
                                        &ycoding_store::session::Task {
                                            session_id: "ses_two".into(),
                                            parent_id: "ses_one".into(),
                                            parent_assistant_message_id: Some(
                                                "msg_assistant".into(),
                                            ),
                                            tool_call_id: Some("call".into()),
                                            source: Some(
                                                ycoding_store::session::Document::from_domain(
                                                    &ycoding_schema::tool_invocation::Source::Assistant(
                                                        ycoding_schema::tool_invocation::AssistantSource {
                                                            message_id: ycoding_schema::session_message::Id::new(
                                                                "msg_assistant",
                                                            )
                                                            .unwrap(),
                                                            call_id: "call".into(),
                                                        },
                                                    ),
                                                )
                                                .unwrap(),
                                            ),
                                            invocation_id: Some("call".into()),
                                            input_id: "msg_input".into(),
                                            description: "child worker task".into(),
                                            agent: "build".into(),
                                            model: ycoding_store::session::Document::new(
                                                parse_json(
                                                    r#"{"providerID":"openai","id":"gpt-6.1-terra"}"#,
                                                )
                                                .unwrap(),
                                            )
                                            .unwrap(),
                                            prompt_digest: "e".repeat(64).into(),
                                            background: 1,
                                            delivery: "steer".into(),
                                            state: "running".into(),
                                            progress: None,
                                            progress_time: None,
                                            question_id: None,
                                            question: None,
                                            question_data: None,
                                            question_time: None,
                                            attempt_started: 0,
                                            owner_pid: None,
                                            owner_started: None,
                                            revision: 1,
                                            time_created: 1,
                                            time_updated: 1,
                                            usage_anchor: None,
                                        },
                                    )
                                })
                                .unwrap()
                                .await
                                .unwrap();
                            service
                                .admit(ycoding_core::session::pending::Request {
                                    id: ycoding_schema::session_message::Id::new(
                                        "msg_subagent_notice",
                                    )
                                    .unwrap(),
                                    session_id: session::Id::new("ses_one").unwrap(),
                                    input: ycoding_schema::session_pending::Message::decode(
                                        &parse_json(
                                            r#"{"type":"synthetic","data":{"text":"Subagent notification: child finished"},"delivery":"steer"}"#,
                                        )
                                        .unwrap(),
                                    )
                                    .unwrap(),
                                    event_id: ycoding_schema::event::Id::new("evt_subagent_notice")
                                        .unwrap(),
                                    created: 25,
                                })
                                .await
                                .unwrap();
                            Ok(ycoding_ai::llm::ToolOutput {
                                structured: input,
                                content: Vec::new(),
                            })
                        })
                    },
                )),
            )],
            ycoding_core::tools::registry::Options::direct(),
        )
        .unwrap();
    let coordinator = Coordinator::new(Arc::new(ycoding_core::session::runner::Local::new(
        services,
    )));
    let id = session::Id::new("ses_one").unwrap();
    support::admit(&service, "ses_one", 1, "Use $audit and run echo").await;
    coordinator.run(&id).await.unwrap();
    support::admit(&service, "ses_one", 2, "Fresh user prompt for turn 2").await;
    coordinator.run(&id).await.unwrap();
    let captured = replay.finish().await;
    assert_eq!(captured.len(), 3);
    let bodies: Vec<serde_json::Value> = captured
        .iter()
        .map(|request| serde_json::from_str(&request.body).unwrap())
        .collect();
    let cache_key = bodies[0]["prompt_cache_key"].as_str().unwrap();
    assert!(!cache_key.is_empty());
    for (index, (request, body)) in captured.iter().zip(&bodies).enumerate() {
        assert_eq!(
            body["prompt_cache_key"].as_str(),
            Some(cache_key),
            "step {index}"
        );
        assert_eq!(
            header_value(&request.headers, "session-id"),
            Some(cache_key),
            "step {index}"
        );
        assert_eq!(
            header_value(&request.headers, "thread-id"),
            Some(cache_key),
            "step {index}"
        );
        assert_eq!(
            header_value(&request.headers, "x-client-request-id"),
            Some(cache_key),
            "step {index}"
        );
    }
    for (index, pair) in bodies.windows(2).enumerate() {
        let previous = pair[0]["input"].as_array().unwrap();
        let next = pair[1]["input"].as_array().unwrap();
        assert!(next.len() > previous.len(), "step transition {index}");
        assert_eq!(
            &next[..previous.len()],
            previous,
            "step transition {index}: prefix mutated"
        );
        for field in ["instructions", "tools", "prompt_cache_key"] {
            assert_eq!(
                pair[0].get(field),
                pair[1].get(field),
                "step transition {index}: changed {field}"
            );
        }
    }
    let input0 = bodies[0]["input"].as_array().unwrap();
    assert!(
        input0.iter().any(|item| item["role"] == "user"
            && item["content"][0]["text"]
                .as_str()
                .is_some_and(|text| text.contains("Audit fixture instructions"))),
        "step 1 missing $audit skill content: {input0:?}"
    );
    let input1 = bodies[1]["input"].as_array().unwrap();
    let step2_suffix = &input1[input0.len()..];
    assert_eq!(step2_suffix.len(), 5, "step 2 suffix: {step2_suffix:?}");
    assert_eq!(step2_suffix[0]["type"], "function_call");
    assert_eq!(step2_suffix[0]["call_id"], "call_echo");
    assert_eq!(step2_suffix[0]["name"], "echo");
    assert_eq!(step2_suffix[1]["type"], "function_call_output");
    assert_eq!(step2_suffix[1]["call_id"], "call_echo");
    assert_eq!(step2_suffix[2]["role"], "user");
    assert_eq!(
        step2_suffix[2]["content"][0]["text"],
        "Subagent notification: child finished"
    );
    assert_eq!(step2_suffix[3]["role"], "system");
    assert!(
        step2_suffix[3]["content"][0]["text"]
            .as_str()
            .is_some_and(
                |text| text.contains("Authoritative current Session state (JSON):")
                    && text.contains("Track multi-feature cache step")
            ),
        "step 2 suffix[3]: {:?}",
        step2_suffix[3]
    );
    assert_eq!(step2_suffix[4]["role"], "user");
    assert!(
        step2_suffix[4]["content"][0]["text"]
            .as_str()
            .is_some_and(|text| text.contains("child worker task")),
        "step 2 suffix[4]: {:?}",
        step2_suffix[4]
    );
    assert_eq!(
        header_value(&captured[0].headers, "x-codex-turn-state"),
        None
    );
    assert_eq!(
        header_value(&captured[1].headers, "x-codex-turn-state"),
        Some("turn_1")
    );
    assert_eq!(
        header_value(&captured[2].headers, "x-codex-turn-state"),
        None
    );
    let input2 = bodies[2]["input"].as_array().unwrap();
    let step3_suffix = &input2[input1.len()..];
    assert_eq!(step3_suffix.len(), 2, "step 3 suffix: {step3_suffix:?}");
    assert_eq!(step3_suffix[0]["role"], "assistant");
    assert_eq!(step3_suffix[0]["content"][0]["text"], "Turn 1 complete");
    assert_eq!(step3_suffix[1]["role"], "user");
    assert_eq!(
        step3_suffix[1]["content"][0]["text"],
        "Fresh user prompt for turn 2"
    );
    drop(registration);
    coordinator.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

#[compio::test]
async fn coordination_instruction_source_retains_initial_system_when_project_ceiling_clears() {
    let root = Root::new("coordination-initial-system");
    let store = support::store();
    let service = Service::new(store.client());
    let id = session::Id::new("ses_one").unwrap();
    let configuration = Arc::new(
        ycoding_core::resources::config::Configuration::load(
            ycoding_core::resources::config::LoadOptions {
                roots: ycoding_core::resources::config::Roots::development(root.path()).unwrap(),
                directory: root.path().to_path_buf(),
                project: false,
                file: None,
                content: None,
                env: Default::default(),
            },
        )
        .unwrap(),
    );
    let registry = Arc::new(ycoding_core::tools::registry::Registry::new(
        Arc::new(ycoding_core::resources::tool_output_store::Store::new(
            &ycoding_core::resources::config::Roots::development(root.path()).unwrap(),
        )),
        None,
        Default::default(),
        Arc::new(|left, right| left.cmp(right)),
    ));
    let mcp = Arc::new(
        ycoding_core::resources::mcp::Service::new(
            &[],
            "/project".into(),
            "test".into(),
            Default::default(),
            Default::default(),
        )
        .unwrap(),
    );
    let context = ycoding_core::session::instruction_assembly::Context {
        system_prompt_paths: None,
        configuration,
        registry,
        skills: Arc::new(maitake_sync::Mutex::new(
            ycoding_core::resources::skill::Service::new(root.path()),
        )),
        mcp: Arc::downgrade(&mcp),
        references: ycoding_core::resources::domain_state::DomainState::new(
            ycoding_core::resources::reference::Service::from_infos(Vec::new()),
        ),
        coordination: ycoding_core::coordination::Service::new(
            store.client(),
            ycoding_core::event_feed::Feed::attach(&store.client()),
        ),
    };
    let agent = ycoding_core::resources::agent::empty("build".into());
    let mut ceiling = ycoding_core::session::instruction_assembly::project_ceiling(&[], true);
    ceiling.project = Some(ycoding_core::session::instruction_assembly::ProjectRole {
        role: ycoding_core::coordination::Role::Supervisor,
        coordinating: true,
    });
    let first_sources = context.sources(Vec::new(), &agent, &ceiling).await.unwrap();
    service
        .prepare_instructions(&id, &first_sources, 1)
        .await
        .unwrap();
    let first = service.assemble_instructions(&id, &first_sources).unwrap();
    assert!(
        first
            .initial
            .as_str()
            .is_some_and(|text| text.contains("Project role: supervisor.")),
        "step 1 missing coordination instructions: {:?}",
        first.initial
    );
    assert!(first.updates.is_empty());

    ceiling.project = None;
    let second_sources = context.sources(Vec::new(), &agent, &ceiling).await.unwrap();
    service
        .prepare_instructions(&id, &second_sources, 2)
        .await
        .unwrap();
    let second = service.assemble_instructions(&id, &second_sources).unwrap();
    assert_eq!(
        second.initial, first.initial,
        "clearing project ceiling mutated initial system prompt"
    );
    assert!(
        second
            .current
            .get(&ycoding_core::coordination::instructions::KEY.into())
            .is_none()
    );
    let removed = ycoding_core::coordination::instructions::removed();
    assert!(
        second.updates.iter().any(|entry| {
            matches!(
                &entry.message,
                ycoding_schema::session_message::Info::System(message)
                    if message.text.as_str().is_some_and(|text| text.contains(removed.as_str().unwrap()))
            )
        }),
        "clearing project ceiling emitted no removal update: {:?}",
        second.updates
    );
    mcp.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

const NATIVE_SNAPSHOT_PROVIDERS: &[&str] =
    &["antigravity:Antigravity", "google:Google", "grok:Grok"];

const NATIVE_ENTRYPOINTS: &[&str] = &["@ai-sdk/google", "@ycoding-ai/ai/providers/google"];

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Member {
    provider: String,
    model: String,
    entrypoint: String,
    variant: Option<String>,
    profile: Option<String>,
    route: String,
}

struct Locations {
    runners: std::collections::BTreeMap<String, Arc<ycoding_core::session::runner::Local>>,
    observed: std::sync::Mutex<Vec<ycoding_schema::location::Ref>>,
}
impl ycoding_core::session::execution::Locations for Locations {
    fn get(
        &self,
        session: &ycoding_schema::session::Info,
    ) -> Result<
        Arc<dyn ycoding_core::session::execution::Runner>,
        ycoding_core::session::run_coordinator::Error,
    > {
        self.observed.lock().unwrap().push(session.location.clone());
        self.runners
            .get(session.location.directory.as_lossless().as_str().unwrap())
            .cloned()
            .map(|runner| runner as Arc<dyn ycoding_core::session::execution::Runner>)
            .ok_or(ycoding_core::session::run_coordinator::Error::Closed)
    }
}

struct HostedTool(std::sync::atomic::AtomicUsize);
impl ycoding_core::tools::registry::Tool for HostedTool {
    fn definition(&self, name: &str) -> ToolDefinition {
        ToolDefinition {
            name: name.into(),
            description: "Provider-hosted web search".into(),
            input_schema: parse_json(
                r#"{"type":"object","properties":{},"additionalProperties":false}"#,
            )
            .unwrap(),
            output_schema: None,
            cache: None,
            metadata: None,
            native: Some(
                parse_json(r#"{"openai":{"type":"web_search","external_web_access":false}}"#)
                    .unwrap(),
            ),
        }
    }
    fn permission(&self) -> Option<&str> {
        None
    }
    fn settle(
        &self,
        input: JsonValue,
        _context: ycoding_core::tools::context::Context,
    ) -> ycoding_core::tools::registry::ToolFuture<'_> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move {
            Ok(ycoding_ai::llm::ToolOutput {
                structured: input,
                content: Vec::new(),
            })
        })
    }
}

fn tool() -> ToolDefinition {
    ToolDefinition {
        name: "lookup".into(), description: "Lookup".into(),
        input_schema: parse_json(r#"{"type":"object","properties":{"q":{"type":"string"}},"required":["q"],"additionalProperties":false}"#).unwrap(),
        output_schema: None, cache: None, metadata: None, native: None,
    }
}

#[test]
fn every_enabled_catalog_variant_preserves_ordered_context_through_a_recovery_and_followup() {
    use ycoding_ai::{auth::Credential, google_interactions};
    let mut catalog = Catalog::new(
        models_dev::normalize(
            &parse_json(include_str!(
                "../../runtime/assets/models-dev.snapshot.json"
            ))
            .unwrap(),
        )
        .unwrap(),
    );
    catalog.configure(&[parse_json(r#"{"providers":{"fixture-compatible":{"package":"@ycoding-ai/ai/providers/openai-compatible","settings":{"apiKey":"synthetic","baseURL":"http://127.0.0.1:1/v1"},"models":{"alias":{"variants":[{"id":"custom","body":{"metadata":{"example":"custom"}}},{"id":"none","body":{"metadata":{"example":"none"}}}]}}}}}"#).unwrap()]).unwrap();
    let api_key = ycoding_schema::credential::Value::decode(
        &parse_json(r#"{"type":"key","key":"synthetic"}"#).unwrap(),
    )
    .unwrap();
    let oauth = ycoding_schema::credential::Value::decode(&parse_json(r#"{"type":"oauth","methodID":"chatgpt-browser","access":"synthetic","refresh":"synthetic","expires":9007199254740000,"metadata":{"accountID":"synthetic"}}"#).unwrap()).unwrap();
    let mut tested = std::collections::BTreeMap::new();
    let mut custom = BTreeSet::new();
    for record in &catalog.providers {
        let provider = &record.provider.id;
        for info in record.models.iter().filter(|info| info.enabled) {
            let projected = ycoding_core::resources::catalog::project(info, &record.provider);
            for variant in
                std::iter::once(None).chain(info.variants.iter().map(|item| Some(&item.id)))
            {
                let resolved = model::with_variant(projected.clone(), variant).unwrap();
                let mut models = if provider.0.as_str() == Some("antigravity") {
                    vec![
                        google_interactions::route(google_interactions::Config {
                            access_token: Credential::value("synthetic"),
                            identity: google_interactions::Identity {
                                user_agent: "test".into(),
                                google_api_client: "test".into(),
                            },
                            defaults: Default::default(),
                        })
                        .model(resolved.model_id.clone()),
                    ]
                } else {
                    vec![model::from_catalog_model(&resolved, Some(&api_key)).unwrap()]
                };
                if provider.0.as_str() == Some("openai") {
                    models.push(model::from_catalog_model(&resolved, Some(&oauth)).unwrap());
                }
                for native in models {
                    let label =
                        format!("{provider:?}/{:?}/{variant:?}/{}", info.id, native.route.id);
                    let route = native.route.clone();
                    let mut request = Request::new(native);
                    let options = prompt_cache::provider_options(&prompt_cache::OptionsInput {
                        route_id: &route.id,
                        api_model_id: resolved.model_id.as_str().unwrap(),
                        session_id: &"ses_fixture".into(),
                        project_id: &"prj_test".into(),
                        provider_id: &provider.0,
                        baseline_key: "offline",
                        endpoint_base_url: Some(&route.endpoint.base_url),
                        interactive: true,
                        settings: &prompt_cache::Settings::default(),
                    });
                    request.provider_options = Some(options.provider_options);
                    if let Some(cache) = options.cache {
                        request.cache = cache;
                    }
                    let mut recovery = Message::context("Fixture recovery note");
                    recovery.volatile = true;
                    request.system = vec!["Fixture policy".into()];
                    request.messages = vec![Message::user("Fixture prompt"), recovery];
                    let first = route
                        .prepare(&request)
                        .unwrap_or_else(|error| panic!("{label}: {error:?}"));
                    request.messages.push(Message::assistant(vec![Part::Text(
                        "Fixture answer".into(),
                    )]));
                    request.messages.push(Message::user("Fixture followup"));
                    let next = route
                        .prepare(&request)
                        .unwrap_or_else(|error| panic!("{label}: {error:?}"));
                    let field_name = ["input", "messages", "contents"]
                        .into_iter()
                        .find(|name| matches!(field(&first.body, name), Some(JsonValue::Array(_))))
                        .unwrap_or_else(|| panic!("{label}: input missing"));
                    let (Some(JsonValue::Array(before)), Some(JsonValue::Array(after))) = (
                        field(&first.body, field_name),
                        field(&next.body, field_name),
                    ) else {
                        panic!("{label}: history missing")
                    };
                    assert!(after.starts_with(before), "{label}: old history changed");
                    for key in [
                        "instructions",
                        "tools",
                        "system",
                        "systemInstruction",
                        "system_instruction",
                        "prompt_cache_key",
                    ] {
                        assert_eq!(
                            field(&first.body, key),
                            field(&next.body, key),
                            "{label}: {key}"
                        );
                    }
                    assert_eq!(
                        first.encoded_body.matches("Fixture recovery note").count(),
                        1,
                        "{label}"
                    );
                    assert_eq!(
                        next.encoded_body.matches("Fixture recovery note").count(),
                        1,
                        "{label}"
                    );
                    assert_eq!(
                        next.encoded_body.matches("Fixture followup").count(),
                        1,
                        "{label}"
                    );
                    if provider.0.as_str() == Some("fixture-compatible") {
                        custom.insert(variant.map(|id| id.as_str().unwrap().to_owned()));
                    }
                    *tested.entry(route.id.clone()).or_insert(0usize) += 1;
                }
            }
        }
    }
    assert_eq!(
        custom,
        BTreeSet::from([None, Some("custom".to_owned()), Some("none".to_owned())])
    );
    assert!(tested.len() >= 6, "{tested:?}");
    println!("Offline prepared model/variant selections by route: {tested:?}");
}

#[compio::test]
async fn test_039_derived_catalog_manifest_covers_entrypoints_variants_and_profiles() {
    let store = support::store();
    let credentials = credential::Service::new(store.client());
    let mut catalog = Catalog::new(
        models_dev::normalize(
            &parse_json(include_str!(
                "../../runtime/assets/models-dev.snapshot.json"
            ))
            .unwrap(),
        )
        .unwrap(),
    );
    let mut configurations = ycoding_schema::JsonObject::new();
    for record in &catalog.providers {
        configurations.insert(
            record.provider.id.0.clone(),
            parse_json(r#"{"settings":{"baseURL":"http://127.0.0.1:1/v1"}}"#).unwrap(),
        );
        for (serial, profile) in ["Work", "Personal"].iter().enumerate() {
            credentials
                .create(
                    format!(
                        "synthetic_{}_{serial}",
                        record.provider.id.0.as_str().unwrap()
                    )
                    .into(),
                    record.provider.id.0.clone(),
                    Some((*profile).into()),
                    support::key(&format!("synthetic-{profile}")),
                    serial as i64,
                )
                .await
                .unwrap();
        }
    }
    catalog
        .configure(&[ycoding_schema::ObjectEncoder::new()
            .field("providers", &JsonValue::Object(configurations))
            .finish()])
        .unwrap();
    let saved = credentials.all().unwrap();
    let mut manifest = BTreeSet::new();
    let mut asserted = BTreeSet::new();
    let mut native = BTreeSet::new();
    let mut metadata_only = BTreeSet::new();
    for record in &catalog.providers {
        let id = record.provider.id.0.to_utf8().unwrap();
        let family = match model::family(&record.provider.package) {
            Ok(family) => family,
            Err(model::Error::UnsupportedPackage) => {
                metadata_only.insert(id);
                continue;
            }
            Err(error) => panic!("{id}: {error:?}"),
        };
        if !matches!(
            family,
            model::ProviderFamily::OpenAI
                | model::ProviderFamily::OpenRouter
                | model::ProviderFamily::Anthropic
                | model::ProviderFamily::Compatible
        ) {
            native.insert((id, format!("{family:?}")));
            continue;
        }
        for info in &record.models {
            if !info.enabled {
                continue;
            }
            let family = info
                .package
                .as_ref()
                .map(|package| model::family(package).unwrap())
                .unwrap_or(family);
            let expected_route = match family {
                model::ProviderFamily::OpenAI => "openai-responses",
                model::ProviderFamily::OpenRouter => "openrouter-responses",
                model::ProviderFamily::Anthropic => "anthropic-messages",
                model::ProviderFamily::Compatible => "openai-compatible-chat",
                _ => {
                    native.insert((id.clone(), format!("{family:?}")));
                    continue;
                }
            };
            for variant in std::iter::once(None)
                .chain(info.variants.iter().map(|variant| Some(variant.id.clone())))
            {
                for profile in [None, Some("Work"), Some("Personal")] {
                    let selection = model_schema::Ref {
                        provider_id: record.provider.id.clone(),
                        id: info.id.clone(),
                        variant: variant.clone(),
                        profile: profile.map(|profile| model_schema::ProfileName(profile.into())),
                    };
                    let selected = profile.map(|profile| {
                        saved
                            .iter()
                            .find(|credential| {
                                credential.integration_id() == &record.provider.id.0
                                    && credential.label().as_str() == Some(profile)
                            })
                            .unwrap()
                    });
                    let resolved = model::Resolver::new(catalog.clone())
                        .resolve(&selection, &saved, selected)
                        .unwrap();
                    let native = model::from_catalog_model(
                        &resolved.info,
                        selected
                            .map(|credential| credential.secret().domain().unwrap())
                            .as_ref(),
                    )
                    .unwrap();
                    let member = Member {
                        provider: record.provider.id.0.to_utf8().unwrap(),
                        model: info.id.to_utf8().unwrap(),
                        entrypoint: record.provider.package.to_utf8().unwrap(),
                        variant: variant.as_ref().map(|variant| variant.to_utf8().unwrap()),
                        profile: profile.map(str::to_owned),
                        route: expected_route.into(),
                    };
                    assert!(manifest.insert(member));
                    assert_eq!(
                        native.route.id, expected_route,
                        "{selection:?}: route without oracle"
                    );
                    assert_eq!(
                        native.route.provider_metadata_key.as_deref(),
                        Some(if expected_route == "anthropic-messages" {
                            "anthropic"
                        } else {
                            "openai"
                        }),
                        "parser replay metadata key"
                    );
                    for capability in ["text", "media", "tool", "structured"] {
                        if capability == "media"
                            && !info
                                .capabilities
                                .input
                                .iter()
                                .any(|kind| kind.as_str() == Some("image"))
                        {
                            continue;
                        }
                        if capability == "tool" && !info.capabilities.tools {
                            continue;
                        }
                        let mut input = Request::new(native.clone());
                        input.system = vec!["Initial instructions".into()];
                        input.messages = vec![
                            Message::user("Request"),
                            Message::system("Chronological update"),
                            Message::user("Follow-up"),
                        ];
                        input.http.body =
                            Some(parse_json(r#"{"metadata":{"fixture":"manifest"}}"#).unwrap());
                        match capability {
                            "media" => input.messages[0].content.push(Part::Media(Media {
                                mime: "image/png".into(),
                                data: MediaData::Bytes(vec![1, 2, 3]),
                                filename: None,
                            })),
                            "tool" => input.tools.push(tool()),
                            "structured" => {
                                input.tools = vec![structured::definition()];
                                input.tool_choice = Some(ycoding_ai::llm::ToolChoice::Tool(
                                    "generate_object".into(),
                                ));
                            }
                            _ => {}
                        }
                        let model_base = info
                            .settings
                            .as_ref()
                            .and_then(|settings| field(&settings.encode(), "baseURL").cloned())
                            .map(|base| {
                                ycoding_schema::LosslessString::decode(&base)
                                    .unwrap()
                                    .to_utf8()
                                    .unwrap()
                            });
                        if model_base.as_ref().is_some_and(|base| base.contains("${")) {
                            assert!(
                                native.route.prepare(&input).is_err(),
                                "{selection:?}: unresolved endpoint template"
                            );
                            continue;
                        }
                        let prepared = native.route.prepare(&input).unwrap();
                        let model_base = model_base.map(|base| url::Url::parse(&base).unwrap());
                        assert_eq!(
                            prepared.url.host_str(),
                            Some(
                                model_base
                                    .as_ref()
                                    .and_then(|url| url.host_str())
                                    .unwrap_or("127.0.0.1")
                            )
                        );
                        assert_eq!(
                            prepared.url.path(),
                            format!(
                                "{}{}",
                                model_base
                                    .as_ref()
                                    .map(|url| url.path().trim_end_matches('/'))
                                    .unwrap_or("/v1"),
                                match expected_route {
                                    "anthropic-messages" => "/messages",
                                    "openai-compatible-chat" => "/chat/completions",
                                    _ => "/responses",
                                }
                            )
                        );
                        assert_eq!(
                            field(&prepared.body, "model"),
                            Some(&resolved.info.model_id.encode())
                        );
                        assert!(prepared.encoded_body.contains("Chronological update"));
                        assert!(prepared.encoded_body.contains(r#""fixture":"manifest""#));
                        if let Some(profile) = profile {
                            let auth = if expected_route == "anthropic-messages" {
                                "x-api-key"
                            } else {
                                "authorization"
                            };
                            assert_eq!(
                                prepared.headers[auth].to_str().unwrap(),
                                if auth == "x-api-key" {
                                    format!("synthetic-{profile}")
                                } else {
                                    format!("Bearer synthetic-{profile}")
                                }
                            );
                        }
                        match capability {
                            "media" => assert!(prepared.encoded_body.contains("AQID")),
                            "tool" => assert!(prepared.encoded_body.contains("lookup")),
                            "structured" => {
                                assert!(prepared.encoded_body.contains("additionalProperties"))
                            }
                            _ => {}
                        }
                    }
                    asserted.insert(Member {
                        provider: record.provider.id.0.to_utf8().unwrap(),
                        model: info.id.to_utf8().unwrap(),
                        entrypoint: record.provider.package.to_utf8().unwrap(),
                        variant: variant.as_ref().map(|variant| variant.to_utf8().unwrap()),
                        profile: profile.map(str::to_owned),
                        route: expected_route.into(),
                    });
                }
            }
        }
    }
    assert_eq!(manifest, asserted);
    assert!(!manifest.is_empty());
    assert_eq!(
        metadata_only,
        BTreeSet::new(),
        "a provider whose package has no route family must be an npm metadata provider"
    );
    assert_eq!(
        native
            .into_iter()
            .map(|(id, family)| format!("{id}:{family}"))
            .collect::<BTreeSet<_>>(),
        NATIVE_SNAPSHOT_PROVIDERS
            .iter()
            .map(|entry| entry.to_string())
            .collect::<BTreeSet<_>>(),
        "a provider outside the composed generic routes needs its native route suite"
    );
    let declared = include_str!("../src/resources/model/mod.rs")
        .split("pub fn family(")
        .nth(1)
        .unwrap()
        .split('"')
        .enumerate()
        .filter(|(index, _)| index % 2 == 1)
        .map(|(_, name)| name)
        .filter(|name| name.starts_with('@'))
        .collect::<BTreeSet<_>>();
    let expected = ENTRYPOINTS
        .iter()
        .map(|(package, _)| *package)
        .chain(NATIVE_ENTRYPOINTS.iter().copied())
        .collect::<BTreeSet<_>>();
    assert_eq!(
        declared, expected,
        "new entrypoint requires request/stream/profile assertion membership"
    );
    for (package, route) in ENTRYPOINTS {
        let provider = support::entrypoint_provider(package);
        for (serial, profile) in ["Work", "Personal"].into_iter().enumerate() {
            credentials
                .create(
                    format!("synthetic-{provider}-{serial}").into(),
                    provider.into(),
                    Some(profile.into()),
                    support::key(&format!("synthetic-{profile}")),
                    serial as i64,
                )
                .await
                .unwrap();
        }
        let saved = credentials.list(&provider.into()).unwrap();
        for profile in [None, Some("Work"), Some("Personal")] {
            for variant in [None, Some("high")] {
                for transport in if *route == "openai-responses" {
                    &[None, Some("websocket")][..]
                } else {
                    &[None][..]
                } {
                    let prepared =
                        support::entrypoint(package, &saved, profile, variant, *transport);
                    assert_eq!(
                        prepared.route,
                        if transport.is_some() {
                            "openai-responses-websocket"
                        } else {
                            route
                        },
                        "{package}/{profile:?}/{variant:?}/{transport:?}"
                    );
                    assert_eq!(
                        prepared.encoded_body.contains(r#""variant":"high""#),
                        variant.is_some()
                    );
                    let expected = profile.unwrap_or("Personal");
                    let name = if *route == "anthropic-messages" {
                        "x-api-key"
                    } else {
                        "authorization"
                    };
                    assert_eq!(
                        prepared.headers[name].to_str().unwrap(),
                        if name == "x-api-key" {
                            format!("synthetic-{expected}")
                        } else {
                            format!("Bearer synthetic-{expected}")
                        }
                    );
                }
            }
        }
    }
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

fn assert_aisdk_route(route: &str) {
    for (package, _) in ENTRYPOINTS
        .iter()
        .filter(|(_, expected)| *expected == route)
    {
        let package = format!("aisdk:{package}");
        let prepared = support::entrypoint(&package, &[], None, Some("high"), None);
        assert_eq!(prepared.route, route, "{package}");
        assert!(prepared.encoded_body.contains(r#""variant":"high""#));
    }
}

#[test]
fn test_039_aisdk_openai_entrypoints() {
    assert_aisdk_route("openai-responses");
}

#[test]
fn test_039_aisdk_anthropic_entrypoints() {
    assert_aisdk_route("anthropic-messages");
}

#[test]
fn test_039_aisdk_compatible_chat_entrypoints() {
    assert_aisdk_route("openai-compatible-chat");
}

#[test]
fn test_039_aisdk_compatible_responses_entrypoint() {
    assert_aisdk_route("openai-compatible-responses");
}

#[test]
fn test_039_aisdk_openrouter_entrypoints() {
    assert_aisdk_route("openrouter-responses");
}

#[compio::test]
async fn test_042_named_profiles_replacement_usage_report_and_privacy() {
    let root = Root::new("accounts");
    let store = support::store();
    let reports = report_support::start(store.client());
    let service = Service::new(store.client());
    let views = ycoding_core::usage_view::Service::new(service.clone(), None);
    let credentials = credential::Service::new(store.client());
    credentials
        .create(
            "synthetic-work-id".into(),
            "openai".into(),
            Some("Work".into()),
            support::key("synthetic-work-secret"),
            1,
        )
        .await
        .unwrap();
    credentials
        .create(
            "synthetic-personal-id".into(),
            "openai".into(),
            Some("Personal".into()),
            support::key("synthetic-personal-secret"),
            2,
        )
        .await
        .unwrap();
    let replay = Replay::start(vec![
        Reply::stream("/v1/chat/completions", support::chat("")),
        Reply::stream("/v1/chat/completions", support::chat(r#", "usage":{"prompt_tokens":7,"completion_tokens":5,"prompt_tokens_details":{"cached_tokens":0},"completion_tokens_details":{"reasoning_tokens":2},"private_payload":"synthetic-raw"}"#)),
        Reply::stream("/v1/chat/completions", support::chat(r#", "usage":{"prompt_tokens":0,"completion_tokens":0,"prompt_tokens_details":{"cached_tokens":0},"completion_tokens_details":{"reasoning_tokens":0}}"#)),
    ]).await;
    let models = Arc::new(model::Resolver::new(support::catalog(
        &replay.base,
        "account-model",
    )));
    let coordinator = Coordinator::new(Arc::new(support::local(
        &store,
        models,
        "/project",
        &root,
        Arc::new(Executor::new(replay.client())),
        Arc::new(ClockControl::default()),
    )));
    let one = session::Id::new("ses_one").unwrap();
    let two = session::Id::new("ses_two").unwrap();
    support::select(&service, "ses_one", Some("Work"), None, 1).await;
    support::select(&service, "ses_two", Some("Personal"), None, 2).await;
    assert!(service.pending_list(&one).unwrap().is_empty());
    support::admit(&service, "ses_one", 1, "Work draft").await;
    coordinator.run(&one).await.unwrap();
    prepared_support::publish(&store.client(), &views);
    let model_report =
        provider_request::ReportInput::decode(&parse_json(r#"{"group":"model"}"#).unwrap())
            .unwrap();
    demand_support::prepare(
        &store.client(),
        Some(&one),
        std::slice::from_ref(&model_report),
    )
    .unwrap();
    let absent = service.usage(&one, None).unwrap();
    assert_eq!(absent.cache_read_reported, Some(false));
    let absent_report = service
        .usage_report(
            &one,
            None,
            &provider_request::ReportInput::decode(&parse_json(r#"{"group":"model"}"#).unwrap())
                .unwrap(),
        )
        .unwrap();
    assert_eq!(absent_report.total.cache_read_reported, Some(false));
    support::admit(&service, "ses_two", 2, "Personal draft").await;
    coordinator.run(&two).await.unwrap();
    credentials
        .create(
            "synthetic-replacement-id".into(),
            "openai".into(),
            Some("Work".into()),
            support::key("synthetic-replacement-secret"),
            3,
        )
        .await
        .unwrap();
    support::admit(&service, "ses_one", 3, "Retained draft").await;
    let failure = coordinator.run(&one).await.unwrap_err();
    assert!(
        matches!(failure, ycoding_core::session::run_coordinator::Error::Runner(error) if error.r#type.as_str() == Some("model.profile"))
    );
    assert_eq!(support::requests(&store, "ses_one").len(), 1);
    assert_eq!(service.pending_list(&one).unwrap().len(), 1);
    support::select(&service, "ses_one", Some("Work"), None, 3).await;
    assert_eq!(
        service.pending_list(&one).unwrap().len(),
        1,
        "selection must not admit a prompt"
    );
    coordinator.run(&one).await.unwrap();
    let actual = replay.finish().await;
    assert_eq!(actual.len(), 3);
    for (request, key) in actual.iter().zip([
        "synthetic-work-secret",
        "synthetic-personal-secret",
        "synthetic-replacement-secret",
    ]) {
        assert!(
            request
                .headers
                .to_lowercase()
                .contains(&format!("authorization: bearer {key}"))
        );
    }
    let work = support::requests(&store, "ses_one");
    let personal = support::requests(&store, "ses_two");
    assert_ne!(
        work[0].connection_identity_digest,
        personal[0].connection_identity_digest
    );
    assert_ne!(
        work[0].connection_identity_digest,
        work[1].connection_identity_digest
    );
    assert_ne!(work[0].prompt_cache_key, personal[0].prompt_cache_key);
    assert_ne!(work[0].prompt_cache_key, work[1].prompt_cache_key);
    assert_eq!(work[0].cache_read_reported, Some(0));
    assert_eq!(work[1].cache_read_reported, Some(1));
    assert_eq!(personal[0].tokens.domain().unwrap().reasoning.get(), 2.0);
    prepared_support::publish(&store.client(), &views);
    demand_support::prepare(&store.client(), None, std::slice::from_ref(&model_report)).unwrap();
    demand_support::prepare(
        &store.client(),
        Some(&two),
        std::slice::from_ref(&model_report),
    )
    .unwrap();
    let report = service
        .usage_report_all(
            &provider_request::ReportInput::decode(&parse_json(r#"{"group":"model"}"#).unwrap())
                .unwrap(),
        )
        .unwrap();
    assert_eq!(report.total.logical.get(), 3);
    assert_eq!(report.total.physical.get(), 3);
    assert_eq!(report.total.tokens.reasoning.get(), 2.0);
    assert_eq!(report.total.tokens.output.get(), 3.0);
    assert_eq!(report.total.cache_read_reported, Some(false));
    assert_eq!(
        service.usage(&two, None).unwrap().cache_read_reported,
        Some(true)
    );
    assert_eq!(
        service
            .usage_report(
                &two,
                None,
                &provider_request::ReportInput::decode(
                    &parse_json(r#"{"group":"model"}"#).unwrap()
                )
                .unwrap(),
            )
            .unwrap()
            .total
            .cache_read_reported,
        Some(true)
    );
    let rendered = format!(
        "{}{}{}",
        ycoding_schema::stringify_json(&report.encode()),
        ycoding_schema::stringify_json(&service.usage_all().unwrap().encode()),
        ycoding_schema::stringify_json(&JsonValue::Array(
            service
                .context(&two)
                .unwrap()
                .iter()
                .map(DomainEncode::encode)
                .collect()
        ))
    );
    for prohibited in [
        "synthetic-work-id",
        "synthetic-personal-id",
        "synthetic-replacement-id",
        "synthetic-work-secret",
        "synthetic-personal-secret",
        "synthetic-replacement-secret",
        "synthetic-raw",
        "private_payload",
        "authorization",
        "@example.test",
    ] {
        assert!(!rendered.contains(prohibited), "privacy leak: {prohibited}");
    }
    assert!(
        rendered.contains("plan"),
        "reasoning lost in durable transcript"
    );
    coordinator.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    drop(reports);
    store.shutdown().unwrap();
}

#[compio::test]
async fn test_040_runner_retry_agrees_with_physical_requests_and_terminal_consumers() {
    let root = Root::new("retry");
    let store = support::store();
    let reports = report_support::start(store.client());
    let service = Service::new(store.client());
    let views = ycoding_core::usage_view::Service::new(service.clone(), None);
    let credentials = credential::Service::new(store.client());
    credentials
        .create(
            "synthetic-id".into(),
            "openai".into(),
            None,
            support::key("synthetic-key"),
            1,
        )
        .await
        .unwrap();
    let replay = Replay::start(vec![
        Reply {
            headers: "Retry-After: 0\r\n",
            ..Reply::json(
                "POST",
                "/v1/chat/completions",
                429,
                r#"{"error":{"type":"rate_limit_error","message":"retry"}}"#,
            )
        },
        Reply::stream(
            "/v1/chat/completions",
            support::chat(r#", "usage":{"prompt_tokens":3,"completion_tokens":2}"#),
        ),
    ])
    .await;
    let clock = Arc::new(ClockControl::default());
    let coordinator = Coordinator::new(Arc::new(support::local(
        &store,
        Arc::new(model::Resolver::new(support::catalog(
            &replay.base,
            "retry-model",
        ))),
        "/project",
        &root,
        Arc::new(Executor::new(replay.client())),
        clock.clone(),
    )));
    support::admit(&service, "ses_one", 1, "Retry draft").await;
    let id = session::Id::new("ses_one").unwrap();
    coordinator.run(&id).await.unwrap();
    assert_eq!(replay.finish().await.len(), 2);
    let requests = support::requests(&store, "ses_one");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].attempts, 2);
    prepared_support::publish(&store.client(), &views);
    demand_support::prepare(&store.client(), Some(&id), &[]).unwrap();
    let usage = service.usage(&id, None).unwrap();
    assert_eq!((usage.logical.get(), usage.physical.get()), (1, 2));
    let events = support::events(&store, "ses_one");
    assert_eq!(
        events
            .iter()
            .filter(|name| name.as_str() == "session.step.started.1")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|name| name.as_str() == "session.step.ended.1")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|name| name.as_str() == "session.step.failed.1")
            .count(),
        0
    );
    assert_eq!(clock.delays.lock().unwrap().len(), 1);
    coordinator.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    drop(reports);
    store.shutdown().unwrap();
}

#[compio::test]
async fn runner_does_not_retry_after_partial_chat_output() {
    let root = Root::new("partial-chat");
    let store = support::store();
    let service = Service::new(store.client());
    let credentials = credential::Service::new(store.client());
    credentials
        .create(
            "synthetic-id".into(),
            "openai".into(),
            None,
            support::key("synthetic-key"),
            1,
        )
        .await
        .unwrap();
    let replay = Replay::start(vec![
        Reply::stream(
            "/v1/chat/completions",
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"partial answer\"}}]}\n\n",
        ),
        Reply::stream(
            "/v1/chat/completions",
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"recovered answer\"},\"finish_reason\":null}]}\n\ndata: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
        ),
    ])
    .await;
    let clock = Arc::new(ClockControl::default());
    let coordinator = Coordinator::new(Arc::new(support::local(
        &store,
        Arc::new(model::Resolver::new(support::catalog(
            &replay.base,
            "retry-model",
        ))),
        "/project",
        &root,
        Arc::new(Executor::new(replay.client())),
        clock.clone(),
    )));
    support::admit(&service, "ses_one", 1, "Return an answer").await;
    coordinator
        .run(&session::Id::new("ses_one").unwrap())
        .await
        .unwrap();
    let captured = replay.finish().await;
    assert_eq!(
        captured.len(),
        2,
        "one unsettled Step and one recovery Step"
    );
    assert!(captured[1].body.contains("Return an answer"));
    assert!(
        !captured[1].body.contains("partial answer"),
        "the recovery Step never resends the unsettled output"
    );
    assert_eq!(*clock.delays.lock().unwrap(), vec![1_000]);
    let assistants = service
        .context(&session::Id::new("ses_one").unwrap())
        .unwrap()
        .into_iter()
        .filter_map(|message| match message {
            ycoding_schema::session_message::Info::Assistant(assistant) => Some(*assistant),
            _ => None,
        })
        .collect::<Vec<_>>();
    let text = |assistant: &ycoding_schema::session_message::Assistant| {
        assistant
            .content
            .iter()
            .filter_map(|part| match part {
                ycoding_schema::session_message::AssistantContent::Text(part) => {
                    part.text.as_str().map(str::to_owned)
                }
                _ => None,
            })
            .collect::<String>()
    };
    assert_eq!(assistants.len(), 2);
    assert_eq!(
        assistants[0]
            .error
            .as_ref()
            .map(|error| (error.r#type.as_str(), error.message.as_str())),
        Some((
            Some("provider.invalid-output"),
            Some("Provider did not settle the step")
        )),
        "partial output cannot settle a successful step"
    );
    assert_eq!(text(&assistants[0]), "partial answer");
    assert!(assistants[1].error.is_none());
    assert_eq!(text(&assistants[1]), "recovered answer");
    let events = support::events(&store, "ses_one");
    let count = |kind: &str| events.iter().filter(|name| name.as_str() == kind).count();
    assert_eq!(count("session.step.started.1"), 2);
    assert_eq!(count("session.step.failed.1"), 1);
    assert_eq!(count("session.step.ended.1"), 1);
    assert_eq!(count("session.retry.scheduled.1"), 0);
    assert_eq!(count("session.execution.failed.1"), 0);
    coordinator.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

#[compio::test]
async fn test_059_catalog_startup_failure_then_explicit_sync_before_list() {
    let root = Root::new("catalog");
    let source = r#"{"openai":{"id":"openai","name":"OpenAI","env":[],"npm":"@ai-sdk/openai","models":{"catalog-model":{"id":"catalog-model","name":"Catalog","release_date":"2026-01-01","attachment":false,"reasoning":false,"tool_call":true,"limit":{"context":128000,"output":8192}}}}}"#;
    let synced = source.replace("catalog-model", "synced-model");
    let replay = Replay::start(vec![
        Reply::json(
            "GET",
            "/catalog/api.json",
            400,
            r#"{"error":"synthetic-failure"}"#,
        ),
        Reply::json("GET", "/catalog/api.json", 200, &synced),
    ])
    .await;
    let source_service = models_dev::Service::new(models_dev::Options {
        source: format!("{}/catalog", replay.base),
        cache: root.path().join("models.json"),
        file: None,
        bundled: Some(parse_json(source).unwrap()),
        fetch: true,
        user_agent: "ycoding-contract".into(),
    })
    .unwrap();
    let initial = source_service.get().await.unwrap();
    let mut catalog = Catalog::new(initial);
    catalog.set_connected("openai".into(), true);
    let resolver = model::Resolver::new(catalog);
    assert!(
        resolver
            .catalog()
            .available(&[])
            .iter()
            .any(|info| info.id == "catalog-model".into())
    );
    assert!(source_service.refresh(true).await.is_err());
    assert_eq!(*source_service.refreshed().borrow(), 0);
    assert!(
        resolver
            .catalog()
            .available(&[])
            .iter()
            .any(|info| info.id == "catalog-model".into())
    );
    assert!(source_service.refresh(true).await.unwrap());
    assert_eq!(*source_service.refreshed().borrow(), 1);
    let mut updated = Catalog::new(source_service.get().await.unwrap());
    updated.set_connected("openai".into(), true);
    resolver.replace(updated).unwrap();
    assert_eq!(
        resolver
            .catalog()
            .available(&[])
            .iter()
            .map(|info| info.id.clone())
            .collect::<Vec<_>>(),
        vec![ycoding_schema::LosslessString::from("synced-model")]
    );
    assert_eq!(replay.finish().await.len(), 2);
    drop(source_service);
}

#[compio::test]
async fn test_059_resumed_session_own_location_selection_no_admission_and_omitted_effort() {
    let root = Root::new("locations");
    let store = support::store();
    let service = Service::new(store.client());
    let credentials = credential::Service::new(store.client());
    credentials
        .create(
            "synthetic-work-id".into(),
            "openai".into(),
            Some("Work".into()),
            support::key("synthetic-key"),
            1,
        )
        .await
        .unwrap();
    let replay = Replay::start(vec![Reply::stream(
        "/v1/chat/completions",
        support::chat(""),
    )])
    .await;
    let models = Arc::new(model::Resolver::new(support::catalog(
        &replay.base,
        "session-location-model",
    )));
    let mut home = support::catalog("http://127.0.0.1:1", "home-location-model");
    home.set_default(Some(model_schema::Ref {
        provider_id: ycoding_schema::provider::Id("openai".into()),
        id: "selected".into(),
        profile: Some(model_schema::ProfileName("Work".into())),
        variant: Some("high".into()),
    }));
    support::select(&service, "ses_one", Some("Work"), Some("high"), 1).await;
    support::select(&service, "ses_one", Some("Work"), None, 2).await;
    assert!(
        service
            .pending_list(&session::Id::new("ses_one").unwrap())
            .unwrap()
            .is_empty()
    );
    assert!(support::requests(&store, "ses_one").is_empty());
    let selected = service
        .get(&session::Id::new("ses_one").unwrap())
        .unwrap()
        .unwrap()
        .model
        .unwrap();
    assert_eq!(
        selected.variant, None,
        "remembered effort must not replace omission"
    );
    assert!(
        service
            .get(&session::Id::new("ses_two").unwrap())
            .unwrap()
            .unwrap()
            .model
            .is_none(),
        "Session choice leaked to Home/new Session"
    );
    support::admit(&service, "ses_one", 1, "Session-owned draft").await;
    store
        .submit(|tx| {
            let key =
                ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(&"ses_two".into())]);
            let mut row = tx
                .get::<ycoding_store::session::SessionTable>(&key)?
                .unwrap();
            row.directory = "/home-project".into();
            ycoding_store::session::SessionTable::put(tx, &row)
        })
        .unwrap()
        .wait()
        .unwrap();
    support::admit(&service, "ses_two", 2, "Other Session draft").await;
    let draft = service
        .pending_list(&session::Id::new("ses_two").unwrap())
        .unwrap();
    let locations = Arc::new(Locations {
        runners: std::collections::BTreeMap::from([
            (
                "/project".into(),
                Arc::new(support::local(
                    &store,
                    models,
                    "/project",
                    &root,
                    Arc::new(Executor::new(replay.client())),
                    Arc::new(ClockControl::default()),
                )),
            ),
            (
                "/home-project".into(),
                Arc::new(support::local(
                    &store,
                    Arc::new(model::Resolver::new(home.clone())),
                    "/home-project",
                    &root,
                    Arc::new(Executor::new(replay.client())),
                    Arc::new(ClockControl::default()),
                )),
            ),
        ]),
        observed: Default::default(),
    });
    let execution = ycoding_core::session::execution::Execution::install(
        service.clone(),
        locations.clone(),
        ycoding_core::job::Jobs::new(),
        None,
    )
    .unwrap();
    execution
        .resume(&session::Id::new("ses_one").unwrap())
        .await
        .unwrap();
    assert_eq!(locations.observed.lock().unwrap().len(), 1);
    assert_eq!(
        locations.observed.lock().unwrap()[0]
            .directory
            .as_lossless()
            .as_str(),
        Some("/project")
    );
    let requests = replay.finish().await;
    assert_eq!(
        field(&parse_json(&requests[0].body).unwrap(), "model"),
        Some(&"session-location-model".encode())
    );
    assert!(!requests[0].body.contains("home-location-model"));
    assert!(!requests[0].body.contains("Other Session draft"));
    assert!(!requests[0].body.contains(r#""reasoning_effort":"high""#));
    assert_eq!(
        service
            .pending_list(&session::Id::new("ses_two").unwrap())
            .unwrap()
            .len(),
        draft.len()
    );
    assert_eq!(
        home.configured_default().unwrap().variant.as_ref().unwrap(),
        &ycoding_schema::LosslessString::from("high")
    );
    assert_eq!(
        support::requests(&store, "ses_one")[0]
            .model
            .domain()
            .unwrap()
            .variant,
        None
    );
    execution.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

#[compio::test]
async fn test_042_unavailable_saved_selection_blocks_without_consuming_the_draft() {
    for selection in ["profile", "model", "agent", "agy"] {
        let root = Root::new("unavailable");
        let store = support::store();
        let service = Service::new(store.client());
        let credentials = credential::Service::new(store.client());
        credentials
            .create(
                "synthetic-available-id".into(),
                "openai".into(),
                Some("Work".into()),
                support::key("synthetic-key"),
                1,
            )
            .await
            .unwrap();
        let replay = Replay::start(Vec::new()).await;
        let local = Arc::new(support::local(
            &store,
            Arc::new(model::Resolver::new(support::catalog(
                &replay.base,
                "model",
            ))),
            "/project",
            &root,
            Arc::new(Executor::new(replay.client())),
            Arc::new(ClockControl::default()),
        ));
        let coordinator = Coordinator::new(local.clone());
        support::select(
            &service,
            "ses_one",
            Some(if selection == "profile" {
                "Unavailable"
            } else {
                "Work"
            }),
            None,
            1,
        )
        .await;
        if selection != "profile" {
            let (type_, data) = match selection {
                "model" => (
                    "session.model.selected.1",
                    r#"{"sessionID":"ses_one","model":{"providerID":"openai","id":"missing","profile":"Work"}}"#,
                ),
                "agy" => (
                    "session.model.selected.1",
                    r#"{"sessionID":"ses_one","model":{"providerID":"agy","id":"exact-model-high"}}"#,
                ),
                _ => (
                    "session.agent.selected.1",
                    r#"{"sessionID":"ses_one","agent":"missing"}"#,
                ),
            };
            let data = parse_json(data).unwrap();
            if selection == "agy" {
                let id = session::Id::new("ses_one").unwrap();
                let before = service.get(&id).unwrap().unwrap().model;
                let target = ycoding_schema::ObjectDecoder::new(&data, &Default::default())
                    .unwrap()
                    .field("model")
                    .unwrap();
                let error = local
                    .switch_model(&coordinator, &id, &target, None)
                    .await
                    .unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains("this Session uses the former agy provider code")
                );
                assert_eq!(service.get(&id).unwrap().unwrap().model, before);
            }
            service
                .publish(ycoding_store::session::NewEvent {
                    id: "evt_unavailable".into(),
                    aggregate_id: "ses_one".into(),
                    created: 12,
                    type_: type_.into(),
                    data,
                })
                .await
                .unwrap();
        }
        assert!(
            service
                .pending_list(&session::Id::new("ses_one").unwrap())
                .unwrap()
                .is_empty()
        );
        support::admit(&service, "ses_one", 1, "Retain this draft").await;
        let error = coordinator
            .run(&session::Id::new("ses_one").unwrap())
            .await
            .unwrap_err();
        if selection == "agy" {
            assert!(
                error
                    .to_string()
                    .contains("this Session uses the former agy provider code")
            );
        }
        assert_eq!(
            service
                .pending_list(&session::Id::new("ses_one").unwrap())
                .unwrap()
                .len(),
            1
        );
        assert!(support::requests(&store, "ses_one").is_empty());
        assert!(replay.finish().await.is_empty());
        coordinator.shutdown().await.unwrap();
        credentials.shutdown().await.unwrap();
        store.shutdown().unwrap();
    }
}

#[test]
fn test_041_namespace_partition_round_trips_preserve_canonical_prefix_and_wire_key() {
    let system = vec![ycoding_ai::llm::TextPart::from("Stable instructions")];
    let mut tools = vec![tool()];
    tools[0].input_schema = parse_json(r#"{"type":"object","properties":{"a\ud800":{"type":"string"},"2":{"const":2},"10":{"const":10},"pair":{"const":"\ud83d\ude80"}},"required":[]}"#).unwrap();
    prompt_cache::canonical_tools(&mut tools);
    assert_eq!(
        ycoding_schema::stringify_json(&tools[0].input_schema),
        r#"{"properties":{"2":{"const":2},"10":{"const":10},"a\ud800":{"type":"string"},"pair":{"const":"🚀"}},"required":[],"type":"object"}"#
    );
    let mut input = prompt_cache::Namespace {
        scope: None,
        project_id: "fixture-project".into(),
        directory: "/fixture".into(),
        workspace_id: None,
        provider_id: "openai".into(),
        model_id: "gpt-5.6".into(),
        account_identity_digest: Some("account-a"),
    };
    let baseline = prompt_cache::namespace(&input);
    let canonical = r#"{"accountIdentityDigest":"account-a","directory":"/fixture","modelID":"gpt-5.6","namespace":"session-prompt-cache/v3","policyRevision":"provider-native/v8","projectID":"fixture-project","providerID":"openai"}"#;
    assert_eq!(
        baseline,
        prompt_cache::sha256(canonical),
        "TS canonical namespace bytes/digest"
    );
    let mut distinct = BTreeSet::new();
    distinct.insert(baseline.clone());
    input.account_identity_digest = Some("account-b");
    assert!(distinct.insert(prompt_cache::namespace(&input)));
    input.account_identity_digest = Some("account-a");
    assert_eq!(prompt_cache::namespace(&input), baseline);
    let settings = prompt_cache::Settings {
        openai_mode: prompt_cache::OpenAIMode::Explicit,
        ..Default::default()
    };
    let options = prompt_cache::provider_options(&prompt_cache::OptionsInput {
        route_id: "openai-responses",
        api_model_id: "gpt-5.6",
        session_id: &"fixture-session".into(),
        project_id: &input.project_id,
        provider_id: &input.provider_id,
        baseline_key: &baseline,
        endpoint_base_url: None,
        interactive: true,
        settings: &settings,
    });
    let mut native = ycoding_ai::route::Route::openai_responses().model("gpt-5.6");
    let mut request = Request::new(native.clone());
    request.system = system.clone();
    request.tools = tools.clone();
    request.provider_options = Some(options.provider_options.clone());
    request.messages = vec![Message::user("Suffix one")];
    let first = native.route.prepare(&request).unwrap().wire_body;
    request.messages = vec![Message::user("Suffix two")];
    let second = native.route.prepare(&request).unwrap().wire_body;
    assert_eq!(field(&first, "tools"), field(&second, "tools"));
    assert_eq!(
        field(&first, "prompt_cache_key"),
        Some(&options.wire_key.encode())
    );
    assert_eq!(
        field(&first, "prompt_cache_key"),
        field(&second, "prompt_cache_key")
    );
    request.system[0].text = "Temporary instructions".into();
    assert_ne!(native.route.prepare(&request).unwrap().wire_body, second);
    request.system = system.clone();
    assert_eq!(native.route.prepare(&request).unwrap().wire_body, second);
    native.id = "gpt-5.5".into();
    request.model = native.clone();
    assert!(
        !native
            .route
            .prepare(&request)
            .unwrap()
            .encoded_body
            .contains("prompt_cache_options")
    );
}

#[compio::test]
async fn test_042_quota_endpoint_source_stability_absence_zero_and_privacy() {
    let store = support::store();
    let credentials = credential::Service::new(store.client());
    let account = credentials
        .create(
            "synthetic-account-id".into(),
            "openrouter".into(),
            Some("Work".into()),
            support::key("synthetic-quota-key"),
            1,
        )
        .await
        .unwrap();
    let replay = Replay::start(vec![
        Reply::json("GET", "/quota/key", 200, r#"{"data":{"usage_daily":0,"limit":null,"limit_remaining":null,"email":"synthetic@example.test","account_id":"synthetic-account-id","raw_payload":"synthetic-private"}}"#),
        Reply::json("GET", "/quota/credits", 503, r#"{"error":"synthetic-private"}"#),
        Reply::json("GET", "/quota/key", 503, r#"{"error":"synthetic-private"}"#),
    ]).await;
    let quota = ycoding_core::resources::model::quota::Service::new(
        credentials.clone(),
        ycoding_core::resources::model::quota::Endpoints(std::collections::BTreeMap::from([(
            "openrouter".into(),
            format!("{}/quota", replay.base),
        )])),
    )
    .unwrap();
    let first = quota
        .get(
            ycoding_schema::provider::Id("openrouter".into()),
            Some(account.id()),
            true,
            100,
        )
        .await;
    assert_eq!(first.status, "available".into());
    assert_eq!(
        (first.source.clone(), first.stability.clone()),
        ("provider_api".into(), "stable".into())
    );
    assert_eq!(
        (
            first.windows[0].used,
            first.windows[0].remaining,
            first.windows[0].limit
        ),
        (Some(0.0), None, None)
    );
    let before = credentials.get(account.id()).unwrap().unwrap();
    let stale = quota
        .get(
            ycoding_schema::provider::Id("openrouter".into()),
            Some(account.id()),
            true,
            100_000,
        )
        .await;
    assert_eq!(stale.status, "stale".into());
    assert_eq!(stale.windows[0].used, Some(0.0));
    assert_eq!(stale.source, first.source);
    assert_eq!(stale.stability, first.stability);
    let after = credentials.get(account.id()).unwrap().unwrap();
    assert_eq!(
        (before.generation(), before.account_generation()),
        (after.generation(), after.account_generation())
    );
    let exported = format!(
        "{}{}",
        ycoding_schema::stringify_json(&first.encode()),
        ycoding_schema::stringify_json(&stale.encode())
    );
    for prohibited in [
        "synthetic-account-id",
        "synthetic-quota-key",
        "synthetic@example.test",
        "synthetic-private",
        "account_id",
        "raw_payload",
        "authorization",
    ] {
        assert!(
            !exported.contains(prohibited),
            "quota privacy: {prohibited}"
        );
    }
    assert_eq!(replay.finish().await.len(), 3);
    quota.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

#[compio::test]
async fn test_041_runner_instruction_tool_permission_profile_variant_away_back_and_compaction() {
    use ycoding_core::{
        session::{compaction, compaction_execution, compaction_job, compaction_policy},
        tools::registry::{DynamicTool, Options},
    };
    let root = Root::new("prefix");
    let store = support::store();
    let service = Service::new(store.client());
    let credentials = credential::Service::new(store.client());
    for (serial, profile) in ["Work", "Personal"].into_iter().enumerate() {
        credentials
            .create(
                format!("synthetic-{profile}-id").into(),
                "openai".into(),
                Some(profile.into()),
                support::key(&format!("synthetic-{profile}-key")),
                serial as i64,
            )
            .await
            .unwrap();
    }
    let replay = Replay::start(
        (0..13)
            .map(|_| Reply::stream("/v1/chat/completions", support::chat("")))
            .collect(),
    )
    .await;
    let clock = Arc::new(ClockControl::default());
    let services = support::services(
        &store,
        Arc::new(model::Resolver::new(support::catalog(
            &replay.base,
            "prefix-model",
        ))),
        "/project",
        &root,
        Arc::new(Executor::new(replay.client())),
        clock.clone(),
    );
    let registry = services.tools.clone();
    let register = || {
        registry
            .register(
                vec![(
                    "lookup".into(),
                    Arc::new(DynamicTool::new(
                        "Lookup",
                        tool().input_schema,
                        None,
                        Some("lookup".into()),
                        |input, _context| {
                            Box::pin(async move {
                                Ok(ycoding_ai::llm::ToolOutput {
                                    structured: input,
                                    content: Vec::new(),
                                })
                            })
                        },
                    )),
                )],
                Options::direct(),
            )
            .unwrap()
    };
    let mut registration = Some(register());
    let coordinator = Coordinator::new(Arc::new(ycoding_core::session::runner::Local::new(
        services,
    )));
    let id = session::Id::new("ses_one").unwrap();
    let entry = |text| {
        ycoding_schema::instruction_entry::Info::decode(
            &parse_json(&serde_json::json!({"key":"contract","value":text}).to_string()).unwrap(),
        )
        .unwrap()
    };
    service
        .put_instruction_entry(&id, entry("Stable entry"), 1)
        .await
        .unwrap();
    support::select(&service, "ses_one", Some("Work"), None, 1).await;
    for phase in 0..11 {
        match phase {
            1 => drop(registration.take()),
            2 => registration = Some(register()),
            3 => service
                .put_instruction_entry(&id, entry("Changed entry"), 3)
                .await
                .unwrap(),
            4 => service
                .put_instruction_entry(&id, entry("Stable entry"), 4)
                .await
                .unwrap(),
            5 | 6 => {
                let permission = if phase == 5 {
                    Some(
                        ycoding_store::session::Document::new(
                            parse_json(r#"[{"action":"lookup","resource":"*","effect":"deny"}]"#)
                                .unwrap(),
                        )
                        .unwrap(),
                    )
                } else {
                    None
                };
                store
                    .submit(move |tx| {
                        let key = ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(
                            &"ses_one".into(),
                        )]);
                        let mut row = tx
                            .get::<ycoding_store::session::SessionTable>(&key)?
                            .unwrap();
                        row.permission = permission;
                        ycoding_store::session::SessionTable::put(tx, &row)
                    })
                    .unwrap()
                    .wait()
                    .unwrap();
            }
            7 => support::select(&service, "ses_one", Some("Personal"), None, 7).await,
            8 => support::select(&service, "ses_one", Some("Work"), None, 8).await,
            9 => support::select(&service, "ses_one", Some("Work"), Some("high"), 9).await,
            10 => support::select(&service, "ses_one", Some("Work"), None, 10).await,
            _ => {}
        }
        support::admit(
            &service,
            "ses_one",
            phase,
            &format!("Draft {phase}: {}", "synthetic context ".repeat(400)),
        )
        .await;
        coordinator.run(&id).await.unwrap();
    }
    let before = support::requests(&store, "ses_one");
    for restored in [1, 2, 3, 4, 5, 6, 8, 9, 10] {
        assert_eq!(
            before[restored].prompt_cache_key, before[0].prompt_cache_key,
            "partition {restored}: gratuitous namespace rotation"
        );
    }
    assert_ne!(
        before[9].model, before[8].model,
        "variant selection is recorded without rotating the cache key"
    );
    for changed in [1, 5] {
        assert_ne!(before[changed].tool_digest, before[0].tool_digest);
    }
    assert_ne!(before[7].prompt_cache_key, before[0].prompt_cache_key);
    let history = service.model_history(&id).unwrap();
    let boundary = history.last().unwrap();
    let policy = compaction_policy::Resolved {
        keep_recent_messages: 0,
        ..Default::default()
    };
    clock.advance(1000);
    let job = service
        .compaction_admit(
            compaction_job::AdmitInput {
                id: None,
                session: id.clone(),
                trigger: ycoding_schema::session_compaction::Trigger::Automatic,
                requested_through_message: ycoding_schema::session_message::Id::decode(
                    field(&boundary.message.encode(), "id").unwrap(),
                )
                .unwrap(),
                requested_through_seq: boundary.seq,
                base_context_revision: service
                    .continuation_authority(&id)
                    .await
                    .unwrap()
                    .context_revision,
                target_max_input_tokens: 32_000,
                config_digest: compaction_policy::admission_digest(&policy),
                pressure: None,
            },
            ycoding_core::session::runner::Clock::now(clock.as_ref()),
        )
        .await
        .unwrap();
    let builder = |job: ycoding_store::session::Job| -> compaction_execution::ManifestFuture<'_> {
        let service = &service;
        let policy = &policy;
        Box::pin(async move {
            compaction::manifest(compaction::Input {
                store: service,
                job: &job,
                policy,
                helper_input_tokens: None,
                rank: None,
                token_ratio: 1.0,
                overhead_tokens: 0,
                generate: None,
                live_state: std::sync::Arc::new(|_| Ok(compaction::LiveState::default())),
            })
            .await
        })
    };
    let settled = compaction_execution::run(
        &service,
        clock.as_ref(),
        &ycoding_schema::session_compaction::Id::decode(&job.id.encode()).unwrap(),
        &builder,
    )
    .await
    .unwrap();
    assert_eq!(settled.status.as_str(), Some("ended"));
    support::admit(&service, "ses_one", 11, "Post compaction").await;
    coordinator.run(&id).await.unwrap();
    support::admit(&service, "ses_one", 12, "After the reset").await;
    coordinator.run(&id).await.unwrap();
    let actual = replay.finish().await;
    let after = support::requests(&store, "ses_one");
    assert_eq!(after.len(), 13);
    let body = |index: usize| parse_json(&actual[index].body).unwrap();
    for restored in [2, 4, 6, 8, 9, 10] {
        assert_eq!(field(&body(restored), "tools"), field(&body(0), "tools"));
        assert_eq!(
            field(&body(restored), "prompt_cache_key"),
            field(&body(0), "prompt_cache_key")
        );
    }
    for changed in [1, 5] {
        let changed_body = body(changed);
        assert_ne!(field(&changed_body, "tools"), field(&body(0), "tools"));
        assert!(!actual[changed].body.contains(r#""name":"lookup""#));
        assert_eq!(
            field(&changed_body, "prompt_cache_key"),
            field(&body(0), "prompt_cache_key")
        );
    }
    assert_ne!(
        field(&body(7), "prompt_cache_key"),
        field(&body(0), "prompt_cache_key")
    );
    assert!(actual[3].body.contains("Changed entry"));
    assert!(actual[4].body.contains("Stable entry"));
    assert!(matches!(
        service
            .model_history(&id)
            .unwrap()
            .first()
            .map(|entry| &entry.message),
        Some(ycoding_schema::session_message::Info::Synthetic(_))
    ));
    let JsonValue::Array(previous_messages) = field(&body(10), "messages").unwrap().clone() else {
        panic!("missing Chat messages")
    };
    let JsonValue::Array(compacted_messages) = field(&body(11), "messages").unwrap().clone() else {
        panic!("missing Chat messages")
    };
    assert!(
        compacted_messages.len() < previous_messages.len(),
        "uncompacted conversation replayed"
    );
    assert!(
        !compacted_messages
            .iter()
            .any(|message| field(message, "content")
                == Some(&format!("Draft 0: {}", "synthetic context ".repeat(400)).encode())),
        "original message below checkpoint replayed"
    );
    assert!(actual[11].body.contains("Post compaction"));
    let previous = after.last().unwrap();
    let begin = ycoding_core::session::provider_request::Begin {
        session: id.clone(),
        model: previous.model.domain().unwrap(),
        route_id: previous.route_id.to_utf8().unwrap(),
        connection_identity_digest: previous
            .connection_identity_digest
            .as_ref()
            .map(|value| value.to_utf8().unwrap()),
        prompt_cache_key: previous.prompt_cache_key.to_utf8().unwrap(),
        system_digest: previous.system_digest.to_utf8().unwrap(),
        tool_digest: previous.tool_digest.to_utf8().unwrap(),
    };
    let ended = previous.time_created;
    let completed = settled.clone();
    store
        .submit(move |tx| {
            for index in 0..129 {
                ycoding_store::session::JobTable::insert(
                    tx,
                    &ycoding_store::session::Job {
                        id: format!("cmp_history_{index:03}").into(),
                        time_ended: Some(ended),
                        ..completed.clone()
                    },
                )?;
            }
            ycoding_store::session::JobTable::insert(
                tx,
                &ycoding_store::session::Job {
                    id: "cmp_other_session".into(),
                    session_id: "ses_two".into(),
                    time_ended: Some(ended + 1),
                    ..completed.clone()
                },
            )?;
            for status in ["pending", "running", "failed"] {
                ycoding_store::session::JobTable::insert(
                    tx,
                    &ycoding_store::session::Job {
                        id: format!("cmp_{status}").into(),
                        status: status.into(),
                        manifest_digest: None,
                        lease_owner: (status == "running").then(|| "fixture-owner".into()),
                        lease_expires_at: (status == "running").then_some(ended + 30_000),
                        time_started: (status != "pending").then_some(ended),
                        time_ended: (status == "failed").then_some(ended + 1),
                        error_code: (status == "failed").then(|| "cancelled".into()),
                        ..completed.clone()
                    },
                )?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        service
            .begin_provider_request(&begin)
            .await
            .unwrap()
            .default_invalidation,
        "provider-not-reported"
    );
    let mut first = begin.clone();
    first.session = session::Id::new("ses_two").unwrap();
    assert_eq!(
        service
            .begin_provider_request(&first)
            .await
            .unwrap()
            .default_invalidation,
        "first-request"
    );
    let mut newest = settled;
    newest.id = "cmp_zz_newer".into();
    newest.time_ended = Some(ended + 1);
    store
        .submit(move |tx| ycoding_store::session::JobTable::insert(tx, &newest))
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        service
            .begin_provider_request(&begin)
            .await
            .unwrap()
            .default_invalidation,
        "compaction-reset"
    );
    drop(registration);
    coordinator.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
    assert_eq!(after[11].invalidation.as_str(), Some("compaction-reset"));
    assert_eq!(
        after[12].invalidation.as_str(),
        Some("provider-not-reported")
    );
}

#[compio::test]
async fn test_039_040_hosted_tool_runner_replays_natively_without_local_dispatch() {
    let root = Root::new("hosted");
    let store = support::store();
    let service = Service::new(store.client());
    let credentials = credential::Service::new(store.client());
    credentials
        .create(
            "synthetic-hosted-id".into(),
            "openai".into(),
            Some("Work".into()),
            support::key("synthetic-key"),
            1,
        )
        .await
        .unwrap();
    let hosted = concat!(
        "data: {\"type\":\"response.output_item.added\",\"item\":{\"type\":\"web_search_call\",\"id\":\"hosted_call\",\"status\":\"in_progress\"}}\n\n",
        "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"web_search_call\",\"id\":\"hosted_call\",\"status\":\"completed\",\"action\":{\"type\":\"search\",\"query\":\"synthetic\"}}}\n\n",
        "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg\",\"delta\":\"answer\"}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"hosted_response\",\"status\":\"completed\",\"usage\":{\"input_tokens\":7,\"output_tokens\":3}}}\n\n",
    );
    let replay = Replay::start(vec![Reply::stream("/v1/responses", hosted), Reply::stream("/v1/responses", "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg2\",\"delta\":\"next\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"hosted_next\",\"status\":\"completed\"}}\n\n")]).await;
    let mut catalog = support::catalog(&replay.base, "gpt-5.6");
    catalog
        .configure(&[parse_json(
            r#"{"providers":{"openai":{"package":"@ycoding-ai/ai/providers/openai/responses"}}}"#,
        )
        .unwrap()])
        .unwrap();
    let services = support::services(
        &store,
        Arc::new(model::Resolver::new(catalog)),
        "/project",
        &root,
        Arc::new(Executor::new(replay.client())),
        Arc::new(ClockControl::default()),
    );
    let tool = Arc::new(HostedTool(std::sync::atomic::AtomicUsize::new(0)));
    let registration = services
        .tools
        .register(
            vec![("web_search".into(), tool.clone())],
            ycoding_core::tools::registry::Options::direct(),
        )
        .unwrap();
    let coordinator = Coordinator::new(Arc::new(ycoding_core::session::runner::Local::new(
        services,
    )));
    let id = session::Id::new("ses_one").unwrap();
    support::select(&service, "ses_one", Some("Work"), None, 1).await;
    support::admit(&service, "ses_one", 1, "Use hosted search").await;
    coordinator.run(&id).await.unwrap();
    support::admit(&service, "ses_one", 2, "Continue").await;
    coordinator.run(&id).await.unwrap();
    let captured = replay.finish().await;
    assert_eq!(captured.len(), 2);
    assert!(captured[0].body.contains(r#""type":"web_search""#));
    let body: serde_json::Value = serde_json::from_str(&captured[0].body).unwrap();
    let tools = body["tools"].as_array().unwrap();
    assert!(
        tools
            .iter()
            .all(|tool| tool["type"] != "function" || tool["name"] != "web_search")
    );
    assert!(
        tools
            .iter()
            .any(|tool| tool["type"] == "function" && tool["name"] == "execute")
    );
    assert_eq!(
        field(
            &parse_json(&captured[1].body).unwrap(),
            "previous_response_id"
        ),
        Some(&"hosted_response".encode())
    );
    assert_eq!(
        tool.0.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "provider-executed call dispatched locally"
    );
    let transcript = ycoding_schema::stringify_json(&JsonValue::Array(
        service
            .context(&id)
            .unwrap()
            .iter()
            .map(DomainEncode::encode)
            .collect(),
    ));
    assert!(transcript.contains(r#""executed":true"#));
    assert!(transcript.contains("hosted_call"));
    let requests = support::requests(&store, "ses_one");
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(|request| request.attempts == 1));
    assert_eq!(requests[1].continuation.as_str(), Some("continued"));
    drop(registration);
    coordinator.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

#[compio::test]
async fn auto_stores_the_resolved_default_and_else_the_model_the_session_was_using() {
    for unresolved in [false, true] {
        let root = Root::new("auto-selection");
        let store = support::store();
        let service = Service::new(store.client());
        let replay = Replay::start(Vec::new()).await;
        let mut catalog = support::catalog(&replay.base, "model");
        if unresolved {
            catalog.set_disabled(&ycoding_schema::provider::Id("openai".into()), true);
        }
        assert_eq!(catalog.default_selection(&[]).is_none(), unresolved);
        let resolved = catalog.default_selection(&[]);
        let local = Arc::new(support::local(
            &store,
            Arc::new(model::Resolver::new(catalog)),
            "/project",
            &root,
            Arc::new(Executor::new(replay.client())),
            Arc::new(ClockControl::default()),
        ));
        let coordinator = Coordinator::new(local.clone());
        let id = session::Id::new("ses_one").unwrap();
        support::select(&service, "ses_one", None, Some("high"), 1).await;
        let used = service
            .get(&id)
            .unwrap()
            .unwrap()
            .model
            .expect("the Session has a selected model");

        local.clear_model(&coordinator, &id).await.unwrap();

        assert!(service.get(&id).unwrap().unwrap().model.is_none());
        let events = service.log(&id, None, 512).unwrap().events;
        let JsonValue::Object(data) = events.last().unwrap().event.0.data.encode() else {
            panic!("model selection data is not an object")
        };
        assert!(data.get(&"automatic".into()).is_some());
        assert_eq!(
            model_schema::Ref::decode(
                data.get(&"model".into())
                    .expect("0.4.2 requires a model on every selection")
            )
            .unwrap(),
            resolved.unwrap_or(used)
        );
        assert!(replay.finish().await.is_empty());
        coordinator.shutdown().await.unwrap();
        store.shutdown().unwrap();
    }
}
