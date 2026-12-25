use axum::{
    Router,
    body::{Body, to_bytes},
    extract::{Request, State},
    response::Response,
    routing::any,
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use ycoding_ai::{llm, route::Executor};
use ycoding_core::resources::{
    catalog::{Catalog, models_dev},
    model::{self, ProviderContext},
};
use ycoding_schema::{DomainDecode, parse_json, provider, stringify_json};

const CHAT: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"answer\"},\"finish_reason\":\"stop\"}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":2,\"completion_tokens\":1}}\n\ndata: [DONE]\n\n";
const RESPONSES: &str = "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"item\",\"delta\":\"answer\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"response\",\"usage\":{\"input_tokens\":2,\"output_tokens\":1}}}\n\n";
const MESSAGES: &str = "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg\",\"usage\":{\"input_tokens\":2}}}\n\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"answer\"}}\n\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\ndata: {\"type\":\"message_stop\"}\n\n";
const GEMINI: &str = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"answer\"}],\"role\":\"model\"},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":2,\"candidatesTokenCount\":1,\"totalTokenCount\":3}}\n\n";

#[path = "attachment_support/mod.rs"]
#[allow(dead_code)]
mod attachments;
#[path = "session_support/guardrails.rs"]
mod guardrails;
#[path = "session_support/mod.rs"]
mod support;

type Requests = Arc<Mutex<Vec<(String, axum::http::HeaderMap, serde_json::Value)>>>;

struct Fixture {
    base: String,
    requests: Requests,
    stop: futures_channel::oneshot::Sender<()>,
    task: ycoding_core::exec::TaskHandle<()>,
}
impl Fixture {
    async fn new(body: &'static str) -> Self {
        Self::bytes(body.as_bytes().to_vec()).await
    }
    async fn bytes(body: Vec<u8>) -> Self {
        let body = Arc::new(body);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let app = Router::new()
            .fallback(any(
                |State((requests, body)): State<(Requests, Arc<Vec<u8>>)>,
                 request: Request| async move {
                    let (parts, body_bytes) = request.into_parts();
                    let bytes = to_bytes(body_bytes, 1_048_576).await.unwrap();
                    let value = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
                    requests
                        .lock()
                        .unwrap()
                        .push((parts.uri.path().into(), parts.headers, value));
                    let body = if parts.uri.path().ends_with("/exchange_user_api_key") {
                        b"{\"accessToken\":\"exchanged\",\"refreshToken\":\"rotated\"}".to_vec()
                    } else if parts.uri.path().ends_with("/oauth/token") {
                        b"{\"access_token\":\"exchanged\",\"expires_in\":60}".to_vec()
                    } else if parts.uri.path().ends_with("/direct_access") {
                        b"{\"token\":\"exchanged\",\"headers\":{\"x-fixture\":\"retained\"}}"
                            .to_vec()
                    } else {
                        body.as_ref().clone()
                    };
                    Response::builder()
                        .header(
                            "content-type",
                            if body.first() == Some(&0) {
                                "application/vnd.amazon.eventstream"
                            } else {
                                "text/event-stream"
                            },
                        )
                        .body(Body::from(body))
                        .unwrap()
                },
            ))
            .with_state((requests.clone(), body));
        let listener = compio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (stop, done) = futures_channel::oneshot::channel();
        let task = ycoding_core::exec::spawn_local(async move {
            cyper_axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = done.await;
                })
                .await
                .unwrap();
        });
        Self {
            base,
            requests,
            stop,
            task,
        }
    }
    async fn finish(self) -> Vec<(String, axum::http::HeaderMap, serde_json::Value)> {
        self.stop.send(()).unwrap();
        self.task.await.unwrap();
        Arc::try_unwrap(self.requests)
            .unwrap()
            .into_inner()
            .unwrap()
    }
}
fn info(package: &str, settings: serde_json::Value) -> ycoding_schema::model::Info {
    let source = parse_json(include_str!(
        "fixtures/model-catalog/models-dev-reasoning.json"
    ))
    .unwrap();
    let mut info = models_dev::normalize(&source).unwrap()[0].models[0].clone();
    info.package = Some(package.into());
    info.model_id = "fixture-model".into();
    info.provider_id = provider::Id("fixture".into());
    info.settings =
        Some(provider::Settings::decode(&parse_json(&settings.to_string()).unwrap()).unwrap());
    info
}

#[compio::test]
async fn configured_bundled_families_reach_real_core_resolution_and_http_wire() {
    for (provider_id, package, stream, path, auth) in [
        (
            "openai",
            "aisdk:@ai-sdk/openai",
            RESPONSES,
            "/responses",
            "authorization",
        ),
        (
            "anthropic",
            "aisdk:@ai-sdk/anthropic",
            MESSAGES,
            "/messages",
            "x-api-key",
        ),
        (
            "fixture",
            "aisdk:@ai-sdk/openai-compatible",
            CHAT,
            "/chat/completions",
            "authorization",
        ),
        (
            "openrouter",
            "aisdk:@openrouter/ai-sdk-provider",
            RESPONSES,
            "/responses",
            "authorization",
        ),
        (
            "google",
            "aisdk:@ai-sdk/google",
            GEMINI,
            "/models/fixture-model:streamGenerateContent",
            "x-goog-api-key",
        ),
    ] {
        let fixture = Fixture::new(stream).await;
        let source = models_dev::normalize(
            &parse_json(include_str!(
                "fixtures/model-catalog/models-dev-reasoning.json"
            ))
            .unwrap(),
        )
        .unwrap();
        let mut catalog = Catalog::new(source);
        catalog.configure(&[parse_json(&serde_json::json!({"providers":{provider_id:{"package":package,"settings":{"baseURL":fixture.base,"apiKey":"fixture-key"},"models":{"selected":{"modelID":"fixture-model","limit":{"context":10000,"output":1000}}}}}}).to_string()).unwrap()]).unwrap();
        let selection = ycoding_schema::model::Ref {
            id: "selected".into(),
            provider_id: provider::Id(provider_id.into()),
            profile: None,
            variant: None,
        };
        let resolved = model::Resolver::new(catalog)
            .resolve(&selection, &[], None)
            .unwrap();
        let context = ProviderContext::new(BTreeMap::new(), "fixture").unwrap();
        let model = context.model(&resolved.info, None).await.unwrap();
        let mut request = llm::Request::new(model);
        request.messages.push(llm::Message::user("hello"));
        let response = ycoding_core::exec::timeout(
            Duration::from_secs(5),
            Executor::new(Executor::http_client().unwrap()).generate(&request),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(response.text(), "answer".into(), "{package}");
        let requests = fixture.finish().await;
        assert_eq!(requests.len(), 1, "{package}");
        assert_eq!(requests[0].0, path, "{package}");
        assert_eq!(
            requests[0].1[auth],
            if auth == "authorization" {
                "Bearer fixture-key"
            } else {
                "fixture-key"
            },
            "{package}"
        );
        assert!(!requests[0].2.to_string().contains("fixture-key"));
    }
}

#[compio::test]
async fn selected_account_metadata_controls_subscription_routes_not_http_body() {
    let context = ProviderContext::new(BTreeMap::new(), "fixture").unwrap();
    let value = ycoding_schema::credential::Value::decode(&parse_json(r#"{"type":"oauth","methodID":"chatgpt-headless","access":"prepared","refresh":"refresh","expires":9007199254740991,"metadata":{"accountID":"account-a"}}"#).unwrap()).unwrap();
    let model = context
        .model(
            &info(
                "aisdk:@ai-sdk/openai",
                serde_json::json!({"baseURL":"https://ignored.example/v1"}),
            ),
            Some(&value),
        )
        .await
        .unwrap();
    assert_eq!(model.route.id, "openai-codex-responses");
    let prepared = model
        .route
        .prepare(&llm::Request::new(model.clone()))
        .unwrap();
    assert_eq!(
        prepared.url.as_str(),
        "https://chatgpt.com/backend-api/codex/responses"
    );
    assert_eq!(prepared.headers["chatgpt-account-id"], "account-a");
    assert!(!prepared.encoded_body.contains("account-a"));
}

#[test]
fn attribution_transforms_apply_to_configured_aliases_with_distinct_override_rules() {
    let mut catalog = Catalog::new(Vec::new());
    let documents = parse_json(r#"{"providers":{"router-alias":{"package":"aisdk:@openrouter/ai-sdk-provider","headers":{"X-OpenRouter-Title":"user"},"models":{"gpt-5-chat-latest":{}}},"wrong-package":{"package":"@ycoding-ai/ai/providers/openai-compatible","settings":{"baseURL":"https://openrouter.ai/api/v1"}}}}"#).unwrap();
    catalog.configure(&[documents]).unwrap();
    catalog.transform_providers(&BTreeMap::new()).unwrap();
    let headers = |id: &str| {
        catalog
            .provider(&provider::Id(id.into()))
            .unwrap()
            .overlays
            .headers
            .as_ref()
            .unwrap()
    };
    assert_eq!(
        headers("router-alias").get(&"X-OpenRouter-Title".into()),
        Some(&parse_json("\"user\"").unwrap())
    );
    assert_eq!(
        headers("router-alias").get(&"X-Title".into()),
        Some(&parse_json("\"YCoding\"").unwrap())
    );
    assert_eq!(
        headers("router-alias").get(&"HTTP-Referer".into()),
        Some(&parse_json("\"https://github.com/Althenia/ycoding\"").unwrap())
    );
    assert!(
        catalog
            .provider(&provider::Id("wrong-package".into()))
            .unwrap()
            .overlays
            .headers
            .is_none()
    );
    assert!(
        !catalog
            .all(&[])
            .iter()
            .find(|m| m.provider_id.0 == "router-alias".into())
            .unwrap()
            .enabled
    );
}

fn runner(
    store: &ycoding_store::Store,
    catalog: Catalog,
    context: ProviderContext,
) -> ycoding_core::session::runner::Local {
    ycoding_core::session::runner::Local::new(runner_services(store, catalog, context))
}
fn runner_services(
    store: &ycoding_store::Store,
    catalog: Catalog,
    context: ProviderContext,
) -> ycoding_core::session::runner::Services {
    use ycoding_core::{
        resources::{agent, attachment_store, config, credential, tool_output_store},
        session::{
            runner::{Services, WallClock},
            store::Service,
        },
        tools::registry::Registry,
    };
    let clock: Arc<dyn ycoding_core::session::runner::Clock> = Arc::new(WallClock);
    Services {
        generation: ycoding_core::generation_activity::Service::new(clock.now(), clock.nanos()),
        snapshots: None,
        store: Service::new(store.client()),
        events: ycoding_core::event_feed::Feed::attach(&store.client()),
        location: ycoding_schema::location::Ref::decode(
            &parse_json(r#"{"directory":"/project"}"#).unwrap(),
        )
        .unwrap(),
        models: Arc::new(model::Resolver::new(catalog)),
        agents: ycoding_core::resources::domain_state::DomainState::new(agent::Service::new(vec![
            agent::empty("build".into()),
        ])),
        credentials: credential::Service::new(store.client()),
        tools: Arc::new(Registry::new(
            Arc::new(tool_output_store::Store::new(
                &config::Roots::development(
                    &std::env::temp_dir().join("ycoding-provider-glue-output"),
                )
                .unwrap(),
            )),
            None,
            Default::default(),
            Arc::new(|left, right| left.cmp(right)),
        )),
        attachments: Arc::new(
            attachment_store::Store::new(
                std::env::temp_dir().join("ycoding-provider-glue-attachments"),
            )
            .unwrap(),
        ),
        instructions: Vec::new(),
        analysis: None,
        clock,
        executor: Arc::new(Executor::new(Executor::http_client().unwrap())),
        compaction: Default::default(),
        guardrails: guardrails::guardrails(store),
        helpers: Default::default(),
        claude: None,
        auth: Some(ycoding_core::resources::auth::Preparation {
            providers: Some(context),
            ..Default::default()
        }),
        skill_resolver: None,
        configuration: None,
        image_analyzer: None,
        extensions: Vec::new(),
        session_tools: None,
    }
}
#[compio::test]
async fn runner_admitted_routes_publish_real_assistant_messages_without_a_bridge() {
    use ycoding_core::session::{pending, run_coordinator::Coordinator, store::Service};
    for (provider, package, stream, codex) in [
        ("openai", "aisdk:@ai-sdk/openai", RESPONSES, false),
        ("anthropic", "aisdk:@ai-sdk/anthropic", MESSAGES, false),
        ("local", "aisdk:@ai-sdk/openai-compatible", CHAT, false),
        (
            "openrouter",
            "aisdk:@openrouter/ai-sdk-provider",
            RESPONSES,
            false,
        ),
        ("openai", "aisdk:@ai-sdk/openai", RESPONSES, true),
    ] {
        let fixture = Fixture::new(stream).await;
        let store = support::store();
        let service = Service::new(store.client());
        let mut catalog = Catalog::new(Vec::new());
        let mut settings = serde_json::json!({"baseURL": fixture.base, "apiKey": "fixture-key"});
        if codex {
            settings.as_object_mut().unwrap().remove("apiKey");
            let credentials = ycoding_core::resources::credential::Service::new(store.client());
            credentials.create("codex-profile".into(), "openai".into(), Some("Work".into()), ycoding_store::resources::Secret::new(parse_json(r#"{"type":"oauth","methodID":"chatgpt-headless","access":"fixture-codex","refresh":"refresh","expires":9007199254740991,"metadata":{"accountID":"fixture-account"}}"#).unwrap()).unwrap(), 1).await.unwrap();
        }
        catalog.configure(&[parse_json(&serde_json::json!({"model":{"providerID":provider,"model":"selected"},"providers":{provider:{"package":package,"settings":settings,"models":{"selected":{"modelID":"fixture-model","capabilities":{"tools":false,"input":["text"],"output":["text"]},"limit":{"context":64000,"output":1000}}}}}}).to_string()).unwrap()]).unwrap();
        let session = service.create(ycoding_store::session::NewEvent {
            id: "evt_create".into(),
            aggregate_id: "ses_provider".into(),
            created: 1,
            type_: "session.created.2".into(),
            data: parse_json(r#"{"sessionID":"ses_provider","projectID":"prj_one","location":{"directory":"/project"},"title":"Provider test","created":1}"#).unwrap(),
        }).await.unwrap();
        service.admit(pending::Request {id:ycoding_schema::session_message::Id::new("msg_fixture").unwrap(),session_id:session.id.clone(),input:ycoding_schema::session_pending::Message::decode(&parse_json(r#"{"type":"user","data":{"text":"Answer this prompt"},"delivery":"steer"}"#).unwrap()).unwrap(),event_id:ycoding_schema::event::Id::new("evt_fixture").unwrap(),created:2}).await.unwrap();
        let mut context = ProviderContext::new(BTreeMap::new(), "fixture").unwrap();
        context
            .endpoints
            .insert("openai-codex-responses".into(), fixture.base.clone());
        let coordinator = Coordinator::new(Arc::new(runner(&store, catalog, context)));
        ycoding_core::exec::timeout(Duration::from_secs(10), coordinator.run(&session.id))
            .await
            .unwrap_or_else(|error| panic!("{provider}: {error}"))
            .unwrap_or_else(|error| panic!("{provider}: {error:?}"));
        let snapshot = store.client().snapshot().unwrap();
        let message = ycoding_core::session::history::latest(&snapshot, &session.id, "assistant")
            .unwrap()
            .unwrap();
        assert!(
            stringify_json(&ycoding_schema::DomainEncode::encode(&message)).contains("answer"),
            "{provider}/{package}"
        );
        let requests = fixture.finish().await;
        assert_eq!(requests.len(), 1, "{provider}/{package}");
        let (_, headers, body) = &requests[0];
        assert!(!body.to_string().contains("fixture-key"));
        if codex {
            assert_eq!(headers["chatgpt-account-id"], "fixture-account");
            assert_eq!(headers["authorization"], "Bearer fixture-codex");
        }
        coordinator.shutdown().await.unwrap();
        store.shutdown().unwrap();
    }
}

fn wire_images(value: &serde_json::Value, found: &mut Vec<(String, String)>) {
    let data_url = |url: &str| {
        let (mime, data) = url
            .strip_prefix("data:")
            .and_then(|rest| rest.split_once(";base64,"))
            .unwrap();
        (mime.to_owned(), data.to_owned())
    };
    match value {
        serde_json::Value::Object(object) => {
            match object.get("type").and_then(serde_json::Value::as_str) {
                Some("image") if object["source"]["type"] == "base64" => found.push((
                    object["source"]["media_type"].as_str().unwrap().into(),
                    object["source"]["data"].as_str().unwrap().into(),
                )),
                Some("image_url") => {
                    found.push(data_url(object["image_url"]["url"].as_str().unwrap()))
                }
                Some("input_image") => found.push(data_url(object["image_url"].as_str().unwrap())),
                _ => {}
            }
            if let Some(inline) = object.get("inlineData") {
                found.push((
                    inline["mimeType"].as_str().unwrap().into(),
                    inline["data"].as_str().unwrap().into(),
                ));
            }
            object.values().for_each(|value| wire_images(value, found));
        }
        serde_json::Value::Array(items) => items.iter().for_each(|value| wire_images(value, found)),
        _ => {}
    }
}

fn wire_text(value: &serde_json::Value, text: &mut String) {
    match value {
        serde_json::Value::String(value) => {
            text.push_str(value);
            text.push('\n');
        }
        serde_json::Value::Object(object) => {
            object.values().for_each(|value| wire_text(value, text))
        }
        serde_json::Value::Array(items) => items.iter().for_each(|value| wire_text(value, text)),
        _ => {}
    }
}

#[compio::test]
async fn runner_lowers_admitted_image_attachments_to_native_media_or_an_in_order_notice() {
    use ycoding_core::{
        resources::attachment_store,
        session::{pending, run_coordinator::Coordinator, store::Service},
    };
    use ycoding_schema::DomainEncode;
    let attachments = attachment_store::Store::new(
        std::env::temp_dir().join("ycoding-provider-glue-attachments"),
    )
    .unwrap();
    let images = attachments::images();
    let mut files = images
        .iter()
        .map(|(name, mime, bytes)| {
            let content = attachments.import(bytes).unwrap();
            (name.to_string(), mime.to_string(), content)
        })
        .collect::<Vec<_>>();
    files.push((
        "notes.txt".into(),
        "text/plain".into(),
        attachments.import(b"plain attachment notes").unwrap(),
    ));
    let admitted = serde_json::json!({
        "type": "user",
        "data": {
            "text": "Describe these attachments",
            "files": files.iter().map(|(name, mime, content)| serde_json::json!({
                "content": serde_json::from_str::<serde_json::Value>(&stringify_json(&content.encode())).unwrap(),
                "mime": mime,
                "name": name,
            })).collect::<Vec<_>>(),
        },
        "delivery": "steer",
    });
    for (provider, package, stream, codex) in [
        ("openai", "aisdk:@ai-sdk/openai", RESPONSES, false),
        ("anthropic", "aisdk:@ai-sdk/anthropic", MESSAGES, false),
        ("local", "aisdk:@ai-sdk/openai-compatible", CHAT, false),
        (
            "openrouter",
            "aisdk:@openrouter/ai-sdk-provider",
            RESPONSES,
            false,
        ),
        ("google", "aisdk:@ai-sdk/google", GEMINI, false),
        ("openai", "aisdk:@ai-sdk/openai", RESPONSES, true),
    ] {
        for vision in [true, false] {
            let label = format!("{provider}/{package}/codex={codex}/vision={vision}");
            let fixture = Fixture::new(stream).await;
            let store = support::store();
            let service = Service::new(store.client());
            let mut catalog = Catalog::new(Vec::new());
            let mut settings =
                serde_json::json!({"baseURL": fixture.base, "apiKey": "fixture-key"});
            if codex {
                settings.as_object_mut().unwrap().remove("apiKey");
                let credentials = ycoding_core::resources::credential::Service::new(store.client());
                credentials.create("codex-profile".into(), "openai".into(), Some("Work".into()), ycoding_store::resources::Secret::new(parse_json(r#"{"type":"oauth","methodID":"chatgpt-headless","access":"fixture-codex","refresh":"refresh","expires":9007199254740991,"metadata":{"accountID":"fixture-account"}}"#).unwrap()).unwrap(), 1).await.unwrap();
            }
            let input = if vision {
                serde_json::json!(["text", "image"])
            } else {
                serde_json::json!(["text"])
            };
            catalog.configure(&[parse_json(&serde_json::json!({"model":{"providerID":provider,"model":"selected"},"providers":{provider:{"package":package,"settings":settings,"models":{"selected":{"modelID":"fixture-model","capabilities":{"tools":false,"input":input,"output":["text"]},"limit":{"context":64000,"output":1000}}}}}}).to_string()).unwrap()]).unwrap();
            let session = service.create(ycoding_store::session::NewEvent {
                id: "evt_create".into(),
                aggregate_id: "ses_media".into(),
                created: 1,
                type_: "session.created.2".into(),
                data: parse_json(r#"{"sessionID":"ses_media","projectID":"prj_one","location":{"directory":"/project"},"title":"Media test","created":1}"#).unwrap(),
            }).await.unwrap();
            service
                .admit(pending::Request {
                    id: ycoding_schema::session_message::Id::new("msg_media").unwrap(),
                    session_id: session.id.clone(),
                    input: ycoding_schema::session_pending::Message::decode(
                        &parse_json(&admitted.to_string()).unwrap(),
                    )
                    .unwrap(),
                    event_id: ycoding_schema::event::Id::new("evt_media").unwrap(),
                    created: 2,
                })
                .await
                .unwrap();
            let mut context = ProviderContext::new(BTreeMap::new(), "fixture").unwrap();
            context
                .endpoints
                .insert("openai-codex-responses".into(), fixture.base.clone());
            let coordinator = Coordinator::new(Arc::new(runner(&store, catalog, context)));
            ycoding_core::exec::timeout(Duration::from_secs(10), coordinator.run(&session.id))
                .await
                .unwrap_or_else(|error| panic!("{label}: {error}"))
                .unwrap_or_else(|error| panic!("{label}: {error:?}"));
            let requests = fixture.finish().await;
            assert_eq!(requests.len(), 1, "{label}");
            let body = &requests[0].2;
            let mut found = Vec::new();
            wire_images(body, &mut found);
            let mut text = String::new();
            wire_text(body, &mut text);
            let notes = files.last().unwrap();
            let metadata = format!(
                "Attached managed file: notes.txt\nMIME: text/plain\nPath: {}",
                attachments.absolute_path(&notes.2).unwrap().display()
            );
            assert!(text.contains(&metadata), "{label}: {text}");
            if vision {
                assert_eq!(
                    found,
                    images
                        .iter()
                        .map(|(_, mime, bytes)| (mime.to_string(), attachments::base64(bytes)))
                        .collect::<Vec<_>>(),
                    "{label}: native media carries the stored bytes in attachment order"
                );
                assert!(!text.contains("Image Analysis"), "{label}");
                assert!(!text.contains("Attached file unavailable"), "{label}");
            } else {
                assert!(found.is_empty(), "{label}: {found:?}");
                let mut previous = 0;
                for (name, mime, content) in &files[..images.len()] {
                    let notice = format!(
                        "[Image Analysis: {name} ({mime}) — FAILED]\nAutomated vision analysis failed: image analyzer not configured\nFallback: image could not be analyzed, but metadata is preserved below.\nSHA-256: {}\nBytes: {}",
                        content.digest.0.as_str().unwrap(),
                        content.bytes.get()
                    );
                    let at = text
                        .find(&notice)
                        .unwrap_or_else(|| panic!("{label}: missing notice for {name}: {text}"));
                    assert!(at >= previous, "{label}: notices keep attachment order");
                    previous = at;
                }
                assert!(text.find(&metadata).unwrap() > previous, "{label}");
            }
            coordinator.shutdown().await.unwrap();
            store.shutdown().unwrap();
        }
    }
}
#[compio::test]
async fn account_catalog_preserves_key_inventory_and_fences_plan_entitlements() {
    use ycoding_core::resources::{auth::Preparation, catalog::AccountCatalog, credential};
    use ycoding_schema::DomainEncode;
    const MODELS: &str = r#"{"models":[{"slug":"gpt-5.6-luna","available_access_programs":{"cyber":["daybreak_blue","unknown"]}},{"slug":4}]}"#;
    let fixture = Fixture::new(MODELS).await;
    let store = support::store();
    let credentials = credential::Service::new(store.client());
    let key = credentials
        .create(
            "key".into(),
            "openai".into(),
            Some("Key".into()),
            ycoding_store::resources::Secret::new(
                ycoding_schema::credential::Value::decode(
                    &parse_json(r#"{"type":"key","key":"key-token"}"#).unwrap(),
                )
                .unwrap()
                .encode(),
            )
            .unwrap(),
            1,
        )
        .await
        .unwrap();
    let plan=credentials.create("plan".into(),"openai".into(),Some("Plan".into()),ycoding_store::resources::Secret::new(ycoding_schema::credential::Value::decode(&parse_json(r#"{"type":"oauth","methodID":"chatgpt-headless","access":"plan-token","refresh":"refresh","expires":9007199254740991,"metadata":{"accountID":"account-plan"}}"#).unwrap()).unwrap().encode()).unwrap(),2).await.unwrap();
    let mut catalog = Catalog::new(Vec::new());
    catalog.configure(&[parse_json(r#"{"providers":{"openai":{"package":"aisdk:@ai-sdk/openai","models":{"gpt-5.6-luna":{},"gpt-5.6":{},"gpt-5.5-pro":{},"gpt-5-chat-latest":{},"gpt-5.4-mini":{}}}}}"#).unwrap()]).unwrap();
    let mut accounts = AccountCatalog::new(Preparation::default(), BTreeMap::new()).unwrap();
    accounts
        .endpoints
        .insert("codex".into(), fixture.base.clone());
    accounts.seed(&mut catalog, &credentials).unwrap();
    let saved = credentials.all().unwrap();
    let resolver = model::Resolver::new(catalog.clone());
    for (profile, selected) in [("Key", &key), ("Plan", &plan)] {
        for id in [
            "gpt-5.6-luna",
            "gpt-5.6",
            "gpt-5.5-pro",
            "gpt-5-chat-latest",
            "gpt-5.4-mini",
        ] {
            let reference = ycoding_schema::model::Ref {
                provider_id: provider::Id("openai".into()),
                id: id.into(),
                profile: Some(ycoding_schema::model::ProfileName(profile.into())),
                variant: None,
            };
            let allowed = if profile == "Key" {
                id != "gpt-5-chat-latest"
            } else {
                matches!(id, "gpt-5.6-luna" | "gpt-5.4-mini")
            };
            assert_eq!(
                resolver.resolve(&reference, &saved, Some(selected)).is_ok(),
                allowed,
                "{profile}/{id}"
            );
        }
    }
    assert!(
        accounts
            .reconcile(&mut catalog, &credentials, 100, true)
            .await
            .unwrap()
            .is_empty()
    );
    let luna = catalog
        .get(
            &provider::Id("openai".into()),
            &"gpt-5.6-luna".into(),
            Some(&ycoding_schema::model::ProfileName("Plan".into())),
            &saved,
        )
        .unwrap();
    assert_eq!(luna.daybreak.as_ref().unwrap()[0].0, "daybreak_blue".into());
    accounts
        .reconcile(&mut catalog, &credentials, 101, false)
        .await
        .unwrap();
    let sent = fixture.finish().await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].1["chatgpt-account-id"], "account-plan");
    credentials.shutdown().await.unwrap();
}

#[test]
fn builtin_account_methods_register_browser_and_headless_contracts() {
    use ycoding_core::resources::auth::{Preparation, integration::Draft};
    let mut draft = Draft::default();
    Preparation::default()
        .register(&mut draft, &BTreeMap::new(), None)
        .unwrap();
    for method in ["chatgpt-browser", "chatgpt-headless"] {
        assert!(
            draft.methods(&"openai".into()).iter().any(|candidate| {
                matches!(
                    candidate,
                    ycoding_schema::integration::Method::OAuth(candidate)
                        if candidate.id.as_lossless().as_str() == Some(method)
                )
            }),
            "openai/{method}"
        );
    }
    let headless = draft
        .methods(&"openai".into())
        .iter()
        .find_map(|method| match method {
            ycoding_schema::integration::Method::OAuth(method)
                if method.id.as_lossless().as_str() == Some("chatgpt-headless") =>
            {
                Some(method)
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(headless.remote, Some(true));
}

#[test]
fn live_model_resolver_replaces_one_catalog_authority_without_changing_prior_snapshots() {
    let mut first = Catalog::new(Vec::new());
    first.configure(&[parse_json(r#"{"providers":{"openai":{"package":"aisdk:@ai-sdk/openai","settings":{"apiKey":"first"},"models":{"selected":{"modelID":"first-api"}}}}}"#).unwrap()]).unwrap();
    let resolver = model::Resolver::new(first);
    let snapshot = resolver.catalog();
    let selection = ycoding_schema::model::Ref {
        provider_id: provider::Id("openai".into()),
        id: "selected".into(),
        profile: None,
        variant: None,
    };
    assert_eq!(
        resolver
            .resolve(&selection, &[], None)
            .unwrap()
            .info
            .model_id,
        "first-api".into()
    );
    let mut second = Catalog::new(Vec::new());
    second.configure(&[parse_json(r#"{"providers":{"openai":{"package":"aisdk:@ai-sdk/openai","settings":{"apiKey":"second"},"models":{"selected":{"modelID":"second-api"}}}}}"#).unwrap()]).unwrap();
    resolver.replace(second).unwrap();
    assert_eq!(
        resolver
            .resolve(&selection, &[], None)
            .unwrap()
            .info
            .model_id,
        "second-api".into()
    );
    assert_eq!(
        snapshot
            .get(&selection.provider_id, &selection.id, None, &[])
            .unwrap()
            .model_id,
        "first-api".into()
    );
}

#[compio::test]
async fn provider_environment_keys_authenticate_when_no_credential_or_setting_supplies_one() {
    for (package, settings, variable, header, expected) in [
        (
            "aisdk:@ai-sdk/openai",
            serde_json::json!({}),
            "OPENAI_API_KEY",
            "authorization",
            "Bearer fixture-environment",
        ),
        (
            "aisdk:@ai-sdk/anthropic",
            serde_json::json!({}),
            "ANTHROPIC_API_KEY",
            "x-api-key",
            "fixture-environment",
        ),
        (
            "aisdk:@ai-sdk/google",
            serde_json::json!({}),
            "GOOGLE_GENERATIVE_AI_API_KEY",
            "x-goog-api-key",
            "fixture-environment",
        ),
    ] {
        let context = ProviderContext::new(
            BTreeMap::from([(variable.into(), "fixture-environment".into())]),
            "fixture",
        )
        .unwrap();
        let model = context.model(&info(package, settings), None).await.unwrap();
        let prepared = model
            .route
            .prepare(&llm::Request::new(model.clone()))
            .unwrap();
        assert_eq!(prepared.headers[header], expected, "{package}");
    }
}
