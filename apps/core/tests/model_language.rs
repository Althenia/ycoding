include!("tool_fixture.rs");

use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use ycoding_ai::{
    Error,
    auth::Auth,
    llm::{self, Event, Request},
    provider_error::Reason,
    route::{Executor, LanguageAttempt, LanguageFuture, LanguageParts, ProcessInput, Transport},
};
use ycoding_core::{
    extension::{Activation, Host, Launch, Options},
    resources::model::{self, ProviderContext, from_language},
};
use ycoding_schema::{DomainDecode, JsonValue, parse_json, stringify_json};

const WATCHDOG: Duration = Duration::from_secs(5);

fn value(value: Value) -> JsonValue {
    parse_json(&value.to_string()).unwrap()
}

fn plain(value: &JsonValue) -> Value {
    serde_json::from_str(&stringify_json(value)).unwrap()
}

fn info(package: &str) -> ycoding_schema::model::Info {
    ycoding_schema::model::Info::decode(&value(json!({
        "id": "catalog-alias", "modelID": "wire-model", "providerID": "fixture.team",
        "name": "Fixture", "package": package,
        "capabilities": {"tools": true, "input": ["text"], "output": ["text"]},
        "variants": [], "time": {"released": 0}, "cost": [], "status": "active",
        "enabled": true, "limit": {"context": 131072, "input": 120000, "output": 8192}
    })))
    .unwrap()
}

fn settings(info: &mut ycoding_schema::model::Info, settings: Value) {
    info.settings = Some(ycoding_schema::provider::Settings::decode(&value(settings)).unwrap());
}

struct Language {
    inputs: Mutex<Vec<ProcessInput>>,
    parts: Mutex<Option<LanguageParts>>,
    failure: Option<Error>,
}

impl LanguageAttempt for Language {
    fn attempt(&self, input: ProcessInput) -> LanguageFuture<'_> {
        Box::pin(async move {
            self.inputs.lock().unwrap().push(input);
            if let Some(failure) = &self.failure {
                return Err(failure.clone());
            }
            self.parts
                .lock()
                .unwrap()
                .take()
                .ok_or_else(|| Error::output("Language attempt has already started"))
        })
    }
}

fn language() -> (
    async_channel::Sender<Result<JsonValue, Error>>,
    Arc<Language>,
) {
    let (send, parts) = async_channel::bounded(2);
    (
        send,
        Arc::new(Language {
            inputs: Mutex::new(Vec::new()),
            parts: Mutex::new(Some(LanguageParts::from(parts))),
            failure: None,
        }),
    )
}

fn request(info: &ycoding_schema::model::Info) -> Request {
    let (_, language) = language();
    let mut request = Request::new(from_language(info, language).unwrap());
    request.messages.push(llm::Message::user("Hello"));
    request
}

#[test]
fn model_identity_limits_and_transport_do_not_borrow_a_native_provider() {
    for package in ["fixture-sdk", "aisdk:fixture-sdk", "@ai-sdk/anthropic"] {
        let request = request(&info(package));
        let route = &request.model.route;
        assert_eq!(request.model.id.as_str(), Some("wire-model"));
        assert_eq!(request.model.provider.0.as_str(), Some("fixture.team"));
        assert_eq!(route.provider, request.model.provider);
        assert_eq!(
            route.id,
            format!("ai-sdk:{}", package.trim_start_matches("aisdk:"))
        );
        assert_eq!(route.protocol.id(), "ai-sdk");
        assert_eq!(route.defaults.context_limit, Some(131072.0));
        assert_eq!(route.defaults.output_limit, Some(8192.0));
        assert!(matches!(route.transport, Transport::Language(_)));
        assert!(matches!(route.auth, Auth::None));
        let prepared = route.prepare(&request).unwrap();
        assert_eq!(prepared.url.scheme(), "ai-sdk");
        assert_eq!(prepared.url.host_str(), Some("language"));
        assert!(!prepared.headers.contains_key("authorization"));
        assert_eq!(plain(&prepared.body)["maxOutputTokens"], 8192);
        assert!(route.defaults.provider_options.is_none());
        assert!(request.model.defaults.provider_options.is_none());
        assert!(request.model.tool_schema.is_none());
    }
}

#[test]
fn request_settings_headers_and_generation_follow_the_language_contract() {
    let mut info = info("aisdk:@ai-sdk/anthropic");
    settings(
        &mut info,
        json!({
            "apiKey": "synthetic-config-key", "authToken": "synthetic-config-token",
            "baseURL": "https://provider.invalid", "timeout": 1200, "chunkTimeout": 300,
            "fetch": "not-a-function", "thinking": {"type": "enabled", "budgetTokens": 1024},
            "temperature": 0.4, "maxTokens": 999, "nested": {"keep": true}
        }),
    );
    info.headers = Some(
        ycoding_schema::JsonObject::decode(&value(json!({
            "x-fixture": "configured", "x-preserved": "yes"
        })))
        .unwrap(),
    );
    let mut request = request(&info);
    request.generation.max_tokens = Some(64.0);
    request.generation.temperature = Some(0.7);
    request
        .http
        .headers
        .insert("x-fixture".into(), "request".into());
    let prepared = request.model.route.prepare(&request).unwrap();
    let body = plain(&prepared.body);
    assert_eq!(body["maxOutputTokens"], 64);
    assert_eq!(body["temperature"], 0.7);
    assert_eq!(
        body["headers"],
        json!({"x-fixture":"request","x-preserved":"yes"})
    );
    assert_eq!(prepared.headers["x-fixture"], "request");
    assert_eq!(
        body["providerOptions"],
        json!({"anthropic": {
            "thinking": {"type":"enabled","budgetTokens":1024},
            "temperature":0.4,"maxTokens":999,"nested":{"keep":true}
        }})
    );
    assert_eq!(
        request.model.route.defaults.generation,
        llm::Generation::default()
    );
    assert!(!prepared.headers.contains_key("authorization"));
}

#[test]
fn provider_namespaces_match_the_package_without_relabeling_unknown_models() {
    for (package, namespace) in [
        ("@ai-sdk/google", "google"),
        ("@ai-sdk/openai-compatible", "fixture"),
        ("@openrouter/ai-sdk-provider", "openrouter"),
        ("@ai-sdk/custom", "custom"),
        ("fixture-sdk", "fixture.team"),
    ] {
        let mut info = info(package);
        settings(&mut info, json!({"selected":true}));
        let request = request(&info);
        assert_eq!(
            request.model.route.provider_metadata_key.as_deref(),
            Some(namespace),
            "{package}"
        );
        assert_eq!(
            plain(
                request
                    .model
                    .route
                    .defaults
                    .provider_options
                    .as_ref()
                    .unwrap()
            ),
            json!({namespace:{"selected":true}}),
            "{package}"
        );
    }
}

#[test]
fn pro_reasoning_is_projected_without_losing_other_body_defaults() {
    for package in ["@ai-sdk/openai", "fixture-sdk"] {
        let mut info = info(package);
        info.body = Some(
            ycoding_schema::provider::Settings::decode(&value(json!({
                "reasoning":{"mode":"pro"},"custom":{"keep":true}
            })))
            .unwrap(),
        );
        let request = request(&info);
        assert_eq!(
            plain(request.model.route.defaults.http.body.as_ref().unwrap()),
            json!({"custom":{"keep":true}})
        );
        let options = plain(
            request
                .model
                .route
                .defaults
                .provider_options
                .as_ref()
                .unwrap(),
        );
        let namespace = request.model.route.provider_metadata_key.as_ref().unwrap();
        assert_eq!(options[namespace]["reasoningMode"], "pro");
        assert_eq!(
            options[namespace].get("forceReasoning"),
            (package != "fixture-sdk").then_some(&Value::Bool(true))
        );
        assert_eq!(
            plain(&request.model.route.prepare(&request).unwrap().wire_body)["custom"],
            json!({"keep":true})
        );
    }
    let mut info = info("fixture-sdk");
    info.body = Some(
        ycoding_schema::provider::Settings::decode(&value(json!({"reasoning":{"mode":"pro"}})))
            .unwrap(),
    );
    assert!(request(&info).model.route.defaults.http.body.is_none());
}

#[test]
fn invalid_factory_metadata_is_rejected_without_starting_an_attempt() {
    let (_, language) = language();
    let mut info = info("fixture-sdk");
    info.package = None;
    assert!(matches!(
        from_language(&info, language.clone()),
        Err(model::Error::UnsupportedPackage)
    ));
    info.package = Some("fixture-sdk".into());
    info.headers =
        Some(ycoding_schema::JsonObject::decode(&value(json!({"x-fixture":false}))).unwrap());
    assert!(matches!(
        from_language(&info, language.clone()),
        Err(model::Error::InvalidSettings)
    ));
    assert!(language.inputs.lock().unwrap().is_empty());
}

#[compio::test]
async fn real_language_codec_streams_text_tools_and_usage_without_http() {
    let (send, language) = language();
    let mut info = info("fixture-sdk");
    settings(&mut info, json!({"selected":true}));
    let mut request = Request::new(from_language(&info, language.clone()).unwrap());
    request.messages.push(llm::Message::user("Hello"));
    request.caller = Some(llm::Caller {
        session_id: "ses_language".into(),
        agent: "test".into(),
        message_id: "msg_language".into(),
    });
    request
        .http
        .headers
        .insert("x-fixture".into(), "request".into());
    let observed = Arc::new(Mutex::new(Vec::new()));
    let captured = observed.clone();
    let mut executor = Executor::new(Executor::http_client().unwrap());
    executor.observer = Some(Arc::new(move |attempt| {
        captured.lock().unwrap().push(attempt);
        Ok(())
    }));
    let mut stream = executor.stream(&request).await.unwrap();
    send.send(Ok(value(
        json!({"type":"text-delta","id":"text","delta":"Hello"}),
    )))
    .await
    .unwrap();
    let first = ycoding_core::exec::timeout(WATCHDOG, async {
        loop {
            match stream.next().await.unwrap() {
                Some(Event::TextDelta(delta)) => break delta.text,
                Some(_) => {}
                None => panic!("stream ended before its first text"),
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(first.as_str(), Some("Hello"));
    let producer = ycoding_core::exec::spawn(async move {
        for part in [
            json!({"type":"text-end","id":"text"}),
            json!({"type":"tool-input-start","id":"call","toolName":"lookup"}),
            json!({"type":"tool-input-delta","id":"call","delta":"{\"query\":\"value\"}"}),
            json!({"type":"tool-input-end","id":"call"}),
            json!({"type":"tool-call","toolCallId":"call","toolName":"lookup","input":"{\"query\":\"value\"}"}),
            json!({"type":"finish","finishReason":{"unified":"tool-calls"},"usage":{"inputTokens":{"total":10,"noCache":6,"cacheRead":4},"outputTokens":{"total":3,"text":3}}}),
        ] {
            send.send(Ok(value(part))).await.unwrap();
        }
    });
    let mut tool = None;
    let mut finishes = Vec::new();
    ycoding_core::exec::timeout(WATCHDOG, async {
        while let Some(event) = stream.next().await.unwrap() {
            match event {
                Event::ToolCall(call) => tool = Some(call),
                Event::Finish(finish) => finishes.push(finish),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    producer.await.unwrap();
    let tool = tool.unwrap();
    assert_eq!(tool.name.as_str(), Some("lookup"));
    assert_eq!(plain(&tool.input), json!({"query":"value"}));
    assert_eq!(finishes.len(), 1);
    assert_eq!(finishes[0].reason, llm::FinishReason::ToolCalls);
    let usage = finishes[0].usage.as_ref().unwrap();
    assert_eq!(usage.input_tokens, Some(10.0));
    assert_eq!(usage.output_tokens, Some(3.0));
    assert_eq!(usage.cache_read_input_tokens, Some(4.0));
    assert_eq!(usage.total_tokens, Some(13.0));
    let inputs = language.inputs.lock().unwrap();
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0].model, info.model_id);
    assert_eq!(inputs[0].caller, request.caller);
    let body = plain(&inputs[0].body);
    assert_eq!(
        body["prompt"],
        json!([{"role":"user","content":[{"type":"text","text":"Hello"}]}])
    );
    assert_eq!(
        body["providerOptions"],
        json!({"fixture.team":{"selected":true}})
    );
    assert_eq!(body["headers"], json!({"x-fixture":"request"}));
    assert!(body.get("messages").is_none());
    assert!(observed.lock().unwrap().is_empty());
}

#[compio::test]
async fn language_startup_and_stream_errors_preserve_the_ai_failure() {
    let mut failure = Error::new(Reason::QuotaExceeded, "Synthetic quota failure");
    failure.code = Some("fixture_failure".into());
    failure.retry_after_ms = Some(123.0);
    let language = Arc::new(Language {
        inputs: Mutex::new(Vec::new()),
        parts: Mutex::new(None),
        failure: Some(failure.clone()),
    });
    let request = Request::new(from_language(&info("fixture-sdk"), language.clone()).unwrap());
    let executor = Executor::new(Executor::http_client().unwrap());
    let Err(actual) = executor.stream(&request).await else {
        panic!("failed startup returned a stream")
    };
    assert_eq!(actual, failure);
    assert_eq!(language.inputs.lock().unwrap().len(), 1);

    let (send, language) = self::language();
    let request = Request::new(from_language(&info("fixture-sdk"), language).unwrap());
    send.send(Ok(value(
        json!({"type":"text-delta","id":"text","delta":"Partial"}),
    )))
    .await
    .unwrap();
    send.send(Err(Error::interrupted())).await.unwrap();
    let mut stream = executor.stream(&request).await.unwrap();
    let mut visible = false;
    let actual = ycoding_core::exec::timeout(WATCHDOG, async {
        loop {
            match stream.next().await {
                Ok(Some(Event::TextDelta(_))) => visible = true,
                Ok(Some(Event::Finish(_))) => panic!("failed stream completed successfully"),
                Ok(Some(_)) => {}
                Ok(None) => panic!("stream swallowed interruption"),
                Err(error) => break error,
            }
        }
    })
    .await
    .unwrap();
    assert!(visible);
    assert_eq!(actual, Error::interrupted());
    assert!(send.is_closed());
}

#[compio::test]
async fn dropping_the_factory_stream_cancels_its_owned_language_receiver() {
    let (send, language) = language();
    let request = Request::new(from_language(&info("fixture-sdk"), language).unwrap());
    let stream = Executor::new(Executor::http_client().unwrap())
        .stream(&request)
        .await
        .unwrap();
    assert!(!send.is_closed());
    drop(stream);
    ycoding_core::exec::timeout(WATCHDOG, send.closed())
        .await
        .unwrap();
}

fn activation(fixture: &ToolFixture) -> Arc<Activation> {
    Arc::new(Activation::new(
        fixture.root.clone(),
        Options::default(),
        Arc::new(fixture.registry()),
        fixture.policy.clone(),
        Launch::default(),
        Host::default(),
    ))
}

#[compio::test]
async fn unbound_context_and_unclaimed_native_models_remain_native() {
    let fixture = ToolFixture::new();
    let context = ProviderContext::new(BTreeMap::new(), "test")
        .unwrap()
        .at(&fixture.root);
    assert!(
        context
            .language_model(&info("fixture-sdk"))
            .await
            .unwrap()
            .is_none()
    );
    let activation = activation(&fixture);
    context.bind_plugins(&activation).unwrap();
    assert!(
        context
            .language_model(&info("@ai-sdk/openai"))
            .await
            .unwrap()
            .is_none()
    );
    let failure = context
        .language_model(&info("fixture-sdk"))
        .await
        .err()
        .unwrap();
    assert_eq!(failure.reason, Reason::InvalidRequest);
    assert!(
        failure
            .to_string()
            .contains("No native or process-extension language route is available")
    );
    activation.close().await;
    fixture.cleanup();
}

#[compio::test]
async fn plugin_binding_is_single_assignment_and_scoped_to_its_directory() {
    let fixture = ToolFixture::new();
    let context = ProviderContext::new(BTreeMap::new(), "test")
        .unwrap()
        .at(&fixture.root);
    let activation = activation(&fixture);
    let weak = Arc::downgrade(&activation);
    context.bind_plugins(&activation).unwrap();
    let other = self::activation(&fixture);
    assert!(context.bind_plugins(&other).is_err());
    let same = context.at(&fixture.root);
    let isolated = context.at(&fixture.root.join("other"));
    let isolated_same = isolated.at(&fixture.root.join("other"));
    let isolated_again = isolated.at(&fixture.root);
    drop(activation);
    assert!(weak.upgrade().is_none());
    for context in [&context, &same] {
        assert!(
            context
                .language_model(&info("@ai-sdk/openai"))
                .await
                .is_err()
        );
    }
    for context in [&isolated, &isolated_same, &isolated_again] {
        assert!(
            context
                .language_model(&info("fixture-sdk"))
                .await
                .unwrap()
                .is_none()
        );
    }
    other.close().await;
    fixture.cleanup();
}

#[compio::test]
async fn closed_but_retained_activation_does_not_fall_back_to_native() {
    let fixture = ToolFixture::new();
    let context = ProviderContext::new(BTreeMap::new(), "test")
        .unwrap()
        .at(&fixture.root);
    let activation = activation(&fixture);
    context.bind_plugins(&activation).unwrap();
    activation.close().await;
    assert!(
        context
            .language_model(&info("@ai-sdk/openai"))
            .await
            .is_err()
    );
    fixture.cleanup();
}

#[cfg(unix)]
async fn trusted_peer(
    socket: &mut compio::net::UnixStream,
    lease: std::os::unix::net::UnixStream,
) -> Vec<Value> {
    use compio::io::{AsyncReadExt, AsyncWriteExt};
    use prost::Message;
    use std::collections::VecDeque;
    use v6::{
        child_frame::Body as Child, host_frame::Body as HostFrame, parent_frame::Body as Parent,
    };
    use ycoding_core::extension::{v6, wire};

    async fn send(socket: &mut compio::net::UnixStream, body: Parent) {
        socket
            .write_all(wire::encode(&v6::ParentFrame { body: Some(body) }).unwrap())
            .await
            .0
            .unwrap();
    }
    async fn receive(socket: &mut compio::net::UnixStream) -> Parent {
        let len = socket.read_u32_le().await.unwrap() as usize;
        assert!((1..=wire::FRAME_BYTES).contains(&len));
        let compio::BufResult(read, bytes) =
            socket.read_exact(vec![0; len].into_boxed_slice()).await;
        read.unwrap();
        v6::ParentFrame::decode(bytes.as_ref())
            .unwrap()
            .body
            .unwrap()
    }

    const ID: &str = "fixture.language";
    send(
        socket,
        Parent::Manifest(v6::ParentManifest {
            pid: std::process::id(),
            plugins: vec![v6::ParentEntry {
                id: ID.into(),
                version: 1,
            }],
        }),
    )
    .await;
    let Parent::Open(open) = receive(socket).await else {
        panic!("plugin not opened")
    };
    assert_eq!(open.id, ID);
    assert_eq!(open.version, 1);
    let generation = open.generation;
    let reply = |body| {
        Parent::Data(v6::ParentData {
            generation: generation.clone(),
            payload: v6::ChildFrame {
                generation: generation.clone(),
                body: Some(body),
            }
            .encode_to_vec(),
        })
    };
    let mut captured = Vec::new();
    let mut resolved = None;
    let mut parts = VecDeque::new();
    let mut retired = false;
    let mut closed = false;
    let mut last_request = 0;
    loop {
        let data = match receive(socket).await {
            Parent::Data(data) => data,
            Parent::Retire(_) if !retired => {
                retired = true;
                continue;
            }
            Parent::Shutdown(_) if retired && closed => break,
            _ => panic!("unexpected parent control"),
        };
        assert_eq!(data.generation, generation);
        let frame = v6::HostFrame::decode(data.payload.as_slice()).unwrap();
        assert_eq!(frame.generation, generation);
        match frame.body.unwrap() {
            HostFrame::Hello(hello) => {
                assert_eq!(hello.parent_plugin, Some(true));
                assert_eq!(hello.identity, ID);
                assert_eq!(hello.generation, generation);
                assert_eq!(hello.revision, wire::REVISION);
                send(
                    socket,
                    reply(Child::Ready(v6::Ready {
                        revision: wire::REVISION,
                        identity: ID.into(),
                        generation: generation.clone(),
                    })),
                )
                .await;
                send(
                    socket,
                    reply(Child::Declared(v6::PluginDeclared {
                        id: wire::text(&ID.into()),
                    })),
                )
                .await;
            }
            HostFrame::LanguageResolve(resolve) if resolved.is_none() && !retired => {
                assert_eq!(resolve.package, "@ai-sdk/openai");
                assert_eq!(
                    plain(&wire::read_value(resolve.model.clone()).unwrap())["modelID"],
                    "wire-model"
                );
                assert_eq!(
                    plain(&wire::read_value(resolve.options.clone()).unwrap()),
                    json!({"name":"fixture.team"})
                );
                last_request = resolve.request;
                send(
                    socket,
                    reply(Child::LanguageResolved(v6::LanguageResolved {
                        request: resolve.request,
                        handled: true,
                        failure: None,
                    })),
                )
                .await;
                resolved = Some(resolve);
            }
            HostFrame::LanguageAttempt(attempt) if !retired && !closed && parts.is_empty() => {
                let resolve = resolved.as_ref().unwrap();
                assert_eq!(attempt.package, resolve.package);
                assert_eq!(attempt.model, resolve.model);
                assert_eq!(attempt.options, resolve.options);
                let request = attempt.request;
                assert!(request > last_request);
                last_request = request;
                captured.push(plain(&wire::read_value(attempt.body).unwrap()));
                send(
                    socket,
                    reply(Child::LanguageParts(v6::LanguageParts {
                        request,
                        parts: vec![],
                    })),
                )
                .await;
                parts.extend([
                    json!({"type":"text-delta","id":"answer","delta":"Reply"}),
                    json!({"type":"finish","finishReason":{"unified":"stop"},"usage":{"inputTokens":{"total":7,"cacheRead":0},"outputTokens":{"total":1}}}),
                ]);
            }
            HostFrame::LanguageCredit(credit)
                if credit.request == last_request && !parts.is_empty() =>
            {
                let request = credit.request;
                let part = parts.pop_front().unwrap();
                send(
                    socket,
                    reply(Child::LanguageParts(v6::LanguageParts {
                        request,
                        parts: vec![wire::value(&value(part))],
                    })),
                )
                .await;
                if parts.is_empty() {
                    send(
                        socket,
                        reply(Child::LanguageResult(v6::LanguageResult {
                            request,
                            outcome: Some(v6::language_result::Outcome::Done(v6::Null {})),
                        })),
                    )
                    .await;
                }
            }
            HostFrame::LanguageCredit(credit) if credit.request <= last_request => {}
            HostFrame::LanguageCancel(cancel)
                if cancel.request < last_request
                    || cancel.request == last_request && parts.is_empty() => {}
            HostFrame::Shutdown(_) if !closed => {
                send(socket, reply(Child::Stopped(v6::Stopped {}))).await;
                send(
                    socket,
                    Parent::Closed(v6::ParentClosed {
                        generation: generation.clone(),
                        failure: None,
                    }),
                )
                .await;
                closed = true;
            }
            HostFrame::Shutdown(_) => {}
            _ => panic!("unexpected plugin request"),
        }
    }
    drop(lease);
    captured
}

#[cfg(unix)]
#[compio::test]
async fn trusted_package_preserves_consecutive_inputs_and_isolates_sessions_and_retirement() {
    use std::os::{fd::IntoRawFd, unix::net::UnixStream};
    use ycoding_core::{
        extension::ParentOwner,
        resources::config::{Configuration, LoadOptions, Roots},
        session::prompt_cache,
    };

    let fixture = ToolFixture::new();
    let config = Configuration::load(LoadOptions {
        directory: fixture.root.clone(),
        roots: Roots::development(&fixture.root).unwrap(),
        project: false,
        file: None,
        content: Some("{}".into()),
        env: Default::default(),
    })
    .unwrap();
    let (data, peer) = UnixStream::pair().unwrap();
    let (cleanup, lease) = UnixStream::pair().unwrap();
    let owner = ParentOwner::inherit(
        Some(data.into_raw_fd() as u32),
        Some(cleanup.into_raw_fd() as u32),
    )
    .unwrap()
    .unwrap();
    peer.set_nonblocking(true).unwrap();
    let mut socket = compio::net::UnixStream::from_std(peer).unwrap();
    let drive = async {
        owner.start().await.unwrap();
        let activation = Arc::new(
            Activation::new(
                fixture.root.clone(),
                Options::default(),
                Arc::new(fixture.registry()),
                fixture.policy.clone(),
                Launch::default(),
                Host::default(),
            )
            .with_parent_plugins(owner.handle()),
        );
        activation.prepare_plugins(&config).await.unwrap();
        let context = ProviderContext::new(BTreeMap::new(), "test")
            .unwrap()
            .at(&fixture.root);
        context.bind_plugins(&activation).unwrap();
        let catalog = info("@ai-sdk/openai");
        let model = context.language_model(&catalog).await.unwrap().unwrap();
        assert_eq!(model.route.id, "ai-sdk:@ai-sdk/openai");
        assert!(matches!(model.route.transport, Transport::Language(_)));
        let baseline = prompt_cache::namespace(&prompt_cache::Namespace {
            scope: None,
            project_id: "project".into(),
            directory: "/fixture".into(),
            workspace_id: None,
            provider_id: catalog.provider_id.0.clone(),
            model_id: catalog.id.clone(),
            account_identity_digest: None,
        });
        let prepare = |session: &str, message: &str| {
            let mut input = Request::new(model.clone());
            let caller = llm::Caller {
                session_id: session.into(),
                agent: "test".into(),
                message_id: message.into(),
            };
            let options = prompt_cache::provider_options(&prompt_cache::OptionsInput {
                route_id: &model.route.id,
                api_model_id: model.id.as_str().unwrap(),
                session_id: &caller.session_id,
                project_id: &"project".into(),
                provider_id: &model.provider.0,
                baseline_key: &baseline,
                endpoint_base_url: Some(&model.route.endpoint.base_url),
                interactive: true,
                settings: &prompt_cache::Settings::default(),
            });
            input.caller = Some(caller);
            input.provider_options = Some(options.provider_options);
            input.system.push("Stable instructions".into());
            input.tools.push(llm::ToolDefinition {
                name: "lookup".into(),
                description: "Lookup".into(),
                input_schema: value(json!({"type":"object"})),
                output_schema: None,
                cache: None,
                metadata: None,
                native: None,
            });
            input
        };
        let executor = Executor::new(Executor::http_client().unwrap());
        let mut first = prepare("ses_first", "msg_first");
        first.messages.push(llm::Message::user("Private first"));
        let response = executor.generate(&first).await.unwrap();
        assert_eq!(response.text().as_str(), Some("Reply"));
        let usage = response.usage.unwrap();
        assert_eq!(usage.cache_read_input_tokens, Some(0.0));
        assert_eq!(usage.cache_write_input_tokens, None);
        let mut next = prepare("ses_first", "msg_next");
        next.messages = first.messages;
        next.messages
            .extend([response.message, llm::Message::user("Next question")]);
        executor.generate(&next).await.unwrap();
        let mut sibling = prepare("ses_sibling", "msg_sibling");
        sibling.messages.push(llm::Message::user("Sibling only"));
        executor.generate(&sibling).await.unwrap();
        owner.retire();
        assert_eq!(
            executor.stream(&next).await.err().unwrap().reason,
            Reason::Interrupted
        );
        assert_eq!(
            context.language_model(&catalog).await.err().unwrap().reason,
            Reason::Interrupted
        );
        activation.close().await;
        owner.close().await.unwrap();
        owner.join().await.unwrap();
    };
    let ((), requests) = ycoding_core::exec::timeout(WATCHDOG, async {
        futures_util::join!(drive, trusted_peer(&mut socket, lease))
    })
    .await
    .unwrap();
    fixture.cleanup();
    let [first, next, sibling] = requests.as_slice() else {
        panic!("expected exactly three attempts")
    };
    assert_eq!(
        first["prompt"],
        json!([
            {"role":"system","content":"Stable instructions"},
            {"role":"user","content":[{"type":"text","text":"Private first"}]}
        ])
    );
    assert_eq!(
        first["tools"],
        json!([{"type":"function","name":"lookup","description":"Lookup","inputSchema":{"type":"object"}}])
    );
    let mut expected = first.clone();
    expected["prompt"].as_array_mut().unwrap().extend([
        json!({"role":"assistant","content":[{"type":"text","text":"Reply"}]}),
        json!({"role":"user","content":[{"type":"text","text":"Next question"}]}),
    ]);
    assert_eq!(*next, expected);
    assert_eq!(sibling["tools"], first["tools"]);
    assert_eq!(
        sibling["prompt"],
        json!([first["prompt"][0], {"role":"user","content":[{"type":"text","text":"Sibling only"}]}])
    );
    for body in [first, sibling] {
        let key = body["providerOptions"]["openai"]["promptCacheKey"]
            .as_str()
            .unwrap();
        assert!(!key.is_empty());
    }
    assert_ne!(
        first["providerOptions"]["openai"]["promptCacheKey"],
        sibling["providerOptions"]["openai"]["promptCacheKey"]
    );
}
