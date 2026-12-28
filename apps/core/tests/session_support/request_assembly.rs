use super::*;
use ycoding_core::resources::config::{Configuration, LoadOptions, Roots};
use ycoding_schema::{JsonValue, ObjectEncoder, stringify_json};

const ANALYSIS: &str = "data: {\"id\":\"analysis\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"```toon\\nscene:\\n  overview: A cat\\n```\"},\"finish_reason\":null}]}\n\ndata: {\"id\":\"analysis\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";

fn services(
    store: &ycoding_store::Store,
    endpoint: &str,
    provider: &str,
    package: &str,
    model: &str,
    vision: bool,
    config: &str,
) -> Services {
    let mut catalog = Catalog::new(models_dev::normalize(&parse_json(&format!(r#"{{"{provider}":{{"id":"{provider}","name":"Fixture","env":[],"npm":"{package}","api":"https://example.test/v1","models":{{"{model}":{{"id":"{model}","name":"Fixture","release_date":"2026-01-01","attachment":true,"reasoning":false,"temperature":true,"tool_call":true,"modalities":{{"input":["text"{}],"output":["text"]}},"limit":{{"context":128000,"output":8192}}}}}}}}}}"#, if vision {",\"image\""} else {""})).unwrap()).unwrap());
    catalog.configure(&[parse_json(&format!(r#"{{"model":{{"providerID":"{provider}","model":"{model}"}},"providers":{{"{provider}":{{"package":"{package}","settings":{{"apiKey":"fixture","baseURL":"{endpoint}"}}}}}}}}"#)).unwrap()]).unwrap();
    let root = std::env::temp_dir().join(format!("ycoding-request-config-{}", std::process::id()));
    let configuration = Arc::new(
        Configuration::load(LoadOptions {
            directory: root.clone(),
            roots: Roots::development(&root).unwrap(),
            project: false,
            file: None,
            content: Some(config.into()),
            env: Default::default(),
        })
        .unwrap(),
    );
    assert!(
        configuration.diagnostics.is_empty(),
        "{:?}",
        configuration.diagnostics
    );
    let clock: Arc<dyn ycoding_core::session::runner::Clock> = Arc::new(WallClock);
    Services {
        generation: ycoding_core::generation_activity::Service::new(clock.now(), clock.nanos()),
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
        tools: registry(),
        attachments: Arc::new(attachment_store::Store::new(root.join("attachments")).unwrap()),
        instructions: Vec::new(),
        analysis: None,
        clock,
        executor: Arc::new(ycoding_ai::route::Executor::new(
            ycoding_ai::route::Executor::http_client().unwrap(),
        )),
        compaction: Default::default(),
        guardrails: guardrails::guardrails(store),
        helpers: Default::default(),
        claude: None,
        auth: None,
        skill_resolver: None,
        snapshots: None,
        configuration: Some(configuration),
        image_analyzer: None,
        extensions: Vec::new(),
        session_tools: None,
    }
}

fn wire(value: JsonValue) -> serde_json::Value {
    serde_json::from_str(&stringify_json(&value)).unwrap()
}

fn analyzer(input: &Services) -> ycoding_core::session::image_analyzer::Service {
    ycoding_core::session::image_analyzer::Service::new(
        input.configuration.as_ref().unwrap().clone(),
        Arc::new(ycoding_core::tools::policy::helper::Models {
            standalone: None,
            models: input.models.clone(),
            credentials: input.credentials.clone(),
            auth: Default::default(),
            claude: None,
            store: input.store.clone(),
            settings: Default::default(),
        }),
        input.executor.clone(),
    )
}

#[path = "untitled.rs"]
mod untitled;

#[compio::test]
async fn first_admitted_root_prompt_automatically_renames_without_extra_model_work() {
    let store = support::store();
    untitled::apply(&store, "ses_one");
    let service = Service::new(store.client());
    admit(&service).await;
    let (endpoint, requests, server) = server(vec![TEXT]).await;
    let input = services(
        &store,
        &endpoint,
        "openai",
        "@ai-sdk/openai-compatible",
        "chat",
        false,
        "{}",
    );
    let coordinator = Coordinator::new(Arc::new(titled(input)));
    let id = session::Id::new("ses_one").unwrap();
    coordinator.run(&id).await.unwrap();
    coordinator.shutdown().await.unwrap();
    server.await.unwrap();
    assert!(requests.recv().await.is_ok());
    assert_eq!(provider_requests(&store).len(), 1);
    assert_eq!(
        service.get(&id).unwrap().unwrap().title.as_str(),
        Some("Answer the prompt")
    );
}

fn titled(input: Services) -> Local {
    let title = Arc::new(ycoding_core::session::title::Service::new(
        input.store.clone(),
        input.agents.clone(),
        Arc::new(ycoding_core::tools::policy::helper::Models {
            standalone: None,
            models: input.models.clone(),
            credentials: input.credentials.clone(),
            auth: input.auth.clone().unwrap_or_default(),
            claude: input.claude.clone(),
            store: input.store.clone(),
            settings: input.helpers.clone(),
        }),
        input.executor.clone(),
        input.generation.clone(),
        input.clock.clone(),
    ));
    Local::new(input).with_title(title)
}

async fn rename(service: &Service, title: &str) {
    service
        .publish(ycoding_store::session::NewEvent {
            id: format!(
                "evt_rename_{}",
                service
                    .log(&session::Id::new("ses_one").unwrap(), None, 512)
                    .unwrap()
                    .watermark
                    .unwrap_or_default()
            )
            .into(),
            aggregate_id: "ses_one".into(),
            created: 2,
            type_: "session.renamed.1".into(),
            data: ObjectEncoder::new()
                .field("sessionID", "ses_one")
                .field("title", title)
                .finish(),
        })
        .await
        .unwrap();
}

#[compio::test]
async fn first_prompt_title_skips_off_children_and_explicit_renames_and_survives_owner_replacement()
{
    use ycoding_core::tools::policy::helper::TitleMode;
    for case in ["local", "off", "child", "renamed"] {
        let store = support::store();
        untitled::apply(&store, "ses_one");
        let service = Service::new(store.client());
        if case == "child" {
            store
                .submit(|tx| {
                    let mut row = support::record("ses_one");
                    row.parent_id = Some("ses_two".into());
                    row.title = untitled::TITLE.into();
                    ycoding_store::session::SessionTable::put(tx, &row)
                })
                .unwrap()
                .wait()
                .unwrap();
        }
        if case == "renamed" {
            rename(&service, "Chosen title").await;
        }
        admit(&service).await;
        let (endpoint, requests, server) = server(vec![TEXT, TEXT]).await;
        let make = || {
            let mut input = services(
                &store,
                &endpoint,
                "openai",
                "@ai-sdk/openai-compatible",
                "chat",
                false,
                "{}",
            );
            input.helpers.title_mode = match case {
                "off" => TitleMode::Off,
                "local" => TitleMode::Local,
                _ => TitleMode::Model,
            };
            input.agents =
                ycoding_core::resources::domain_state::DomainState::new(agent::Service::new(vec![
                    agent::empty("build".into()),
                    agent::empty("title".into()),
                ]));
            titled(input)
        };
        let id = session::Id::new("ses_one").unwrap();
        let first = Coordinator::new(Arc::new(make()));
        first.run(&id).await.unwrap();
        first.shutdown().await.unwrap();
        let expected = if case == "local" {
            "Answer the prompt"
        } else if case == "renamed" {
            "Chosen title"
        } else {
            untitled::TITLE
        };
        assert_eq!(
            service.get(&id).unwrap().unwrap().title.as_str(),
            Some(expected),
            "{case}"
        );
        rename(&service, "User title after reopen").await;
        admit(&service).await;
        let reopened = Coordinator::new(Arc::new(make()));
        reopened.run(&id).await.unwrap();
        reopened.shutdown().await.unwrap();
        server.await.unwrap();
        assert!(requests.recv().await.is_ok());
        assert!(requests.recv().await.is_ok());
        assert_eq!(provider_requests(&store).len(), 2);
        assert_eq!(
            service.get(&id).unwrap().unwrap().title.as_str(),
            Some("User title after reopen")
        );
    }
}

#[compio::test]
async fn model_title_uses_selected_helper_account_and_ordinary_ledger_once_even_after_failure() {
    use ycoding_core::tools::policy::helper::{ModelSelection, Role, TitleMode};
    for failed in [false, true] {
        let store = support::store();
        untitled::apply(&store, "ses_one");
        let service = Service::new(store.client());
        admit(&service).await;
        let (chat_endpoint, chats, chat_server) = server(vec![TEXT, TEXT]).await;
        let (title_endpoint, titles, title_server) =
            server_status(vec![if failed { (400, "{}") } else { (200, TEXT) }]).await;
        let mut input = services(
            &store,
            &chat_endpoint,
            "openai",
            "@ai-sdk/openai-compatible",
            "chat",
            false,
            "{}",
        );
        let mut catalog = input.models.catalog().as_ref().clone();
        catalog.configure(&[parse_json(&format!(r#"{{"providers":{{"openai":{{"models":{{"title-helper":{{"name":"Title helper","settings":{{"baseURL":"{title_endpoint}"}}}}}}}}}}}}"#)).unwrap()]).unwrap();
        let title_account = input
            .credentials
            .create(
                "title-key".into(),
                "openai".into(),
                Some("title-account".into()),
                ycoding_store::resources::Secret::new(
                    parse_json(r#"{"type":"key","key":"title-fixture"}"#).unwrap(),
                )
                .unwrap(),
                1,
            )
            .await
            .unwrap();
        input
            .credentials
            .create(
                "other-key".into(),
                "openai".into(),
                Some("other-account".into()),
                ycoding_store::resources::Secret::new(
                    parse_json(r#"{"type":"key","key":"wrong-fixture"}"#).unwrap(),
                )
                .unwrap(),
                2,
            )
            .await
            .unwrap();
        input.models = Arc::new(model::Resolver::new(catalog));
        input.helpers.title_mode = TitleMode::Model;
        input.helpers.models.insert(
            Role::Title,
            ModelSelection::Model(
                ycoding_schema::model::Ref::decode(
                    &parse_json(
                        r#"{"providerID":"openai","id":"title-helper","profile":"title-account"}"#,
                    )
                    .unwrap(),
                )
                .unwrap(),
            ),
        );
        input.agents =
            ycoding_core::resources::domain_state::DomainState::new(agent::Service::new(vec![
                agent::empty("build".into()),
                agent::empty("title".into()),
            ]));
        let id = session::Id::new("ses_one").unwrap();
        let coordinator = Coordinator::new(Arc::new(titled(input)));
        coordinator.run(&id).await.unwrap();
        admit(&service).await;
        coordinator.run(&id).await.unwrap();
        coordinator.shutdown().await.unwrap();
        chat_server.await.unwrap();
        title_server.await.unwrap();
        assert!(chats.recv().await.is_ok());
        assert!(chats.recv().await.is_ok());
        let request = wire(titles.recv().await.unwrap());
        assert_eq!(request["model"], "title-helper");
        assert_eq!(request["_testAuthorization"], "Bearer title-fixture");
        assert_eq!(request["messages"][0]["content"], "Answer the prompt");
        assert!(request.get("tools").is_none());
        let ledger = provider_requests(&store);
        let title = ledger
            .iter()
            .filter(|row| row.source.as_str() == Some("title"))
            .collect::<Vec<_>>();
        assert_eq!(title.len(), 1);
        assert_eq!(ledger.len(), 3);
        assert_eq!(title[0].agent.as_str(), Some("title"));
        assert_eq!(
            title[0].model.domain().unwrap().id.as_str(),
            Some("title-helper")
        );
        assert_eq!(
            title[0].model.domain().unwrap().profile.unwrap().0.as_str(),
            Some("title-account")
        );
        assert_eq!(
            title[0].input_id.as_ref().unwrap().as_str(),
            Some("msg_input")
        );
        assert_eq!(title[0].attempts, 1);
        assert_eq!(
            title[0].connection_identity_digest,
            Some(model::account_identity(&title_account))
        );
        assert_eq!(
            ledger.iter().map(|row| row.request).collect::<Vec<_>>(),
            [1, 2, 3]
        );
        assert_eq!(
            event_types(&store)
                .iter()
                .filter(|kind| kind.as_str() == "session.step.started.1")
                .count(),
            2
        );
        assert_eq!(
            service.get(&id).unwrap().unwrap().title.as_str(),
            Some(if failed {
                "Answer the prompt"
            } else {
                "Answer"
            })
        );
    }
}

#[compio::test]
async fn in_flight_title_respects_same_value_explicit_rename_and_cancellation_without_replay() {
    use ycoding_core::{
        session::run_coordinator::InterruptReason,
        tools::policy::helper::{ModelSelection, Role, TitleMode},
    };
    for cancelled in [false, true] {
        let store = support::store();
        untitled::apply(&store, "ses_one");
        let service = Service::new(store.client());
        admit(&service).await;
        let (endpoint, chats, chat_server) = server(vec![TEXT, TEXT]).await;
        let ended = Arc::new(maitake_sync::WaitQueue::new());
        let feed = ycoding_core::event_feed::Feed::attach(&store.client());
        let _events = feed
            .subscribe_types(
                ycoding_core::event_feed::Scope::Session(session::Id::new("ses_one").unwrap()),
                &["session.step.ended.1"],
                {
                    let ended = ended.clone();
                    move || ended.wake()
                },
            )
            .unwrap();
        let started = Arc::new(maitake_sync::WaitQueue::new());
        let release = Arc::new(maitake_sync::WaitQueue::new());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let title_endpoint = format!("http://{}", listener.local_addr().unwrap());
        let app = axum::Router::new().fallback(axum::routing::post({
            let started = started.clone();
            let release = release.clone();
            move || {
                let started = started.clone();
                let release = release.clone();
                async move {
                    started.wake();
                    let _ = release.wait().await;
                    ([("content-type", "text/event-stream")], TEXT)
                }
            }
        }));
        let (stop, done) = futures_channel::oneshot::channel();
        let title_server = ycoding_core::exec::spawn_local(async {
            cyper_axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = done.await;
                })
                .await
                .unwrap();
        });
        let make = || {
            let mut input = services(
                &store,
                &endpoint,
                "openai",
                "@ai-sdk/openai-compatible",
                "chat",
                false,
                "{}",
            );
            let mut catalog = input.models.catalog().as_ref().clone();
            catalog.configure(&[parse_json(&format!(r#"{{"providers":{{"openai":{{"models":{{"title-helper":{{"settings":{{"baseURL":"{title_endpoint}"}}}}}}}}}}}}"#)).unwrap()]).unwrap();
            input.models = Arc::new(model::Resolver::new(catalog));
            input.helpers.title_mode = TitleMode::Model;
            input.helpers.models.insert(
                Role::Title,
                ModelSelection::Model(
                    ycoding_schema::model::Ref::decode(
                        &parse_json(r#"{"providerID":"openai","id":"title-helper"}"#).unwrap(),
                    )
                    .unwrap(),
                ),
            );
            input.agents =
                ycoding_core::resources::domain_state::DomainState::new(agent::Service::new(vec![
                    agent::empty("build".into()),
                    agent::empty("title".into()),
                ]));
            titled(input)
        };
        let id = session::Id::new("ses_one").unwrap();
        let coordinator = Coordinator::new(Arc::new(make()));
        let running = ycoding_core::exec::spawn({
            let coordinator = coordinator.clone();
            let id = id.clone();
            async move { coordinator.run(&id).await }
        });
        let _ = ycoding_core::exec::timeout(std::time::Duration::from_secs(5), started.wait())
            .await
            .unwrap();
        assert!(chats.recv().await.is_ok());
        let _ = ycoding_core::exec::timeout(std::time::Duration::from_secs(5), ended.wait())
            .await
            .unwrap();
        if cancelled {
            ycoding_core::exec::timeout(
                std::time::Duration::from_secs(5),
                coordinator.interrupt(&id, InterruptReason::User),
            )
            .await
            .unwrap()
            .unwrap();
        } else {
            rename(&service, untitled::TITLE).await;
        }
        release.wake();
        let outcome = running.await.unwrap();
        assert!(outcome.is_ok() || cancelled, "{outcome:?}");
        coordinator.shutdown().await.unwrap();
        assert_eq!(
            service.get(&id).unwrap().unwrap().title.as_str(),
            Some(untitled::TITLE)
        );
        let title = provider_requests(&store)
            .into_iter()
            .filter(|row| row.source.as_str() == Some("title"))
            .collect::<Vec<_>>();
        assert_eq!(title.len(), 1);
        assert_eq!(title[0].attempts, 1);
        admit(&service).await;
        let reopened = Coordinator::new(Arc::new(make()));
        reopened.run(&id).await.unwrap();
        reopened.shutdown().await.unwrap();
        assert!(chats.recv().await.is_ok());
        assert_eq!(
            provider_requests(&store)
                .iter()
                .filter(|row| row.source.as_str() == Some("title"))
                .count(),
            1
        );
        assert_eq!(
            service.get(&id).unwrap().unwrap().title.as_str(),
            Some(untitled::TITLE)
        );
        chat_server.await.unwrap();
        stop.send(()).unwrap();
        title_server.await.unwrap();
    }
}

#[compio::test]
async fn reference_catalog_reaches_the_actual_first_request() {
    use ycoding_core::resources::{mcp, reference, skill};
    let store = support::store();
    let service = Service::new(store.client());
    admit(&service).await;
    let (endpoint, requests, server) = server(vec![TEXT]).await;
    let input = services(
        &store,
        &endpoint,
        "openai",
        "@ai-sdk/openai-compatible",
        "chat",
        false,
        "{}",
    );
    let references = ycoding_core::resources::domain_state::DomainState::new(reference::Service::from_infos(vec![
        ycoding_schema::reference::Info::decode(&parse_json(r#"{"name":"guide","path":"/guide","description":"Project API guide","source":{"type":"local","path":"/guide"}}"#).unwrap()).unwrap(),
    ]));
    let mcp = Arc::new(
        mcp::Service::new(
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
        configuration: input.configuration.clone().unwrap(),
        registry: input.tools.clone(),
        skills: Arc::new(maitake_sync::Mutex::new(skill::Service::new(
            &std::env::temp_dir(),
        ))),
        mcp: Arc::downgrade(&mcp),
        coordination: ycoding_core::coordination::Service::new(
            store.client(),
            input.events.clone(),
        ),
        references,
    };
    let _read = input
        .tools
        .register(
            vec![(
                "read".into(),
                Arc::new(ycoding_core::tools::registry::DynamicTool::new(
                    "Read a file",
                    JsonValue::Null,
                    None,
                    None,
                    |_, _| {
                        Box::pin(async {
                            Ok(ycoding_ai::llm::ToolOutput {
                                structured: JsonValue::Null,
                                content: vec![],
                            })
                        })
                    },
                )),
            )],
            Default::default(),
        )
        .unwrap();
    let coordinator = Coordinator::new(Arc::new(Local::new(input).with_instructions(context)));
    coordinator
        .run(&session::Id::new("ses_one").unwrap())
        .await
        .unwrap();
    coordinator.shutdown().await.unwrap();
    server.await.unwrap();
    mcp.shutdown().await.unwrap();
    assert!(
        ycoding_schema::stringify_json(&requests.recv().await.unwrap())
            .contains("Project API guide")
    );
}

#[compio::test]
async fn reference_add_change_remove_and_unchanged_generation_reach_requests_and_one_instruction_epoch()
 {
    use ycoding_core::resources::{mcp, reference, skill};
    let store = support::store();
    let service = Service::new(store.client());
    let id = session::Id::new("ses_one").unwrap();
    let (endpoint, requests, server) = server(vec![TEXT; 6]).await;
    let mcp = Arc::new(
        mcp::Service::new(
            &[],
            "/project".into(),
            "test".into(),
            Default::default(),
            Default::default(),
        )
        .unwrap(),
    );
    let mut epoch = None;
    let mut hashes = Vec::new();
    for (index, references, expected) in [
        (
            0,
            r#"[{"name":"a","path":"/a","description":"Original guide","source":{"type":"local","path":"/a"}}]"#,
            "Original guide",
        ),
        (
            1,
            r#"[{"name":"a","path":"/a","description":"Original guide","source":{"type":"local","path":"/a"}},{"name":"b","path":"/b","description":"Second guide","source":{"type":"local","path":"/b"}}]"#,
            "New project references are available",
        ),
        (
            2,
            r#"[{"name":"a","path":"/a-v2","description":"Revised guide","source":{"type":"local","path":"/a-v2"}},{"name":"b","path":"/b","description":"Second guide","source":{"type":"local","path":"/b"}}]"#,
            "This list supersedes the previous reference list",
        ),
        (
            3,
            r#"[{"name":"a","path":"/a-v2","description":"Revised guide","source":{"type":"local","path":"/a-v2"}}]"#,
            "no longer available and must not be used: b",
        ),
        (4, "[]", reference::instructions::REMOVED),
        (5, "[]", reference::instructions::REMOVED),
    ] {
        admit_input(
            &service,
            &format!("ref{index}"),
            "Read the project guide",
            "steer",
        )
        .await;
        let input = services(
            &store,
            &endpoint,
            "openai",
            "@ai-sdk/openai-compatible",
            "chat",
            false,
            "{}",
        );
        let _read = input
            .tools
            .register(
                vec![(
                    "read".into(),
                    Arc::new(ycoding_core::tools::registry::DynamicTool::new(
                        "Read a file",
                        JsonValue::Null,
                        None,
                        None,
                        |_, _| {
                            Box::pin(async {
                                Ok(ycoding_ai::llm::ToolOutput {
                                    structured: JsonValue::Null,
                                    content: vec![],
                                })
                            })
                        },
                    )),
                )],
                Default::default(),
            )
            .unwrap();
        let context = ycoding_core::session::instruction_assembly::Context {
            system_prompt_paths: None,
            configuration: input.configuration.clone().unwrap(),
            registry: input.tools.clone(),
            skills: Arc::new(maitake_sync::Mutex::new(skill::Service::new(
                &std::env::temp_dir(),
            ))),
            mcp: Arc::downgrade(&mcp),
            coordination: ycoding_core::coordination::Service::new(
                store.client(),
                input.events.clone(),
            ),
            references: ycoding_core::resources::domain_state::DomainState::new(
                reference::Service::from_infos(
                    Vec::decode(&parse_json(references).unwrap()).unwrap(),
                ),
            ),
        };
        let coordinator = Coordinator::new(Arc::new(Local::new(input).with_instructions(context)));
        coordinator.run(&id).await.unwrap();
        coordinator.shutdown().await.unwrap();
        let request = ycoding_schema::stringify_json(&requests.recv().await.unwrap());
        assert!(request.contains(expected), "{index}: {request}");
        if index >= 2 {
            assert!(request.contains("Revised guide"));
            assert!(request.contains("/a-v2"));
        }
        let state = store
            .snapshot()
            .unwrap()
            .get::<ycoding_store::session::InstructionStateTable>(&ycoding_store::tuple_key(&[
                ycoding_store::KeyPart::String(id.as_lossless()),
            ]))
            .unwrap()
            .unwrap();
        assert_eq!(*epoch.get_or_insert(state.epoch_start), state.epoch_start);
        hashes.push(
            state
                .current_values
                .domain()
                .unwrap()
                .0
                .get(&reference::instructions::KEY.into())
                .cloned(),
        );
        assert_eq!(
            event_types(&store)
                .iter()
                .filter(|kind| kind.as_str() == "session.instructions.updated.2")
                .count(),
            (index + 1).min(5)
        );
    }
    assert!(hashes[..4].windows(2).all(|pair| pair[0] != pair[1]));
    assert_eq!(hashes[4..], [None, None]);
    server.await.unwrap();
    mcp.shutdown().await.unwrap();
}

#[compio::test]
async fn hidden_undescribed_denied_and_capability_inaccessible_references_never_enter_request_or_epoch()
 {
    use ycoding_core::resources::{mcp, reference, skill, tool_output_store};
    for case in [
        "hidden",
        "undescribed",
        "read-denied",
        "path-denied",
        "ceiling-denied",
        "capability-denied",
    ] {
        let store = support::store();
        let service = Service::new(store.client());
        admit(&service).await;
        let (endpoint, requests, server) = server(vec![TEXT]).await;
        let mut input = services(
            &store,
            &endpoint,
            "openai",
            "@ai-sdk/openai-compatible",
            "chat",
            false,
            if case == "capability-denied" {
                r#"{"capabilities":{"tools":{"enabled":false}}}"#
            } else {
                "{}"
            },
        );
        let mut agent = agent::empty("build".into());
        if ["read-denied", "path-denied"].contains(&case) {
            agent.permissions.push(
                ycoding_schema::permission::Rule::decode(
                    &parse_json(&format!(
                        r#"{{"action":"{}","resource":"{}","effect":"deny"}}"#,
                        if case == "read-denied" {
                            "read"
                        } else {
                            "external_directory"
                        },
                        if case == "read-denied" {
                            "*"
                        } else {
                            "/secret/*"
                        }
                    ))
                    .unwrap(),
                )
                .unwrap(),
            );
        }
        if case == "ceiling-denied" {
            store
                .submit(|tx| {
                    let mut row = support::record("ses_one");
                    row.permission = Some(ycoding_store::session::Document::from_domain(
                        &Vec::<ycoding_schema::permission::Rule>::decode(
                            &parse_json(
                                r#"[{"action":"read","resource":"/secret/*","effect":"deny"}]"#,
                            )
                            .unwrap(),
                        )
                        .unwrap(),
                    )?);
                    ycoding_store::session::SessionTable::put(tx, &row)
                })
                .unwrap()
                .wait()
                .unwrap();
        }
        input.agents =
            ycoding_core::resources::domain_state::DomainState::new(agent::Service::new(vec![
                agent,
            ]));
        input.tools = Arc::new(Registry::new(
            Arc::new(tool_output_store::Store::new(
                input.configuration.as_ref().unwrap().roots(),
            )),
            input.configuration.clone(),
            Default::default(),
            Arc::new(|a, b| a.cmp(b)),
        ));
        let _read = input
            .tools
            .register(
                vec![(
                    "read".into(),
                    Arc::new(ycoding_core::tools::registry::DynamicTool::new(
                        "Read a file",
                        JsonValue::Null,
                        None,
                        None,
                        |_, _| {
                            Box::pin(async {
                                Ok(ycoding_ai::llm::ToolOutput {
                                    structured: JsonValue::Null,
                                    content: vec![],
                                })
                            })
                        },
                    )),
                )],
                Default::default(),
            )
            .unwrap();
        let mcp = Arc::new(
            mcp::Service::new(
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
            configuration: input.configuration.clone().unwrap(), registry: input.tools.clone(),
            skills: Arc::new(maitake_sync::Mutex::new(skill::Service::new(&std::env::temp_dir()))), mcp: Arc::downgrade(&mcp), coordination: ycoding_core::coordination::Service::new(store.client(), input.events.clone()),
            references: ycoding_core::resources::domain_state::DomainState::new(reference::Service::from_infos(vec![ycoding_schema::reference::Info::decode(&parse_json(&format!(r#"{{"name":"secret-reference","path":"/secret","hidden":{},{}"source":{{"type":"local","path":"/secret"}}}}"#, case == "hidden", if case == "undescribed" { "" } else { "\"description\":\"secret-description\"," })).unwrap()).unwrap()])),
        };
        let coordinator = Coordinator::new(Arc::new(Local::new(input).with_instructions(context)));
        coordinator
            .run(&session::Id::new("ses_one").unwrap())
            .await
            .unwrap();
        coordinator.shutdown().await.unwrap();
        server.await.unwrap();
        mcp.shutdown().await.unwrap();
        let request = ycoding_schema::stringify_json(&requests.recv().await.unwrap());
        assert!(!request.contains("secret-reference"), "{case}");
        assert!(!request.contains("secret-description"), "{case}");
        let events = service
            .log(&session::Id::new("ses_one").unwrap(), None, 512)
            .unwrap();
        assert!(
            !format!("{events:?}").contains(reference::instructions::KEY),
            "{case}"
        );
    }
}

#[compio::test]
async fn responses_replays_recall_at_its_original_position_until_access_is_denied() {
    let f = RecallRounds::new(vec![RESPONSES_TOOL, RESPONSES, RESPONSES]).await;
    let mut input = services(
        &f.store,
        &f.endpoint,
        "openai",
        "@ai-sdk/openai",
        "gpt-5.5",
        false,
        r#"{"efficiency":{"openai_responses_state":"stored","openai_responses_continuation":"on"}}"#,
    );
    input.tools = f.tools.clone();
    input.location = ycoding_schema::location::Ref::decode(
        &parse_json(&serde_json::json!({"directory": f.root}).to_string()).unwrap(),
    )
    .unwrap();
    let coordinator = Coordinator::new(Arc::new(Local::new(input).with_recall(recovery_recall(
        &f.store,
        f.memory.clone(),
        f.rules.clone(),
    ))));
    f.turn(&coordinator, "responses", RECALL_QUERY, 1).await;
    let first = wire(f.requests.recv().await.unwrap());
    let next = wire(f.requests.recv().await.unwrap());
    assert_eq!(first["store"], true);
    let prefix = first["input"].as_array().unwrap();
    let followup = next["input"].as_array().unwrap();
    assert_eq!(prefix.last().unwrap()["role"], "user");
    assert!(prefix.last().unwrap().to_string().contains(RECALL_PHRASE));
    assert!(followup.starts_with(prefix));
    assert_eq!(followup[prefix.len()]["type"], "function_call");
    assert_eq!(followup[prefix.len() + 1]["type"], "function_call_output");
    assert!(next.get("previous_response_id").is_none());

    *f.rules.lock().unwrap() = ycoding_schema::permission::Ruleset::decode(&parse_json(r#"[{"action":"memory","resource":"*","effect":"allow"},{"action":"memory_read","resource":"*","effect":"deny"}]"#).unwrap()).unwrap();
    f.turn(&coordinator, "denied", "An unrelated follow-up", 2)
        .await;
    let denied = wire(f.requests.recv().await.unwrap());
    assert!(!denied.to_string().contains(RECALL_PHRASE));
    assert!(denied.get("previous_response_id").is_none());
    let recalls = f.recalls();
    assert_eq!(recalls.len(), 2, "{recalls:?}");
    assert!(
        recalls[1].contains(r#""abstention":"denied""#),
        "{}",
        recalls[1]
    );
    f.finish(coordinator).await;
}

#[compio::test]
async fn privacy_and_continuation_configuration_reaches_direct_responses() {
    for (state, mode, stored, continued, compacted) in [
        ("stateless", "on", false, false, false),
        ("stateless", "on", false, false, true),
        ("stored", "off", true, false, true),
        ("stored", "on", true, true, true),
        ("stored", "auto", true, true, true),
    ] {
        let store = support::store();
        initial_context(&store);
        let service = Service::new(store.client());
        admit(&service).await;
        let (endpoint, requests, server) = server(vec![
            if compacted {
                with_compaction_item()
            } else {
                RESPONSES
            },
            RESPONSES,
        ])
        .await;
        let input = services(
            &store,
            &endpoint,
            "openai",
            "@ai-sdk/openai",
            "gpt-5.5",
            false,
            &format!(
                r#"{{"efficiency":{{"openai_responses_state":"{state}","openai_responses_continuation":"{mode}"}}}}"#
            ),
        );
        let coordinator = Coordinator::new(Arc::new(Local::new(input)));
        let id = session::Id::new("ses_one").unwrap();
        coordinator.run(&id).await.unwrap();
        let first = wire(requests.recv().await.unwrap());
        admit_input(&service, "second", "Again", "steer").await;
        coordinator.run(&id).await.unwrap();
        let second = wire(requests.recv().await.unwrap());
        server.await.unwrap();
        coordinator.shutdown().await.unwrap();
        assert_eq!(first["store"], stored, "{state}/{mode}");
        assert_eq!(second["store"], stored, "{state}/{mode}");
        assert_eq!(
            second["previous_response_id"].as_str().is_some(),
            continued,
            "{state}/{mode}"
        );
        assert_eq!(
            second.to_string().contains("Answer the prompt"),
            !continued && (stored || !compacted),
            "{state}/{mode}/{compacted}"
        );
        assert!(second.to_string().contains("Again"));
        if !stored {
            assert!(second.to_string().contains("encrypted_content"));
            assert_eq!(second.to_string().contains("OPAQUE-ENCRYPTED"), compacted);
        }
        assert_eq!(provider_requests(&store).len(), 2);
    }
}

#[compio::test]
async fn cache_modes_and_retention_are_gated_on_the_selected_route_and_api_model() {
    for (provider, package, model, mode, retention, options, legacy) in [
        (
            "openai",
            "@ai-sdk/openai",
            "gpt-5.6",
            "explicit",
            true,
            Some("explicit"),
            false,
        ),
        (
            "openai",
            "@ai-sdk/openai",
            "gpt-5.6",
            "auto",
            true,
            Some("implicit"),
            false,
        ),
        (
            "openai",
            "@ai-sdk/openai",
            "gpt-5.6",
            "implicit",
            true,
            None,
            false,
        ),
        (
            "openai",
            "@ai-sdk/openai",
            "gpt-5.5",
            "explicit",
            true,
            None,
            true,
        ),
        (
            "openai",
            "@ai-sdk/openai",
            "gpt-5.5",
            "auto",
            false,
            None,
            false,
        ),
        (
            "openai",
            "@ai-sdk/openai",
            "gpt-4o",
            "explicit",
            true,
            None,
            false,
        ),
        (
            "openrouter",
            "@ycoding-ai/ai/providers/openrouter",
            "openai/gpt-5.6",
            "explicit",
            true,
            Some("explicit"),
            false,
        ),
    ] {
        let store = support::store();
        initial_context(&store);
        let service = Service::new(store.client());
        admit(&service).await;
        let (endpoint, requests, server) = server(vec![RESPONSES]).await;
        let coordinator = Coordinator::new(Arc::new(Local::new(services(
            &store,
            &endpoint,
            provider,
            package,
            model,
            false,
            &format!(
                r#"{{"efficiency":{{"prompt_cache":{{"openai_mode":"{mode}","openai_extended_retention":{retention}}}}}}}"#
            ),
        ))));
        coordinator
            .run(&session::Id::new("ses_one").unwrap())
            .await
            .unwrap();
        let body = wire(requests.recv().await.unwrap());
        server.await.unwrap();
        coordinator.shutdown().await.unwrap();
        assert_eq!(
            body["prompt_cache_options"]["mode"].as_str(),
            options,
            "{provider}/{model}/{mode}"
        );
        assert_eq!(
            body["prompt_cache_retention"].as_str(),
            legacy.then_some("24h"),
            "{model}"
        );
        assert!(body["prompt_cache_key"].is_string());
        assert_eq!(
            body.to_string().contains("prompt_cache_breakpoint"),
            options.is_some(),
            "{provider}/{model}/{mode}"
        );
    }
}

#[compio::test]
async fn anthropic_ttl_obeys_policy_capability_and_root_or_child_pacing() {
    for (package, model, ttl, child, expected) in [
        ("@ai-sdk/anthropic", "claude-sonnet-4-5", "5m", false, false),
        (
            "@ycoding-ai/ai/providers/anthropic",
            "claude-sonnet-4-5",
            "1h",
            true,
            true,
        ),
        (
            "@ai-sdk/anthropic",
            "claude-sonnet-4-5",
            "adaptive",
            false,
            true,
        ),
        (
            "@ycoding-ai/ai/providers/anthropic-compatible",
            "claude-sonnet-4-5",
            "adaptive",
            true,
            false,
        ),
        ("@ai-sdk/anthropic", "claude-future", "1h", false, false),
        (
            "@ai-sdk/anthropic",
            "claude-haiku-5.5",
            "adaptive",
            false,
            true,
        ),
        (
            "@ai-sdk/anthropic",
            "claude-haiku-5.5",
            "adaptive",
            true,
            false,
        ),
        (
            "@ai-sdk/anthropic",
            "claude-sonnet-5-5",
            "adaptive",
            false,
            true,
        ),
        (
            "@ai-sdk/anthropic",
            "claude-sonnet-5-5",
            "adaptive",
            true,
            false,
        ),
    ] {
        let store = support::store();
        if child {
            store
                .submit(|tx| {
                    let mut record = tx
                        .get::<ycoding_store::session::SessionTable>(&ycoding_store::tuple_key(&[
                            ycoding_store::KeyPart::String(&"ses_one".into()),
                        ]))?
                        .unwrap();
                    record.parent_id = Some("ses_two".into());
                    tx.put::<ycoding_store::session::SessionTable>(&record)
                })
                .unwrap()
                .wait()
                .unwrap();
        }
        let service = Service::new(store.client());
        admit(&service).await;
        let (endpoint, requests, server) = server(vec![ONE_HOUR]).await;
        let coordinator = Coordinator::new(Arc::new(Local::new(services(
            &store,
            &endpoint,
            "anthropic",
            package,
            model,
            false,
            &format!(r#"{{"efficiency":{{"prompt_cache":{{"anthropic_ttl":"{ttl}"}}}}}}"#),
        ))));
        coordinator
            .run(&session::Id::new("ses_one").unwrap())
            .await
            .unwrap();
        let body = stringify_json(&requests.recv().await.unwrap());
        server.await.unwrap();
        coordinator.shutdown().await.unwrap();
        assert!(body.contains("cache_control"));
        assert_eq!(
            body.contains("\"ttl\":\"1h\""),
            expected,
            "{model}/{ttl}/{child}"
        );
    }
}

async fn attach(service: &Service, attachments: &attachment_store::Store) {
    let content = attachments.import(b"image-fixture").unwrap();
    service
        .admit(ycoding_core::session::pending::Request {
            id: session_message::Id::new("msg_image").unwrap(),
            session_id: session::Id::new("ses_one").unwrap(),
            input: session_pending::Message::decode(
                &ObjectEncoder::new()
                    .field("type", "user")
                    .field("delivery", "steer")
                    .field(
                        "data",
                        &ObjectEncoder::new()
                            .field("text", "Read this image")
                            .field(
                                "files",
                                &vec![
                                    ObjectEncoder::new()
                                        .field("mime", "image/png")
                                        .field("name", "diagram.png")
                                        .field("description", "Original diagram")
                                        .field("content", &content)
                                        .finish(),
                                ],
                            )
                            .finish(),
                    )
                    .finish(),
            )
            .unwrap(),
            event_id: ycoding_schema::event::Id::new("evt_image").unwrap(),
            created: 1,
        })
        .await
        .unwrap();
}

#[compio::test]
async fn image_capability_and_unavailable_analyzer_lower_to_model_visible_fallbacks() {
    for (vision, config, reason) in [
        (false, "{}", Some("image analyzer not configured")),
        (
            false,
            r#"{"image_analyzer":{"enabled":false,"model":"openai/vision"}}"#,
            Some("vision analyzer unavailable"),
        ),
        (true, "{}", None),
    ] {
        let store = support::store();
        let (endpoint, requests, server) = server(vec![TEXT]).await;
        let input = services(
            &store,
            &endpoint,
            "openai",
            "@ycoding-ai/ai/providers/openai-compatible",
            "text-model",
            vision,
            config,
        );
        attach(&input.store, &input.attachments).await;
        let coordinator = Coordinator::new(Arc::new(Local::new(input)));
        coordinator
            .run(&session::Id::new("ses_one").unwrap())
            .await
            .unwrap();
        let body = stringify_json(&requests.recv().await.unwrap());
        server.await.unwrap();
        coordinator.shutdown().await.unwrap();
        assert_eq!(body.contains("image_url"), vision);
        if let Some(reason) = reason {
            assert!(body.contains(reason));
            assert!(body.contains("diagram.png"));
            assert!(body.contains("Original diagram"));
            assert!(body.contains("Bytes: 13"));
        }
    }
}

#[compio::test]
async fn configured_analyzer_runs_before_the_session_request_and_reuses_successful_analysis() {
    let store = support::store();
    let (endpoint, requests, server) = server(vec![ANALYSIS, TEXT, TEXT]).await;
    let mut input = services(
        &store,
        &endpoint,
        "openai",
        "@ycoding-ai/ai/providers/openai-compatible",
        "text-model",
        false,
        r#"{"image_analyzer":{"model":"openai/text-model","prompt":"VISION-PROMPT"}}"#,
    );
    input.image_analyzer = Some(analyzer(&input));
    let service = input.store.clone();
    attach(&service, &input.attachments).await;
    let coordinator = Coordinator::new(Arc::new(Local::new(input)));
    let id = session::Id::new("ses_one").unwrap();
    coordinator.run(&id).await.unwrap();
    let vision = wire(requests.recv().await.unwrap());
    let first = wire(requests.recv().await.unwrap());
    admit_input(&service, "again", "Explain that image again", "steer").await;
    coordinator.run(&id).await.unwrap();
    let second = wire(requests.recv().await.unwrap());
    server.await.unwrap();
    coordinator.shutdown().await.unwrap();
    assert!(vision.to_string().contains("VISION-PROMPT"));
    assert!(vision.to_string().contains("image_url"));
    for request in [first, second] {
        let text = request.to_string();
        assert!(text.contains("A cat"));
        assert!(text.contains("[Image Analysis: diagram.png (image/png) via openai/text-model]"));
        assert!(text.contains("Original description: Original diagram"));
        assert!(!text.contains("image_url"));
    }
    assert_eq!(
        provider_requests(&store).len(),
        2,
        "image helpers do not become Session Steps"
    );
}

#[compio::test]
async fn analyzer_failures_and_limits_are_visible_without_image_media_in_the_session_request() {
    for (settings, rejected) in [(r#""max_bytes":1"#, false), (r#""max_bytes":20"#, true)] {
        let store = support::store();
        let replies = if rejected {
            vec![
                (403, r#"{"error":{"message":"fixture rejection"}}"#),
                (200, TEXT),
            ]
        } else {
            vec![(200, TEXT)]
        };
        let (endpoint, requests, server) = server_status(replies).await;
        let mut input = services(
            &store,
            &endpoint,
            "openai",
            "@ycoding-ai/ai/providers/openai-compatible",
            "text-model",
            false,
            &format!(r#"{{"image_analyzer":{{"model":"openai/text-model",{settings}}}}}"#),
        );
        input.image_analyzer = Some(analyzer(&input));
        attach(&input.store, &input.attachments).await;
        let coordinator = Coordinator::new(Arc::new(Local::new(input)));
        coordinator
            .run(&session::Id::new("ses_one").unwrap())
            .await
            .unwrap();
        if rejected {
            assert!(stringify_json(&requests.recv().await.unwrap()).contains("image_url"));
        }
        let body = stringify_json(&requests.recv().await.unwrap());
        server.await.unwrap();
        coordinator.shutdown().await.unwrap();
        assert!(body.contains(if rejected {
            "[analysis failed]"
        } else {
            "image exceeds max_bytes 1"
        }));
        assert!(!body.contains("image_url"));
        assert!(body.contains("SHA-256:"));
    }
}

#[compio::test]
async fn tool_result_images_are_analyzed_or_described_before_the_next_step() {
    for (vision, analyze) in [(false, false), (true, false), (false, true)] {
        let store = support::store();
        let service = Service::new(store.client());
        admit(&service).await;
        let (endpoint, requests, server) = server(if analyze {
            vec![TOOL, ANALYSIS, TEXT]
        } else {
            vec![TOOL, TEXT]
        })
        .await;
        let mut input = services(
            &store,
            &endpoint,
            "openai",
            "@ycoding-ai/ai/providers/openai-compatible",
            "text-model",
            vision,
            if analyze {
                r#"{"image_analyzer":{"model":"openai/text-model"}}"#
            } else {
                "{}"
            },
        );
        if analyze {
            input.image_analyzer = Some(analyzer(&input));
        }
        let corpus: serde_json::Value =
            serde_json::from_str(include_str!("../../src/resources/image/corpus.json")).unwrap();
        let uri = format!(
            "data:image/png;base64,{}",
            corpus[0]["content"]["content"].as_str().unwrap()
        );
        let _registration = input
            .tools
            .register(
                vec![(
                    "echo".into(),
                    Arc::new(ycoding_core::tools::registry::DynamicTool::new(
                        "Image tool",
                        parse_json(r#"{"type":"object"}"#).unwrap(),
                        None,
                        None,
                        move |_, _| {
                            let uri = uri.clone();
                            Box::pin(async move {
                                Ok(ycoding_ai::llm::ToolOutput {
                                    structured: parse_json(r#"{"observation":"image captured"}"#)
                                        .unwrap(),
                                    content: vec![
                                        ycoding_schema::llm::ToolContent::Text(
                                            ycoding_schema::llm::ToolTextContent {
                                                text: "image captured".into(),
                                            },
                                        ),
                                        ycoding_schema::llm::ToolContent::File(
                                            ycoding_schema::llm::ToolFileContent {
                                                uri: uri.into(),
                                                mime: "image/png".into(),
                                                name: Some("screenshot.png".into()),
                                            },
                                        ),
                                    ],
                                })
                            })
                        },
                    )),
                )],
                ycoding_core::tools::registry::Options::direct(),
            )
            .unwrap();
        let coordinator = Coordinator::new(Arc::new(Local::new(input)));
        coordinator
            .run(&session::Id::new("ses_one").unwrap())
            .await
            .unwrap();
        requests.recv().await.unwrap();
        if analyze {
            assert!(stringify_json(&requests.recv().await.unwrap()).contains("image_url"));
        }
        let body = stringify_json(&requests.recv().await.unwrap());
        server.await.unwrap();
        coordinator.shutdown().await.unwrap();
        assert!(body.contains("image captured"), "{body}");
        assert_eq!(body.contains("image_url"), vision);
        if !vision {
            assert!(body.contains(if analyze {
                "A cat"
            } else {
                "image analyzer not configured"
            }));
            assert!(body.contains("screenshot.png"));
        }
        let assistant = service
            .context(&session::Id::new("ses_one").unwrap())
            .unwrap();
        assert!(assistant.iter().any(|message| stringify_json(&message.encode()).contains("data:image/png;base64,")), "fallback does not rewrite durable output");
    }
}

async fn extension(
    fixture: &ToolFixture,
    input: &Services,
    mode: &str,
    order: u32,
) -> Arc<ycoding_core::extension::Extension> {
    let records = fixture.root.join("records.json");
    std::fs::write(&records, "[]").unwrap();
    let families = [
        (
            ycoding_core::extension::v6::CapabilityFamily::Hooks,
            vec![
                "session.context",
                "tool.execute.before",
                "tool.execute.after",
            ],
        ),
        (
            ycoding_core::extension::v6::CapabilityFamily::Transforms,
            vec![
                "agents",
                "commands",
                "references",
                "skills",
                "catalog",
                "tools",
            ],
        ),
        (
            ycoding_core::extension::v6::CapabilityFamily::Events,
            vec!["agent.updated"],
        ),
    ]
    .into_iter()
    .map(|(family, scopes)| ycoding_core::extension::FamilyGrant {
        family,
        scopes: scopes.into_iter().map(str::to_owned).collect(),
        action: "extension.family".into(),
        resources: vec!["demo".into()],
    })
    .collect();
    Arc::new(
        ycoding_core::extension::Extension::start(
            ycoding_core::extension::Configuration {
                identity: mode.into(),
                executable: "/usr/bin/python3".into(),
                args: vec![
                    concat!(env!("CARGO_MANIFEST_DIR"), "/tests/extension_child.py").into(),
                    mode.into(),
                    records.display().to_string(),
                ],
                directory: fixture.root.clone(),
                registration_order: order,
                grants: vec![ycoding_core::extension::ToolGrant {
                    namespace: "demo".into(),
                    tools: vec!["echo".into()],
                    action: "extension.echo".into(),
                    resources: vec!["demo".into()],
                }],
                families,
            },
            ycoding_core::extension::Options {
                startup: std::time::Duration::from_secs(5),
                execution: std::time::Duration::from_secs(2),
                cleanup: std::time::Duration::from_millis(100),
                shutdown: std::time::Duration::from_millis(100),
                write: std::time::Duration::from_millis(500),
            },
            &input.tools,
            fixture.policy.clone(),
            &ycoding_core::extension::Launch::default(),
            Default::default(),
        )
        .await
        .unwrap(),
    )
}

#[compio::test]
async fn real_process_session_context_hooks_reach_the_wire_in_registration_order() {
    let fixture = ToolFixture::new();
    fixture.authority.session("ses_one", None, 1, false, None);
    let store = support::store();
    let service = Service::new(store.client());
    admit(&service).await;
    let (endpoint, requests, server) = server(vec![TEXT]).await;
    let mut input = services(
        &store,
        &endpoint,
        "openai",
        "@ycoding-ai/ai/providers/openai-compatible",
        "text-model",
        false,
        "{}",
    );
    input.agents =
        ycoding_core::resources::domain_state::DomainState::new(agent::Service::new(vec![
            agent::empty("test".into()),
        ]));
    let mut catalog = input.models.catalog().as_ref().clone();
    catalog.configure(&[parse_json(r#"{"model":{"providerID":"openai","model":"alias"},"providers":{"openai":{"models":{"alias":{"modelID":"text-model","limit":{"context":128000,"output":8192}}}}}}"#).unwrap()]).unwrap();
    input.models.replace(catalog).unwrap();
    let mut extensions = Vec::new();
    for (mode, order) in [("familyB", 1), ("familyA", 0)] {
        extensions.push(extension(&fixture, &input, mode, order).await);
    }
    input.extensions = extensions.clone();
    let coordinator = Coordinator::new(Arc::new(Local::new(input)));
    coordinator
        .run(&session::Id::new("ses_one").unwrap())
        .await
        .unwrap();
    let body = stringify_json(&requests.recv().await.unwrap());
    server.await.unwrap();
    coordinator.shutdown().await.unwrap();
    for extension in extensions {
        extension.shutdown().await;
    }
    fixture.cleanup();
    assert!(body.contains("system-A"));
    assert!(body.contains("system-B"));
    assert!(body.find("system-A").unwrap() < body.find("system-B").unwrap());
    assert!(body.contains("Fixture toolAB"));
    assert!(body.contains("\"model\":\"text-model\""));
}

#[compio::test]
async fn failed_context_hook_is_visible_and_does_not_block_following_hooks() {
    let fixture = ToolFixture::new();
    fixture.authority.session("ses_one", None, 1, false, None);
    let store = support::store();
    let service = Service::new(store.client());
    admit(&service).await;
    let (endpoint, requests, server) = server(vec![TEXT, TEXT]).await;
    let mut input = services(
        &store,
        &endpoint,
        "openai",
        "@ycoding-ai/ai/providers/openai-compatible",
        "text-model",
        false,
        "{}",
    );
    input.agents =
        ycoding_core::resources::domain_state::DomainState::new(agent::Service::new(vec![
            agent::empty("test".into()),
        ]));
    let failed = extension(&fixture, &input, "family_fail_once", 0).await;
    let following = extension(&fixture, &input, "familyA", 1).await;
    input.extensions = vec![failed.clone(), following.clone()];
    let coordinator = Coordinator::new(Arc::new(Local::new(input)));
    coordinator
        .run(&session::Id::new("ses_one").unwrap())
        .await
        .unwrap();
    let first = requests.recv().await.unwrap();
    let body = stringify_json(&first);
    admit_input(&service, "after_hook", "Continue", "steer").await;
    coordinator
        .run(&session::Id::new("ses_one").unwrap())
        .await
        .unwrap();
    let second = requests.recv().await.unwrap();
    server.await.unwrap();
    coordinator.shutdown().await.unwrap();
    failed.shutdown().await;
    following.shutdown().await;
    fixture.cleanup();
    assert!(body.contains("Session context hook failed; its changes may be incomplete."));
    assert!(body.contains("system-A"));
    let before = request_messages(&first);
    let after = request_messages(&second);
    let warning = "Session context hook failed; its changes may be incomplete.";
    let position = before
        .iter()
        .position(|item| item.to_string().contains(warning))
        .unwrap();
    assert_eq!(
        after
            .iter()
            .filter(|item| item.to_string().contains(warning))
            .count(),
        1
    );
    let marker = after
        .iter()
        .position(|item| item.to_string().contains(warning))
        .unwrap();
    assert_eq!(before[position], after[marker]);
    assert!(
        marker
            < after
                .iter()
                .position(|item| item["role"] == "assistant")
                .unwrap()
    );
}

#[compio::test]
async fn hooked_definitions_preserve_the_advertised_handlers_and_canonicalize_schema_order() {
    let fixture = ToolFixture::new();
    fixture.authority.session("ses_one", None, 1, false, None);
    let store = support::store();
    let service = Service::new(store.client());
    admit(&service).await;
    let (endpoint, requests, server) = server(vec![
        Box::leak(
            TOOL.replace("\\\"echo\\\"", "\\\"demo_echo\\\"")
                .replace("\"name\":\"echo\"", "\"name\":\"demo_echo\"")
                .into_boxed_str(),
        ),
        TEXT,
    ])
    .await;
    let mut input = services(
        &store,
        &endpoint,
        "openai",
        "@ycoding-ai/ai/providers/openai-compatible",
        "text-model",
        false,
        "{}",
    );
    input.agents =
        ycoding_core::resources::domain_state::DomainState::new(agent::Service::new(vec![
            agent::empty("test".into()),
        ]));
    let extension = extension(&fixture, &input, "family_context_tools", 0).await;
    input.extensions = vec![extension.clone()];
    let coordinator = Coordinator::new(Arc::new(Local::new(input)));
    coordinator
        .run(&session::Id::new("ses_one").unwrap())
        .await
        .unwrap();
    let first_value = requests.recv().await.unwrap();
    let first_text = stringify_json(&first_value);
    let first = wire(first_value);
    let second = stringify_json(&requests.recv().await.unwrap());
    server.await.unwrap();
    coordinator.shutdown().await.unwrap();
    extension.shutdown().await;
    fixture.cleanup();
    assert_eq!(first["tools"].as_array().unwrap().len(), 2);
    assert_eq!(first["tools"][0]["function"]["name"], "demo_echo");
    assert_eq!(
        first["tools"][0]["function"]["description"],
        "Fixture toolB-context"
    );
    assert_eq!(
        first["tools"][0]["function"]["parameters"]["properties"]["a"]["type"],
        "string"
    );
    assert!(
        first_text
            .contains("\"properties\":{\"a\":{\"type\":\"string\"},\"z\":{\"type\":\"string\"}}")
    );
    assert!(!first.to_string().contains("forged"));
    assert!(second.contains("child output") || second.contains("yyyy"));
}

async fn bounded<T>(constraint: &str, stage: &str, future: impl Future<Output = T>) -> T {
    ycoding_core::exec::timeout(std::time::Duration::from_secs(30), future)
        .await
        .unwrap_or_else(|_| panic!("{constraint}: {stage} did not settle within 30s"))
}

#[compio::test]
async fn context_hooks_cannot_resurrect_denied_step_limited_or_recovery_tools() {
    for constraint in ["permission", "step-limit", "recovery", "omit", "restore"] {
        let fixture = ToolFixture::new();
        fixture.authority.session("ses_one", None, 1, false, None);
        let store = support::store();
        let service = Service::new(store.client());
        admit(&service).await;
        let (endpoint, requests, server) = server(if constraint == "recovery" {
            vec![EMPTY, EMPTY, EMPTY, TEXT]
        } else {
            vec![TEXT]
        })
        .await;
        let mut input = services(
            &store,
            &endpoint,
            "openai",
            "@ycoding-ai/ai/providers/openai-compatible",
            "text-model",
            false,
            "{}",
        );
        let mut agent = agent::empty("test".into());
        if constraint == "permission" {
            agent.permissions = ycoding_schema::permission::Ruleset::decode(
                &parse_json(r#"[{"action":"extension.echo","resource":"*","effect":"deny"}]"#)
                    .unwrap(),
            )
            .unwrap();
        }
        if constraint == "step-limit" {
            agent.steps = Some(ycoding_schema::schema::PositiveInt::new(1).unwrap());
        }
        input.agents =
            ycoding_core::resources::domain_state::DomainState::new(agent::Service::new(vec![
                agent,
            ]));
        let omitted = if constraint == "restore" {
            Some(extension(&fixture, &input, "family_context_omit_tools", 0).await)
        } else {
            None
        };
        let extension = extension(
            &fixture,
            &input,
            if constraint == "omit" {
                "family_context_omit_tools"
            } else {
                "family_context_tools"
            },
            1,
        )
        .await;
        input.extensions = vec![extension.clone()];
        if let Some(omitted) = &omitted {
            input.extensions.insert(0, omitted.clone());
        }
        let coordinator = Coordinator::new(Arc::new(Local::new(input)));
        let id = session::Id::new("ses_one").unwrap();
        bounded(constraint, "run", coordinator.run(&id))
            .await
            .unwrap();
        let first = bounded(constraint, "first request", requests.recv())
            .await
            .unwrap();
        let mut body = wire(first);
        if constraint == "recovery" {
            for attempt in 1..=3 {
                let next = bounded(constraint, "recovery request", requests.recv())
                    .await
                    .unwrap();
                let next = wire(next);
                assert_eq!(next["tools"], body["tools"], "recovery {attempt}");
                body = next;
            }
        }
        bounded(constraint, "server drain", server).await.unwrap();
        assert!(requests.try_recv().is_err(), "{constraint}: extra request");
        bounded(constraint, "shutdown", async {
            coordinator.shutdown().await.unwrap();
            extension.shutdown().await;
            if let Some(omitted) = omitted {
                omitted.shutdown().await;
            }
        })
        .await;
        fixture.cleanup();
        let disabled = ["step-limit", "recovery"].contains(&constraint);
        if disabled || constraint == "restore" {
            let names = body["tools"]
                .as_array()
                .unwrap()
                .iter()
                .map(|tool| tool["function"]["name"].as_str().unwrap())
                .collect::<Vec<_>>();
            let expected: &[&str] = if disabled {
                &["demo_echo", "execute"]
            } else {
                &["demo_echo"]
            };
            assert_eq!(names, expected, "{constraint}");
        } else {
            assert!(body["tools"].is_null(), "{constraint}: {body}");
        }
        if disabled {
            assert_eq!(body["tool_choice"], "none", "{constraint}: {body}");
        }
        assert!(body.to_string().contains("system-B"));
    }
}
