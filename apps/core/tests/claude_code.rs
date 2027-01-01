use compio::{
    BufResult,
    io::{AsyncRead, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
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
            "fixtures/model-catalog/models-dev-reasoning.json"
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
#[compio::test]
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
#[compio::test]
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
#[compio::test]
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
    let mut attempt = claude::Enrollment::start(
        source.clone(),
        "work",
        &[executable.display().to_string()],
        &env,
    )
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
#[compio::test]
async fn cli_inventory_stays_with_the_selected_subscription_profile() {
    use std::os::unix::fs::PermissionsExt;
    use ycoding_core::resources::auth::integration::Registry;
    use ycoding_core::resources::catalog::{AccountCatalog, Catalog};
    use ycoding_schema::{connection, model::ProfileName};

    let profiles = Profiles::new();
    profiles.write(A, "fixture-claude-a", FRESH);
    profiles.write(B, "fixture-claude-b", FRESH);
    let root = profiles.0.canonicalize().unwrap();
    let cli = root.join("claude");
    std::fs::write(&cli, r##"#!/bin/sh
case "$*" in
  --version) printf '2.1.334 (Claude Code)\n' ;;
  '--setting-sources  auth status') [ "$#" -eq 4 ] && [ -z "$2" ] || exit 2
    printf '{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty","configDirectory":"%s"}\n' "$CLAUDE_CONFIG_DIR" ;;
  *) exit 1 ;;
esac
"##).unwrap();
    let adapter = root.join("claude-agent-acp");
    std::fs::write(&adapter, r##"#!/bin/sh
[ -z "$ANTHROPIC_API_KEY" ] && [ -d "$CLAUDE_CONFIG_DIR" ] && [ "$PWD" != "$CLAUDE_CONFIG_DIR" ] || exit 1
[ -z "$(/bin/ls -A "$PWD")" ] || exit 4
case "$(/bin/ls -ld "$PWD")" in drwx------*) ;; *) exit 5 ;; esac
while IFS= read -r request; do
  id=$(printf '%s' "$request" | /usr/bin/sed -En 's/.*"id":("[^"]*"|[0-9]+)[,}].*/\1/p')
  [ -n "$id" ] || exit 6
  case "$request" in
    *'"method":"initialize"'*) result='{"protocolVersion":1,"agentInfo":{"name":"@agentclientprotocol/claude-agent-acp","version":"0.114.0"},"agentCapabilities":{"sessionCapabilities":{"systemPrompt":{"mode":{"override":{}}}}},"authMethods":[]}' ;;
    *'"method":"auth/status"'*)
      if [ -f "$CLAUDE_CONFIG_DIR/fail-auth" ]; then
        printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32603,"message":"fixture-private-adapter-output"}}\n' "$id"
        continue
      fi
      case "$CLAUDE_CONFIG_DIR" in
        */11111111-1111-4111-8111-111111111111) identity=account ;;
        *) if [ -f "$CLAUDE_CONFIG_DIR/ready" ]; then identity=account; else identity=api_key; fi ;;
      esac
      result=$(printf '{"state":"authenticated","accounts":[{"active":true,"label":"Fixture","_meta":{"claudeCode":{"kind":"%s","plan":"max"}}}]}' "$identity") ;;
    *'"method":"session/new"'*)
      for field in '"cwd":"'"$PWD"'"' '"mcpServers":[]' '"strictMcpConfig":true' '"tools":[]'; do
        case "$request" in *"$field"*) ;; *) exit 2 ;; esac
      done
      result='{"sessionId":"11111111-1111-4111-8111-111111111111","configOptions":[{"id":"model","name":"Model","category":"model","type":"select","currentValue":"claude-budget","options":[{"value":"claude-budget","name":"Fixture Claude"},{"value":"legacy-toggle","name":"Toggle"},{"value":"legacy-opus-a","name":"Opus 4.5"},{"value":"legacy-opus-b","name":"Claude Opus 4.5"}]},{"id":"effort","name":"Effort","category":"thought_level","type":"select","currentValue":"default","options":[{"value":"default","name":"Default"},{"value":"low","name":"Low"}]}]}' ;;
    *'"method":"session/set_config_option"'*'"configId":"model"'*'"value":"legacy-toggle"'*)
      result='{"configOptions":[{"id":"model","name":"Model","category":"model","type":"select","currentValue":"legacy-toggle","options":[{"value":"claude-budget","name":"Fixture Claude"},{"value":"legacy-toggle","name":"Toggle"},{"value":"legacy-opus-a","name":"Opus 4.5"},{"value":"legacy-opus-b","name":"Claude Opus 4.5"}]}]}' ;;
    *) exit 3 ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$result"
done
"##).unwrap();
    for path in [&cli, &adapter] {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let fixture = Fixture::new(Vec::new()).await;
    let accounts = profiles
        .store(&fixture.endpoint)
        .with_cli_environment(&BTreeMap::from([
            (
                "YCODING_CLAUDE_EXECUTABLE".into(),
                cli.to_str().unwrap().into(),
            ),
            (
                "YCODING_CLAUDE_AGENT_ACP".into(),
                adapter.to_str().unwrap().into(),
            ),
            ("ANTHROPIC_API_KEY".into(), "fixture-conflicting-key".into()),
        ]))
        .await;
    let store = support::store();
    let credentials = credential::Service::new(store.client());
    let good = selected(&credentials, A, "Personal").await;
    let wrong = selected(&credentials, B, "Wrong").await;
    let saved = vec![good, wrong.clone()];
    let raw = parse_json(include_str!(
        "fixtures/model-catalog/models-dev-reasoning.json"
    ))
    .unwrap();
    let mut catalog = Catalog::new(models_dev::normalize(&raw).unwrap());
    catalog.set_anthropic_route(claude::Route::Acp);
    let claude_host = host(&store, accounts.clone(), credentials.clone());
    let registry = Registry::prepared(
        credentials.clone(),
        Default::default(),
        Default::default(),
        Some(claude_host.clone()),
    );
    let endpoints = catalog.clone();
    let _registered = registry
        .transform(move |draft| draft.register_endpoints(&endpoints))
        .unwrap();
    let mut inventory = AccountCatalog::new(Default::default(), BTreeMap::new()).unwrap();
    inventory.claude = Some(accounts.clone());
    inventory
        .reconcile(&mut catalog, &credentials, 100, true)
        .await
        .unwrap();
    let provider = provider::Id("anthropic".into());
    let id = "claude-budget".into();
    let available = catalog
        .get(
            &provider,
            &id,
            Some(&ProfileName("Personal".into())),
            &saved,
        )
        .unwrap();
    assert_eq!(
        available
            .variants
            .iter()
            .map(|variant| variant.id.as_str())
            .collect::<Vec<_>>(),
        [Some("low")]
    );
    let candidate = catalog
        .get(
            &provider,
            &"claude-toggle".into(),
            Some(&ProfileName("Personal".into())),
            &saved,
        )
        .unwrap();
    assert!(candidate.variants.is_empty());
    assert!(
        catalog
            .get(
                &provider,
                &"claude-opus-4-5".into(),
                Some(&ProfileName("Personal".into())),
                &saved
            )
            .is_none()
    );
    assert!(
        catalog
            .get(&provider, &id, Some(&ProfileName("Wrong".into())), &saved)
            .is_none()
    );
    let connection = |label| {
        registry
            .get(&"anthropic".into())
            .unwrap()
            .unwrap()
            .connections
            .into_iter()
            .find_map(|info| match info {
                connection::Info::Credential(info) if info.label.as_str() == Some(label) => {
                    Some(info)
                }
                _ => None,
            })
            .unwrap()
    };
    let failed = connection("Wrong");
    assert_eq!(failed.status, Some(connection::CredentialStatus::Connected));
    assert!(failed.message.is_some());
    assert!(connection("Personal").message.is_none());

    std::fs::write(root.join(B).join("fail-auth"), "").unwrap();
    inventory
        .reconcile(&mut catalog, &credentials, 101, false)
        .await
        .unwrap();
    let failed = connection("Wrong");
    assert_eq!(failed.status, Some(connection::CredentialStatus::Connected));
    assert_eq!(
        failed.message.as_ref().and_then(|message| message.as_str()),
        Some("Claude Agent ACP could not verify subscription status during model discovery")
    );
    assert!(connection("Personal").message.is_none());

    let replacement = selected(&credentials, B, "Wrong").await;
    assert_eq!(replacement.id(), wrong.id());
    assert_ne!(replacement.account_generation(), wrong.account_generation());
    assert!(connection("Wrong").message.is_none());
    std::fs::remove_file(root.join(B).join("fail-auth")).unwrap();
    std::fs::write(root.join(B).join("ready"), "").unwrap();
    inventory
        .reconcile(&mut catalog, &credentials, 102, false)
        .await
        .unwrap();
    let saved = credentials.all().unwrap();
    let listed = catalog.available(&saved);
    for model_id in [id, "claude-toggle".into()] {
        let profiles = listed
            .iter()
            .find(|model| model.id == model_id && model.provider_id == provider)
            .and_then(|model| model.profiles.as_deref())
            .unwrap();
        assert_eq!(profiles.len(), 2);
        assert!(
            profiles
                .iter()
                .any(|profile| { profile.name.0.as_str() == Some("Personal") && !profile.active })
        );
        assert!(
            profiles
                .iter()
                .any(|profile| { profile.name.0.as_str() == Some("Wrong") && profile.active })
        );
    }
    assert!(connection("Wrong").message.is_none());
    assert!(fixture.requests.lock().unwrap().is_empty());
    registry.shutdown().await.unwrap();
    claude_host.quota.shutdown().await.unwrap();
    accounts.shutdown().await.unwrap();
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
        policy: None,
        quota: quota::Service::new(credentials.clone(), quota::Endpoints(BTreeMap::new())).unwrap(),
        credentials,
        sessions: ycoding_core::session::store::Service::new(store.client()),
        settings: ycoding_ai::claude_code::Settings {
            version: "2.1.358".into(),
            entrypoint: "sdk-cli".into(),
            user_agent: "claude-cli/2.1.358 (external, sdk-cli)".into(),
            beta_flags: String::new(),
            debug_file: None,
        },
    }
}
struct Fixture {
    endpoint: String,
    requests: Arc<Mutex<Vec<String>>>,
    task: Option<ycoding_core::exec::TaskHandle<()>>,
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
        let task = ycoding_core::exec::spawn_local(async move {
            for (index, (status, headers, body)) in responses.into_iter().enumerate() {
                let (mut socket, _) =
                    ycoding_core::exec::timeout(Duration::from_secs(10), listener.accept())
                        .await
                        .unwrap()
                        .unwrap();
                let request = read_request(&mut socket).await;
                validate(index, &request);
                captured.lock().unwrap().push(request);
                socket.write_all(format!("HTTP/1.1 {status} Fixture\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())).await.0.unwrap();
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
        if let Some(task) = &mut self.task {
            task.abort();
        }
    }
}

async fn read_request(socket: &mut TcpStream) -> String {
    ycoding_core::exec::timeout(Duration::from_secs(10), async {
        let mut bytes = Vec::new();
        loop {
            let BufResult(res, chunk) = socket.read(Vec::with_capacity(4096)).await;
            let count = res.unwrap();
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

#[compio::test]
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

#[compio::test]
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
            let mut headers = http::header::HeaderMap::new();
            headers.insert(
                "anthropic-ratelimit-unified-7d-status",
                http::header::HeaderValue::from_static("rejected"),
            );
            headers.insert(
                "anthropic-ratelimit-unified-7d-reset",
                http::header::HeaderValue::from_static("1800000003"),
            );
            headers.insert(
                "anthropic-ratelimit-unified-5h-utilization",
                http::header::HeaderValue::from_static("0.1"),
            );
            headers.insert(
                "anthropic-ratelimit-unified-5h-reset",
                http::header::HeaderValue::from_static("1800000003"),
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

#[compio::test]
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
        let mut headers = http::header::HeaderMap::new();
        for (name, value) in entries {
            headers.insert(*name, http::header::HeaderValue::from_static(value));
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

#[compio::test]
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

#[compio::test]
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

#[compio::test]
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
            Err(model::Error::ProfileUnavailable)
        ));
        let mut acp = info.clone();
        acp.package = Some("@ycoding-ai/ai/providers/claude-agent".into());
        assert!(matches!(
            model::from_catalog_model_with_claude(&acp, Some(&value), None, None),
            Err(model::Error::ClaudeCliUnavailable)
        ));
        assert!(matches!(
            model::from_catalog_model(&info, None),
            Err(model::Error::ClaudeCliUnavailable)
        ));
        let mut alternate = info.clone();
        alternate.provider_id = provider::Id("openai".into());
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
        "fixtures/model-catalog/models-dev-reasoning.json"
    ))
    .unwrap();
    let mut record = source["openai"].clone();
    record["id"] = integration.into();
    let source = serde_json::json!({integration:record});
    let mut catalog =
        Catalog::new(models_dev::normalize(&parse_json(&source.to_string()).unwrap()).unwrap());
    let package = match integration {
        "anthropic" => "@ycoding-ai/ai/providers/anthropic",
        "openai" => "@ycoding-ai/ai/providers/openai",
        _ => "@ycoding-ai/ai/providers/openai-compatible",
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

#[compio::test]
async fn runner_prepares_expired_openai_oauth_before_native_request_construction() {
    const RESPONSES: &str = "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_1\",\"delta\":\"ok\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}}\n\n";
    let integration = "openai";
    let store = support::store();
    store
        .submit(|tx| {
            ycoding_store::session::RevisionTable::insert(
                tx,
                &ycoding_store::session::Revision {
                    session_id: "ses_one".into(),
                    revision: 0,
                    parent_revision: None,
                    manifest_digest: None,
                    covered_through_message_id: None,
                    covered_through_seq: None,
                    activation_event_id: None,
                    activation_sequence: None,
                    time_created: 1,
                },
            )
        })
        .unwrap()
        .await
        .unwrap();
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
    let mut fixture = Fixture::new(vec![
        (
            200,
            "0",
            "{\"access_token\":\"fixture-prepared\",\"refresh_token\":\"fixture-rotated\",\"expires_in\":3600}",
        ),
        (200, "0", RESPONSES),
    ])
    .await;
    let preparation = ycoding_core::resources::auth::Preparation {
        clients: BTreeMap::from([(
            integration.into(),
            Client::new(&fixture.endpoint, "fixture").unwrap(),
        )]),
        antigravity: None,
        grok: None,
        providers: None,
    };
    admit(&store).await;
    let coordinator = ycoding_core::session::run_coordinator::Coordinator::new(Arc::new(runner(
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
        requests[0].starts_with("POST /oauth/token ") || requests[0].starts_with("POST /token ")
    );
    assert!(requests[0].contains("fixture-refresh"));
    assert!(requests[1].contains("authorization: Bearer fixture-prepared"));
    assert!(!requests[1].contains("fixture-expired"));
    let current = credentials.get(profile.id()).unwrap().unwrap();
    assert_eq!(current.account_generation(), profile.account_generation());
    assert!(
        stringify_json(&current.secret().domain().unwrap().encode()).contains("fixture-prepared")
    );
    coordinator.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

#[compio::test]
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
                "fixtures/model-catalog/models-dev-reasoning.json"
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

#[compio::test]
async fn account_catalog_keeps_managed_claude_and_api_key_models() {
    use ycoding_core::resources::auth::integration::Registry;
    use ycoding_core::resources::catalog::{AccountCatalog, Catalog};
    use ycoding_schema::connection::{CredentialKind, CredentialStatus, Info};
    use ycoding_schema::model::{Id, ProfileName};
    let profiles = Profiles::new();
    profiles.write(A, "fixture-claude-token", FRESH);
    let fixture = Fixture::new(vec![(200, "0.25", SUCCESS)]).await;
    let accounts = profiles.store(&fixture.endpoint);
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
        "fixtures/model-catalog/models-dev-reasoning.json"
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
            .is_some()
    );
    assert!(catalog.for_connection(&baseline, Some(&managed)).is_some());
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
            && info.message.is_none()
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

#[compio::test]
async fn runner_routes_managed_claude_directly_without_cli() {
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
    coordinator
        .run(&ycoding_schema::session::Id::new("ses_one").unwrap())
        .await
        .unwrap();
    assert_eq!(fixture.requests.lock().unwrap().len(), 1);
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

#[compio::test]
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
    let composition = include_str!("../src/session/runner/composition.md");
    assert_eq!(
        system_text(&requests[0]),
        format!("original system\n{composition}")
    );
    assert_eq!(
        system_text(&requests[2]),
        format!("{changed_system}\n{composition}")
    );
    assert_unchanged_retry(&requests[2], &requests[3]);
    assert_eq!(request_body(&requests[3])["thinking"]["type"], "adaptive");
}

#[compio::test]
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
        version: "2.1.358".into(),
        entrypoint: "sdk-cli".into(),
        user_agent: "claude-cli/2.1.358 (external, sdk-cli)".into(),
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
    fn billing_sample(&self, _session: &str) -> Option<ycoding_schema::LosslessString> {
        None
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
fn claude_code_2_1_358_identity_betas_and_billing_fingerprint() {
    assert_eq!(p1_settings().version, "2.1.358");
    assert_eq!(
        p1_settings().user_agent,
        "claude-cli/2.1.358 (external, sdk-cli)"
    );
    let incoming = http::header::HeaderMap::from_iter([(
        http::header::HeaderName::from_static("anthropic-beta"),
        http::header::HeaderValue::from_static(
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
    assert_eq!(headers["x-stainless-package-version"], "0.128.0");
    assert_eq!(
        headers["user-agent"],
        "claude-cli/2.1.358 (external, sdk-cli)"
    );
    assert_eq!(
        headers["anthropic-beta"],
        "claude-code-20250219,oauth-2025-04-20,interleaved-thinking-2025-05-14,context-management-2025-06-27,mid-conversation-tool-changes-2026-07-01,thinking-token-count-2026-05-13,effort-2025-11-24,custom-feature"
    );
    let transformed = claude_code::transform_body(
        parse_json(
            r#"{"messages":[{"role":"user","isMeta":true,"content":"ignored"},{"role":"user","content":"Reply with OK"}]}"#,
        )
        .unwrap(),
        &p1_settings(),
        None,
    );
    let transformed: serde_json::Value =
        serde_json::from_str(&stringify_json(&transformed)).unwrap();
    assert_eq!(
        transformed["system"][0]["text"],
        "x-anthropic-billing-header: cc_version=2.1.358.37a; cc_entrypoint=sdk-cli;"
    );
    assert_eq!(
        transformed["system"][1]["text"],
        "You are Claude Code, Anthropic's official CLI for Claude, running within the Claude Agent SDK."
    );
}

#[test]
fn claude_code_profile_identity_is_stable_per_profile_source() {
    let identity = |source: &'static str| {
        let route = claude_code::route(Arc::new(P1Account(source)), p1_settings());
        let mut request = Request::new(route.model("claude-opus-5"));
        request.cache = Policy::None;
        request.messages = vec![Message::user("hello")];
        request
            .http
            .headers
            .insert("x-session-id".into(), "ses_parity".into());
        let prepared = request.model.route.prepare(&request).unwrap();
        let body: serde_json::Value = serde_json::from_str(&prepared.encoded_body).unwrap();
        serde_json::from_str::<serde_json::Value>(body["metadata"]["user_id"].as_str().unwrap())
            .unwrap()
    };
    let first = identity("profile-a-u2");
    assert_eq!(first["account_uuid"], "");
    assert_eq!(first["session_id"], "ses_parity");
    assert_eq!(first["cc_entrypoint"], "sdk-cli");
    let device = first["device_id"].as_str().unwrap();
    assert_eq!(device.len(), 64);
    assert!(device.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert_eq!(identity("profile-a-u2"), first);
    assert_ne!(identity("profile-b-u2")["device_id"], first["device_id"]);
}

#[compio::test]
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
    request.system = vec![ycoding_ai::llm::TextPart {
        text: "system".into(),
        cache: Some(Hint::ephemeral(Some(3600.0))),
        metadata: None,
        provider_metadata: None,
    }];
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

#[cfg(unix)]
#[compio::test]
async fn custom_anthropic_provider_config_does_not_corrupt_claude_acp_account_models() {
    use std::os::unix::fs::PermissionsExt;
    use ycoding_core::resources::catalog::{AccountCatalog, Catalog};
    use ycoding_schema::model::ProfileName;

    let profiles = Profiles::new();
    profiles.write(A, "fixture-claude-a", FRESH);
    let root = profiles.0.canonicalize().unwrap();
    let cli = root.join("claude");
    std::fs::write(&cli, r##"#!/bin/sh
case "$*" in
  --version) printf '2.1.334 (Claude Code)\n' ;;
  '--setting-sources  auth status') [ "$#" -eq 4 ] && [ -z "$2" ] || exit 2
    printf '{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty","configDirectory":"%s"}\n' "$CLAUDE_CONFIG_DIR" ;;
  *) exit 1 ;;
esac
"##).unwrap();
    let adapter = root.join("claude-agent-acp");
    std::fs::write(&adapter, r##"#!/bin/sh
while IFS= read -r request; do
  id=$(printf '%s' "$request" | /usr/bin/sed -En 's/.*"id":("[^"]*"|[0-9]+)[,}].*/\1/p')
  [ -n "$id" ] || exit 6
  case "$request" in
    *'"method":"initialize"'*) result='{"protocolVersion":1,"agentInfo":{"name":"@agentclientprotocol/claude-agent-acp","version":"0.114.0-rc.1"},"agentCapabilities":{"sessionCapabilities":{"systemPrompt":{"mode":{"override":{}}}}},"authMethods":[]}' ;;
    *'"method":"auth/status"'*) result='{"state":"authenticated","accounts":[{"active":true,"label":"Fixture","_meta":{"claudeCode":{"kind":"account","plan":"max"}}}]}' ;;
    *'"method":"session/new"'*) result='{"sessionId":"11111111-1111-4111-8111-111111111111","configOptions":[{"id":"model","name":"Model","category":"model","type":"select","currentValue":"claude-budget","options":[{"value":"claude-budget","name":"Fixture Claude"}]},{"id":"effort","name":"Effort","category":"thought_level","type":"select","currentValue":"default","options":[{"value":"default","name":"Default"},{"value":"low","name":"Low"}]}]}' ;;
    *) exit 3 ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$result"
done
"##).unwrap();
    for path in [&cli, &adapter] {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let fixture = Fixture::new(Vec::new()).await;
    let accounts = profiles
        .store(&fixture.endpoint)
        .with_cli_environment(&BTreeMap::from([
            (
                "YCODING_CLAUDE_EXECUTABLE".into(),
                cli.to_str().unwrap().into(),
            ),
            (
                "YCODING_CLAUDE_AGENT_ACP".into(),
                adapter.to_str().unwrap().into(),
            ),
        ]))
        .await;
    let store = support::store();
    let credentials = credential::Service::new(store.client());
    let good = selected(&credentials, A, "Personal").await;
    let saved = vec![good.clone()];
    let raw = parse_json(include_str!(
        "fixtures/model-catalog/models-dev-reasoning.json"
    ))
    .unwrap();
    let mut catalog = Catalog::new(models_dev::normalize(&raw).unwrap());
    catalog.set_anthropic_route(claude::Route::Acp);
    let mut inventory = AccountCatalog::new(Default::default(), BTreeMap::new()).unwrap();
    inventory.claude = Some(accounts.clone());
    inventory
        .reconcile(&mut catalog, &credentials, 100, true)
        .await
        .unwrap();
    catalog
        .configure(&[parse_json(
            &serde_json::json!({
                "providers": {
                    "anthropic": {
                        "route": "acp",
                        "package": "@ai-sdk/anthropic",
                        "settings": {
                            "apiKey": "oauth",
                            "baseURL": "https://proxy.example/v1"
                        },
                        "headers": {
                            "x-custom": "1"
                        },
                        "body": {
                            "custom": true
                        },
                        "models": {
                            "claude-budget": {
                                "name": "Renamed Claude",
                                "package": "@ai-sdk/anthropic",
                                "modelID": "hijacked-model",
                                "settings": { "temperature": 0.4 },
                                "headers": { "x-model": "1" },
                                "body": { "x": 1 },
                                "variants": [{ "id": "fake" }],
                                "limit": { "output": 4096 },
                                "cost": { "input": 5, "output": 10 }
                            }
                        }
                    }
                }
            })
            .to_string(),
        )
        .unwrap()])
        .unwrap();
    catalog
        .transform_providers(&BTreeMap::from([(
            "ANTHROPIC_API_KEY".into(),
            "sk-ant-env-fixture".into(),
        )]))
        .unwrap();
    let provider = provider::Id("anthropic".into());
    let id = "claude-budget".into();
    let available = catalog
        .get(
            &provider,
            &id,
            Some(&ProfileName("Personal".into())),
            &saved,
        )
        .unwrap();
    assert_eq!(
        available.package.as_ref().and_then(|value| value.as_str()),
        Some("@ycoding-ai/ai/providers/claude-agent")
    );
    assert_eq!(available.model_id.as_str(), Some("claude-budget"));
    assert_eq!(available.name.as_str(), Some("Renamed Claude"));
    assert_eq!(available.limit.output.get(), 4096);
    assert_eq!(available.cost[0].input.get(), 5.0);
    assert!(available.settings.is_none());
    assert!(available.headers.is_none());
    assert!(available.body.is_none());
    assert_eq!(
        available
            .variants
            .iter()
            .map(|variant| variant.id.as_str())
            .collect::<Vec<_>>(),
        [Some("low")]
    );
    let claude_host = host(&store, accounts.clone(), credentials.clone());
    let routed =
        model::from_catalog_model_with_claude(&available, None, Some(&good), Some(&claude_host))
            .unwrap();
    assert_eq!(
        routed.defaults.context_limit,
        Some(available.limit.context.get() as f64)
    );
    assert_eq!(routed.defaults.output_limit, Some(4096.0));
    claude_host.quota.shutdown().await.unwrap();
    accounts.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

#[compio::test]
async fn runner_returns_clean_error_when_active_profile_is_unavailable_without_explicit_profile() {
    use ycoding_core::resources::catalog::Catalog;

    let store = support::store();
    let credentials = credential::Service::new(store.client());
    let value = ycoding_schema::credential::Value::OAuth(ycoding_schema::credential::OAuth {
        method_id: ycoding_schema::integration_id::IntegrationMethodId::new("browser").unwrap(),
        access: "fixture-access".into(),
        refresh: "fixture-refresh".into(),
        expires: ycoding_schema::schema::NonNegativeInt::new(FRESH).unwrap(),
        metadata: None,
    });
    credentials
        .create(
            "profile".into(),
            "openai".into(),
            Some("Work".into()),
            ycoding_store::resources::Secret::new(ycoding_schema::DomainEncode::encode(&value))
                .unwrap(),
            1,
        )
        .await
        .unwrap();
    let source: serde_json::Value = serde_json::from_str(include_str!(
        "fixtures/model-catalog/models-dev-reasoning.json"
    ))
    .unwrap();
    let source = serde_json::json!({"openai": source["openai"].clone()});
    let mut catalog =
        Catalog::new(models_dev::normalize(&parse_json(&source.to_string()).unwrap()).unwrap());
    catalog
        .configure(&[parse_json(
            r#"{"model":{"providerID":"openai","model":"gpt-reasoning"},"providers":{"openai":{"package":"@ycoding-ai/ai/providers/openai-compatible","settings":{"baseURL":"http://127.0.0.1:9/v1"}}}}"#,
        )
        .unwrap()])
        .unwrap();
    admit(&store).await;
    let (local, _, _) = runner_fixture(
        &store,
        "openai",
        "http://127.0.0.1:9",
        None,
        None,
        RunnerOptions {
            scratch: None,
            anthropic_model: "claude-opus-5",
            api_key: None,
            catalog: Some(catalog),
        },
    );
    let coordinator = ycoding_core::session::run_coordinator::Coordinator::new(Arc::new(local));
    let failure = coordinator
        .run(&ycoding_schema::session::Id::new("ses_one").unwrap())
        .await
        .unwrap_err();
    assert!(
        failure
            .to_string()
            .contains("The active profile is unavailable for openai/gpt-reasoning"),
        "{failure}"
    );
    coordinator.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

#[cfg(unix)]
#[compio::test]
async fn empty_claude_agent_acp_env_falls_back_to_path_and_reprobes_lazily() {
    use std::os::unix::fs::PermissionsExt;
    use ycoding_core::resources::auth::integration::Registry;
    use ycoding_core::resources::catalog::{AccountCatalog, Catalog};
    use ycoding_schema::connection::Info;
    use ycoding_schema::model::ProfileName;

    let profiles = Profiles::new();
    profiles.write(A, "fixture-claude-a", FRESH);
    let root = profiles.0.canonicalize().unwrap();
    let non_exec = root.join("non-exec");
    let bin = root.join("bin");
    std::fs::create_dir(&non_exec).unwrap();
    std::fs::create_dir(&bin).unwrap();
    let decoy = non_exec.join("claude-agent-acp");
    std::fs::write(&decoy, "#!/bin/sh\nexit 99\n").unwrap();
    std::fs::set_permissions(&decoy, std::fs::Permissions::from_mode(0o600)).unwrap();

    let fixture = Fixture::new(Vec::new()).await;
    let accounts = profiles
        .store(&fixture.endpoint)
        .with_cli_environment(&BTreeMap::from([
            ("YCODING_CLAUDE_AGENT_ACP".into(), "   ".into()),
            ("YCODING_CLAUDE_EXECUTABLE".into(), String::new()),
            (
                "PATH".into(),
                format!("{}:{}", non_exec.display(), bin.display()),
            ),
        ]))
        .await;
    let store = support::store();
    let credentials = credential::Service::new(store.client());
    let good = selected(&credentials, A, "Personal").await;
    let saved = vec![good];
    let raw = parse_json(include_str!(
        "fixtures/model-catalog/models-dev-reasoning.json"
    ))
    .unwrap();
    let mut catalog = Catalog::new(models_dev::normalize(&raw).unwrap());
    catalog.set_anthropic_route(claude::Route::Acp);
    let claude_host = host(&store, accounts.clone(), credentials.clone());
    let registry = Registry::prepared(
        credentials.clone(),
        Default::default(),
        Default::default(),
        Some(claude_host.clone()),
    );
    let endpoints = catalog.clone();
    let _registered = registry
        .transform(move |draft| draft.register_endpoints(&endpoints))
        .unwrap();
    let mut inventory = AccountCatalog::new(Default::default(), BTreeMap::new()).unwrap();
    inventory.claude = Some(accounts.clone());
    inventory
        .reconcile(&mut catalog, &credentials, 100, true)
        .await
        .unwrap();
    let provider = provider::Id("anthropic".into());
    let id = "claude-budget".into();
    assert!(
        catalog
            .get(
                &provider,
                &id,
                Some(&ProfileName("Personal".into())),
                &saved
            )
            .is_none()
    );
    let message_for_personal = || {
        let integration = registry.get(&"anthropic".into()).unwrap().unwrap();
        integration
            .connections
            .into_iter()
            .find_map(|connection| match connection {
                Info::Credential(info) if info.label.as_str() == Some("Personal") => {
                    info.message.and_then(|msg| msg.as_str().map(str::to_owned))
                }
                _ => None,
            })
    };
    assert_eq!(
        message_for_personal().as_deref(),
        Some("Standalone claude-agent-acp is unavailable")
    );

    let cli = bin.join("claude");
    std::fs::write(&cli, r##"#!/bin/sh
case "$*" in
  --version) printf '2.1.334 (Claude Code)\n' ;;
  '--setting-sources  auth status') [ "$#" -eq 4 ] && [ -z "$2" ] || exit 2
    printf '{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty","configDirectory":"%s"}\n' "$CLAUDE_CONFIG_DIR" ;;
  *) exit 1 ;;
esac
"##).unwrap();
    let adapter = bin.join("claude-agent-acp");
    std::fs::write(&adapter, r##"#!/bin/sh
while IFS= read -r request; do
  id=$(printf '%s' "$request" | /usr/bin/sed -En 's/.*"id":("[^"]*"|[0-9]+)[,}].*/\1/p')
  [ -n "$id" ] || exit 6
  case "$request" in
    *'"method":"initialize"'*) result='{"protocolVersion":1,"agentInfo":{"name":"@agentclientprotocol/claude-agent-acp","version":"0.114.0"},"agentCapabilities":{"sessionCapabilities":{"systemPrompt":{"mode":{"override":{}}}}},"authMethods":[]}' ;;
    *'"method":"auth/status"'*) result='{"state":"authenticated","accounts":[{"active":true,"label":"Fixture","_meta":{"claudeCode":{"kind":"account","plan":"max"}}}]}' ;;
    *'"method":"session/new"'*)
      if [ -f "$CLAUDE_CONFIG_DIR/ready" ]; then
        model=claude-budget; name='Fixture Claude'
      else
        model=unverified-model; name='Unverified model'
      fi
      result=$(printf '{"sessionId":"11111111-1111-4111-8111-111111111111","configOptions":[{"id":"model","name":"Model","category":"model","type":"select","currentValue":"%s","options":[{"value":"%s","name":"%s"}]}]}' "$model" "$model" "$name") ;;
    *) exit 3 ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$result"
done
"##).unwrap();
    for path in [&cli, &adapter] {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    let model_for_personal = |catalog: &Catalog| {
        catalog.get(
            &provider,
            &id,
            Some(&ProfileName("Personal".into())),
            &saved,
        )
    };
    inventory
        .reconcile(&mut catalog, &credentials, 100, false)
        .await
        .unwrap();
    assert!(model_for_personal(&catalog).is_none());
    let failure = message_for_personal();

    std::fs::write(root.join(A).join("ready"), "").unwrap();
    inventory
        .reconcile(&mut catalog, &credentials, 101, false)
        .await
        .unwrap();
    assert_eq!(
        (
            failure.as_deref(),
            model_for_personal(&catalog).is_some(),
            message_for_personal(),
        ),
        (
            Some("Claude Code model discovery found no models with verified catalog metadata"),
            true,
            None,
        )
    );

    registry.shutdown().await.unwrap();
    claude_host.quota.shutdown().await.unwrap();
    accounts.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

#[cfg(unix)]
#[compio::test]
async fn cli_alias_inventory_discovers_per_model_efforts_and_confirms_selection() {
    use std::os::unix::fs::PermissionsExt;
    use ycoding_core::resources::catalog::{AccountCatalog, Catalog};
    use ycoding_schema::model::ProfileName;

    let profiles = Profiles::new();
    profiles.write(A, "fixture-claude-a", FRESH);
    let root = profiles.0.canonicalize().unwrap();
    let cli = root.join("claude");
    std::fs::write(&cli, r##"#!/bin/sh
case "$*" in
  --version) printf '2.1.334 (Claude Code)\n' ;;
  '--setting-sources  auth status') [ "$#" -eq 4 ] && [ -z "$2" ] || exit 2
    printf '{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty","configDirectory":"%s"}\n' "$CLAUDE_CONFIG_DIR" ;;
  *) exit 1 ;;
esac
"##).unwrap();
    let adapter = root.join("claude-agent-acp");
    std::fs::write(&adapter, r##"#!/bin/sh
mode=acceptEdits
model=default
effort=medium
emit_options() {
  case "$model" in
    default)
      effort_opt=',{"id":"effort","name":"Effort","category":"thought_level","type":"select","currentValue":"'"$effort"'","options":[{"value":"low","name":"Low"},{"value":"medium","name":"Medium"},{"value":"high","name":"High"},{"value":"max","name":"Max"}]}' ;;
    budget)
      effort_opt=',{"id":"effort","name":"Effort","category":"thought_level","type":"select","currentValue":"'"$effort"'","options":[{"value":"low","name":"Low"},{"value":"high","name":"High"}]}' ;;
    toggle)
      effort_opt='' ;;
    *)
      effort_opt='' ;;
  esac
  printf '[{"id":"mode","name":"Mode","category":"mode","type":"select","currentValue":"%s","options":[{"value":"default","name":"Default"},{"value":"acceptEdits","name":"Accept edits"}]},{"id":"model","name":"Model","category":"model","type":"select","currentValue":"%s","options":[{"value":"default","name":"Default (recommended)","description":"Opus 4.5 · Most capable for complex work"},{"value":"budget","name":"Budget","description":"Budget · Balanced everyday work"},{"value":"toggle","name":"Toggle","description":"Toggle · Fast responses"}]}%s]' "$mode" "$model" "$effort_opt"
}
while IFS= read -r request; do
  id=$(printf '%s' "$request" | /usr/bin/sed -En 's/.*"id":("[^"]*"|[0-9]+)[,}].*/\1/p')
  [ -n "$id" ] || exit 6
  case "$request" in
    *'"method":"initialize"'*)
      result='{"protocolVersion":1,"agentInfo":{"name":"@agentclientprotocol/claude-agent-acp","version":"0.114.0"},"agentCapabilities":{"sessionCapabilities":{"systemPrompt":{"mode":{"override":{}}},"close":{}}},"authMethods":[]}' ;;
    *'"method":"auth/status"'*)
      result='{"state":"authenticated","accounts":[{"active":true,"label":"Fixture","_meta":{"claudeCode":{"kind":"account","plan":"max"}}}]}' ;;
    *'"method":"session/new"'*)
      model=default
      case "$request" in
        *'"model":"claude-budget"'*) model=budget ;;
        *'"model":"claude-toggle"'*) model=toggle ;;
        *'"model":"claude-opus-4-5"'*) model=default ;;
      esac
      result=$(printf '{"sessionId":"ses-alias","configOptions":%s}' "$(emit_options)") ;;
    *'"method":"session/set_config_option"'*)
      case "$request" in
        *'"configId":"mode"'*'"value":"default"'*) mode=default ;;
        *'"configId":"model"'*'"value":"default"'*) model=default ;;
        *'"configId":"model"'*'"value":"budget"'*)
          if [ ! -f "$CLAUDE_CONFIG_DIR/reject-budget" ]; then model=budget; fi ;;
        *'"configId":"model"'*'"value":"toggle"'*) model=toggle ;;
        *'"configId":"model"'*'"value":"claude-budget"'*)
          # Mimic real claude-agent-acp 0.114.0 resolving full IDs to the alias value.
          model=budget ;;
        *'"configId":"effort"'*'"value":"high"'*) effort=high ;;
        *'"configId":"effort"'*'"value":"max"'*) effort=max ;;
        *'"configId":"effort"'*'"value":"low"'*) effort=low ;;
      esac
      result=$(printf '{"configOptions":%s}' "$(emit_options)") ;;
    *'"method":"session/set_title"'*)
      result='{"title":"YCoding"}' ;;
    *'"method":"session/close"'*)
      result='{}' ;;
    *) exit 3 ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$result"
done
"##).unwrap();
    for path in [&cli, &adapter] {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let fixture = Fixture::new(Vec::new()).await;
    let accounts = profiles
        .store(&fixture.endpoint)
        .with_cli_environment(&BTreeMap::from([
            (
                "YCODING_CLAUDE_EXECUTABLE".into(),
                cli.to_str().unwrap().into(),
            ),
            (
                "YCODING_CLAUDE_AGENT_ACP".into(),
                adapter.to_str().unwrap().into(),
            ),
        ]))
        .await;
    let store = support::store();
    let credentials = credential::Service::new(store.client());
    let good = selected(&credentials, A, "Personal").await;
    let saved = vec![good.clone()];
    let raw = parse_json(include_str!(
        "fixtures/model-catalog/models-dev-reasoning.json"
    ))
    .unwrap();
    let mut catalog = Catalog::new(models_dev::normalize(&raw).unwrap());
    catalog.set_anthropic_route(claude::Route::Acp);
    let mut inventory = AccountCatalog::new(Default::default(), BTreeMap::new()).unwrap();
    inventory.claude = Some(accounts.clone());
    inventory
        .reconcile(&mut catalog, &credentials, 100, true)
        .await
        .unwrap();

    let provider = provider::Id("anthropic".into());
    let opus = catalog
        .get(
            &provider,
            &"claude-opus-4-5".into(),
            Some(&ProfileName("Personal".into())),
            &saved,
        )
        .expect("default row description should discover Opus 4.5");
    assert_eq!(
        opus.variants
            .iter()
            .map(|variant| variant.id.as_str())
            .collect::<Vec<_>>(),
        [Some("low"), Some("medium"), Some("high"), Some("max")]
    );
    let budget = catalog
        .get(
            &provider,
            &"claude-budget".into(),
            Some(&ProfileName("Personal".into())),
            &saved,
        )
        .expect("alias row should discover Claude Budget");
    assert_eq!(
        budget
            .variants
            .iter()
            .map(|variant| variant.id.as_str())
            .collect::<Vec<_>>(),
        [Some("low"), Some("high")]
    );
    let toggle = catalog
        .get(
            &provider,
            &"claude-toggle".into(),
            Some(&ProfileName("Personal".into())),
            &saved,
        )
        .expect("alias row should discover Claude Toggle");
    assert!(toggle.variants.is_empty());

    let budget_high =
        ycoding_core::resources::model::with_variant(budget, Some(&"high".into())).unwrap();
    assert_eq!(
        budget_high
            .settings
            .as_ref()
            .and_then(|s| s.0.get(&"claudeAgentEffort".into())),
        Some(&ycoding_schema::JsonValue::String("high".into()))
    );
    assert_eq!(
        budget_high
            .settings
            .as_ref()
            .and_then(|s| s.0.get(&"claudeAgentModel".into())),
        Some(&ycoding_schema::JsonValue::String("budget".into()))
    );
    let opus_max = ycoding_core::resources::model::with_variant(opus, Some(&"max".into())).unwrap();
    assert_eq!(
        opus_max
            .settings
            .as_ref()
            .and_then(|s| s.0.get(&"claudeAgentEffort".into())),
        Some(&ycoding_schema::JsonValue::String("max".into()))
    );
    assert_eq!(
        opus_max
            .settings
            .as_ref()
            .and_then(|s| s.0.get(&"claudeAgentModel".into())),
        Some(&ycoding_schema::JsonValue::String("default".into()))
    );

    accounts.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

#[cfg(unix)]
#[compio::test]
async fn anthropic_route_switches_between_oauth_and_acp_with_location_isolation_and_direct_api_key()
{
    use std::os::unix::fs::PermissionsExt;
    use ycoding_core::resources::auth::integration::Registry;
    use ycoding_core::resources::catalog::{AccountCatalog, Catalog};
    use ycoding_schema::{connection, model::ProfileName};

    let profiles = Profiles::new();
    profiles.write(A, "fixture-claude-a", FRESH);
    let root = profiles.0.canonicalize().unwrap();
    let cli = root.join("claude");
    std::fs::write(&cli, r##"#!/bin/sh
case "$*" in
  --version) printf '2.1.334 (Claude Code)\n' ;;
  '--setting-sources  auth status') [ "$#" -eq 4 ] && [ -z "$2" ] || exit 2
    printf '{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty","configDirectory":"%s"}\n' "$CLAUDE_CONFIG_DIR" ;;
  *) exit 1 ;;
esac
"##).unwrap();
    let adapter = root.join("claude-agent-acp");
    std::fs::write(&adapter, r##"#!/bin/sh
while IFS= read -r request; do
  id=$(printf '%s' "$request" | /usr/bin/sed -En 's/.*"id":("[^"]*"|[0-9]+)[,}].*/\1/p')
  [ -n "$id" ] || exit 6
  case "$request" in
    *'"method":"initialize"'*) result='{"protocolVersion":1,"agentInfo":{"name":"@agentclientprotocol/claude-agent-acp","version":"0.114.0"},"agentCapabilities":{"sessionCapabilities":{"systemPrompt":{"mode":{"override":{}}}}},"authMethods":[]}' ;;
    *'"method":"auth/status"'*)
      if [ -f "$CLAUDE_CONFIG_DIR/fail-auth" ]; then
        printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32603,"message":"fixture-error"}}\n' "$id"
        continue
      fi
      result='{"state":"authenticated","accounts":[{"active":true,"label":"Fixture","_meta":{"claudeCode":{"kind":"account","plan":"max"}}}]}' ;;
    *'"method":"session/new"'*) result='{"sessionId":"11111111-1111-4111-8111-111111111111","configOptions":[{"id":"model","name":"Model","category":"model","type":"select","currentValue":"claude-budget","options":[{"value":"claude-budget","name":"Fixture Claude"}]},{"id":"effort","name":"Effort","category":"thought_level","type":"select","currentValue":"default","options":[{"value":"default","name":"Default"},{"value":"low","name":"Low"}]}]}' ;;
    *) exit 3 ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$result"
done
"##).unwrap();
    for path in [&cli, &adapter] {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let fixture = Fixture::new(Vec::new()).await;
    let accounts = profiles
        .store(&fixture.endpoint)
        .with_cli_environment(&BTreeMap::from([
            (
                "YCODING_CLAUDE_EXECUTABLE".into(),
                cli.to_str().unwrap().into(),
            ),
            (
                "YCODING_CLAUDE_AGENT_ACP".into(),
                adapter.to_str().unwrap().into(),
            ),
        ]))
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
        "fixtures/model-catalog/models-dev-reasoning.json"
    ))
    .unwrap();
    let snapshots = models_dev::normalize(&raw).unwrap();
    let provider = provider::Id("anthropic".into());
    let model_id = "claude-budget".into();

    let claude_host = host(&store, accounts.clone(), credentials.clone());
    let registry = Registry::prepared(
        credentials.clone(),
        Default::default(),
        Default::default(),
        Some(claude_host.clone()),
    );
    let mut shared_inventory = AccountCatalog::new(Default::default(), BTreeMap::new()).unwrap();
    shared_inventory.claude = Some(accounts.clone());

    let mut location_oauth = Catalog::new(snapshots.clone());
    assert_eq!(location_oauth.anthropic_route(), claude::Route::OAuth);
    shared_inventory
        .reconcile(&mut location_oauth, &credentials, 100, true)
        .await
        .unwrap();
    let oauth_personal = location_oauth
        .get(
            &provider,
            &model_id,
            Some(&ProfileName("Personal".into())),
            &saved,
        )
        .unwrap();
    assert_ne!(
        oauth_personal.package.as_ref().and_then(|v| v.as_str()),
        Some("@ycoding-ai/ai/providers/claude-agent")
    );
    let oauth_api = location_oauth
        .get(
            &provider,
            &model_id,
            Some(&ProfileName("API".into())),
            &saved,
        )
        .unwrap();
    assert_ne!(
        oauth_api.package.as_ref().and_then(|v| v.as_str()),
        Some("@ycoding-ai/ai/providers/claude-agent")
    );

    let mut location_acp = Catalog::new(snapshots.clone());
    location_acp
        .configure(&[parse_json(r#"{"providers":{"anthropic":{"route":"acp"}}}"#).unwrap()])
        .unwrap();
    assert_eq!(location_acp.anthropic_route(), claude::Route::Acp);
    shared_inventory
        .reconcile(&mut location_acp, &credentials, 101, false)
        .await
        .unwrap();
    let acp_personal = location_acp
        .get(
            &provider,
            &model_id,
            Some(&ProfileName("Personal".into())),
            &saved,
        )
        .unwrap();
    assert_eq!(
        acp_personal.package.as_ref().and_then(|v| v.as_str()),
        Some("@ycoding-ai/ai/providers/claude-agent")
    );
    let acp_routed = model::from_catalog_model_with_claude(
        &acp_personal,
        None,
        Some(&managed),
        Some(&claude_host),
    )
    .unwrap();
    assert_eq!(acp_routed.route.id, "claude-agent");

    let acp_api = location_acp
        .get(
            &provider,
            &model_id,
            Some(&ProfileName("API".into())),
            &saved,
        )
        .unwrap();
    assert_ne!(
        acp_api.package.as_ref().and_then(|v| v.as_str()),
        Some("@ycoding-ai/ai/providers/claude-agent")
    );
    let acp_api_routed = model::from_catalog_model_with_claude(
        &acp_api,
        Some(&api_value),
        Some(&api_key),
        Some(&claude_host),
    )
    .unwrap();
    assert_ne!(acp_api_routed.route.id, "claude-agent");

    let mut fresh_oauth_location = Catalog::new(snapshots.clone());
    shared_inventory
        .seed(&mut fresh_oauth_location, &credentials)
        .unwrap();
    let seeded_personal = fresh_oauth_location
        .get(
            &provider,
            &model_id,
            Some(&ProfileName("Personal".into())),
            &saved,
        )
        .unwrap();
    assert_ne!(
        seeded_personal.package.as_ref().and_then(|v| v.as_str()),
        Some("@ycoding-ai/ai/providers/claude-agent")
    );

    let endpoints = location_acp.clone();
    let _registered = registry
        .transform(move |draft| draft.register_endpoints(&endpoints))
        .unwrap();
    std::fs::write(root.join(A).join("fail-auth"), "").unwrap();
    shared_inventory
        .reconcile(&mut location_acp, &credentials, 102, true)
        .await
        .unwrap();
    let personal_message = || {
        registry
            .get(&"anthropic".into())
            .unwrap()
            .unwrap()
            .connections
            .into_iter()
            .find_map(|info| match info {
                connection::Info::Credential(info) if info.label.as_str() == Some("Personal") => {
                    info.message
                }
                _ => None,
            })
    };
    assert!(personal_message().is_some());
    assert!(
        location_acp
            .get(
                &provider,
                &model_id,
                Some(&ProfileName("Personal".into())),
                &saved,
            )
            .is_none()
    );
    assert!(
        location_acp
            .get(
                &provider,
                &model_id,
                Some(&ProfileName("API".into())),
                &saved
            )
            .is_some()
    );

    location_acp
        .configure(&[parse_json(r#"{"providers":{"anthropic":{"route":"oauth"}}}"#).unwrap()])
        .unwrap();
    shared_inventory
        .reconcile(&mut location_acp, &credentials, 103, false)
        .await
        .unwrap();
    assert!(personal_message().is_none());
    let switched_back = location_acp
        .get(
            &provider,
            &model_id,
            Some(&ProfileName("Personal".into())),
            &saved,
        )
        .unwrap();
    assert_ne!(
        switched_back.package.as_ref().and_then(|v| v.as_str()),
        Some("@ycoding-ai/ai/providers/claude-agent")
    );
    assert!(fixture.requests.lock().unwrap().is_empty());

    registry.shutdown().await.unwrap();
    claude_host.quota.shutdown().await.unwrap();
    accounts.shutdown().await.unwrap();
    credentials.shutdown().await.unwrap();
    store.shutdown().unwrap();
}
