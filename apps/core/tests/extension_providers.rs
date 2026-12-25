include!("tool_fixture.rs");
use std::time::Duration;
use ycoding_ai::{
    llm::{Event, Request},
    route::{Executor, ProcessAttempt, ProcessInput, Transport},
};
use ycoding_core::{
    extension::{
        Configuration, Extension, FamilyGrant, Host, Launch, Options, ToolGrant, provider,
    },
    resources::{catalog::models_dev, model::from_catalog_model},
};
use ycoding_schema::{DomainDecode, parse_json, provider as provider_schema, stringify_json};

fn info(package: &str) -> ycoding_schema::model::Info {
    let mut model = models_dev::normalize(
        &parse_json(include_str!(
            "fixtures/model-catalog/models-dev-reasoning.json"
        ))
        .unwrap(),
    )
    .unwrap()[0]
        .models[0]
        .clone();
    model.package = Some(package.into());
    model.model_id = "fake-model".into();
    model.provider_id = provider_schema::Id("fixture".into());
    model.settings = Some(
        ycoding_schema::provider::Settings::decode(
            &parse_json(r#"{"baseURL":"http://127.0.0.1:1","apiKey":"fixture"}"#).unwrap(),
        )
        .unwrap(),
    );
    model
}

fn configuration(fixture: &ToolFixture, package: &str, mode: &str) -> Configuration {
    Configuration {
        identity: "fixture".into(),
        executable: "/usr/bin/python3".into(),
        args: vec![
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/extension_child.py").into(),
            mode.into(),
        ],
        directory: fixture.root.clone(),
        registration_order: 0,
        grants: vec![ToolGrant {
            namespace: "demo".into(),
            tools: vec!["echo".into()],
            action: "extension.echo".into(),
            resources: vec!["demo".into()],
        }],
        families: vec![FamilyGrant {
            family: ycoding_core::extension::v6::CapabilityFamily::Providers,
            scopes: vec![package.into()],
            action: "extension.provider".into(),
            resources: vec!["providers".into()],
        }],
    }
}

fn options() -> Options {
    Options {
        startup: Options::default().startup,
        execution: Duration::from_secs(10),
        cleanup: Duration::from_millis(100),
        shutdown: Duration::from_millis(100),
        write: Duration::from_millis(500),
    }
}

fn caller(session: &str) -> ycoding_ai::llm::Caller {
    ycoding_ai::llm::Caller {
        session_id: session.into(),
        agent: "test".into(),
        message_id: "msg_tool".into(),
    }
}
fn request(package: &str, session: &str) -> Request {
    let model = from_catalog_model(&info(package), None).unwrap();
    assert!(
        matches!(model.route.transport, Transport::Process(_)),
        "aisdk package maps to the process transport while a granted extension provides it"
    );
    let mut request = Request::new(model);
    request.messages = vec![ycoding_ai::llm::Message::user("hi")];
    request.caller = Some(caller(session));
    request
}
async fn response(package: &str) -> ycoding_ai::llm::Response {
    Executor::new(Executor::http_client().unwrap())
        .generate(&request(package, "ses_tool"))
        .await
        .unwrap()
}

async fn received_body(request: &Request) -> serde_json::Value {
    let response = Executor::new(Executor::http_client().unwrap())
        .generate(request)
        .await
        .unwrap();
    serde_json::from_str(response.text().as_str().unwrap()).unwrap()
}

fn assert_fake_output(response: &ycoding_ai::llm::Response) {
    assert_eq!(response.text().as_str(), Some("Hello"));
    let call = response
        .events
        .iter()
        .find_map(|event| match event {
            Event::ToolCall(call) => Some(call),
            _ => None,
        })
        .expect("one tool call");
    assert_eq!(call.name.as_str(), Some("get_weather"));
    assert_eq!(
        stringify_json(&call.input),
        "{\"city\":\"Paris\"}".to_string()
    );
    let usage = response.usage.as_ref().expect("usage");
    assert_eq!(
        (usage.input_tokens, usage.output_tokens, usage.total_tokens),
        (Some(10.0), Some(20.0), Some(30.0))
    );
    assert!(response.events.iter().any(|event| matches!(
        event,
        Event::Finish(finish) if matches!(
            finish.reason,
            ycoding_ai::llm::FinishReason::ToolCalls
        )
    )));
}

#[compio::test]
async fn process_provider_round_trips_text_tool_call_and_usage() {
    let package = "aisdk:@ai-sdk/openai-compatible";
    let fixture = ToolFixture::new();
    let registry = fixture.registry();
    let extension = Extension::start(
        configuration(&fixture, package, "provider_fake"),
        options(),
        &registry,
        fixture.policy.clone(),
        &Launch::default(),
        Host::default(),
    )
    .await
    .unwrap();
    assert_fake_output(&response(package).await);
    assert_fake_output(&response(package).await);
    let mut growing = request(package, "ses_tool");
    growing.messages = vec![ycoding_ai::llm::Message::user("Echo the received body")];
    growing.system = vec!["Extension procedure".into()];
    growing.provider_options =
        Some(parse_json(r#"{"openai":{"promptCacheKey":"extension-fixture"}}"#).unwrap());
    growing.tools = vec![ycoding_ai::llm::ToolDefinition {
        name: "lookup".into(),
        description: "Look up a value".into(),
        input_schema: parse_json(r#"{"type":"object","properties":{}}"#).unwrap(),
        output_schema: None,
        cache: None,
        metadata: None,
        native: None,
    }];
    let sent = received_body(&growing).await;
    assert_eq!(sent["prompt_cache_key"], "extension-fixture");
    assert_eq!(sent["tools"][0]["function"]["name"], "lookup");
    assert!(sent["messages"].to_string().contains("Extension procedure"));
    growing
        .messages
        .push(ycoding_ai::llm::Message::assistant(vec![
            ycoding_ai::llm::Part::Text("Noted".into()),
        ]));
    growing
        .messages
        .push(ycoding_ai::llm::Message::user("Echo the received body"));
    let next = received_body(&growing).await;
    for key in ["tools", "prompt_cache_key"] {
        assert_eq!(sent.get(key), next.get(key), "{key}");
    }
    let sent = sent["messages"].as_array().unwrap();
    let next = next["messages"].as_array().unwrap();
    assert!(next.len() > sent.len());
    assert!(next.starts_with(sent));
    assert_eq!(next[sent.len()]["content"], "Noted");
    assert!(
        provider::find("aisdk:@ai-sdk/openai").is_none(),
        "packages outside the grant stay on their built-in route"
    );
    fixture.authority.session(
        "ses_denied",
        None,
        1,
        false,
        Some(
            ycoding_schema::permission::Ruleset::decode(
                &parse_json(r#"[{"action":"extension.provider","resource":"*","effect":"deny"}]"#)
                    .unwrap(),
            )
            .unwrap(),
        ),
    );
    let executor = Executor::new(Executor::http_client().unwrap());
    assert!(
        executor
            .generate(&request(package, "ses_denied"))
            .await
            .is_err(),
        "the calling Session's denial rejects the attempt"
    );
    assert_fake_output(
        &executor
            .generate(&request(package, "ses_tool"))
            .await
            .unwrap(),
    );
    let mut anonymous = request(package, "ses_tool");
    anonymous.caller = None;
    assert!(
        executor.generate(&anonymous).await.is_err(),
        "attempts without a calling Session are rejected"
    );
    fixture.deny("extension.provider", "providers");
    assert!(
        executor
            .generate(&request(package, "ses_tool"))
            .await
            .is_err(),
        "denied provider authority rejects the attempt"
    );
    extension.shutdown().await;
    assert!(
        provider::find(package).is_none(),
        "shutdown revokes the provider"
    );
    fixture.cleanup();
}

#[compio::test]
async fn dropped_attempts_cancel_and_the_generation_stays_usable() {
    let package = "aisdk:@ycoding-ai/ai/providers/openai-compatible";
    let fixture = ToolFixture::new();
    let registry = fixture.registry();
    let extension = Extension::start(
        configuration(&fixture, package, "provider_slow"),
        options(),
        &registry,
        fixture.policy.clone(),
        &Launch::default(),
        Host::default(),
    )
    .await
    .unwrap();
    let provider = provider::find(package).unwrap();
    let mut pending = ycoding_core::exec::spawn(async move {
        let _ = provider
            .attempt(ProcessInput {
                model: "fake".into(),
                options: None,
                body: parse_json("{}").unwrap(),
                caller: Some(caller("ses_tool")),
                current_user_inputs: Vec::new(),
            })
            .await;
    });
    ycoding_core::exec::sleep(Duration::from_millis(200)).await;
    pending.abort();
    let _ = pending.await;
    ycoding_core::exec::sleep(Duration::from_millis(100)).await;
    assert_fake_output(&response(package).await);
    extension.shutdown().await;
    fixture.cleanup();
}

#[test]
fn provider_scopes_are_aisdk_packages() {
    let fixture = ToolFixture::new();
    for (scopes, valid) in [
        (&["aisdk:@ai-sdk/openai"][..], true),
        (&["@ai-sdk/openai"][..], false),
        (&["aisdk:fake", "aisdk:fake"][..], false),
    ] {
        let configuration = configuration(&fixture, "aisdk:@ai-sdk/openai", "provider_fake");
        let families = vec![FamilyGrant {
            family: ycoding_core::extension::v6::CapabilityFamily::Providers,
            scopes: scopes.iter().map(|scope| scope.to_string()).collect(),
            action: "extension.provider".into(),
            resources: vec!["providers".into()],
        }];
        assert_eq!(
            Configuration {
                families,
                ..configuration
            }
            .validate()
            .is_ok(),
            valid
        );
    }
    fixture.cleanup();
}
