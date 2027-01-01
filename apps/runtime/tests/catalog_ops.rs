#[path = "support/fresh_process.rs"]
mod fresh_process;
mod support;

use compio::{
    BufResult,
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
    net::TcpListener,
};
use prost::Message;
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use support::{
    wire::{ask, location_scope, query, refuse},
    *,
};
use ycoding_core::{
    resources::{
        agent,
        auth::integration,
        catalog::{Catalog, ProviderRecord},
        command,
        config::{Entry, Roots},
        generate, model, reference, skill,
    },
    ycoding_schema::{
        DomainDecode, DomainEncode, JsonValue, credential, model::ProfileName, parse_json, plugin,
        provider, skill::Source,
    },
    ycoding_store::resources::Secret,
};
use ycoding_protocol::v5;
use ycoding_runtime::{CatalogServices, CatalogTask, LocalAuth, standard};

fn base_catalog() -> Catalog {
    let info = ycoding_core::ycoding_schema::model::Info::decode(&parse_json(r#"{"id":"code","modelID":"api-code","providerID":"fixture","name":"Code","package":"@ycoding-ai/ai/providers/openai-compatible","settings":{},"headers":{"X-Fixture":"safe"},"body":{"custom":{"enabled":true}},"capabilities":{"tools":true,"input":["text","image"],"output":["text"]},"variants":[{"id":"high","body":{"service_tier":"priority"}}],"time":{"released":12},"cost":[{"tier":{"type":"context","size":100},"input":1.5,"output":2.5,"cache":{"read":0.1,"write":0.2}}],"status":"active","enabled":true,"daybreak":["daybreak_blue"],"api":"chat","limit":{"context":4096,"input":4000,"output":96}}"#).unwrap()).unwrap();
    let mut catalog = Catalog::default();
    catalog.providers = vec![ProviderRecord { provider: provider::Info::decode(&parse_json(r#"{"id":"fixture","integrationID":"fixture-auth","name":"Fixture","package":"@ycoding-ai/ai/providers/openai-compatible","settings":{"apiKey":"synthetic-secret","baseURL":"http://localhost:1234/v1","nested":{"authToken":"synthetic-secret","claudeCodeSource":"managed-source-identity","retained":true}},"headers":{"Authorization":"Bearer synthetic-secret","X-API-Key":"synthetic-secret","X-Fixture":"safe"},"body":{"credentialID":"internal-identity","format":"compact"}}"#).unwrap()).unwrap(), models: vec![info], environment: vec![] }];
    catalog
        .configure(&[parse_json(r#"{"providers":{"fixture":{}}}"#).unwrap()])
        .unwrap();
    catalog
}

fn task(result: Result<(), String>) -> CatalogTask {
    Arc::new(move || {
        let result = result.clone();
        Box::pin(async move { result })
    })
}

fn fixture(catalog: Catalog, refresh: CatalogTask) -> CatalogServices {
    let credentials = world().core.credentials.clone();
    let roots = Roots::runtime(
        Path::new("/home/fixture"),
        Path::new("/tmp"),
        &BTreeMap::from([(
            "YCODING_CONFIG_DIR".into(),
            std::env::temp_dir()
                .join(format!("ycoding-catalog-config-{}", std::process::id()))
                .to_str()
                .unwrap()
                .into(),
        )]),
    )
    .unwrap();
    roots.seed_user_prompts().unwrap();
    let entries = [
        Entry::Document { path: Some("/home/fixture/ycoding.json".into()), info: parse_json(r#"{"commands":{"review":{"template":"user","agent":"zeus","model":{"providerID":"fixture","model":"code","profile":"Work","variant":"high"},"subtask":true}},"references":{"guide":{"type":"local","path":"/user/guide","description":"user"}}}"#).unwrap() },
        Entry::Document { path: Some("/project/ycoding.json".into()), info: parse_json(r#"{"commands":{"review":{"template":"project","description":"review project"}},"references":{"guide":{"type":"local","path":"./guide","description":"project","hidden":true},"remote":{"type":"git","repository":"https://github.com/example/guide","branch":"main","description":"remote guide"}},"default_agent":"yangi"}"#).unwrap() },
    ];
    let models = Arc::new(model::Resolver::new(catalog));
    let mut skills = skill::Service::new(Path::new("/tmp/ycoding-catalog-skills"));
    for (name, content, location) in [
        ("first", "user", "/project/skills/first/SKILL.md"),
        ("second", "other", "/project/skills/second/SKILL.md"),
        ("first", "project", "/project/skills/first/SKILL.md"),
        (
            "global",
            "global",
            "/home/fixture/.agents/skills/global/SKILL.md",
        ),
        ("builtin", "builtin", "/builtin/skills/builtin/SKILL.md"),
    ] {
        skills.source(Source::Embedded(ycoding_core::ycoding_schema::skill::EmbeddedSource { skill: ycoding_core::ycoding_schema::skill::Info::decode(&parse_json(&format!(r#"{{"id":"{name}","name":"{name}","description":"fixture","slash":true,"autoinvoke":false,"conflicts":{{"skills":["other"],"instructions":["core/instructions"]}},"location":"{location}","content":"{content}"}}"#)).unwrap()).unwrap() }));
    }
    CatalogServices {
        session: None,
        generate: Arc::new(generate::Service {
            models: models.clone(),
            credentials: credentials.clone(),
            integrations: integration::Registry::new(credentials, Default::default()),
            executor: Arc::new(generate::Executor::new(
                generate::Executor::http_client().unwrap(),
            )),
        }),
        models,
        agents: ycoding_core::resources::domain_state::DomainState::new(
            agent::Service::from_documents(
                &entries,
                &roots.home,
                agent::builtin::catalog(
                    &roots,
                    ycoding_core::ycoding_schema::session_scope::Scope::Bound,
                )
                .unwrap(),
            )
            .unwrap(),
        ),
        commands: ycoding_core::resources::domain_state::DomainState::new(
            command::Service::from_documents(&entries).unwrap(),
        ),
        references: ycoding_core::resources::domain_state::DomainState::new(
            reference::Service::from_entries(
                &entries,
                Path::new("/project"),
                &roots,
                &mut Vec::new(),
            )
            .unwrap(),
        ),
        skills: Arc::new(maitake_sync::Mutex::new(skills)),
        roots,
        diagnostics: ycoding_core::resources::config::decode_document(
            r#"{"permissions":[{"action":"shell","resource":42,"effect":"allow"}]}"#,
            "/project/ycoding.json",
        )
        .diagnostics,
        plugins: vec![
            plugin::Info {
                id: "ycoding.agent".into(),
                kind: None,
                tools: None,
            },
            plugin::Info {
                id: "trusted-process".into(),
                kind: None,
                tools: None,
            },
        ],
        activation: None,
        ready: task(Ok(())),
        refresh,
    }
}

fn settings(first: CatalogServices, second: Option<CatalogServices>) -> ycoding_runtime::Services {
    let mut settings = services(LocalAuth::disabled(), true);
    let configuration = Arc::new(
        ycoding_core::resources::config::Configuration::load(
            ycoding_core::resources::config::LoadOptions {
                directory: "/project".into(),
                roots: first.roots.clone(),
                project: false,
                file: None,
                content: Some(
                    r#"{"permissions":[{"action":"shell","resource":42,"effect":"allow"}]}"#.into(),
                ),
                env: Default::default(),
            },
        )
        .unwrap(),
    );
    settings.core.as_mut().unwrap().configuration =
        Some(Arc::new(move |_| Ok(configuration.clone())));
    settings.core.as_mut().unwrap().catalogs = Some(Arc::new(move |location| {
        match location.directory.as_lossless().as_str() {
            Some("/project") => Ok(first.clone()),
            Some("/project/team") => second.clone().ok_or("Catalog absent".into()),
            _ => Err("Catalog absent".into()),
        }
    }));
    settings
}

async fn bounded<F: std::future::Future>(future: F) -> F::Output {
    ycoding_core::exec::timeout(Duration::from_secs(30), future)
        .await
        .expect("catalog test exceeded its time bound")
}

#[compio::test]
async fn catalog_queries_read_only_profiles_for_the_resolved_providers() {
    bounded(async {
        world()
            .core
            .credentials
            .create(
                "catalog-unrelated".into(),
                "unrelated-integration".into(),
                None,
                Secret::new(
                    credential::Value::Key(credential::Key {
                        key: "synthetic-unrelated".into(),
                        metadata: None,
                    })
                    .encode(),
                )
                .unwrap(),
                3,
            )
            .await
            .unwrap();
        let mut config = settings(fixture(base_catalog(), task(Ok(()))), None);
        let statement = world().store.read_statement(64);
        config.core.as_mut().unwrap().credentials =
            ycoding_core::resources::credential::Service::new(statement.client().clone());
        let server = start(config, standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let providers: v5::ProviderListResult = ask(
            &mut client,
            "provider.list",
            location_scope("/project"),
            v5::ProviderListRequest {
                query: query("/project", None),
            },
        )
        .await;
        assert_eq!(providers.data.items.len(), 1);
        let tables = statement.usage().tables;
        assert_eq!(
            tables.get("credential").copied().unwrap_or(0),
            tables
                .get("credential_integration_created_idx")
                .copied()
                .unwrap_or(0),
            "catalog decoded a credential outside its integration range"
        );
    })
    .await;
}

#[compio::test]
async fn model_list_preserves_only_discovered_grok_models_and_profile_variants() {
    if fresh_process::run_in_fresh_process(
        "model_list_preserves_only_discovered_grok_models_and_profile_variants",
    ) {
        return;
    }
    bounded(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
        let (send, requests) = async_channel::unbounded();
        let router = axum::Router::new().fallback(move |request: axum::extract::Request| {
            send.try_send((request.method().clone(), request.uri().clone(), request.headers().clone())).unwrap();
            async move {
                let body = match request.uri().path() {
                    "/v1/models" => r#"{"data":[{"id":"grok-4.7"},{"id":"grok-image"},{"id":"unknown"}]}"#,
                    "/v1/language-models" => r#"{"models":[{"id":"grok-4.7-0709","aliases":["grok-4.7"],"input_modalities":["text"],"output_modalities":["text"]},{"id":"grok-image","output_modalities":["image"]}]}"#,
                    _ => panic!("unexpected model request"),
                };
                ([("content-type", "application/json")], body)
            }
        });
        let mut remote = ycoding_core::exec::spawn_local(async move {
            cyper_axum::serve(listener, router).await.unwrap()
        });
        let credentials = &world().core.credentials;
        credentials
            .create(
                "cred_grok".into(),
                "grok".into(),
                Some("Personal".into()),
                Secret::new(parse_json(r#"{"type":"oauth","methodID":"subscription","access":"synthetic-access","refresh":"synthetic-refresh","expires":9007199254740000}"#).unwrap()).unwrap(),
                1,
            )
            .await
            .unwrap();
        let mut accounts = ycoding_core::resources::catalog::AccountCatalog::new(Default::default(), BTreeMap::new()).unwrap();
        accounts.endpoints.insert("grok".into(), endpoint);
        let mut catalog = Catalog::new(Vec::new());
        accounts.reconcile(&mut catalog, credentials, 1, true).await.unwrap();
        remote.abort();
        assert!(remote.await.unwrap_err().is_cancelled());
        for path in ["/v1/models", "/v1/language-models"] {
            let (method, uri, headers) = requests.try_recv().unwrap();
            assert_eq!(method, http::Method::GET);
            assert_eq!(uri, path);
            assert_eq!(headers["authorization"], "Bearer synthetic-access");
            assert_eq!(headers["accept"], "application/json");
        }
        assert!(requests.is_empty());
        let mut denied = catalog.clone();
        denied.event_source = Default::default();
        denied.set_denied(provider::Id("grok".into()), true);
        let config = settings(fixture(catalog, task(Ok(()))), Some(fixture(denied, task(Ok(())))));
        let server = start(config, standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        for location in ["/project", "/project/team", "/project"] {
            let models: v5::ModelListResult = ask(
                &mut client,
                "model.list",
                location_scope(location),
                v5::ModelListRequest { additions: None, query: query(location, None) },
            ).await;
            let mut listed = models.data.items.iter().filter(|model| units(&model.provider_id) == "grok");
            if location == "/project" {
                let model = listed.next().expect("missing connected Grok model");
                assert_eq!(units(&model.id), "grok-4.7");
                let efforts = ["low", "medium", "high", "xhigh"];
                assert_eq!(model.variants.items.iter().map(|variant| units(&variant.id)).collect::<Vec<_>>(), efforts);
                let profiles = &model.profiles.as_ref().unwrap().items;
                assert_eq!(profiles.len(), 1);
                assert_eq!(units(&profiles[0].name), "Personal");
                assert_eq!(profiles[0].variants.as_ref().unwrap().items.iter().map(units).collect::<Vec<_>>(), efforts);
            }
            assert!(listed.next().is_none());
        }
        drop(client);
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn model_list_names_configured_models_only_to_a_peer_on_this_contract() {
    bounded(async {
        let mut catalog = base_catalog();
        catalog
            .configure(&[parse_json(r#"{"providers":{"fixture":{"models":{"own":{}}}}}"#).unwrap()])
            .unwrap();
        let services = settings(fixture(catalog.clone(), task(Ok(()))), None);
        let request = || v5::ModelListRequest {
            additions: None,
            query: query("/project", None),
        };
        let server = start(
            settings(fixture(catalog, task(Ok(()))), None),
            standard().unwrap(),
        )
        .await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let current: v5::ModelListResult = ask(
            &mut client,
            "model.list",
            location_scope("/project"),
            request(),
        )
        .await;
        assert_eq!(current.configured.len(), 1);
        let older: v5::ModelListResult = support::older_peer(
            services,
            "model.list",
            location_scope("/project"),
            request(),
        )
        .await;
        assert!(older.configured.is_empty());
        assert_eq!(older.data.items.len(), current.data.items.len());
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn location_catalogs_preserve_provider_model_fields_and_private_values_stay_local() {
    bounded(async {
        let mut second = base_catalog();
        second.providers[0].models[0].name = "Other location".into();
        let server = start(
            settings(
                fixture(base_catalog(), task(Ok(()))),
                Some(fixture(second, task(Ok(())))),
            ),
            standard().unwrap(),
        )
        .await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let providers: v5::ProviderListResult = ask(
            &mut client,
            "provider.list",
            location_scope("/project"),
            v5::ProviderListRequest {
                query: query("/project", None),
            },
        )
        .await;
        assert_eq!(units(&providers.location.directory), "/project");
        assert_eq!(providers.data.items.len(), 1);
        let provider = &providers.data.items[0];
        assert_eq!(units(&provider.id), "fixture");
        assert_eq!(
            units(provider.integration_id.as_ref().unwrap()),
            "fixture-auth"
        );
        assert_eq!(provider.settings.as_ref().unwrap().entries.len(), 2);
        assert_eq!(provider.headers.as_ref().unwrap().entries.len(), 1);
        assert_eq!(provider.body.as_ref().unwrap().entries.len(), 1);
        let bytes = providers.encode_to_vec();
        for private in [
            "synthetic-secret",
            "internal-identity",
            "authToken",
            "apiKey",
            "Authorization",
            "X-API-Key",
            "managed-source-identity",
        ] {
            assert!(
                !bytes
                    .windows(private.len())
                    .any(|window| window == private.as_bytes())
            );
        }
        let got: v5::ProviderGetResult = ask(
            &mut client,
            "provider.get",
            location_scope("/project"),
            v5::ProviderGetRequest {
                query: query("/project", None),
                params: v5::ProviderGetRequestParams {
                    provider_id: text("fixture"),
                },
            },
        )
        .await;
        assert_eq!(got.data, *provider);
        let unavailable: v5::ProviderNotFoundError = refuse(
            &mut client,
            "provider.get",
            location_scope("/project"),
            v5::ProviderGetRequest {
                query: query("/project", None),
                params: v5::ProviderGetRequestParams {
                    provider_id: text("missing"),
                },
            },
        )
        .await;
        assert_eq!(units(&unavailable.provider_id), "missing");
        assert_eq!(units(&unavailable.message), "Provider not found: missing");
        let models: v5::ModelListResult = ask(
            &mut client,
            "model.list",
            location_scope("/project"),
            v5::ModelListRequest {
                additions: None,
                query: query("/project", None),
            },
        )
        .await;
        let info = &models.data.items[0];
        assert_eq!(units(&info.model_id), "api-code");
        assert_eq!(units(&info.name), "Code");
        assert_eq!(info.time.released, 12.0);
        assert_eq!(info.limit.input, Some(4000));
        assert_eq!(info.variants.items.len(), 1);
        assert_eq!(info.capabilities.input.items.len(), 2);
        assert_eq!(info.cost.items[0].tier.as_ref().unwrap().size, 100);
        assert_eq!(info.cost.items[0].cache.read, 0.1);
        assert_eq!(info.daybreak.as_ref().unwrap().items, [1]);
        assert_eq!(info.api, Some(1));
        assert_eq!(info.headers.as_ref().unwrap().entries.len(), 1);
        let other: v5::ModelListResult = ask(
            &mut client,
            "model.list",
            location_scope("/project/team"),
            v5::ModelListRequest {
                additions: None,
                query: query("/project/team", None),
            },
        )
        .await;
        assert_eq!(units(&other.data.items[0].name), "Other location");
        let _: v5::InvalidRequestError = refuse(
            &mut client,
            "model.list",
            location_scope("/project"),
            v5::ModelListRequest {
                additions: None,
                query: query("/project/team", None),
            },
        )
        .await;
        let selected: v5::ModelDefaultResult = ask(
            &mut client,
            "model.default",
            location_scope("/project"),
            v5::ModelDefaultRequest {
                query: query("/project", None),
            },
        )
        .await;
        let v5::model_default_result_data::Kind::Value1(selected) = selected.data.kind.unwrap()
        else {
            panic!("expected default")
        };
        assert_eq!(units(&selected.selection.provider_id), "fixture");
        assert_eq!(units(&selected.selection.id), "code");
        assert_eq!(selected.variants.items, info.variants.items);
        assert_eq!(selected.limit.context, info.limit.context);
        assert_eq!(selected.status, info.status);
        drop(client);
        server.shutdown().await.unwrap();
    })
    .await;
}

fn openai_picker_catalog() -> Catalog {
    let model = |id: &str, model_id: &str, family: &str, released: u64, body: &str| {
        ycoding_core::ycoding_schema::model::Info::decode(&parse_json(&format!(r#"{{"id":"{id}","modelID":"{model_id}","providerID":"openai","family":"{family}","name":"{id}","package":"@ycoding-ai/ai/providers/openai","body":{body},"capabilities":{{"tools":true,"input":["text"],"output":["text"]}},"variants":[],"time":{{"released":{released}}},"cost":[],"status":"active","enabled":true,"limit":{{"context":4096,"output":96}}}}"#)).unwrap()).unwrap()
    };
    let mut catalog = base_catalog();
    catalog.providers[0].provider.id = provider::Id("openai".into());
    catalog.providers[0].provider.integration_id = None;
    catalog.providers[0].models = vec![
        model(
            "gpt-6.2-sol-healthcare",
            "gpt-6.2-sol-healthcare",
            "gpt-sol",
            20,
            "{}",
        ),
        model(
            "gpt-6.2-sol-healthcare-fast",
            "gpt-6.2-sol-healthcare",
            "gpt-sol",
            20,
            r#"{"service_tier":"priority"}"#,
        ),
        model("gpt-5.5-pro", "gpt-5.5-pro", "gpt-pro", 19, "{}"),
        model(
            "text-embedding-3-large",
            "text-embedding-3-large",
            "text-embedding",
            18,
            "{}",
        ),
        model("sol", "sol", "gpt-sol", 12, "{}"),
        model(
            "sol-fast",
            "sol",
            "gpt-sol",
            12,
            r#"{"service_tier":"priority"}"#,
        ),
        model(
            "sol-ultrafast",
            "sol",
            "gpt-sol",
            12,
            r#"{"service_tier":"ultrafast"}"#,
        ),
        model(
            "sol-flex",
            "sol",
            "gpt-sol",
            12,
            r#"{"service_tier":"flex"}"#,
        ),
        model(
            "sol-pro",
            "sol",
            "gpt-sol",
            12,
            r#"{"reasoning":{"mode":"pro"}}"#,
        ),
        model("terra", "terra", "gpt-terra", 11, "{}"),
        model("terra", "terra", "gpt-terra", 11, "{}"),
    ];
    catalog
}

#[compio::test]
async fn local_model_list_groups_typed_speeds_without_changing_route_ids() {
    bounded(async {
        let mut catalog = openai_picker_catalog();
        let provider = provider::Info::decode(
            &parse_json(r#"{"id":"anthropic","name":"Anthropic","package":"@ai-sdk/anthropic"}"#)
                .unwrap(),
        )
        .unwrap();
        let mut base = catalog.providers[0].models[4].clone();
        base.provider_id = provider.id.clone();
        base.package = Some(provider.package.clone());
        base.id = "claude-code".into();
        base.model_id = base.id.clone();
        let mut fast = base.clone();
        fast.id = "claude-accelerated".into();
        fast.body =
            Some(provider::Settings::decode(&parse_json(r#"{"speed":"fast"}"#).unwrap()).unwrap());
        catalog.providers.push(ProviderRecord {
            provider,
            models: vec![base, fast],
            environment: vec![],
        });
        let server = start(
            settings(fixture(catalog, task(Ok(()))), None),
            standard().unwrap(),
        )
        .await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let listed: v5::ModelListResult = ask(
            &mut client,
            "model.list",
            location_scope("/project"),
            v5::ModelListRequest {
                additions: None,
                query: query("/project", None),
            },
        )
        .await;
        let mut ids = listed
            .data
            .items
            .iter()
            .map(|model| units(&model.id))
            .collect::<Vec<_>>();
        ids.sort();
        assert_eq!(
            ids,
            [
                "claude-accelerated",
                "claude-code",
                "sol",
                "sol-fast",
                "sol-ultrafast",
                "terra"
            ]
        );
        let mut speeds = listed
            .data
            .items
            .iter()
            .filter_map(|model| {
                model.speed.as_ref().map(|speed| {
                    (
                        units(&model.id),
                        units(&model.model_id),
                        units(&speed.base),
                        speed.tier,
                    )
                })
            })
            .collect::<Vec<_>>();
        speeds.sort();
        assert_eq!(
            speeds,
            [
                (
                    "claude-accelerated".to_owned(),
                    "claude-code".to_owned(),
                    "claude-code".to_owned(),
                    1
                ),
                ("sol-fast".to_owned(), "sol".to_owned(), "sol".to_owned(), 1),
                (
                    "sol-ultrafast".to_owned(),
                    "sol".to_owned(),
                    "sol".to_owned(),
                    2
                )
            ]
        );
        let default: v5::ModelDefaultResult = ask(
            &mut client,
            "model.default",
            location_scope("/project"),
            v5::ModelDefaultRequest {
                query: query("/project", None),
            },
        )
        .await;
        let Some(v5::model_default_result_data::Kind::Value1(selected)) = default.data.kind else {
            panic!("implicit default must select a standard OpenAI base model");
        };
        assert_eq!(units(&selected.model_id), "sol");
        drop(client);
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn model_default_preserves_configured_specialty_selection() {
    bounded(async {
        let mut catalog = openai_picker_catalog();
        catalog.set_default(Some(ycoding_core::ycoding_schema::model::Ref {
            provider_id: provider::Id("openai".into()),
            id: "gpt-6.2-sol-healthcare".into(),
            variant: None,
            profile: None,
        }));
        let server = start(
            settings(fixture(catalog, task(Ok(()))), None),
            standard().unwrap(),
        )
        .await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let default: v5::ModelDefaultResult = ask(
            &mut client,
            "model.default",
            location_scope("/project"),
            v5::ModelDefaultRequest {
                query: query("/project", None),
            },
        )
        .await;
        let Some(v5::model_default_result_data::Kind::Value1(selected)) = default.data.kind else {
            panic!("configured specialty default must stay intact");
        };
        assert_eq!(units(&selected.provider_id), "openai");
        assert_eq!(units(&selected.model_id), "gpt-6.2-sol-healthcare");
        drop(client);
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn integrations_include_unconnected_but_exclude_disabled_and_denied_and_refresh_reloads_once()
{
    bounded(async {
        let refreshed = Arc::new(AtomicUsize::new(0));
        let counter = refreshed.clone();
        let refresh: CatalogTask = Arc::new(move || { counter.fetch_add(1, Ordering::SeqCst); Box::pin(async { Ok(()) }) });
        let mut catalog = base_catalog();
        catalog.configure(&[parse_json(r#"{"providers":{
            "unconnected":{"package":"aisdk:@ai-sdk/openai-compatible","settings":{"baseURL":"http://localhost:1234/v1"}},
            "disabled":{"package":"aisdk:@ai-sdk/openai-compatible","settings":{"baseURL":"http://localhost:1234/v1"}},
            "denied":{"package":"aisdk:@ai-sdk/openai-compatible","settings":{"baseURL":"http://localhost:1234/v1"}}
        }}"#).unwrap()]).unwrap();
        catalog.set_denied(provider::Id("denied".into()), true);
        let disabled = catalog.providers.iter_mut().find(|record| record.provider.id.0.as_str() == Some("disabled")).unwrap();
        disabled.provider.disabled = Some(true);
        let server = start(settings(fixture(catalog, refresh), None), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let mappings: v5::ProviderIntegrationsResult = ask(&mut client, "provider.integrations", location_scope("/project"), v5::ProviderIntegrationsRequest { query: query("/project", None) }).await;
        assert_eq!(mappings.data.items.iter().map(|mapping| units(&mapping.provider_id)).collect::<Vec<_>>(), ["openai", "anthropic", "openrouter", "grok", "fixture", "unconnected"]);
        let _: v5::ProviderRefreshResult = ask(&mut client, "provider.refresh", location_scope("/project"), v5::ProviderRefreshRequest { query: query("/project", None) }).await;
        assert_eq!(refreshed.load(Ordering::SeqCst), 1);
        drop(client); server.shutdown().await.unwrap();
        let server = start(settings(fixture(base_catalog(), task(Err("private-error".into()))), None), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let failed: v5::ServiceUnavailableError = refuse(&mut client, "provider.refresh", location_scope("/project"), v5::ProviderRefreshRequest { query: query("/project", None) }).await;
        assert_eq!(units(&failed.message), "Catalog refresh failed");
        drop(client); server.shutdown().await.unwrap();
    }).await;
}

#[compio::test]
async fn agents_commands_references_skills_diagnostics_and_plugins_use_location_services() {
    bounded(async {
        let mut settings = settings(fixture(base_catalog(), task(Ok(()))), None);
        let resolver = &mut settings.core.as_mut().unwrap().configuration;
        let read = resolver.take().unwrap();
        let reactor_reads = Arc::new(AtomicUsize::new(0));
        let observed = reactor_reads.clone();
        *resolver = Some(Arc::new(move |location| {
            if compio::runtime::Runtime::try_current().is_some() {
                observed.fetch_add(1, Ordering::Relaxed);
            }
            read(location)
        }));
        let server = start(settings, standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let agents: v5::AgentListResult = ask(
            &mut client,
            "agent.list",
            location_scope("/project"),
            v5::AgentListRequest {
                query: query("/project", None),
            },
        )
        .await;
        assert_eq!(agents.data.items.len(), 17);
        assert!(
            agents
                .data
                .items
                .iter()
                .any(|agent| units(&agent.id) == "auto" && agent.hidden)
        );
        let decision = agents
            .data
            .items
            .iter()
            .find(|agent| units(&agent.id) == "decision")
            .unwrap();
        assert!(decision.hidden, "decision is hidden");
        let denied = decision.permissions.items.last().unwrap();
        assert_eq!(
            (units(&denied.action), units(&denied.resource)),
            ("*".to_owned(), "*".to_owned())
        );
        for retired in ["yolo-permission", "yolo-guardrail", "yolo-answer"] {
            assert!(
                agents
                    .data
                    .items
                    .iter()
                    .all(|agent| units(&agent.id) != retired),
                "{retired} is not listed"
            );
        }
        assert_eq!(units(&agents.data.items[0].id), "yangi");
        let god = agents
            .data
            .items
            .iter()
            .find(|agent| units(&agent.id) == "god")
            .unwrap();
        assert_eq!(units(&god.name), "God");
        assert_eq!(god.mode, 2);
        assert!(units(god.system.as_ref().unwrap()).contains("You are god, the orchestrator"));
        assert_eq!(god.permissions.items.len(), 20);
        for action in ["browser_script", "sandbox_escalation"] {
            let rule = god
                .permissions
                .items
                .iter()
                .find(|rule| units(&rule.action) == action)
                .unwrap_or_else(|| panic!("{action} rule is present"));
            assert_eq!(units(&rule.resource), "*");
            assert_eq!(rule.effect, v5::PermissionEffect::Ask as i32);
        }
        let commands: v5::CommandListResult = ask(
            &mut client,
            "command.list",
            location_scope("/project"),
            v5::CommandListRequest {
                query: query("/project", None),
            },
        )
        .await;
        let command = &commands.data.items[0];
        assert_eq!(units(&command.template), "project");
        assert_eq!(command.subtask, Some(true));
        assert_eq!(
            units(command.model.as_ref().unwrap().profile.as_ref().unwrap()),
            "Work"
        );
        assert_eq!(
            units(command.model.as_ref().unwrap().variant.as_ref().unwrap()),
            "high"
        );
        assert_eq!(command.locations.as_ref().unwrap().items.len(), 2);
        let references: v5::ReferenceListResult = ask(
            &mut client,
            "reference.list",
            location_scope("/project"),
            v5::ReferenceListRequest {
                query: query("/project", None),
            },
        )
        .await;
        assert_eq!(references.data.items.len(), 2);
        assert_eq!(units(&references.data.items[0].path), "/project/guide");
        assert_eq!(
            units(references.data.items[0].description.as_ref().unwrap()),
            "project"
        );
        assert_eq!(references.data.items[0].hidden, Some(true));
        assert!(matches!(
            references.data.items[1].source.kind,
            Some(v5::reference_source::Kind::Value2(_))
        ));
        let skills: v5::SkillListResult = ask(
            &mut client,
            "skill.list",
            location_scope("/project"),
            v5::SkillListRequest {
                query: query("/project", None),
            },
        )
        .await;
        assert_eq!(skills.data.items.len(), 4);
        let repeated: v5::SkillListResult = ask(
            &mut client,
            "skill.list",
            location_scope("/project"),
            v5::SkillListRequest {
                query: query("/project", None),
            },
        )
        .await;
        assert_eq!(repeated.data, skills.data);
        assert_eq!(
            skills
                .data
                .items
                .iter()
                .map(|skill| (units(&skill.id), skill.scope))
                .collect::<Vec<_>>(),
            [
                (
                    "first".into(),
                    Some(v5::ConfigurationScope::ConfigurationscopeProject as i32)
                ),
                (
                    "second".into(),
                    Some(v5::ConfigurationScope::ConfigurationscopeProject as i32)
                ),
                (
                    "global".into(),
                    Some(v5::ConfigurationScope::ConfigurationscopeGlobal as i32)
                ),
                ("builtin".into(), None),
            ]
        );
        assert_eq!(units(&skills.data.items[0].content), "user");
        assert_eq!(skills.data.items[0].slash, Some(true));
        assert_eq!(skills.data.items[0].autoinvoke, Some(false));
        assert_eq!(
            units(
                &skills.data.items[0]
                    .conflicts
                    .as_ref()
                    .unwrap()
                    .instructions
                    .items[0]
            ),
            "core/instructions"
        );
        let diagnostics: v5::ConfigDiagnosticsResult = ask(
            &mut client,
            "config.diagnostics",
            location_scope("/project"),
            v5::ConfigDiagnosticsRequest {
                query: query("/project", None),
            },
        )
        .await;
        assert_eq!(reactor_reads.load(Ordering::Relaxed), 0);
        assert_eq!(diagnostics.data.items[0].reason, 2);
        assert_eq!(diagnostics.data.items[0].fail_closed, Some(true));
        assert_eq!(
            units(diagnostics.data.items[0].json_path.as_ref().unwrap()),
            "$.permissions[0]"
        );
        let plugins: v5::PluginListResult = ask(
            &mut client,
            "plugin.list",
            location_scope("/project"),
            v5::PluginListRequest {
                query: query("/project", None),
            },
        )
        .await;
        assert_eq!(
            plugins
                .data
                .items
                .iter()
                .map(|plugin| units(&plugin.id))
                .collect::<Vec<_>>(),
            ["ycoding.agent", "trusted-process"]
        );
        drop(client);
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn model_profiles_defaults_and_unavailable_preferences_preserve_canonical_identity() {
    bounded(async {
        let work = world()
            .core
            .credentials
            .create(
                "catalog-work".into(),
                "fixture-auth".into(),
                Some("Work".into()),
                Secret::new(
                    credential::Value::Key(credential::Key {
                        key: "synthetic-work".into(),
                        metadata: None,
                    })
                    .encode(),
                )
                .unwrap(),
                1,
            )
            .await
            .unwrap();
        let mut catalog = base_catalog();
        let personal = world()
            .core
            .credentials
            .create(
                "catalog-personal".into(),
                "fixture-auth".into(),
                Some("Personal".into()),
                Secret::new(
                    credential::Value::Key(credential::Key {
                        key: "synthetic-personal".into(),
                        metadata: None,
                    })
                    .encode(),
                )
                .unwrap(),
                2,
            )
            .await
            .unwrap();
        catalog.account_update(
            &work,
            provider::Id("fixture".into()),
            catalog.providers[0].models.clone(),
        );
        let mut personal_models = catalog.providers[0].models.clone();
        personal_models[0].limit.context =
            ycoding_core::ycoding_schema::schema::Int::new(200_000).unwrap();
        catalog.account_update(&personal, provider::Id("fixture".into()), personal_models);
        catalog.set_default(Some(ycoding_core::ycoding_schema::model::Ref {
            provider_id: provider::Id("fixture".into()),
            id: "code".into(),
            profile: Some(ProfileName("Work".into())),
            variant: Some("high".into()),
        }));
        let mut unavailable = base_catalog();
        unavailable.set_default(Some(ycoding_core::ycoding_schema::model::Ref {
            provider_id: provider::Id("fixture".into()),
            id: "code".into(),
            profile: Some(ProfileName("Missing".into())),
            variant: Some("high".into()),
        }));
        let server = start(
            settings(
                fixture(catalog, task(Ok(()))),
                Some(fixture(unavailable, task(Ok(())))),
            ),
            standard().unwrap(),
        )
        .await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let limits: v5::ModelProfileLimitsResult = ask(
            &mut client,
            "model.profileLimits",
            location_scope("/project"),
            v5::ModelProfileLimitsRequest {
                query: query("/project", None),
            },
        )
        .await;
        assert_eq!(
            limits
                .data
                .items
                .iter()
                .find(|p| units(&p.profile) == "Work")
                .unwrap()
                .context,
            Some(4096)
        );
        assert_eq!(
            limits
                .data
                .items
                .iter()
                .find(|p| units(&p.profile) == "Personal")
                .unwrap()
                .context,
            Some(200_000)
        );
        let defaults: v5::ModelDefaultResult = ask(
            &mut client,
            "model.default",
            location_scope("/project"),
            v5::ModelDefaultRequest {
                query: query("/project", None),
            },
        )
        .await;
        let v5::model_default_result_data::Kind::Value1(defaults) = defaults.data.kind.unwrap()
        else {
            panic!("expected profile default")
        };
        assert_eq!(units(defaults.selection.profile.as_ref().unwrap()), "Work");
        assert_eq!(units(defaults.selection.variant.as_ref().unwrap()), "high");
        assert_eq!(units(&defaults.selection.id), "code");
        let profile = &defaults.profiles.unwrap().items[0];
        assert_eq!(units(&profile.name), "Work");
        assert_eq!(
            profile
                .variants
                .as_ref()
                .unwrap()
                .items
                .iter()
                .map(units)
                .collect::<Vec<_>>(),
            ["high"]
        );
        let unavailable: v5::ModelDefaultResult = ask(
            &mut client,
            "model.default",
            location_scope("/project/team"),
            v5::ModelDefaultRequest {
                query: query("/project/team", None),
            },
        )
        .await;
        assert!(matches!(
            unavailable.data.kind,
            Some(v5::model_default_result_data::Kind::None(_))
        ));
        drop(client);
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn missing_catalogs_and_failed_initialization_answer_declared_failures() {
    bounded(async {
        let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let payload = rejected(
            client
                .call(
                    "agent.list",
                    location_scope("/project"),
                    v5::AgentListRequest {
                        query: query("/project", None),
                    }
                    .encode_to_vec(),
                )
                .await,
        );
        assert!(
            operation("agent.list")
                .error_types
                .contains(&payload.type_name)
        );
        drop(client);
        server.shutdown().await.unwrap();
        let mut catalogs = fixture(base_catalog(), task(Ok(())));
        catalogs.ready = task(Err("private-error".into()));
        let server = start(settings(catalogs, None), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let failed: v5::ServiceUnavailableError = refuse(
            &mut client,
            "model.default",
            location_scope("/project"),
            v5::ModelDefaultRequest {
                query: query("/project", None),
            },
        )
        .await;
        assert_eq!(units(failed.service.as_ref().unwrap()), "model.catalog");
        assert_eq!(units(&failed.message), "Catalog initialization failed");
        let mappings: v5::ServiceUnavailableError = refuse(
            &mut client,
            "provider.integrations",
            location_scope("/project"),
            v5::ProviderIntegrationsRequest {
                query: query("/project", None),
            },
        )
        .await;
        assert_eq!(
            units(mappings.service.as_ref().unwrap()),
            "provider.integrations"
        );
        drop(client);
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn refresh_publishes_a_shared_catalog_snapshot_without_blocking_reads() {
    bounded(async {
        let state = Arc::new(Mutex::new(fixture(base_catalog(), task(Ok(())))));
        let entered = Arc::new(maitake_sync::WaitQueue::new());
        let release = Arc::new(maitake_sync::WaitQueue::new());
        let changed = Arc::downgrade(&state);
        let started = entered.clone();
        let released = release.clone();
        state.lock().unwrap().refresh = Arc::new(move || {
            let changed = changed.clone();
            let started = started.clone();
            let released = released.clone();
            Box::pin(async move {
                started.wake();
                let _ = released.wait().await;
                let changed = changed.upgrade().ok_or("Location closed".to_owned())?;
                let mut current = changed.lock().unwrap();
                let mut catalog = base_catalog();
                catalog.providers[0].models[0].name = "Refreshed model".into();
                let models = Arc::new(model::Resolver::new(catalog));
                current.generate = Arc::new(generate::Service {
                    models: models.clone(),
                    credentials: current.generate.credentials.clone(),
                    integrations: current.generate.integrations.clone(),
                    executor: current.generate.executor.clone(),
                });
                current.models = models;
                Ok(())
            })
        });
        let mut settings = services(LocalAuth::disabled(), true);
        let supplied = state.clone();
        settings.core.as_mut().unwrap().catalogs =
            Some(Arc::new(move |_| Ok(supplied.lock().unwrap().clone())));
        let server = start(settings, standard().unwrap()).await;
        let mut refresh_client = Client::open(server.address(), &[]).await.unwrap();
        let mut reader = Client::open(server.address(), &[]).await.unwrap();
        let refresh = async move {
            let _: v5::ProviderRefreshResult = ask(
                &mut refresh_client,
                "provider.refresh",
                location_scope("/project"),
                v5::ProviderRefreshRequest {
                    query: query("/project", None),
                },
            )
            .await;
            drop(refresh_client);
        };
        let read = async {
            let _ = entered.wait().await;
            let old: v5::ModelListResult = ask(
                &mut reader,
                "model.list",
                location_scope("/project"),
                v5::ModelListRequest {
                    additions: None,
                    query: query("/project", None),
                },
            )
            .await;
            assert_eq!(units(&old.data.items[0].name), "Code");
            release.wake();
        };
        futures_util::join!(refresh, read);
        let fresh: v5::ModelListResult = ask(
            &mut reader,
            "model.list",
            location_scope("/project"),
            v5::ModelListRequest {
                additions: None,
                query: query("/project", None),
            },
        )
        .await;
        assert_eq!(units(&fresh.data.items[0].name), "Refreshed model");
        let selected: v5::ModelDefaultResult = ask(
            &mut reader,
            "model.default",
            location_scope("/project"),
            v5::ModelDefaultRequest {
                query: query("/project", None),
            },
        )
        .await;
        let v5::model_default_result_data::Kind::Value1(selected) = selected.data.kind.unwrap()
        else {
            panic!()
        };
        assert_eq!(units(&selected.name), "Refreshed model");
        {
            let current = state.lock().unwrap();
            assert!(Arc::ptr_eq(&current.models, &current.generate.models));
        }
        drop(reader);
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn initialization_has_a_bounded_typed_timeout_and_catalog_identity_is_enforced() {
    bounded(async {
        let mut catalogs = fixture(base_catalog(), task(Ok(())));
        catalogs.ready = Arc::new(|| Box::pin(std::future::pending()));
        let server = start(settings(catalogs, None), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let failed: v5::ServiceUnavailableError = refuse(
            &mut client,
            "model.default",
            location_scope("/project"),
            v5::ModelDefaultRequest {
                query: query("/project", None),
            },
        )
        .await;
        assert_eq!(
            units(&failed.message),
            "Model catalog initialization timed out"
        );
        let _: v5::ModelListResult = ask(
            &mut client,
            "model.list",
            location_scope("/project"),
            v5::ModelListRequest {
                additions: None,
                query: query("/project", None),
            },
        )
        .await;
        drop(client);
        server.shutdown().await.unwrap();
        let mut catalogs = fixture(base_catalog(), task(Ok(())));
        catalogs.models = Arc::new(model::Resolver::new(base_catalog()));
        let server = start(settings(catalogs, None), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let failed: v5::ServiceUnavailableError = refuse(
            &mut client,
            "model.list",
            location_scope("/project"),
            v5::ModelListRequest {
                additions: None,
                query: query("/project", None),
            },
        )
        .await;
        assert_eq!(
            units(&failed.message),
            "Location catalog and generation model services disagree"
        );
        drop(client);
        server.shutdown().await.unwrap();
    })
    .await;
}

async fn http(response: &str) -> (String, ycoding_core::exec::TaskHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let response = response.to_owned();
    let task = ycoding_core::exec::spawn_local(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut data = Vec::new();
        let mut buffer = Vec::with_capacity(4096);
        let body = loop {
            buffer.clear();
            let BufResult(count, next) = socket.read(buffer).await;
            buffer = next;
            let count = count.unwrap();
            assert!(count > 0 && data.len() < 1024 * 1024);
            data.extend_from_slice(&buffer[..count]);
            let Some(end) = data.windows(4).position(|window| window == b"\r\n\r\n") else {
                continue;
            };
            let headers = String::from_utf8_lossy(&data[..end]);
            let length = headers
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length: ")
                        .map(|length| length.parse::<usize>().unwrap())
                })
                .unwrap();
            if data.len() < end + 4 + length {
                continue;
            }
            break String::from_utf8(data[end + 4..end + 4 + length].to_vec()).unwrap();
        };
        socket.write_all(response).await.0.unwrap();
        socket.shutdown().await.unwrap();
        body
    });
    (url, task)
}

#[compio::test]
async fn stateless_generation_reaches_real_provider_adapter_and_returns_typed_text_or_safe_errors()
{
    bounded(async {
        let sse = "data: {\"id\":\"fixture\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"generated answer\"},\"finish_reason\":null}]}\n\ndata: {\"id\":\"fixture\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
        let (url, provider) = http(&format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}", sse.len())).await;
        let mut catalog = base_catalog();
        catalog.configure(&[parse_json(&format!(r#"{{"providers":{{"fixture":{{"settings":{{"baseURL":"{url}"}}}}}}}}"#)).unwrap()]).unwrap();
        let server = start(settings(fixture(catalog, task(Ok(()))), None), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let request = v5::GenerateTextRequest { query: query("/project", None), payload: v5::GenerateTextRequestPayload { prompt: text("Explain the boundary"), model: Some(v5::ModelRef { provider_id: text("fixture"), id: text("code"), profile: None, variant: Some(text("high")) }) } };
        let generated: v5::GenerateTextResult = ask(&mut client, "generate.text", location_scope("/project"), request.clone()).await;
        assert_eq!(units(&generated.data.data.text), "generated answer");
        let body = parse_json(&provider.await.unwrap()).unwrap();
        let JsonValue::Object(body) = body else { panic!() };
        assert_eq!(body.get(&"model".into()), Some(&JsonValue::String("api-code".into())));
        assert_eq!(body.get(&"service_tier".into()), Some(&JsonValue::String("priority".into())));
        assert_eq!(body.get(&"messages".into()), Some(&parse_json(r#"[{"role":"user","content":"Explain the boundary"}]"#).unwrap()));
        let mut missing = request;
        missing.payload.model.as_mut().unwrap().profile = Some(text("Unavailable"));
        let failed: v5::InvalidRequestError = refuse(&mut client, "generate.text", location_scope("/project"), missing).await;
        assert_eq!(units(&failed.message), "Profile unavailable for fixture: Unavailable");
        drop(client); server.shutdown().await.unwrap();
        let error = "private-header synthetic-secret internal-identity account@example.test";
        let (url, provider) = http(&format!("HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-Private: synthetic-secret\r\nConnection: close\r\n\r\n{error}", error.len())).await;
        let mut catalog = base_catalog();
        catalog.configure(&[parse_json(&format!(r#"{{"providers":{{"fixture":{{"settings":{{"baseURL":"{url}"}}}}}}}}"#)).unwrap()]).unwrap();
        let server = start(settings(fixture(catalog, task(Ok(()))), None), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let failed: v5::ServiceUnavailableError = refuse(&mut client, "generate.text", location_scope("/project"), v5::GenerateTextRequest { query: query("/project", None), payload: v5::GenerateTextRequestPayload { prompt: text("p"), model: None } }).await;
        assert_eq!(units(&failed.message), "Text generation failed");
        assert_eq!(units(failed.service.as_ref().unwrap()), "fixture");
        provider.await.unwrap();
        drop(client); server.shutdown().await.unwrap();
    }).await;
}

#[compio::test]
async fn skill_and_plugin_lists_expose_typed_metadata_sanitize_non_logical_names_and_reflect_updates()
 {
    use ycoding_core::ycoding_schema::skill::SourceKind;

    bounded(async {
        let mut catalogs = fixture(base_catalog(), task(Ok(())));
        {
            let mut skills = catalogs.skills.lock().await;
            let mut extra = ycoding_core::ycoding_schema::skill::Info::decode(
                &parse_json(
                    r#"{"id":"extra-dir","name":"Extra","slash":false,"autoinvoke":true,"location":"/opt/extra-skills/extra/SKILL.md","content":"extra"}"#,
                )
                .unwrap(),
            )
            .unwrap();
            extra.source = None;
            skills.source(Source::Embedded(
                ycoding_core::ycoding_schema::skill::EmbeddedSource { skill: extra },
            ));
            let mut pulled = ycoding_core::ycoding_schema::skill::Info::decode(
                &parse_json(
                    r#"{"id":"remote-url","name":"Remote","slash":true,"autoinvoke":false,"location":"/cache/skills/remote-url/SKILL.md","content":"url"}"#,
                )
                .unwrap(),
            )
            .unwrap();
            pulled.source = Some(SourceKind::Url);
            skills.source(Source::Embedded(
                ycoding_core::ycoding_schema::skill::EmbeddedSource { skill: pulled },
            ));
        }
        catalogs.plugins = vec![
            plugin::Info {
                id: "ycoding.tool.read".into(),
                kind: Some(plugin::Kind::Builtin),
                tools: Some(vec!["read".into()]),
            },
            plugin::Info {
                id: "ycoding.agent".into(),
                kind: Some(plugin::Kind::Builtin),
                tools: Some(vec![]),
            },
            plugin::Info {
                id: "company.policy".into(),
                kind: Some(plugin::Kind::Extension),
                tools: Some(vec![
                    "company_lookup".into(),
                    "/usr/bin/secret".into(),
                    "bad tool".into(),
                    "company_lookup".into(),
                ]),
            },
            plugin::Info {
                id: "ext.pending".into(),
                kind: Some(plugin::Kind::Extension),
                tools: None,
            },
            plugin::Info {
                id: "legacy.unreported".into(),
                kind: None,
                tools: None,
            },
            plugin::Info {
                id: "/Users/alice/secret.bin".into(),
                kind: Some(plugin::Kind::Extension),
                tools: Some(vec!["secret_tool".into()]),
            },
            plugin::Info {
                id: "./probe.mjs".into(),
                kind: Some(plugin::Kind::Extension),
                tools: Some(vec![]),
            },
            plugin::Info {
                id: "https://user:pass@host/p?token=secret".into(),
                kind: Some(plugin::Kind::Extension),
                tools: Some(vec![]),
            },
        ];
        let server = start(settings(catalogs, None), standard().unwrap()).await;
        let mut client = Client::open(server.address(), &[]).await.unwrap();

        let skills: v5::SkillListResult = ask(
            &mut client,
            "skill.list",
            location_scope("/project"),
            v5::SkillListRequest {
                query: query("/project", None),
            },
        )
        .await;
        let skill_meta = skills
            .data
            .items
            .iter()
            .map(|item| (units(&item.id), (item.scope, item.source, item.autoinvoke)))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(
            skill_meta.get("first"),
            Some(&(
                Some(v5::ConfigurationScope::ConfigurationscopeProject as i32),
                Some(v5::SkillSource::Project as i32),
                Some(false),
            ))
        );
        assert_eq!(
            skill_meta.get("global"),
            Some(&(
                Some(v5::ConfigurationScope::ConfigurationscopeGlobal as i32),
                Some(v5::SkillSource::Global as i32),
                Some(false),
            ))
        );
        assert_eq!(
            skill_meta.get("builtin"),
            Some(&(
                None,
                Some(v5::SkillSource::Builtin as i32),
                Some(false),
            ))
        );
        assert_eq!(
            skill_meta.get("extra-dir"),
            Some(&(
                None,
                Some(v5::SkillSource::Directory as i32),
                Some(true),
            ))
        );
        assert_eq!(
            skill_meta.get("remote-url"),
            Some(&(
                None,
                Some(v5::SkillSource::Url as i32),
                Some(false),
            ))
        );

        let plugins: v5::PluginListResult = ask(
            &mut client,
            "plugin.list",
            location_scope("/project"),
            v5::PluginListRequest {
                query: query("/project", None),
            },
        )
        .await;
        let projected = plugins
            .data
            .items
            .iter()
            .map(|item| {
                (
                    units(&item.id),
                    item.kind,
                    item.tools
                        .as_ref()
                        .map(|list| list.items.iter().map(units).collect::<Vec<_>>()),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            projected,
            vec![
                (
                    "ycoding.tool.read".into(),
                    Some(v5::PluginKind::Builtin as i32),
                    Some(vec!["read".into()]),
                ),
                (
                    "ycoding.agent".into(),
                    Some(v5::PluginKind::Builtin as i32),
                    Some(vec![]),
                ),
                (
                    "company.policy".into(),
                    Some(v5::PluginKind::Extension as i32),
                    Some(vec!["company_lookup".into()]),
                ),
                (
                    "ext.pending".into(),
                    Some(v5::PluginKind::Extension as i32),
                    None,
                ),
                ("legacy.unreported".into(), None, None),
            ]
        );
        drop(client);
        server.shutdown().await.unwrap();
    })
    .await;
}
