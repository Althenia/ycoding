use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use ycoding_ai::{
    auth::Secret,
    cache::{Hint, Policy},
    claude_code::{self, Account, Credentials, Resolution, Settings},
    llm::{Message, Request, ToolDefinition},
    route::Executor,
};
use ycoding_core::resources::{
    auth::{Client, claude},
    catalog::models_dev,
    credential,
    model::{self, ClaudeHost, quota},
};
use ycoding_schema::{DomainDecode, DomainEncode, parse_json, provider, stringify_json};

#[path = "session_support/mod.rs"]
mod support;

const A: &str = "11111111-1111-4111-8111-111111111111";
const B: &str = "22222222-2222-4222-8222-222222222222";
const FRESH: i64 = 9_007_199_254_740_990;
const SUCCESS: &str = "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":1}}}\n\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\ndata: {\"type\":\"message_stop\"}\n\n";
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Profiles(PathBuf);
impl Profiles {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "ycoding-claude-route-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&root).unwrap();
        Self(root)
    }
    fn write(&self, source: &str, access: &str, expiry: i64) {
        let directory = claude::profile_directory(&self.0, source).unwrap();
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join(".credentials.json"), serde_json::json!({"claudeAiOauth":{"accessToken":access,"refreshToken":format!("refresh-{access}"),"expiresAt":expiry,"subscriptionType":"max"},"keep":true}).to_string()).unwrap();
    }
    fn store(&self, endpoint: &str) -> claude::Store {
        claude::Store::new(
            claude::Source::new(self.0.clone(), None).unwrap(),
            Client::new(endpoint, "fixture").unwrap(),
        )
    }
}
impl Drop for Profiles {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
fn info(package: &str, base: &str) -> ycoding_schema::model::Info {
    let mut model = models_dev::normalize(
        &parse_json(include_str!(
            "../../../../packages/core/test/plugin/fixtures/models-dev-reasoning.json"
        ))
        .unwrap(),
    )
    .unwrap()[0]
        .models[0]
        .clone();
    model.package = Some(package.into());
    model.provider_id = provider::Id("anthropic".into());
    model.model_id = "claude-opus-5".into();
    model.settings = Some(ycoding_schema::provider::Settings::decode(&parse_json(&serde_json::json!({"apiKey":"claude-code","claudeCodeSource":B,"baseURL":format!("{base}/v1")}).to_string()).unwrap()).unwrap());
    model
}
async fn selected(service: &credential::Service, source: &str, label: &str) -> credential::Info {
    service
        .create(
            label.into(),
            "anthropic".into(),
            Some(label.into()),
            claude::managed_secret(source).unwrap(),
            1,
        )
        .await
        .unwrap()
}
#[cfg(unix)]
#[tokio::test]
async fn cli_preflight_checks_only_the_directory_from_the_stored_credential() {
    use std::os::unix::fs::PermissionsExt;

    let profiles = Profiles::new();
    let root = profiles.0.canonicalize().unwrap();
    let source = claude::Source::new(root.clone(), None).unwrap();
    for id in [A, B] {
        std::fs::create_dir(root.join(id)).unwrap();
    }
    let store = support::store();
    let credentials = credential::Service::new(store.client());
    let selected_a = selected(&credentials, A, "first").await;
    let selected_b = selected(&credentials, B, "second").await;
    let executable = root.join("fixture-claude");
    let reply = serde_json::json!({
        "configDirectory": root.join(A),
        "authMethod": "claude.ai",
        "loggedIn": true,
    });
    std::fs::write(
        &executable,
        format!(
            r#"#!/bin/sh
case "$1" in
  --version) printf '2.1.268 (Claude Code)\n' ;;
  --setting-sources) [ "$#" = 4 ] && [ -z "$2" ] && [ "$3" = auth ] && [ "$4" = status ] || exit 2
        printf '%s\n' '{reply}' ;;
  *) exit 3 ;;
esac
"#
        ),
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        source
            .probe_cli_profile(&selected_a, &executable)
            .await
            .unwrap()
            .version(),
        (2, 1, 268)
    );
    assert!(
        source
            .probe_cli_profile(&selected_b, &executable)
            .await
            .is_err()
    );
    store.shutdown().unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn cli_preflight_accepts_normalized_spelling_only_for_the_same_directory() {
    use std::os::unix::fs::PermissionsExt;

    let profiles = Profiles::new();
    let parent = profiles.0.canonicalize().unwrap();
    let root = parent.join("profile-e\u{301}");
    let normalized = parent.join("profile-é");
    std::fs::create_dir_all(root.join(A)).unwrap();
    let alternate = normalized.join(A);
    let same_directory = alternate.exists();
    if !same_directory {
        std::fs::create_dir_all(&alternate).unwrap();
    }
    let executable = parent.join("fixture-claude");
    let reply = serde_json::json!({
        "configDirectory": alternate,
        "authMethod": "claude.ai",
        "loggedIn": true,
        "apiProvider": "firstParty",
    });
    std::fs::write(
        &executable,
        format!(
            r#"#!/bin/sh
case "$*" in
  '--version') printf '%s\n' '2.1.334 (Claude Code)' ;;
  '--setting-sources  auth status') printf '%s\n' '{reply}' ;;
  *) exit 3 ;;
esac
"#
        ),
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let source = claude::Source::new(root, None).unwrap();
    let store = support::store();
    let credentials = credential::Service::new(store.client());
    let stored = selected(&credentials, A, "Work").await;
    let verified = source.probe_cli_profile(&stored, &executable).await;
    assert_eq!(verified.is_ok(), same_directory, "{verified:?}");
    store.shutdown().unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn cli_enrollment_opens_the_same_named_subscription_as_preflight() {
    use std::os::unix::fs::PermissionsExt;

    let profiles = Profiles::new();
    let root = profiles.0.canonicalize().unwrap();
    let source = claude::Source::new(root.clone(), None).unwrap();
    let executable = root.join("fixture-claude");
    std::fs::write(
        &executable,
        r#"#!/bin/sh
[ "$CLAUDE_CONFIG_DIR" = "$PWD" ] || exit 2
[ -z "${CLAUDE_SECURESTORAGE_CONFIG_DIR+x}${ANTHROPIC_API_KEY+x}" ] || exit 3
owner=${USER:-fixture-os-user}
case "$*" in
  '--setting-sources  auth login --claudeai')
    printf '%s\n' 'Sign in at: https://claude.com/cai/oauth/authorize?fixture=1'
    printf '%s' "$owner" > login-owner ;;
  '--version') printf '%s\n' '2.1.334 (Claude Code)' ;;
  '--setting-sources  auth status')
    if [ -f login-owner ] && [ "$(cat login-owner)" = "$owner" ]; then
      printf '{"configDirectory":"%s","authMethod":"claude.ai","loggedIn":true,"apiProvider":"firstParty"}\n' "$CLAUDE_CONFIG_DIR"
    else
      printf '{"configDirectory":"%s","authMethod":"none","loggedIn":false,"apiProvider":"firstParty"}\n' "$CLAUDE_CONFIG_DIR"
      exit 1
    fi ;;
  *) exit 4 ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let env = BTreeMap::from([
        ("USER".into(), "fixture-launcher-alias".into()),
        (
            "CLAUDE_CONFIG_DIR".into(),
            root.join(B).display().to_string(),
        ),
        ("CLAUDE_SECURESTORAGE_CONFIG_DIR".into(), String::new()),
        ("ANTHROPIC_API_KEY".into(), "fixture-not-an-api-key".into()),
    ]);
    let mut attempt =
        claude::Enrollment::start(source.clone(), &[executable.display().to_string()], &env)
            .await
            .unwrap();
    assert_eq!(attempt.wait().await.unwrap().version(), (2, 1, 334));
    let store = support::store();
    let credentials = credential::Service::new(store.client());
    let stored = selected(&credentials, &attempt.source, "Work").await;
    let verified = source
        .probe_cli_profile(&stored, &executable)
        .await
        .unwrap();
    assert_eq!(verified.version(), (2, 1, 334));
    assert!(!root.join(B).exists());
    store.shutdown().unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn cli_inventory_and_execution_stay_with_the_selected_profile() {
    use std::os::unix::fs::PermissionsExt;
    use ycoding_core::resources::{
        auth::integration::{Event, Registry},
        catalog::{AccountCatalog, Catalog},
        config::{Configuration, LoadOptions, Roots},
        generate,
    };
    use ycoding_schema::{
        connection::{CredentialKind, CredentialStatus, Info},
        integration::Inputs,
        model::{ProfileName, Ref},
    };

    let bun = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .map(|directory| directory.join("bun"))
        .find(|candidate| candidate.is_absolute() && candidate.is_file())
        .expect("Bun is required for the Claude Agent fixture");
    let node = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .map(|directory| directory.join("node"))
        .find(|candidate| candidate.is_absolute() && candidate.is_file())
        .expect("Node.js is required only for the synthetic CLI");
    let profiles = Profiles::new();
    let root = profiles.0.canonicalize().unwrap();
    let cli_script = root.join("cli.mjs");
    std::fs::write(&cli_script, include_str!("fixtures/claude_agent/cli.mjs")).unwrap();
    let executable = root.join("claude");
    std::fs::write(
        &executable,
        format!(
            "#!/bin/sh\nexec \"{}\" \"{}\" \"$@\"\n",
            node.display(),
            cli_script.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let official_sdk = std::env::var_os("YCODING_TEST_OFFICIAL_CLAUDE_AGENT_SDK").is_some();
    let runtime_bun = if official_sdk {
        bun
    } else {
        let bin = root.join("bin");
        std::fs::create_dir(&bin).unwrap();
        let global = root.join("global");
        let sdk = global.join("node_modules/@anthropic-ai/claude-agent-sdk");
        std::fs::create_dir_all(&sdk).unwrap();
        std::fs::write(sdk.join("package.json"), r#"{"name":"@anthropic-ai/claude-agent-sdk","version":"0.3.334","exports":{"./core":{"default":"./sdk.mjs"}}}"#).unwrap();
        std::fs::write(
            sdk.join("sdk.mjs"),
            include_str!("fixtures/claude_agent/sdk.mjs"),
        )
        .unwrap();
        let executable = bin.join("bun");
        std::fs::write(
            &executable,
            format!("#!/bin/sh\nif [ \"$*\" = '--no-env-file pm ls --global @anthropic-ai/claude-agent-sdk' ]; then\n  printf '%s node_modules\\n' \"{}\"\n  exit 0\nfi\nexec \"{}\" \"$@\"\n", global.display(), bun.display()),
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        executable
    };
    let mut env: BTreeMap<String, String> = [
        ("PATH".to_owned(), runtime_bun.parent().unwrap().to_owned()),
        ("YCODING_CLAUDE_EXECUTABLE".to_owned(), executable.clone()),
    ]
    .into_iter()
    .map(|(key, value)| (key, value.into_os_string().into_string().unwrap()))
    .collect();
    env.insert(
        "ANTHROPIC_API_KEY".into(),
        "fixture-conflicting-ambient-key".into(),
    );

    let fixture = Fixture::new(vec![(200, "0", SUCCESS)]).await;
    let accounts = profiles
        .store(&fixture.endpoint)
        .with_cli_environment(&env)
        .await;
    let store = support::store();
    let credentials = credential::Service::new(store.client());
    let api = ycoding_schema::credential::Value::Key(ycoding_schema::credential::Key {
        key: "fixture-api".into(),
        metadata: None,
    });
    let api = credentials
        .create(
            "key".into(),
            "anthropic".into(),
            Some("API".into()),
            ycoding_store::resources::Secret::new(api.encode()).unwrap(),
            1,
        )
        .await
        .unwrap();
    credentials
        .create(
            "other-key".into(),
            "anthropic".into(),
            Some("API alternate".into()),
            ycoding_store::resources::Secret::new(
                parse_json(r#"{"type":"key","key":"fixture-api-alternate"}"#).unwrap(),
            )
            .unwrap(),
            1,
        )
        .await
        .unwrap();
    let accounts_host = host(&store, accounts.clone(), credentials.clone());
    let registry = Registry::prepared(
        credentials.clone(),
        env.clone(),
        Default::default(),
        Some(accounts_host.clone()),
    );
    let snapshot =
        include_str!("../../../../packages/core/test/plugin/fixtures/models-dev-reasoning.json")
            .replace(r#""name": "Anthropic""#, r#""name": "Claude""#);
    let source = parse_json(&snapshot).unwrap();
    let endpoints = Catalog::new(models_dev::normalize(&source).unwrap());
    let implementation = accounts.implementation(vec![executable.display().to_string()], env);
    let _enroll = registry
        .transform(move |draft| {
            draft.register_endpoints(&endpoints);
            draft.oauth(implementation.clone());
        })
        .unwrap();
    let mut events = registry.subscribe();
    let anthropic = ycoding_schema::LosslessString::from("anthropic");
    for (name, code) in [("One", "one#fixture"), ("Two", "two#fixture")] {
        let attempt = registry
            .connect(
                anthropic.clone(),
                "claude-code".into(),
                Inputs(Default::default()),
                Some(name.into()),
                0,
            )
            .await
            .unwrap();
        registry
            .complete(&anthropic, &attempt.attempt_id, Some(code), 1)
            .await
            .unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let event = events.recv().await.unwrap();
                    if event != Event::Updated {
                        break event;
                    }
                }
            })
            .await
            .unwrap(),
            Event::ConnectionUpdated(anthropic.clone())
        );
    }
    let integration = registry.get(&anthropic).unwrap().unwrap();
    assert_eq!(integration.name.as_str(), Some("Anthropic"));
    let saved = credentials.all().unwrap();
    let linked = |name: &str, active: bool| {
        let selected = saved
            .iter()
            .find(|info| info.label().as_str() == Some(name))
            .unwrap();
        assert!(integration.connections.iter().any(|connection| matches!(
            connection,
            Info::Credential(info) if &info.id.0 == selected.id() && info.label == name.into()
                && info.active == active && info.kind == Some(CredentialKind::Oauth)
                && info.status == Some(CredentialStatus::Connected)
        )));
        let secret = selected.secret().domain().unwrap();
        let source = claude::credential_source(&secret).unwrap();
        let directory = claude::profile_directory(&root, source).unwrap();
        assert_eq!(
            std::fs::read_to_string(directory.join("account-label")).unwrap(),
            name.to_ascii_lowercase()
        );
        (selected, directory)
    };
    let (one, first_directory) = linked("One", false);
    let (two, second_directory) = linked("Two", true);
    assert_ne!(first_directory, second_directory);
    for directory in [&first_directory, &second_directory] {
        std::fs::write(
            directory.join(".env"),
            "ANTHROPIC_API_KEY=fixture-dotenv-key\n",
        )
        .unwrap();
        std::fs::write(
            directory.join("bunfig.toml"),
            "preload = [\"./preload.mjs\"]\n",
        )
        .unwrap();
        std::fs::write(
            directory.join("preload.mjs"),
            "throw new Error('profile preload ran');\n",
        )
        .unwrap();
    }
    let provider = provider::Id("anthropic".into());
    let discovery = models_dev::Service::new(models_dev::Options {
        source: "offline".into(),
        cache: root.join("catalog.json"),
        file: None,
        bundled: Some(source),
        fetch: false,
        user_agent: "fixture".into(),
    })
    .unwrap();
    let configuration = Configuration::load(LoadOptions {
        directory: root.clone(),
        roots: Roots::development(&root).unwrap(),
        project: false,
        file: None,
        content: Some(serde_json::json!({
            "providers": { "anthropic": { "settings": { "baseURL": format!("{}/v1", fixture.endpoint) } } }
        }).to_string()),
        env: Default::default(),
    })
    .unwrap();
    let mut inventory = AccountCatalog::new(Default::default(), BTreeMap::new()).unwrap();
    inventory.claude = Some(accounts.clone());
    let catalog = Catalog::compose_current(
        &discovery,
        &configuration,
        &credentials,
        &mut inventory,
        100,
        true,
    )
    .await
    .unwrap()
    .catalog;
    assert_eq!(
        catalog.provider(&provider).unwrap().name.as_str(),
        Some("Anthropic")
    );
    let available = catalog.available(&saved);
    let shared = available
        .iter()
        .filter(|model| model.provider_id == provider && model.id == "fixture".into())
        .collect::<Vec<_>>();
    assert_eq!(shared.len(), 1);
    let routes = |model: &ycoding_schema::model::Info| {
        model
            .profiles
            .as_ref()
            .unwrap()
            .iter()
            .map(|profile| {
                (
                    profile.name.0.clone(),
                    (profile.active, profile.variants.clone().unwrap()),
                )
            })
            .collect::<BTreeMap<_, _>>()
    };
    assert_eq!(
        routes(shared[0]),
        BTreeMap::from([
            ("One".into(), (false, vec!["high".into()])),
            ("Two".into(), (true, vec!["low".into()])),
        ])
    );
    assert!(!shared[0].enabled);
    for (id, profile, active) in [("fixture-one", "One", false), ("fixture-two", "Two", true)] {
        let model = available
            .iter()
            .find(|model| model.provider_id == provider && model.id == id.into())
            .unwrap();
        assert_eq!(
            routes(model),
            BTreeMap::from([(profile.into(), (active, vec![]))])
        );
    }
    let get = |profile: &str, id: &str| {
        catalog.get(
            &provider,
            &id.into(),
            Some(&ProfileName(profile.into())),
            &saved,
        )
    };
    assert!(get("One", "default").is_none());
    assert!(get("Two", "fixture-one").is_none());
    assert!(get("API", "fixture").is_none());
    assert!(get("API", "claude-budget").is_some());
    assert!(get("One", "claude-budget").is_some());
    assert!(get("Two", "claude-budget").is_none());
    let budget = available
        .iter()
        .filter(|model| model.provider_id == provider && model.id == "claude-budget".into())
        .collect::<Vec<_>>();
    assert_eq!(budget.len(), 1);
    assert_eq!(
        get("One", "claude-budget").unwrap().name.as_str(),
        Some("Claude Budget")
    );
    assert_eq!(
        get("One", "sonnet").unwrap().name.as_str(),
        Some("Claude Sonnet 5.5")
    );
    assert_eq!(
        get("One", "haiku").unwrap().name.as_str(),
        Some("Claude Haiku 5.5")
    );
    let budget_profiles = routes(budget[0]);
    assert_eq!(
        budget_profiles[&ycoding_schema::LosslessString::from("One")].1,
        vec![ycoding_schema::model::VariantId::from("high")]
    );
    assert!(budget_profiles.contains_key(&ycoding_schema::LosslessString::from("API")));
    assert!(budget_profiles.contains_key(&ycoding_schema::LosslessString::from("API alternate")));
    assert!(!available.iter().any(|model| model.id == "budget".into()));
    assert!(!first_directory.join("prompt").exists());
    assert!(!second_directory.join("prompt").exists());
    std::fs::write(second_directory.join("signed-out"), "").unwrap();
    let partial = Catalog::compose_current(
        &discovery,
        &configuration,
        &credentials,
        &mut inventory,
        101,
        true,
    )
    .await
    .unwrap();
    assert!(partial.diagnostics.is_empty());
    let partial = partial.catalog.available(&saved);
    let shared = partial
        .iter()
        .find(|model| model.provider_id == provider && model.id == "fixture".into())
        .unwrap();
    assert_eq!(
        routes(shared),
        BTreeMap::from([("One".into(), (false, vec!["high".into()]))])
    );
    assert!(
        partial
            .iter()
            .any(|model| model.provider_id == provider && model.id == "claude-budget".into())
    );
    assert!(
        !partial
            .iter()
            .any(|model| model.provider_id == provider && model.id == "fixture-two".into())
    );
    std::fs::remove_file(second_directory.join("signed-out")).unwrap();
    std::fs::write(
        first_directory.join("context-model"),
        "fixture-different-model",
    )
    .unwrap();
    let mismatched = Catalog::compose_current(
        &discovery,
        &configuration,
        &credentials,
        &mut inventory,
        102,
        true,
    )
    .await
    .unwrap();
    let shared = mismatched
        .catalog
        .available(&saved)
        .into_iter()
        .find(|model| model.provider_id == provider && model.id == "fixture".into())
        .unwrap();
    assert_eq!(
        routes(&shared),
        BTreeMap::from([
            ("One".into(), (false, vec!["high".into()])),
            ("Two".into(), (true, vec!["low".into()])),
        ])
    );
    std::fs::remove_file(first_directory.join("context-model")).unwrap();
    let mut without_sdk = AccountCatalog::new(Default::default(), BTreeMap::new()).unwrap();
    without_sdk.claude = Some(profiles.store(&fixture.endpoint));
    let without_sdk = Catalog::compose_current(
        &discovery,
        &configuration,
        &credentials,
        &mut without_sdk,
        103,
        true,
    )
    .await
    .unwrap();
    assert!(without_sdk.diagnostics.is_empty());
    let available = without_sdk.catalog.available(&saved);
    assert!(
        available
            .iter()
            .any(|model| model.provider_id == provider && model.id == "claude-budget".into())
    );
    assert!(
        !available
            .iter()
            .any(|model| model.provider_id == provider && model.id == "fixture".into())
    );
    assert_eq!(
        registry.get(&anthropic).unwrap().unwrap().connections,
        integration.connections
    );
    let service = generate::Service {
        models: Arc::new(model::Resolver::new(catalog.clone())),
        credentials: credentials.clone(),
        integrations: registry,
        executor: Arc::new(Executor::new(Executor::http_client().unwrap())),
        cursor: None,
    };
    let selection = |profile: &str, effort: &str| Ref {
        provider_id: provider.clone(),
        id: "fixture".into(),
        profile: Some(ProfileName(profile.into())),
        variant: Some(effort.into()),
    };
    let generate = |profile: &str, effort: &str| {
        service.text(generate::Input {
            prompt: "/fixture @file".into(),
            model: Some(selection(profile, effort)),
        })
    };
    assert!(generate("Two", "high").await.is_err());
    assert!(!second_directory.join("prompt").exists());
    assert_eq!(generate("One", "high").await.unwrap().as_str(), Some("one"));
    assert_eq!(generate("Two", "low").await.unwrap().as_str(), Some("two"));
    assert_eq!(
        std::fs::read_to_string(first_directory.join("prompt")).unwrap(),
        "/fixture @file"
    );
    assert_eq!(
        std::fs::read_to_string(second_directory.join("prompt")).unwrap(),
        "/fixture @file"
    );
    for (id, variant, prompt) in [("haiku", "low", "ping"), ("sonnet", "high", "test")] {
        let request = || generate::Input {
            prompt: prompt.into(),
            model: Some(Ref {
                provider_id: provider.clone(),
                id: id.into(),
                profile: Some(ProfileName("One".into())),
                variant: Some(variant.into()),
            }),
        };
        assert_eq!(service.text(request()).await.unwrap().as_str(), Some("one"));
        assert_eq!(
            std::fs::read_to_string(first_directory.join("prompt")).unwrap(),
            prompt
        );
        let info = model::with_variant(
            get("One", id).unwrap(),
            request().model.unwrap().variant.as_ref(),
        )
        .unwrap();
        let model =
            model::from_catalog_model_with_claude(&info, None, Some(one), Some(&accounts_host))
                .unwrap();
        let mut request = Request::new(model);
        request.messages.push(Message::user(prompt));
        let mut assistant_failures = vec![(
            serde_json::json!({"error":"authentication_failed"}),
            "Reconnect the selected Claude Code profile",
        )];
        if id == "haiku" {
            assistant_failures.extend([
                (
                    serde_json::json!({"error":"unknown", "api_error_status":400,
                        "text":"API Error: 400 system: fixture-private-provider-detail"}),
                    "rejected the request as invalid",
                ),
                (
                    serde_json::json!({"error":"invalid_request", "api_error":"effort_requires_thinking"}),
                    "the selected effort because thinking was disabled",
                ),
            ]);
            assistant_failures.extend(
                [
                    (
                        "tools.14.custom.input_schema",
                        "rejected a tool input schema",
                    ),
                    (
                        "thinking.enabled.budget_tokens",
                        "rejected the thinking token budget",
                    ),
                    ("max_tokens", "rejected the output token limit"),
                    ("model", "rejected the request's model field"),
                    ("metadata", "rejected the request metadata"),
                    ("system", "rejected the system prompt field"),
                    ("messages.0.content", "rejected the request as invalid"),
                ]
                .map(|(field, diagnostic)| {
                    (
                        serde_json::json!({"error":"unknown", "is_api_error_message":true,
                    "api_error_status":400, "api_error_type":"invalid_request_error",
                    "text":format!("API Error: 400 {field}: fixture-private-provider-detail")}),
                        diagnostic,
                    )
                }),
            );
        }
        let assistant_error = first_directory.join("assistant-error");
        for (frame, diagnostic) in assistant_failures {
            std::fs::write(&assistant_error, frame.to_string()).unwrap();
            let failure = service
                .executor
                .generate(&request)
                .await
                .err()
                .unwrap()
                .to_string();
            assert!(failure.contains(diagnostic), "{failure}");
            assert!(
                !failure.contains("fixture-private-provider-detail"),
                "{failure}"
            );
        }
        std::fs::remove_file(assistant_error).unwrap();

        if id == "haiku" {
            use ycoding_ai::llm::{Event, FinishReason};
            let result_file = first_directory.join("turn-result");
            for (frame, finish) in [
                (
                    serde_json::json!({"receipt":{"stop_reason":null,"terminal_reason":"completed"}}),
                    FinishReason::Stop,
                ),
                (
                    serde_json::json!({"receipt":{"stop_reason":null},"streamStop":"max_tokens"}),
                    FinishReason::Length,
                ),
            ] {
                std::fs::write(&result_file, frame.to_string()).unwrap();
                let response = service.executor.generate(&request).await.unwrap();
                assert_eq!(response.text().as_str(), Some("one"));
                assert_eq!(response.finish_reason, finish);
                let boundaries = response.events.iter().filter_map(|event| match event {
                    Event::ReasoningStart(block) => Some(("reasoning start", &block.id)),
                    Event::ReasoningEnd(block) => Some(("reasoning end", &block.id)),
                    Event::TextStart(block) => Some(("text start", &block.id)),
                    Event::TextEnd(block) => Some(("text end", &block.id)),
                    _ => None,
                }).collect::<Vec<_>>();
                assert_eq!(boundaries.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(),
                    ["reasoning start", "reasoning end", "text start", "text end"]);
                assert_eq!(boundaries[0].1, boundaries[1].1);
                assert_eq!(boundaries[2].1, boundaries[3].1);
                assert_ne!(boundaries[0].1, boundaries[2].1);
                let usage = response.usage.unwrap();
                assert_eq!(usage.input_tokens, Some(10.0));
                assert_eq!(usage.cache_write_input_tokens, Some(3.0));
                assert_eq!(usage.cache_read_input_tokens, Some(5.0));
                assert_eq!(usage.output_tokens, Some(4.0));
            }
            for (receipt, diagnostic) in [
                (
                    serde_json::json!({"stop_reason":null,"terminal_reason":"aborted_streaming"}),
                    "did not return a successful turn result",
                ),
                (
                    serde_json::json!({"subtype":"error_during_execution", "is_error":true, "stop_reason":null,
                        "terminal_reason":"turn_setup_failed", "errors":["fixture-private-provider-detail"]}),
                    "could not prepare the turn for the selected model and profile",
                ),
            ] {
                std::fs::write(
                    &result_file,
                    serde_json::json!({"receipt":receipt}).to_string(),
                )
                .unwrap();
                let failure = service
                    .executor
                    .generate(&request)
                    .await
                    .err()
                    .unwrap()
                    .to_string();
                assert!(failure.contains(diagnostic), "{failure}");
                assert!(
                    !failure.contains("fixture-private-provider-detail"),
                    "{failure}"
                );
            }
            std::fs::remove_file(result_file).unwrap();
        }
    }
    std::fs::write(second_directory.join("fallback"), "").unwrap();
    assert!(generate("Two", "low").await.is_err());
    assert!(fixture.requests.lock().unwrap().is_empty());

    let info = get("One", "fixture").unwrap();
    assert!(
        model::from_catalog_model_with_claude(&info, None, Some(&api), Some(&accounts_host))
            .is_err()
    );
    assert_eq!(credentials.current_account(one).unwrap().id(), one.id());
    assert_eq!(credentials.current_account(two).unwrap().id(), two.id());

    use ycoding_core::session::{run_coordinator::Coordinator, store::Service};
    let (local, _, tools) = runner_fixture(
        &store,
        "anthropic",
        &fixture.endpoint,
        None,
        Some(accounts_host.clone()),
        RunnerOptions {
            scratch: Some(&root),
            anthropic_model: "unused",
            api_key: None,
            catalog: Some(catalog.clone()),
        },
    );
    let local = Arc::new(local);
    let coordinator = Arc::new(Coordinator::new(local.clone()));
    let session = ycoding_schema::session::Id::new("ses_one").unwrap();
    let sessions = Service::new(store.client());
    let prior = sessions.get(&session).unwrap().unwrap().model;
    let target = Ref {
        id: "claude-budget".into(),
        ..selection("One", "high")
    };
    let select = || {
        let target = target.clone();
        let local = &local;
        let coordinator = &coordinator;
        let session = &session;
        async move {
            local
                .switch_model(coordinator, session, &target, None)
                .await
        }
    };
    let profile = first_directory;
    let disabled_cli = root.join("claude-disabled");
    std::fs::rename(&executable, &disabled_cli).unwrap();
    let missing = select().await.unwrap_err();
    assert!(format!("{missing:?}").contains("executable is missing"));
    std::fs::rename(&disabled_cli, &executable).unwrap();
    std::fs::write(profile.join("signed-out"), "").unwrap();
    let logged_out = select().await.unwrap_err();
    assert!(format!("{logged_out:?}").contains("not signed in"));
    std::fs::remove_file(profile.join("signed-out")).unwrap();
    let parked = root.join("parked-profile");
    std::fs::rename(&profile, &parked).unwrap();
    let stale = select().await.unwrap_err();
    std::fs::rename(&parked, &profile).unwrap();
    assert!(
        format!("{stale:?}").contains("profile directory is unavailable"),
        "{stale:?}"
    );
    for (method, provider) in [("api_key", "firstParty"), ("third_party", "gateway")] {
        std::fs::write(profile.join("auth-method"), method).unwrap();
        std::fs::write(profile.join("api-provider"), provider).unwrap();
        let external = select().await.unwrap_err();
        assert!(
            format!("{external:?}").contains("does not use a Claude subscription"),
            "{external:?}"
        );
        assert_eq!(sessions.get(&session).unwrap().unwrap().model, prior);
    }
    std::fs::remove_file(profile.join("auth-method")).unwrap();
    std::fs::remove_file(profile.join("api-provider")).unwrap();
    for receipt in [
        r#"{}"#,
        r#"{"apiProvider":"firstParty","subscriptionType":"unrecognized"}"#,
        r#"{"apiProvider":"firstParty","subscriptionType":"Claude API"}"#,
        r#"{"apiProvider":"firstParty","tokenSource":"CLAUDE_CODE_OAUTH_TOKEN","subscriptionType":"Claude Pro"}"#,
        r#"{"apiProvider":"firstParty","subscriptionType":"Claude Pro","apiKeySource":"apiKeyHelper"}"#,
        r#"{"apiProvider":"gateway","tokenSource":"claude.ai"}"#,
    ] {
        std::fs::write(profile.join("account-receipt"), receipt).unwrap();
        let error = select().await.unwrap_err();
        assert!(format!("{error:?}").contains("did not confirm subscription authentication"));
        assert_eq!(sessions.get(&session).unwrap().unwrap().model, prior);
    }
    std::fs::remove_file(profile.join("account-receipt")).unwrap();
    std::fs::write(profile.join("version"), "2.1.267").unwrap();
    let incompatible = select().await.unwrap_err();
    assert!(format!("{incompatible:?}").contains("did not report the capabilities"));
    std::fs::write(profile.join("version"), "2.1.333").unwrap();
    std::fs::write(profile.join("observed-version"), "2.1.332").unwrap();
    let changed = select().await.unwrap_err();
    assert!(format!("{changed:?}").contains("reported a different version"));
    std::fs::remove_file(profile.join("observed-version")).unwrap();
    assert_eq!(sessions.get(&session).unwrap().unwrap().model, prior);
    std::fs::remove_file(profile.join("prompt")).unwrap();
    std::fs::write(profile.join("context-model"), "fixture-different-model").unwrap();
    let mismatch = select().await.unwrap_err();
    assert!(format!("{mismatch:?}").contains("did not confirm the selected model or effort"));
    assert_eq!(sessions.get(&session).unwrap().unwrap().model, prior);
    assert!(generate("One", "high").await.is_err());
    assert!(!profile.join("prompt").exists());
    std::fs::remove_file(profile.join("context-model")).unwrap();
    select().await.unwrap();
    assert_eq!(
        sessions.get(&session).unwrap().unwrap().model,
        Some(target.clone())
    );
    let binding = sessions.profile_binding(&session).unwrap().unwrap();
    assert_eq!(binding.profile, ProfileName("One".into()));
    assert!(!profile.join("prompt").exists());
    let calls = Arc::new(AtomicU64::new(0));
    let registration = if official_sdk {
        use ycoding_core::tools::registry::{DynamicTool, Options};
        let invoked = calls.clone();
        let echo = Arc::new(DynamicTool::new(
            "Fixture echo",
            parse_json(r#"{"type":"object","properties":{"value":{"type":"string"}}}"#).unwrap(),
            None,
            None,
            move |input, _| {
                let invoked = invoked.clone();
                Box::pin(async move {
                    invoked.fetch_add(1, Ordering::SeqCst);
                    Ok(ycoding_ai::llm::ToolOutput {
                        structured: input,
                        content: Vec::new(),
                    })
                })
            },
        ));
        let browser_spec =
            parse_json(include_str!("../src/tools/builtin/browser.tool.json")).unwrap();
        let ycoding_schema::JsonValue::Object(browser_spec) = browser_spec else {
            panic!("Browser tool definition must be an object");
        };
        let browser_schema = browser_spec.get(&"inputSchema".into()).unwrap().clone();
        let browser = Arc::new(DynamicTool::new(
            "Fixture browser",
            browser_schema,
            None,
            None,
            |_, _| Box::pin(async { panic!("The fixture must not execute browser actions") }),
        ));
        let memory = Arc::new(DynamicTool::new(
            "Fixture memory",
            parse_json(include_str!(
                "../src/tools/builtin/memory.input-schema.json"
            ))
            .unwrap(),
            None,
            None,
            |_, _| Box::pin(async { panic!("The fixture must not execute memory actions") }),
        ));
        std::fs::write(profile.join("use-tool"), "").unwrap();
        Some(
            tools
                .register(
                    vec![
                        ("echo".into(), echo),
                        ("browser".into(), browser),
                        ("memory".into(), memory),
                    ],
                    Options::direct(),
                )
                .unwrap(),
        )
    } else {
        None
    };
    admit(&store).await;
    let sent = tokio::time::timeout(Duration::from_secs(15), coordinator.run(&session))
        .await
        .expect("Claude fixture completes the first turn");
    assert!(
        sent.is_ok(),
        "first turn: {sent:?}, fixture prompt: {:?}",
        std::fs::read_to_string(profile.join("prompt"))
    );
    let messages = ycoding_store::session::messages(
        &store.snapshot().unwrap(),
        session.as_lossless(),
        std::ops::Bound::Unbounded,
        std::ops::Bound::Unbounded,
        ycoding_store::IndexOrder::Ascending,
        None,
        10,
    )
    .unwrap();
    let reply = if official_sdk {
        "tool result received"
    } else {
        "one"
    };
    assert!(messages.iter().any(|row| {
        use ycoding_schema::session_message::{AssistantContent, Info};
        matches!(row.record.info(), Ok(Info::Assistant(message))
        if message.model == target && message.error.is_none()
            && message.content.iter().any(|part| {
                    matches!(part, AssistantContent::Text(text) if text.text.as_str() == Some(reply))
            }))
    }));
    assert_eq!(
        std::fs::read_to_string(profile.join("prompt")).unwrap(),
        "Answer the prompt"
    );
    let pid = std::fs::read_to_string(profile.join("pid")).ok();
    if official_sdk {
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        let results: Vec<serde_json::Value> = serde_json::from_str(
            &std::fs::read_to_string(profile.join("tool-result")).unwrap(),
        ).unwrap();
        assert_eq!(results.len(), 2);
        assert!(results.iter().all(|result| result.to_string().contains("fixture-value")));
    }
    admit_prompt(&store, "msg_followup", "evt_followup", "Follow up").await;
    tokio::time::timeout(Duration::from_secs(15), coordinator.run(&session))
        .await
        .expect("Claude fixture completes the follow-up")
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(profile.join("prompt")).unwrap(),
        "Follow up"
    );
    assert_eq!(std::fs::read_to_string(profile.join("pid")).ok(), pid);
    if official_sdk {
        use ycoding_core::session::run_coordinator::{Error, InterruptReason};
        drop(registration);
        std::fs::remove_file(profile.join("use-tool")).unwrap();
        admit_prompt(
            &store,
            "msg_new_tools",
            "evt_new_tools",
            "Use the updated tools",
        )
        .await;
        tokio::time::timeout(Duration::from_secs(15), coordinator.run(&session))
            .await
            .expect("Claude fixture completes after the tool list changes")
            .unwrap();
        let restarted_pid = std::fs::read_to_string(profile.join("pid")).unwrap();
        assert_ne!(Some(restarted_pid.as_str()), pid.as_deref());
        let replay = std::fs::read_to_string(profile.join("prompt")).unwrap();
        assert!(replay.contains("Previous YCoding conversation"));
        assert!(replay.ends_with("Current user request:\nUse the updated tools"));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        std::fs::write(profile.join("hold"), "").unwrap();
        admit_prompt(&store, "msg_stop", "evt_stop", "Hold this fixture").await;
        let running = {
            let coordinator = coordinator.clone();
            let session = session.clone();
            tokio::spawn(async move { coordinator.run(&session).await })
        };
        tokio::time::timeout(Duration::from_secs(10), async {
            while std::fs::read_to_string(profile.join("prompt"))
                .ok()
                .as_deref()
                != Some("Hold this fixture")
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        coordinator
            .interrupt(&session, InterruptReason::User)
            .await
            .unwrap();
        assert!(matches!(
            running.await.unwrap(),
            Err(Error::Interrupted(InterruptReason::User))
        ));
        let pid = restarted_pid;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let output = tokio::process::Command::new("ps")
                    .args(["-o", "stat=", "-p", &pid])
                    .output()
                    .await
                    .unwrap();
                if !output.status.success()
                    || String::from_utf8_lossy(&output.stdout)
                        .trim_start()
                        .starts_with('Z')
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    }
    assert!(fixture.requests.lock().unwrap().is_empty());
    coordinator.shutdown().await.unwrap();
    service.integrations.shutdown().await.unwrap();
    accounts_host.accounts.shutdown().await.unwrap();
    accounts_host.quota.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

fn host(
    store: &ycoding_store::Store,
    accounts: claude::Store,
    credentials: credential::Service,
) -> ClaudeHost {
    ClaudeHost {
        accounts,
        quota: quota::Service::new(credentials.clone(), quota::Endpoints(BTreeMap::new())).unwrap(),
        credentials,
        sessions: ycoding_core::session::store::Service::new(store.client()),
        settings: ycoding_ai::claude_code::Settings {
            beta_flags: String::new(),
            debug_file: None,
        },
    }
}
struct Fixture {
    endpoint: String,
    requests: Arc<Mutex<Vec<String>>>,
    task: Option<tokio::task::JoinHandle<()>>,
}
impl Fixture {
    async fn new(responses: Vec<(u16, &'static str, &'static str)>) -> Self {
        Self::with_headers(responses.into_iter().map(|(status,usage,body)| (status,format!("Content-Type: text/event-stream\r\nanthropic-ratelimit-unified-5h-utilization: {usage}\r\n"),body)).collect()).await
    }
    async fn validated(
        responses: Vec<(u16, &'static str, &'static str)>,
        validate: impl Fn(usize, &str) + Send + 'static,
    ) -> Self {
        Self::with_validation(responses.into_iter().map(|(status,usage,body)| (status,format!("Content-Type: text/event-stream\r\nanthropic-ratelimit-unified-5h-utilization: {usage}\r\n"),body)).collect(), validate).await
    }
    async fn with_headers(responses: Vec<(u16, String, &'static str)>) -> Self {
        Self::with_validation(responses, |_, _| {}).await
    }
    async fn with_validation(
        responses: Vec<(u16, String, &'static str)>,
        validate: impl Fn(usize, &str) + Send + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = requests.clone();
        let task = tokio::spawn(async move {
            for (index, (status, headers, body)) in responses.into_iter().enumerate() {
                let (mut socket, _) =
                    tokio::time::timeout(Duration::from_secs(10), listener.accept())
                        .await
                        .unwrap()
                        .unwrap();
                let request = read_request(&mut socket).await;
                validate(index, &request);
                captured.lock().unwrap().push(request);
                socket.write_all(format!("HTTP/1.1 {status} Fixture\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            }
        });
        Self {
            endpoint,
            requests,
            task: Some(task),
        }
    }
    async fn finish(&mut self) {
        self.task.take().unwrap().await.unwrap();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

async fn read_request(socket: &mut tokio::net::TcpStream) -> String {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut bytes = Vec::new();
        loop {
            let mut chunk = [0; 4096];
            let count = socket.read(&mut chunk).await.unwrap();
            assert!(count > 0);
            bytes.extend_from_slice(&chunk[..count]);
            if let Some(end) = bytes.windows(4).position(|value| value == b"\r\n\r\n") {
                let length = String::from_utf8_lossy(&bytes[..end])
                    .lines()
                    .find_map(|line| {
                        line.to_lowercase()
                            .strip_prefix("content-length: ")
                            .and_then(|value| value.parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                if bytes.len() >= end + 4 + length {
                    return String::from_utf8(bytes).unwrap();
                }
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn cold_quota_uses_selected_claude_source_preserves_zero_and_omits_absent_private_values() {
    let profiles = Profiles::new();
    profiles.write(A, "private-selected", FRESH);
    profiles.write(B, "private-active", FRESH);
    let mut fixture=Fixture::with_headers(vec![(200,"Content-Type: application/json\r\n".into(),r#"{"five_hour":{"utilization":0},"seven_day":null,"extra_usage":{"is_enabled":true,"monthly_limit":1000},"email":"private-email","accessToken":"private-payload"}"#)]).await;
    let store = support::store();
    let credentials = credential::Service::new(store.client());
    let first = selected(&credentials, A, "selected").await;
    selected(&credentials, B, "active").await;
    let accounts = profiles.store(&fixture.endpoint);
    let service = quota::Service::new(
        credentials.clone(),
        quota::Endpoints(BTreeMap::from([(
            "anthropic".into(),
            fixture.endpoint.clone(),
        )])),
    )
    .unwrap()
    .with_auth(Default::default(), Some(accounts.clone()));
    let result = service
        .get(
            provider::Id("anthropic".into()),
            Some(first.id()),
            false,
            100,
        )
        .await;
    assert_eq!(result.status, "available".into());
    assert_eq!(result.source, "provider_internal_api".into());
    assert_eq!(result.stability, "best_effort".into());
    assert_eq!(result.label, "Claude Max".into());
    assert_eq!(result.profile, Some("selected".into()));
    assert_eq!(result.windows.len(), 2);
    assert_eq!(result.windows[0].used, Some(0.0));
    assert_eq!(result.windows[1].used, None);
    assert_eq!(result.windows[1].remaining, None);
    assert_eq!(result.windows[1].limit, Some(10.0));
    let public = stringify_json(&result.encode());
    for private in [
        A,
        B,
        "private-selected",
        "private-active",
        "private-email",
        "private-payload",
    ] {
        assert!(!public.contains(private), "{private}");
    }
    fixture.finish().await;
    {
        let requests = fixture.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].starts_with("GET /api/oauth/usage "));
        assert!(requests[0].contains("authorization: Bearer private-selected"));
        assert!(requests[0].contains("anthropic-beta: oauth-2025-04-20"));
    }
    service.shutdown().await.unwrap();
    accounts.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

#[tokio::test]
async fn rejected_quota_resets_reuse_cached_oauth_for_get_list_and_prepared_forecast() {
    const NOW: i64 = 1_800_000_000_000;
    const OAUTH: &str = r#"{"five_hour":{"utilization":5,"resets_at":1800003600000},"seven_day":{"utilization":5,"resets_at":1800003600000}}"#;
    for cached_before in [true, false] {
        for read in ["get", "list", "forecast"] {
            let profiles = Profiles::new();
            profiles.write(A, "synthetic-reset-access", FRESH);
            let mut fixture = Fixture::with_headers(vec![(
                200,
                "Content-Type: application/json\r\n".into(),
                OAUTH,
            )])
            .await;
            let store = support::store();
            let credentials = credential::Service::new(store.client());
            let limited = selected(&credentials, A, "Limited").await;
            let accounts = profiles.store(&fixture.endpoint);
            let usage = quota::Service::new(
                credentials.clone(),
                quota::Endpoints(BTreeMap::from([(
                    "anthropic".into(),
                    fixture.endpoint.clone(),
                )])),
            )
            .unwrap()
            .with_auth(Default::default(), Some(accounts.clone()));
            let provider = provider::Id("anthropic".into());
            if cached_before {
                let cached = usage.get(provider.clone(), None, false, NOW).await;
                assert_eq!(cached.windows[0].used, Some(5.0));
                assert_eq!(cached.profile, Some("Limited".into()));
            }
            let mut headers = reqwest::header::HeaderMap::new();
            headers.insert(
                "anthropic-ratelimit-unified-7d-status",
                reqwest::header::HeaderValue::from_static("rejected"),
            );
            headers.insert(
                "anthropic-ratelimit-unified-7d-reset",
                reqwest::header::HeaderValue::from_static("1800000003"),
            );
            headers.insert(
                "anthropic-ratelimit-unified-5h-utilization",
                reqwest::header::HeaderValue::from_static("0.1"),
            );
            headers.insert(
                "anthropic-ratelimit-unified-5h-reset",
                reqwest::header::HeaderValue::from_static("1800000003"),
            );
            usage
                .observe(
                    claude_code::normalize_headers(&headers, None, NOW + 1000, Some(429)).unwrap(),
                    Some(model::account_identity(&limited)),
                )
                .unwrap();
            if !cached_before {
                let retained = usage.get(provider.clone(), None, true, NOW + 2000).await;
                assert_eq!(
                    retained
                        .windows
                        .iter()
                        .find(|window| window.id == "seven-day".into())
                        .unwrap()
                        .used,
                    Some(100.0)
                );
                assert_eq!(
                    retained
                        .windows
                        .iter()
                        .find(|window| window.id == "five-hour".into())
                        .unwrap()
                        .used,
                    Some(5.0)
                );
            }
            let cached_at = if cached_before { NOW } else { NOW + 2000 };
            let views = ycoding_core::usage_view::Service::new(
                ycoding_core::session::store::Service::new(store.client()),
                None,
            );
            let location = ycoding_schema::location::Ref::decode(
                &parse_json(r#"{"directory":"/synthetic/quota-reset"}"#).unwrap(),
            )
            .unwrap();
            for (at, exhausted) in [(NOW + 2000, true), (NOW + 3000, false)] {
                if read == "forecast" {
                    assert!(
                        usage
                            .publish(
                                &views,
                                &location,
                                0,
                                std::slice::from_ref(&provider),
                                ycoding_schema::schema::NonNegativeInt::new(at).unwrap()
                            )
                            .await
                            .unwrap()
                    );
                    let publication = usage.prepared(&location, 0).unwrap().unwrap();
                    let quota = publication
                        .backend
                        .quotas
                        .as_ref()
                        .unwrap()
                        .iter()
                        .find(|quota| quota.window_id == "seven-day".into())
                        .unwrap();
                    assert_eq!(
                        quota.profile,
                        Some(ycoding_schema::model::ProfileName("Limited".into()))
                    );
                    assert_eq!(
                        publication.providers[0]
                            .windows
                            .iter()
                            .find(|window| window.id == "five-hour".into())
                            .unwrap()
                            .used,
                        Some(if exhausted && cached_before {
                            10.0
                        } else {
                            5.0
                        })
                    );
                    if exhausted {
                        assert_eq!(quota.state.0, "exhausted".into());
                    } else {
                        assert_ne!(quota.state.0, "exhausted".into());
                        assert_ne!(quota.reason, Some("Quota window has expired".into()));
                        assert_eq!(quota.source.0, "provider_internal_api".into());
                        assert_eq!(quota.updated_at.get(), cached_at);
                        assert_eq!(publication.providers[0].windows[0].used, Some(5.0));
                    }
                    assert_eq!(publication.primary.get(&provider), Some(&0));
                } else {
                    let snapshot = if read == "get" {
                        usage.get(provider.clone(), None, false, at).await
                    } else {
                        usage
                            .list(std::slice::from_ref(&provider), false, at)
                            .await
                            .remove(0)
                    };
                    assert_eq!(
                        snapshot
                            .windows
                            .iter()
                            .find(|window| window.id == "seven-day".into())
                            .unwrap()
                            .used,
                        Some(if exhausted { 100.0 } else { 5.0 })
                    );
                    assert_eq!(
                        snapshot
                            .windows
                            .iter()
                            .find(|window| window.id == "five-hour".into())
                            .unwrap()
                            .used,
                        Some(if exhausted && cached_before {
                            10.0
                        } else {
                            5.0
                        })
                    );
                    assert_eq!(snapshot.profile, Some("Limited".into()));
                    if !exhausted {
                        assert_eq!(snapshot.source, "provider_internal_api".into());
                        assert_eq!(snapshot.updated_at.get(), cached_at);
                    }
                }
            }
            fixture.finish().await;
            assert_eq!(fixture.requests.lock().unwrap().len(), 1);
            usage.shutdown().await.unwrap();
            accounts.shutdown().await.unwrap();
            credentials.shutdown().await.unwrap();
            store.shutdown().unwrap();
        }
    }
}

#[tokio::test]
async fn quota_warnings_follow_the_bound_profile_and_only_expired_response_windows_disappear() {
    use ycoding_core::event_feed::{Data, Feed, Payload, Scope};

    const NOW: i64 = 1_800_000_000_000;
    let store = support::store();
    let credentials = credential::Service::new(store.client());
    let limited = selected(&credentials, A, "Limited").await;
    let source = model::account_identity(&limited);
    let feed = Feed::attach(&store.client());
    let events = feed
        .subscribe_types(Scope::Global, &["provider.quota.pace"], || {})
        .unwrap();
    let usage = quota::Service::new(credentials.clone(), quota::Endpoints::default())
        .unwrap()
        .with_events(feed);
    let provider = provider::Id("anthropic".into());
    let observe = |at, entries: &[(&'static str, &'static str)], status| {
        let mut headers = reqwest::header::HeaderMap::new();
        for (name, value) in entries {
            headers.insert(*name, reqwest::header::HeaderValue::from_static(value));
        }
        claude_code::normalize_headers(&headers, None, at, status).unwrap()
    };
    usage
        .observe(
            observe(
                NOW,
                &[
                    ("anthropic-ratelimit-unified-7d-utilization", "0.05"),
                    ("anthropic-ratelimit-unified-7d-reset", "1800000003"),
                    ("anthropic-ratelimit-unified-7d-sonnet-utilization", "0.05"),
                    ("anthropic-ratelimit-unified-7d-sonnet-reset", "1800003600"),
                ],
                None,
            ),
            Some(source.clone()),
        )
        .unwrap();
    assert_eq!(
        usage
            .get(provider.clone(), Some(limited.id()), false, NOW)
            .await
            .profile,
        Some("Limited".into())
    );
    let healthy = selected(&credentials, B, "Healthy").await;
    usage
        .observe(
            observe(
                NOW,
                &[
                    ("anthropic-ratelimit-unified-7d-utilization", "0.05"),
                    ("anthropic-ratelimit-unified-7d-reset", "1800003600"),
                ],
                None,
            ),
            Some(model::account_identity(&healthy)),
        )
        .unwrap();
    usage
        .observe(
            observe(
                NOW + 1000,
                &[
                    ("anthropic-ratelimit-unified-7d-status", "rejected"),
                    ("anthropic-ratelimit-unified-7d-reset", "1800000003"),
                    ("anthropic-ratelimit-unified-7d-sonnet-status", "rejected"),
                    ("anthropic-ratelimit-unified-7d-sonnet-reset", "1800003600"),
                ],
                Some(429),
            ),
            Some(source.clone()),
        )
        .unwrap();
    usage.flush_alerts().await;
    let mut delivered = 0;
    while let Some(item) = events.next().unwrap() {
        let Payload::Ephemeral(event) = &item.payload else {
            panic!("ephemeral quota event")
        };
        let Data::ProviderQuotaPace(alert) = &event.data else {
            panic!("quota pace event")
        };
        let body = alert.body.as_str().unwrap();
        assert!(body.contains("Claude · Limited · "));
        assert!(!body.contains("Healthy"));
        assert!(!stringify_json(&alert.encode()).contains(source.as_str().unwrap()));
        delivered += 1;
    }
    assert_eq!(delivered, 4);
    let active = usage.get(provider.clone(), None, false, NOW + 1000).await;
    assert_eq!(active.profile, Some("Healthy".into()));
    assert_eq!(active.windows[0].used, Some(5.0));
    usage
        .observe(
            observe(
                NOW + 1500,
                &[("anthropic-ratelimit-unified-5h-utilization", "0.1")],
                None,
            ),
            Some(source.clone()),
        )
        .unwrap();
    let retained = usage
        .get(provider.clone(), Some(limited.id()), false, NOW + 1500)
        .await;
    assert_eq!(
        retained
            .windows
            .iter()
            .find(|window| window.id == "seven-day".into())
            .unwrap()
            .used,
        Some(100.0)
    );
    usage
        .observe(
            observe(
                NOW + 2000,
                &[
                    ("anthropic-ratelimit-unified-7d-utilization", "0.15"),
                    ("anthropic-ratelimit-unified-7d-reset", "1800000003"),
                ],
                None,
            ),
            Some(source.clone()),
        )
        .unwrap();
    usage
        .observe(
            observe(
                NOW + 1900,
                &[("anthropic-ratelimit-unified-7d-utilization", "0")],
                None,
            ),
            Some(source),
        )
        .unwrap();
    let allowed = usage
        .get(provider.clone(), Some(limited.id()), false, NOW + 2000)
        .await;
    assert_eq!(allowed.windows[0].used, Some(15.0));
    usage
        .observe(
            observe(
                NOW + 1000,
                &[
                    ("anthropic-ratelimit-unified-status", "rejected"),
                    ("anthropic-ratelimit-unified-reset", "1800000003"),
                ],
                Some(429),
            ),
            None,
        )
        .unwrap();
    assert!(
        usage
            .list(std::slice::from_ref(&provider), false, NOW + 2000)
            .await
            .iter()
            .any(|snapshot| snapshot.profile.is_none())
    );
    assert!(
        usage
            .list(std::slice::from_ref(&provider), false, NOW + 3000)
            .await
            .iter()
            .all(|snapshot| snapshot.profile.is_some())
    );
    let remaining = usage
        .get(provider.clone(), Some(limited.id()), false, NOW + 3000)
        .await;
    assert!(
        remaining
            .windows
            .iter()
            .all(|window| window.id != "seven-day".into())
    );
    assert_eq!(remaining.windows[0].id, "seven-day-sonnet".into());
    assert_eq!(remaining.windows[0].used, Some(100.0));
    let views = ycoding_core::usage_view::Service::new(
        ycoding_core::session::store::Service::new(store.client()),
        None,
    );
    let location = ycoding_schema::location::Ref::decode(
        &parse_json(r#"{"directory":"/synthetic/quota-profiles"}"#).unwrap(),
    )
    .unwrap();
    assert!(
        usage
            .publish(
                &views,
                &location,
                0,
                std::slice::from_ref(&provider),
                ycoding_schema::schema::NonNegativeInt::new(NOW + 3000).unwrap()
            )
            .await
            .unwrap()
    );
    let publication = usage.prepared(&location, 0).unwrap().unwrap();
    assert!(
        publication
            .backend
            .quotas
            .as_ref()
            .unwrap()
            .iter()
            .all(|quota| quota.window_id != "unified".into())
    );
    assert!(
        publication
            .backend
            .quotas
            .as_ref()
            .unwrap()
            .iter()
            .any(|quota| quota.profile
                == Some(ycoding_schema::model::ProfileName("Limited".into()))
                && quota.window_id == "seven-day-sonnet".into()
                && quota.state.0 == "exhausted".into())
    );
    credentials
        .update(
            limited.id().clone(),
            Some("a-limited@example.invalid".into()),
            None,
            NOW + 4000,
        )
        .await
        .unwrap();
    credentials
        .update(
            healthy.id().clone(),
            Some("z-healthy@example.invalid".into()),
            None,
            NOW + 4000,
        )
        .await
        .unwrap();
    assert_eq!(
        usage
            .get(provider.clone(), Some(limited.id()), false, NOW + 4000)
            .await
            .profile,
        None
    );
    assert!(
        usage
            .publish(
                &views,
                &location,
                0,
                std::slice::from_ref(&provider),
                ycoding_schema::schema::NonNegativeInt::new(NOW + 4000).unwrap()
            )
            .await
            .unwrap()
    );
    let publication = usage.prepared(&location, 0).unwrap().unwrap();
    assert!(
        publication
            .providers
            .iter()
            .all(|snapshot| snapshot.profile.is_none())
    );
    let active = &publication.providers[*publication.primary.get(&provider).unwrap()];
    assert_eq!(active.windows[0].id, "seven-day".into());
    assert_eq!(active.windows[0].used, Some(5.0));
    let expired = usage
        .get(provider, Some(limited.id()), false, NOW + 3_600_000)
        .await;
    assert!(expired.windows.is_empty());
    usage.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

#[tokio::test]
async fn cold_claude_quota_retries_401_once_after_selected_source_refresh() {
    let profiles = Profiles::new();
    profiles.write(A, "expired-selected", FRESH);
    profiles.write(B, "active-untouched", FRESH);
    let mut fixture=Fixture::with_headers(vec![(401,"".into(),"private rejected token"),(200,"Content-Type: application/json\r\n".into(),r#"{"access_token":"rotated-selected","refresh_token":"rotated-refresh","expires_in":3600}"#),(200,"Content-Type: application/json\r\n".into(),r#"{"five_hour":{"utilization":42}}"#)]).await;
    let store = support::store();
    let credentials = credential::Service::new(store.client());
    let first = selected(&credentials, A, "selected").await;
    selected(&credentials, B, "active").await;
    let accounts = profiles.store(&fixture.endpoint);
    let service = quota::Service::new(
        credentials.clone(),
        quota::Endpoints(BTreeMap::from([(
            "anthropic".into(),
            fixture.endpoint.clone(),
        )])),
    )
    .unwrap()
    .with_auth(Default::default(), Some(accounts.clone()));
    let result = service
        .get(
            provider::Id("anthropic".into()),
            Some(first.id()),
            true,
            100,
        )
        .await;
    assert_eq!(result.status, "available".into());
    assert_eq!(result.windows[0].used, Some(42.0));
    fixture.finish().await;
    {
        let requests = fixture.requests.lock().unwrap();
        assert_eq!(requests.len(), 3);
        assert!(requests[0].contains("authorization: Bearer expired-selected"));
        assert!(requests[1].starts_with("POST /v1/oauth/token "));
        assert!(requests[1].contains("refresh-expired-selected"));
        assert!(requests[2].contains("authorization: Bearer rotated-selected"));
        assert!(
            !requests
                .iter()
                .any(|request| request.contains("active-untouched"))
        );
    }
    service.shutdown().await.unwrap();
    accounts.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

#[tokio::test]
async fn claude_quota_retry_after_preserves_stale_zero_and_blocks_forced_refresh_until_expiry() {
    let profiles = Profiles::new();
    profiles.write(A, "private-selected", FRESH);
    let mut fixture = Fixture::with_headers(vec![
        (200, "".into(), r#"{"five_hour":{"utilization":0}}"#),
        (200, "".into(), r#"{"organization":{}}"#),
        (429, "Retry-After: 60\r\n".into(), "private-secret-upstream"),
        (200, "".into(), r#"{"five_hour":{"utilization":42}}"#),
        (200, "".into(), r#"{"organization":{}}"#),
    ])
    .await;
    let store = support::store();
    let credentials = credential::Service::new(store.client());
    let first = selected(&credentials, A, "selected").await;
    let accounts = profiles.store(&fixture.endpoint);
    let service = quota::Service::new(
        credentials.clone(),
        quota::Endpoints(BTreeMap::from([(
            "anthropic".into(),
            fixture.endpoint.clone(),
        )])),
    )
    .unwrap()
    .with_auth(Default::default(), Some(accounts.clone()));
    let provider = provider::Id("anthropic".into());
    assert_eq!(
        service
            .get(provider.clone(), Some(first.id()), false, 100)
            .await
            .status,
        "available".into()
    );
    let stale = service
        .get(provider.clone(), Some(first.id()), true, 200)
        .await;
    assert_eq!(stale.status, "stale".into());
    assert_eq!(stale.windows[0].used, Some(0.0));
    assert_eq!(stale.message, Some("Provider usage refresh failed".into()));
    assert!(!stringify_json(&stale.encode()).contains("private-secret"));
    let held = service
        .get(provider.clone(), Some(first.id()), true, 1000)
        .await;
    assert_eq!(held.status, "stale".into());
    assert_eq!(held.windows[0].used, Some(0.0));
    assert_eq!(fixture.requests.lock().unwrap().len(), 3);
    assert_eq!(
        service
            .get(provider, Some(first.id()), true, 100_000)
            .await
            .windows[0]
            .used,
        Some(42.0)
    );
    fixture.finish().await;
    service.shutdown().await.unwrap();
    accounts.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

#[tokio::test]
async fn cold_claude_quota_retry_headers_distinguish_fractional_zero_invalid_and_absent_delay() {
    for (header, holds) in [
        ("Retry-After: 1.5\r\n", true),
        ("Retry-After: 0\r\n", false),
        ("Retry-After: -1\r\n", false),
        ("Retry-After: invalid\r\n", false),
        ("", false),
    ] {
        let profiles = Profiles::new();
        profiles.write(A, "private-selected", FRESH);
        let mut fixture = Fixture::with_headers(vec![
            (429, header.into(), "private-upstream-secret"),
            (
                200,
                "".into(),
                r#"{"five_hour":{"utilization":0},"seven_day":null}"#,
            ),
        ])
        .await;
        let store = support::store();
        let credentials = credential::Service::new(store.client());
        let selected = selected(&credentials, A, "selected").await;
        let accounts = profiles.store(&fixture.endpoint);
        let service = quota::Service::new(
            credentials.clone(),
            quota::Endpoints(BTreeMap::from([(
                "anthropic".into(),
                fixture.endpoint.clone(),
            )])),
        )
        .unwrap()
        .with_auth(Default::default(), Some(accounts.clone()));
        let provider = provider::Id("anthropic".into());
        let failed = service
            .get(provider.clone(), Some(selected.id()), true, 100)
            .await;
        assert_eq!(failed.status, "error".into());
        assert!(failed.windows.is_empty());
        assert!(!stringify_json(&failed.encode()).contains("private-upstream"));
        assert_eq!(failed.source, "provider_internal_api".into());
        assert_eq!(failed.stability, "best_effort".into());
        if holds {
            let held = service
                .get(provider.clone(), Some(selected.id()), true, 1000)
                .await;
            assert_eq!(held.status, "error".into());
            assert!(held.windows.is_empty());
            assert_eq!(fixture.requests.lock().unwrap().len(), 1);
        }
        let next = service.get(provider, Some(selected.id()), true, 4000).await;
        assert_eq!(next.status, "available".into());
        assert_eq!(next.windows.len(), 1);
        assert_eq!(next.windows[0].used, Some(0.0));
        fixture.finish().await;
        service.shutdown().await.unwrap();
        accounts.shutdown().await.unwrap();
        credentials.shutdown().await.unwrap();
        store.shutdown().unwrap();
    }
}

#[test]
fn managed_claude_route_fails_closed_while_anthropic_api_key_stays_direct() {
    for package in [
        "aisdk:@ai-sdk/anthropic",
        "@ycoding-ai/ai/providers/anthropic",
    ] {
        let info = info(package, "http://127.0.0.1:1");
        let value = claude::managed_secret(A).unwrap().domain().unwrap();
        assert!(matches!(
            model::from_catalog_model(&info, Some(&value)),
            Err(model::Error::ClaudeCliUnavailable)
        ));
        assert!(matches!(
            model::from_catalog_model_with_claude(&info, Some(&value), None, None),
            Err(model::Error::ClaudeCliUnavailable)
        ));
        assert!(matches!(
            model::from_catalog_model(&info, None),
            Err(model::Error::ClaudeCliUnavailable)
        ));
        let mut alternate = info.clone();
        alternate.provider_id = provider::Id("github-copilot".into());
        assert!(matches!(
            model::from_catalog_model(&alternate, Some(&value)),
            Err(model::Error::ClaudeCliUnavailable)
        ));
        let key = ycoding_schema::credential::Value::Key(ycoding_schema::credential::Key {
            key: "fixture-api-key".into(),
            metadata: None,
        });
        let model = model::from_catalog_model(&info, Some(&key)).unwrap();
        let prepared = model.route.prepare(&Request::new(model.clone())).unwrap();
        assert_eq!(prepared.headers["x-api-key"], "fixture-api-key");
        assert!(!stringify_json(&prepared.wire_body).contains("claudeCodeSource"));
        if package.starts_with("aisdk:") {
            assert!(
                prepared.headers["anthropic-beta"]
                    .to_str()
                    .unwrap()
                    .contains("fine-grained-tool-streaming-2025-05-14")
            );
        }
    }
}

#[test]
fn source_validation_rejects_unmanaged_reconnect_mismatch_and_expiry_records() {
    let original = claude::managed_secret(A).unwrap().domain().unwrap();
    assert_eq!(claude::credential_source(&original), Some(A));
    for changes in [
        serde_json::json!({"metadata":{"managed":false}}),
        serde_json::json!({"metadata":{"requiresLogin":true}}),
        serde_json::json!({"metadata":{"source":B}}),
        serde_json::json!({"expires":0}),
        serde_json::json!({"access":"invalid"}),
    ] {
        let mut encoded: serde_json::Value = serde_json::from_str(&stringify_json(
            &ycoding_schema::DomainEncode::encode(&original),
        ))
        .unwrap();
        for (key, value) in changes.as_object().unwrap() {
            if key == "metadata" {
                for (key, value) in value.as_object().unwrap() {
                    encoded["metadata"][key] = value.clone();
                }
            } else {
                encoded[key] = value.clone();
            }
        }
        let value =
            ycoding_schema::credential::Value::decode(&parse_json(&encoded.to_string()).unwrap())
                .unwrap();
        assert!(claude::credential_source(&value).is_none());
    }
}

#[path = "session_support/guardrails.rs"]
mod guardrails;

const BINDING_CONTROL: &str = "thinking-binding-controls-2026-08-01";

fn beta_set(request: &str) -> std::collections::BTreeSet<String> {
    request
        .lines()
        .find_map(|line| line.strip_prefix("anthropic-beta: "))
        .map(|betas| betas.split(',').map(str::to_owned).collect())
        .unwrap_or_default()
}

fn request_body(request: &str) -> serde_json::Value {
    serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap()
}

fn assert_binding_controls(request: &str) {
    assert!(beta_set(request).contains(BINDING_CONTROL));
    assert_eq!(
        request_body(request)["thinking"]["block_binding"]["prefix_mismatch_behavior"],
        "drop_block"
    );
}

fn assert_unchanged_retry(rejected: &str, retried: &str) {
    assert!(!beta_set(rejected).contains(BINDING_CONTROL));
    assert!(
        request_body(rejected)["thinking"]
            .get("block_binding")
            .is_none()
    );
    assert_binding_controls(retried);
    let mut retried_body = request_body(retried);
    retried_body["thinking"]
        .as_object_mut()
        .unwrap()
        .remove("block_binding");
    assert_eq!(request_body(rejected), retried_body);
    let mut retried_betas = beta_set(retried);
    retried_betas.remove(BINDING_CONTROL);
    assert_eq!(beta_set(rejected), retried_betas);
}

fn runner(
    store: &ycoding_store::Store,
    integration: &str,
    endpoint: &str,
    preparation: Option<ycoding_core::resources::auth::Preparation>,
    claude: Option<ClaudeHost>,
) -> ycoding_core::session::runner::Local {
    runner_fixture(
        store,
        integration,
        endpoint,
        preparation,
        claude,
        RunnerOptions {
            scratch: None,
            anthropic_model: "claude-opus-5",
            api_key: None,
            catalog: None,
        },
    )
    .0
}

struct RunnerOptions<'a> {
    scratch: Option<&'a std::path::Path>,
    anthropic_model: &'a str,
    api_key: Option<&'a str>,
    catalog: Option<ycoding_core::resources::catalog::Catalog>,
}

fn runner_fixture(
    store: &ycoding_store::Store,
    integration: &str,
    endpoint: &str,
    preparation: Option<ycoding_core::resources::auth::Preparation>,
    claude: Option<ClaudeHost>,
    options: RunnerOptions,
) -> (
    ycoding_core::session::runner::Local,
    ycoding_core::resources::domain_state::DomainState<ycoding_core::resources::agent::Service>,
    Arc<ycoding_core::tools::registry::Registry>,
) {
    use ycoding_core::{
        resources::{agent, attachment_store, catalog::Catalog},
        session::{
            runner::{Local, Services, WallClock},
            store::Service,
        },
        tools::registry::Registry,
    };
    let source: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../packages/core/test/plugin/fixtures/models-dev-reasoning.json"
    ))
    .unwrap();
    let mut record = source["openai"].clone();
    record["id"] = integration.into();
    let source = serde_json::json!({integration:record});
    let mut catalog =
        Catalog::new(models_dev::normalize(&parse_json(&source.to_string()).unwrap()).unwrap());
    let package = if integration == "anthropic" {
        "@ycoding-ai/ai/providers/anthropic"
    } else {
        "@ycoding-ai/ai/providers/openai-compatible"
    };
    let model_id = if integration == "anthropic" {
        options.anthropic_model
    } else {
        "fixture"
    };
    let mut settings = serde_json::json!({"baseURL":format!("{endpoint}/v1")});
    if let Some(api_key) = options.api_key {
        settings["apiKey"] = api_key.into();
    }
    catalog.configure(&[parse_json(&serde_json::json!({"model":{"providerID":integration,"model":"gpt-reasoning"},"providers":{integration:{"package":package,"settings":settings,"models":{"gpt-reasoning":{"modelID":model_id}}}}}).to_string()).unwrap()]).unwrap();
    let catalog = options.catalog.unwrap_or(catalog);
    let clock: Arc<dyn ycoding_core::session::runner::Clock> = Arc::new(WallClock);
    let agents =
        ycoding_core::resources::domain_state::DomainState::new(agent::Service::new(vec![
            agent::empty("build".into()),
        ]));
    let tools = Arc::new(Registry::new(
        Arc::new(ycoding_core::resources::tool_output_store::Store::new(
            &ycoding_core::resources::config::Roots::development(&options.scratch.map_or_else(
                || std::env::temp_dir().join("ycoding-claude-runner-output"),
                |root| root.join("runner-output"),
            ))
            .unwrap(),
        )),
        None,
        Default::default(),
        Arc::new(|left, right| left.cmp(right)),
    ));
    let local = Local::new(Services {
        generation: ycoding_core::generation_activity::Service::new(clock.now(), clock.nanos()),
        snapshots: None,
        store: Service::new(store.client()),
        events: ycoding_core::event_feed::Feed::attach(&store.client()),
        location: ycoding_schema::location::Ref::decode(
            &parse_json(r#"{"directory":"/project"}"#).unwrap(),
        )
        .unwrap(),
        models: Arc::new(model::Resolver::new(catalog)),
        agents: agents.clone(),
        credentials: credential::Service::new(store.client()),
        tools: tools.clone(),
        attachments: Arc::new(
            attachment_store::Store::new(options.scratch.map_or_else(
                || std::env::temp_dir().join("ycoding-claude-runner-attachments"),
                |root| root.join("runner-attachments"),
            ))
            .unwrap(),
        ),
        instructions: Vec::new(),
        analysis: None,
        clock,
        executor: Arc::new(Executor::new(Executor::http_client().unwrap())),
        compaction: Default::default(),
        guardrails: guardrails::guardrails(store),
        helpers: Default::default(),
        cursor: None,
        skill_resolver: None,
        configuration: None,
        image_analyzer: None,
        extensions: Vec::new(),
        session_tools: None,
        auth: preparation,
        claude,
    });
    (local, agents, tools)
}
async fn admit(store: &ycoding_store::Store) {
    admit_prompt(store, "msg_input", "evt_input", "Answer the prompt").await;
}

async fn admit_prompt(store: &ycoding_store::Store, message_id: &str, event_id: &str, text: &str) {
    use ycoding_core::session::{pending, store::Service};
    let input =
        serde_json::json!({ "type": "user", "data": { "text": text }, "delivery": "steer" });
    Service::new(store.client())
        .admit(pending::Request {
            id: ycoding_schema::session_message::Id::new(message_id).unwrap(),
            session_id: ycoding_schema::session::Id::new("ses_one").unwrap(),
            input: ycoding_schema::session_pending::Message::decode(
                &parse_json(&input.to_string()).unwrap(),
            )
            .unwrap(),
            event_id: ycoding_schema::event::Id::new(event_id).unwrap(),
            created: 1,
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn runner_prepares_expired_openai_and_xai_oauth_before_native_request_construction() {
    const CHAT: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":null}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":1}}\n\ndata: [DONE]\n\n";
    for integration in ["openai", "xai"] {
        let store = support::store();
        let credentials = credential::Service::new(store.client());
        let value = ycoding_schema::credential::Value::OAuth(ycoding_schema::credential::OAuth {
            method_id: ycoding_schema::integration_id::IntegrationMethodId::new("browser").unwrap(),
            access: "fixture-expired".into(),
            refresh: "fixture-refresh".into(),
            expires: ycoding_schema::schema::NonNegativeInt::new(1).unwrap(),
            metadata: None,
        });
        let profile = credentials
            .create(
                "profile".into(),
                integration.into(),
                Some("Work".into()),
                ycoding_store::resources::Secret::new(ycoding_schema::DomainEncode::encode(&value))
                    .unwrap(),
                1,
            )
            .await
            .unwrap();
        let mut fixture = Fixture::new(vec![(200, "0", "{\"access_token\":\"fixture-prepared\",\"refresh_token\":\"fixture-rotated\",\"expires_in\":3600}"), (200, "0", CHAT)]).await;
        let preparation = ycoding_core::resources::auth::Preparation {
            clients: BTreeMap::from([(
                integration.into(),
                Client::new(&fixture.endpoint, "fixture").unwrap(),
            )]),
            cursor: None,
            providers: None,
        };
        admit(&store).await;
        let coordinator =
            ycoding_core::session::run_coordinator::Coordinator::new(Arc::new(runner(
                &store,
                integration,
                &fixture.endpoint,
                Some(preparation),
                None,
            )));
        coordinator
            .run(&ycoding_schema::session::Id::new("ses_one").unwrap())
            .await
            .unwrap();
        fixture.finish().await;
        let requests = fixture.requests.lock().unwrap().clone();
        assert!(
            requests[0].starts_with("POST /oauth/token ")
                || requests[0].starts_with("POST /token ")
        );
        assert!(requests[0].contains("fixture-refresh"));
        assert!(requests[1].contains("authorization: Bearer fixture-prepared"));
        assert!(!requests[1].contains("fixture-expired"));
        let current = credentials.get(profile.id()).unwrap().unwrap();
        assert_eq!(current.account_generation(), profile.account_generation());
        assert!(
            stringify_json(&current.secret().domain().unwrap().encode())
                .contains("fixture-prepared")
        );
        coordinator.shutdown().await.unwrap();
        credentials.shutdown().await.unwrap();
        store.shutdown().unwrap();
    }
}

#[tokio::test]
async fn runner_exchanges_stored_cursor_api_key_before_route_authentication() {
    const CHAT: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":null}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":1}}\n\ndata: [DONE]\n\n";
    let store = support::store();
    let credentials = credential::Service::new(store.client());
    credentials
        .create(
            "profile".into(),
            "cursor".into(),
            Some("Work".into()),
            ycoding_store::resources::Secret::new(
                parse_json(r#"{"type":"key","key":"crsr_fixture"}"#).unwrap(),
            )
            .unwrap(),
            1,
        )
        .await
        .unwrap();
    let mut fixture = Fixture::new(vec![
        (
            200,
            "0",
            "{\"accessToken\":\"fixture-cursor-jwt\",\"refreshToken\":\"fixture-cursor-refresh\"}",
        ),
        (200, "0", CHAT),
    ])
    .await;
    let client = Client::new(&fixture.endpoint, "fixture").unwrap();
    let cursor = ycoding_core::resources::auth::cursor::Store::new(client.clone());
    let preparation = ycoding_core::resources::auth::Preparation {
        clients: BTreeMap::from([("cursor".into(), client)]),
        cursor: Some(cursor.clone()),
        providers: None,
    };
    admit(&store).await;
    let coordinator = ycoding_core::session::run_coordinator::Coordinator::new(Arc::new(runner(
        &store,
        "cursor",
        &fixture.endpoint,
        Some(preparation),
        None,
    )));
    coordinator
        .run(&ycoding_schema::session::Id::new("ses_one").unwrap())
        .await
        .unwrap();
    fixture.finish().await;
    let requests = fixture.requests.lock().unwrap().clone();
    assert!(requests[0].starts_with("POST /auth/exchange_user_api_key "));
    assert!(requests[0].contains("authorization: Bearer crsr_fixture"));
    assert!(requests[1].contains("authorization: Bearer fixture-cursor-jwt"));
    assert!(!requests[1].contains("crsr_fixture"));
    coordinator.shutdown().await.unwrap();
    cursor.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

#[tokio::test]
async fn anthropic_configured_catalog_and_api_key_failures_still_block_publication() {
    use ycoding_core::resources::{
        catalog::{AccountCatalog, Catalog},
        config::{Configuration, LoadOptions, Roots},
    };

    let profiles = Profiles::new();
    let fixture = Fixture::new(vec![(503, "fixture", "fixture")]).await;
    let store = support::store();
    let credentials = credential::Service::new(store.client());
    let discovery = models_dev::Service::new(models_dev::Options {
        source: "offline".into(),
        cache: profiles.0.join("catalog.json"),
        file: None,
        bundled: Some(
            parse_json(include_str!(
                "../../../../packages/core/test/plugin/fixtures/models-dev-reasoning.json"
            ))
            .unwrap(),
        ),
        fetch: false,
        user_agent: "fixture".into(),
    })
    .unwrap();
    let options = LoadOptions {
        directory: profiles.0.clone(),
        roots: Roots::development(&profiles.0).unwrap(),
        project: false,
        file: None,
        content: None,
        env: Default::default(),
    };
    let configured = Configuration::load(LoadOptions {
        content: Some(
            serde_json::json!({"providers":{"anthropic":{
                "catalog":{"source":"openai-models"},
                "settings":{"baseURL":format!("{}/v1", fixture.endpoint)}
            }}})
            .to_string(),
        ),
        ..options.clone()
    })
    .unwrap();
    let mut accounts = AccountCatalog::new(Default::default(), BTreeMap::new()).unwrap();
    assert!(matches!(
        Catalog::compose_current(
            &discovery,
            &configured,
            &credentials,
            &mut accounts,
            100,
            true
        )
        .await,
        Err(models_dev::Error::Request)
    ));
    assert!(matches!(
        fixture.requests.lock().unwrap().as_slice(),
        [request] if request.starts_with("GET /v1/models ")
    ));

    credentials
        .create(
            "key".into(),
            "anthropic".into(),
            Some("API".into()),
            ycoding_store::resources::Secret::new(
                parse_json(r#"{"type":"key","key":"\uD800"}"#).unwrap(),
            )
            .unwrap(),
            1,
        )
        .await
        .unwrap();
    let configuration = Configuration::load(options).unwrap();
    assert!(matches!(
        Catalog::compose_current(
            &discovery,
            &configuration,
            &credentials,
            &mut accounts,
            101,
            true
        )
        .await,
        Err(models_dev::Error::Request)
    ));
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

#[tokio::test]
async fn account_catalog_fences_managed_claude_inventory_and_keeps_api_key_models() {
    use ycoding_core::resources::auth::integration::Registry;
    use ycoding_core::resources::catalog::{AccountCatalog, Catalog};
    use ycoding_schema::connection::{CredentialKind, CredentialStatus, Info};
    use ycoding_schema::model::{Id, ProfileName};
    let profiles = Profiles::new();
    profiles.write(A, "fixture-expired-claude-token", 2);
    let fixture = Fixture::new(vec![(200, "0.25", SUCCESS)]).await;
    let accounts = profiles
        .store(&fixture.endpoint)
        .with_cli_environment(&BTreeMap::from([(
            "YCODING_CLAUDE_NODE".into(),
            profiles.0.join("missing-node").to_str().unwrap().into(),
        )]))
        .await;
    let store = support::store();
    let credentials = credential::Service::new(store.client());
    let api_value = ycoding_schema::credential::Value::Key(ycoding_schema::credential::Key {
        key: "fixture-api-key".into(),
        metadata: None,
    });
    let api_key = credentials
        .create(
            "key".into(),
            "anthropic".into(),
            Some("API".into()),
            ycoding_store::resources::Secret::new(api_value.encode()).unwrap(),
            1,
        )
        .await
        .unwrap();
    let managed = selected(&credentials, A, "Personal").await;
    let saved = vec![managed.clone(), api_key.clone()];
    let raw = parse_json(include_str!(
        "../../../../packages/core/test/plugin/fixtures/models-dev-reasoning.json"
    ))
    .unwrap();
    let mut catalog = Catalog::new(models_dev::normalize(&raw).unwrap());
    let registry = Registry::prepared(
        credentials.clone(),
        Default::default(),
        Default::default(),
        Some(host(&store, accounts.clone(), credentials.clone())),
    );
    let endpoints = catalog.clone();
    let _registered = registry
        .transform(move |draft| draft.register_endpoints(&endpoints))
        .unwrap();
    let anthropic = provider::Id("anthropic".into());
    let model: Id = "claude-budget".into();
    let baseline = catalog.get(&anthropic, &model, None, &saved).unwrap();
    catalog.account_update(&managed, anthropic.clone(), vec![baseline.clone()]);
    let mut inventory = AccountCatalog::new(Default::default(), BTreeMap::new()).unwrap();
    inventory.claude = Some(accounts.clone());
    let diagnostics = inventory
        .reconcile(&mut catalog, &credentials, 100, true)
        .await
        .unwrap();
    assert!(diagnostics.is_empty());
    assert!(
        catalog
            .get(
                &anthropic,
                &model,
                Some(&ProfileName("Personal".into())),
                &saved
            )
            .is_none()
    );
    assert!(catalog.for_connection(&baseline, Some(&managed)).is_none());
    assert!(
        catalog
            .get(&anthropic, &model, Some(&ProfileName("API".into())), &saved)
            .is_some()
    );
    assert!(catalog.for_connection(&baseline, Some(&api_key)).is_some());
    let integration = registry.get(&"anthropic".into()).unwrap().unwrap();
    let connected = integration
        .connections
        .iter()
        .filter_map(|connection| match connection {
            Info::Credential(info) => Some(info),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(connected.iter().any(|info| {
        info.label.as_str() == Some("Personal")
            && info.kind == Some(CredentialKind::Oauth)
            && info.status == Some(CredentialStatus::Connected)
            && info.message.as_ref().and_then(|message| message.as_str())
                == Some(if cfg!(unix) {
                    "The configured Node.js executable is unavailable"
                } else {
                    "Claude Code model execution requires macOS or Linux"
                })
    }));
    assert!(connected.iter().any(|info| {
        info.label.as_str() == Some("API")
            && info.kind == Some(CredentialKind::Key)
            && info.status == Some(CredentialStatus::Connected)
            && info.message.is_none()
    }));
    assert!(fixture.requests.lock().unwrap().is_empty());
    assert_eq!(
        credentials.current_account(&managed).unwrap().id(),
        managed.id()
    );
    registry.shutdown().await.unwrap();
    accounts.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

#[tokio::test]
async fn runner_blocks_managed_claude_before_resolving_tokens_or_falling_back() {
    let profiles = Profiles::new();
    profiles.write(A, "fixture-claude-token", FRESH);
    let store = support::store();
    let credentials = credential::Service::new(store.client());
    let api_key = ycoding_schema::credential::Value::Key(ycoding_schema::credential::Key {
        key: "fixture-api-key".into(),
        metadata: None,
    });
    let api_key = ycoding_store::resources::Secret::new(api_key.encode()).unwrap();
    credentials
        .create(
            "key".into(),
            "anthropic".into(),
            Some("API".into()),
            api_key,
            1,
        )
        .await
        .unwrap();
    let managed = selected(&credentials, A, "Personal").await;
    let fixture = Fixture::new(vec![(200, "0.25", SUCCESS)]).await;
    admit(&store).await;
    let host = host(
        &store,
        profiles.store(&fixture.endpoint),
        credentials.clone(),
    );
    let coordinator = ycoding_core::session::run_coordinator::Coordinator::new(Arc::new(runner(
        &store,
        "anthropic",
        &fixture.endpoint,
        None,
        Some(host.clone()),
    )));
    let failure = coordinator
        .run(&ycoding_schema::session::Id::new("ses_one").unwrap())
        .await
        .unwrap_err();
    assert!(failure.to_string().contains(claude::CLI_REQUIRED));
    assert!(fixture.requests.lock().unwrap().is_empty());
    let saved = credentials.current_account(&managed).unwrap();
    assert_eq!(saved.id(), managed.id());
    assert_eq!(saved.label().as_str(), Some("Personal"));
    assert!(saved.active());
    coordinator.shutdown().await.unwrap();
    host.accounts.shutdown().await.unwrap();
    host.quota.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

const SIGNATURE_BINDING_ERROR_WITH_SYNTHETIC_REQUEST_ID: &str = r#"{"type":"error","error":{"type":"invalid_request_error","message":"messages.2.content.0: Invalid `signature` in `thinking` block. The block is bound to a different conversation. Remove the block, or set `thinking.block_binding.prefix_mismatch_behavior` to \"drop_block\"."},"request_id":"req_synthetic_binding_error"}"#;

async fn replay_after_top_level_system_and_tools_change(
    changed_system: &str,
    responses: Vec<(u16, &'static str)>,
) -> (Vec<String>, bool, String) {
    use std::sync::atomic::AtomicUsize;
    use ycoding_core::tools::registry::{DynamicTool, Options};
    const FIRST: &str = concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":1}}}\n\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"fixture-signature\"}}\n\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"call_once\",\"name\":\"echo\",\"input\":{}}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"value\\\":\\\"once\\\"}\"}}\n\n",
        "data: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":1}}\n\n",
        "data: {\"type\":\"message_stop\"}\n\n",
    );
    let profiles = Profiles::new();
    let store = support::store();
    let scripted = 2 + responses.len();
    let mut script = vec![(200, "0", FIRST), (200, "0", SUCCESS)];
    script.extend(
        responses
            .into_iter()
            .map(|(status, body)| (status, "0", body)),
    );
    let mut fixture = Fixture::validated(script, |index, request| {
        if index >= 3 {
            assert_binding_controls(request);
        } else {
            assert!(!request.contains(BINDING_CONTROL));
        }
    })
    .await;
    let (local, agents, tools) = runner_fixture(
        &store,
        "anthropic",
        &fixture.endpoint,
        None,
        None,
        RunnerOptions {
            scratch: Some(&profiles.0),
            anthropic_model: "claude-opus-5-5",
            api_key: Some("fixture-api-key"),
            catalog: None,
        },
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let echo = |description: &'static str| {
        let effect = calls.clone();
        Arc::new(DynamicTool::new(
            description,
            parse_json(r#"{"type":"object","properties":{"value":{"type":"string"}}}"#).unwrap(),
            None,
            None,
            move |input, _| {
                let effect = effect.clone();
                Box::pin(async move {
                    effect.fetch_add(1, Ordering::SeqCst);
                    Ok(ycoding_ai::llm::ToolOutput {
                        structured: input,
                        content: Vec::new(),
                    })
                })
            },
        ))
    };
    let mut agent = ycoding_core::resources::agent::empty("build".into());
    agent.system = Some("original system".into());
    agents.publish(ycoding_core::resources::agent::Service::new(vec![
        agent.clone(),
    ]));
    let original = tools
        .register(
            vec![("echo".into(), echo("Original echo"))],
            Options::direct(),
        )
        .unwrap();
    admit(&store).await;
    let coordinator = ycoding_core::session::run_coordinator::Coordinator::new(Arc::new(local));
    let session = ycoding_schema::session::Id::new("ses_one").unwrap();
    coordinator.run(&session).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let service = ycoding_core::session::store::Service::new(store.client());
    let before = service.model_history(&session).unwrap();
    drop(original);
    let _changed = tools
        .register(
            vec![("echo".into(), echo("Changed echo"))],
            Options::direct(),
        )
        .unwrap();
    agent.system = Some(changed_system.into());
    agents.publish(ycoding_core::resources::agent::Service::new(vec![agent]));
    service
        .admit(ycoding_core::session::pending::Request {
            id: ycoding_schema::session_message::Id::new("msg_next").unwrap(),
            session_id: session.clone(),
            input: ycoding_schema::session_pending::Message::decode(
                &parse_json(r#"{"type":"user","data":{"text":"Continue"},"delivery":"steer"}"#)
                    .unwrap(),
            )
            .unwrap(),
            event_id: ycoding_schema::event::Id::new("evt_next").unwrap(),
            created: 2,
        })
        .await
        .unwrap();
    let outcome = coordinator.run(&session).await;
    let requests = fixture.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), scripted, "{outcome:?}");
    fixture.finish().await;
    let first = request_body(&requests[0]);
    let replay = request_body(&requests[2]);
    assert_ne!(first["system"], replay["system"]);
    assert_ne!(first["tools"], replay["tools"]);
    assert!(requests[2].contains("fixture-signature"));
    assert!(requests[2].matches("call_once").count() >= 2);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let after = service.model_history(&session).unwrap();
    assert!(after.len() >= before.len());
    assert_eq!(after[..before.len()], before[..]);
    coordinator.shutdown().await.unwrap();
    store.shutdown().unwrap();
    (requests, outcome.is_ok(), format!("{outcome:?}"))
}

#[tokio::test]
async fn runner_recovers_direct_route_binding_error_after_top_level_system_and_tools_change() {
    let appended_line = "Make no mistakes. :)";
    let changed_system = format!("original system\n{appended_line}");
    let (requests, succeeded, outcome) = replay_after_top_level_system_and_tools_change(
        &changed_system,
        vec![
            (400, SIGNATURE_BINDING_ERROR_WITH_SYNTHETIC_REQUEST_ID),
            (200, SUCCESS),
        ],
    )
    .await;
    assert!(succeeded, "{outcome}");
    assert_eq!(requests.len(), 4);
    let system_text = |request: &str| {
        request_body(request)["system"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|block| block["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert_eq!(system_text(&requests[0]), "original system");
    assert_eq!(system_text(&requests[2]), changed_system);
    assert_unchanged_retry(&requests[2], &requests[3]);
    assert_eq!(request_body(&requests[3])["thinking"]["type"], "adaptive");
}

#[tokio::test]
async fn runner_surfaces_direct_route_signature_error_when_binding_recovery_is_exhausted() {
    let (requests, succeeded, outcome) = replay_after_top_level_system_and_tools_change(
        "changed system",
        vec![
            (400, SIGNATURE_BINDING_ERROR_WITH_SYNTHETIC_REQUEST_ID),
            (400, SIGNATURE_BINDING_ERROR_WITH_SYNTHETIC_REQUEST_ID),
        ],
    )
    .await;
    assert!(!succeeded);
    assert_eq!(requests.len(), 4);
    assert_binding_controls(&requests[3]);
    assert!(outcome.contains("messages.2.content.0"), "{outcome}");
    assert!(
        outcome.contains("Invalid `signature` in `thinking` block"),
        "{outcome}"
    );
}

fn p1_settings() -> Settings {
    Settings {
        beta_flags: String::new(),
        debug_file: None,
    }
}

struct P1Account(&'static str);
impl Account for P1Account {
    fn resolve(&self, _force_refresh: bool) -> Resolution<'_> {
        Box::pin(async move {
            Ok(Credentials {
                access_token: Secret::new("fixture-access"),
                subscription_type: None,
            })
        })
    }
    fn observe(
        &self,
        _observation: ycoding_schema::provider_usage::Observation,
    ) -> Result<(), claude_code::ObservationError> {
        Ok(())
    }
    fn profile_source(&self) -> Option<String> {
        Some(self.0.into())
    }
}

#[test]
fn claude_code_account_retains_protocol_betas_without_cli_identity() {
    let incoming = reqwest::header::HeaderMap::from_iter([(
        reqwest::header::HeaderName::from_static("anthropic-beta"),
        reqwest::header::HeaderValue::from_static(
            "advisor-tool-2026-03-01,extended-cache-ttl-2025-04-11,custom-feature",
        ),
    )]);
    let headers = claude_code::headers(
        incoming,
        &Credentials {
            access_token: Secret::new("fixture-access"),
            subscription_type: None,
        },
        &"claude-opus-5".into(),
        &p1_settings(),
        &std::collections::BTreeSet::new(),
    )
    .unwrap();
    assert!(!headers.contains_key("x-stainless-package-version"));
    assert!(!headers.contains_key("user-agent"));
    assert_eq!(
        headers["anthropic-beta"],
        "oauth-2025-04-20,interleaved-thinking-2025-05-14,context-management-2025-06-27,prompt-caching-scope-2026-01-05,thinking-token-count-2026-05-13,effort-2025-11-24,custom-feature"
    );
}

#[test]
fn claude_code_account_does_not_serialize_profile_as_device_identity() {
    let body = |source: &'static str| {
        let route = claude_code::route(Arc::new(P1Account(source)), p1_settings());
        let mut request = Request::new(route.model("claude-opus-5"));
        request.cache = Policy::None;
        request.messages = vec![Message::user("hello")];
        request
            .http
            .headers
            .insert("x-session-id".into(), "ses_parity".into());
        let prepared = request.model.route.prepare(&request).unwrap();
        serde_json::from_str::<serde_json::Value>(&prepared.encoded_body).unwrap()
    };
    let first = body("profile-a-u2");
    assert!(first["metadata"].get("user_id").is_none());
    assert_eq!(first, body("profile-b-u2"));
}

#[tokio::test]
async fn claude_code_betas_latch_per_profile_session_and_model() {
    let mut fixture = Fixture::new(vec![
        (
            429,
            "0.1",
            r#"{"error":{"message":"You're out of extra usage"}}"#,
        ),
        (200, "0.1", SUCCESS),
        (200, "0.1", SUCCESS),
    ])
    .await;
    let mut route = claude_code::route(Arc::new(P1Account("profile-latch-u2")), p1_settings());
    route.endpoint.base_url = format!("{}/v1", fixture.endpoint);
    let mut request = Request::new(route.model("claude-opus-5"));
    request.cache = Policy::None;
    request.messages = vec![Message::user("hello")];
    request
        .http
        .headers
        .insert("x-session-id".into(), "ses_latch_u2".into());
    request.tools = vec![ToolDefinition {
        name: "lookup".into(),
        description: "Lookup".into(),
        input_schema: parse_json(r#"{"type":"object","properties":{}}"#).unwrap(),
        output_schema: None,
        cache: Some(Hint::ephemeral(Some(3600.0))),
        metadata: None,
        native: None,
    }];
    let executor = Executor::new(Executor::http_client().unwrap());
    executor.generate(&request).await.unwrap();
    request.tools.clear();
    executor.generate(&request).await.unwrap();
    fixture.finish().await;
    let requests = fixture.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 3);
    let betas = |request: &str| {
        request
            .lines()
            .find_map(|line| line.strip_prefix("anthropic-beta: "))
            .unwrap()
            .to_owned()
    };
    assert!(
        !betas(&requests[0]).contains("advisor-tool"),
        "{}",
        requests[0]
    );
    assert!(
        betas(&requests[0]).contains("extended-cache-ttl-2025-04-11"),
        "{}",
        requests[0]
    );
    assert!(
        betas(&requests[0]).contains("interleaved-thinking-2025-05-14"),
        "{}",
        requests[0]
    );
    assert_eq!(betas(&requests[2]), betas(&requests[1]));
    assert!(!betas(&requests[1]).contains("interleaved-thinking-2025-05-14"));
    assert!(betas(&requests[2]).contains("extended-cache-ttl-2025-04-11"));
}
