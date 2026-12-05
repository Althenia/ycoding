#![cfg(unix)]

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};
use ycoding_core::tools::builtin::antigravity::{
    Error, ambient_connection, ambient_connection_with_selection,
};
use ycoding_schema::{DomainDecode, model, parse_json};

static NEXT: AtomicUsize = AtomicUsize::new(0);

const OLD_SETTINGS_PATTERN: &str = r#"*'"modelProvider":""'*'"useG1Credits":false'*'"toolPermission":"allow"'*'"allow":['*'"read_file(*)"'*'"write_file(*)"'*'"command(*)"'*'"read_url(*)"'*'"execute_url(*)"'*'"download_url(*)"'*'"mcp(*)"'*) ;;"#;
const STRICT_SETTINGS_PATTERN: &str = r#"*'"modelProvider":""'*'"useG1Credits":false'*'"toolPermission":"strict"'*'"deny":['*'"read_file(*)"'*'"write_file(*)"'*'"command(*)"'*'"read_url(*)"'*'"execute_url(*)"'*'"download_url(*)"'*'"subagent(*)"'*'"ask":["mcp(ycoding/*)","mcp(ycoding*/*)"]'*) ;;"#;

struct Fixture(PathBuf);

impl Fixture {
    fn new(script: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "ycoding-antigravity-contract-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        let executable = path.join("agy");
        fs::write(
            &executable,
            script
                .replace(OLD_SETTINGS_PATTERN, STRICT_SETTINGS_PATTERN)
                .replace(
                    "while IFS= read -r line; do\n",
                    "while IFS= read -r line; do\n  printf '%s\\n' \"$line\" >> \"$marker_dir/requests\"\n",
                ),
        )
        .unwrap();
        fs::set_permissions(executable, fs::Permissions::from_mode(0o700)).unwrap();
        Self(path)
    }

    fn session_error(code: i32, message: &str) -> Self {
        let fixture = include_str!("fixtures/antigravity/acp.sh");
        let response = format!(
            r#"    printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":{code},"message":"{message}"}}}}\n' "$id" ;;"#
        );
        let start = fixture
            .find("    printf '{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{\"sessionId\"")
            .unwrap();
        let end = fixture[start..].find(" ;;\n").unwrap() + start + 3;
        Self::new(&format!(
            "{}{}{}",
            &fixture[..start],
            response,
            &fixture[end..]
        ))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[tokio::test]
async fn documented_acp_authentication_error_is_reported_as_sign_in_required() {
    let fixture = Fixture::session_error(-32000, "Authentication required");
    assert_eq!(
        ambient_connection(&fixture.0.join("agy"), &fixture.0).await,
        Err(Error::AuthenticationRequired)
    );
}

#[tokio::test]
async fn other_acp_errors_remain_protocol_failures() {
    let fixture = Fixture::session_error(-32603, "synthetic error");
    assert_eq!(
        ambient_connection(&fixture.0.join("agy"), &fixture.0).await,
        Err(Error::AcpProtocol)
    );
}

#[tokio::test]
async fn selected_connection_observes_only_confirmed_catalog_options() {
    let fixture = Fixture::new(include_str!("fixtures/antigravity/acp.sh"));
    let selected = model::Ref::decode(
        &parse_json(r#"{"providerID":"antigravity","id":"gemini-4-neon","variant":"low"}"#)
            .unwrap(),
    )
    .unwrap();
    let (catalog, capacity) =
        ambient_connection_with_selection(&fixture.0.join("agy"), &fixture.0, Some(&selected))
            .await
            .unwrap();
    assert_eq!(catalog.models.len(), 2);
    assert_eq!(capacity, Some(1_048_576));
    assert_eq!(
        fs::read_to_string(fixture.0.join("variant")).unwrap(),
        "low\n"
    );
    assert!(!fixture.0.join("instructions").exists());
    let requests = fs::read_to_string(fixture.0.join("requests")).unwrap();
    let requests: Vec<serde_json::Value> = requests
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let methods: Vec<_> = requests
        .iter()
        .map(|request| request["method"].as_str().unwrap())
        .collect();
    assert_eq!(
        methods,
        [
            "initialize",
            "session/new",
            "session/set_config_option",
            "session/set_config_option",
            "session/close",
        ]
    );
    assert_eq!(
        requests[0]["params"],
        serde_json::json!({"protocolVersion":1,"clientCapabilities":{"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false,"auth":{"terminal":false}}})
    );
    let cwd = requests[1]["params"]["cwd"].as_str().unwrap();
    assert!(std::path::Path::new(cwd).is_absolute());
    assert_eq!(
        requests[1]["params"],
        serde_json::json!({"cwd":cwd,"mcpServers":[]})
    );
    assert_eq!(
        requests[2]["params"],
        serde_json::json!({"sessionId":"fixture-session","configId":"model","value":"gemini-4-neon"})
    );
    assert_eq!(
        requests[3]["params"],
        serde_json::json!({"sessionId":"fixture-session","configId":"thought_level","value":"low"})
    );
    assert_eq!(
        requests[4]["params"],
        serde_json::json!({"sessionId":"fixture-session"})
    );
    let mut missing = selected;
    missing.id = "unlisted".into();
    let (_, capacity) =
        ambient_connection_with_selection(&fixture.0.join("agy"), &fixture.0, Some(&missing))
            .await
            .unwrap();
    assert_eq!(capacity, None);
    assert_eq!(
        fs::read_to_string(fixture.0.join("variant")).unwrap(),
        "low\n"
    );
}

#[tokio::test]
async fn unconfirmed_model_and_zero_capacity_are_not_observations() {
    let selected = model::Ref::decode(
        &parse_json(r#"{"providerID":"antigravity","id":"gemini-4-neon","variant":"low"}"#)
            .unwrap(),
    )
    .unwrap();
    let original = include_str!("fixtures/antigravity/acp.sh");
    for script in [
        original.replace(
            "\"currentValue\":\"gemini-4-neon\"",
            "\"currentValue\":\"other\"",
        ),
        original.replace("\"size\":1048576", "\"size\":0"),
    ] {
        let fixture = Fixture::new(&script);
        let (catalog, capacity) =
            ambient_connection_with_selection(&fixture.0.join("agy"), &fixture.0, Some(&selected))
                .await
                .unwrap();
        assert_eq!(catalog.models.len(), 2);
        assert_eq!(capacity, None);
        assert!(!fixture.0.join("instructions").exists());
    }
}

#[tokio::test]
async fn primary_auth_error_is_not_masked_when_agent_exits_immediately() {
    let fixture = include_str!("fixtures/antigravity/acp.sh");
    let response = r#"    printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32000,"message":"Authentication required"}}\n' "$id"; exit 1 ;;"#;
    let start = fixture
        .find("    printf '{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{\"sessionId\"")
        .unwrap();
    let end = fixture[start..].find(" ;;\n").unwrap() + start + 3;
    let fixture = Fixture::new(&format!(
        "{}{}{}",
        &fixture[..start],
        response,
        &fixture[end..]
    ));
    assert_eq!(
        ambient_connection(&fixture.0.join("agy"), &fixture.0).await,
        Err(Error::AuthenticationRequired)
    );
}

#[tokio::test]
async fn agy_usage_update_ordering_and_unknown_updates_are_handled() {
    let fixture = Fixture::new(
        r#"#!/bin/sh
if [ "$3" = models ]; then
  printf '%s\n' \
    'gemini-4-neon-low    Gemini 4 Neon (Low)' \
    'gemini-4-neon    Gemini 4 Neon (High)' \
    'gemini-4-carbon-low    Gemini 4 Carbon (Low)' \
    'gemini-4-carbon    Gemini 4 Carbon (High)' \
    'claude-opus-5-5-low    Claude Opus 5.5 (Low)' \
    'claude-opus-5-5    Claude Opus 5.5 (High)'
  exit 0
fi
model=gemini-4-neon
thought=high
emit_options() {
  printf '[{"id":"model","name":"Model","type":"select","currentValue":"%s","options":[{"value":"gemini-4-neon","name":"Gemini 4 Neon"},{"value":"gemini-4-carbon","name":"Gemini 4 Carbon"},{"value":"claude-opus-5-5","name":"Claude Opus 5.5"}]},{"id":"thought_level","name":"Thought level","type":"select","currentValue":"%s","options":[{"value":"low","name":"Low"},{"value":"high","name":"High"}]}]' "$model" "$thought"
}
marker_dir=$(dirname "$0")
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n -e 's/.*"id":\([0-9][0-9]*\).*/\1/p' -e 's/.*"id":\("[^"]*"\).*/\1/p')
  case "$line" in
  *'"method":"initialize"'*)
    printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"close":{}},"_meta":{"antigravity":{"tier":true,"systemPrompt":{"append":true}}}}}}\n' "$id" ;;
  *'"method":"session/new"'*)
    options=$(emit_options)
    printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"fixture-session","configOptions":%s,"_meta":{"antigravity":{"tier":{"id":"g1-pro-tier","name":"Google AI Pro"}}}}}\n' "$id" "$options"
    printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"usage_update","size":1048576,"used":0}}}'
    printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"future_metadata_update","extra":true}}}' ;;
  *'"method":"session/set_config_option"'*)
    changed_size=0
    case "$line" in
    *'"configId":"model"'*'"value":"gemini-4-neon"'*) model=gemini-4-neon ;;
    *'"configId":"model"'*'"value":"gemini-4-carbon"'*) model=gemini-4-carbon ;;
    *'"configId":"model"'*'"value":"claude-opus-5-5"'*) model=claude-opus-5-5; changed_size=1 ;;
    *'"configId":"thought_level"'*'"value":"low"'*) thought=low ;;
    *) exit 9 ;;
    esac
    options=$(emit_options)
    printf '{"jsonrpc":"2.0","id":%s,"result":{"configOptions":%s}}\n' "$id" "$options"
    printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"config_option_update","configOptions":%s}}}\n' "$options"
    if [ "$changed_size" -eq 1 ]; then
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"usage_update","size":1000000,"used":0}}}'
    fi ;;
  *'"method":"session/close"'*)
    printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id" ;;
  *) exit 9 ;;
  esac
done
"#,
    );
    for (json_ref, expected) in [
        (
            r#"{"providerID":"antigravity","id":"gemini-4-neon","variant":"low"}"#,
            Some(1_048_576),
        ),
        (
            r#"{"providerID":"antigravity","id":"gemini-4-carbon","variant":"low"}"#,
            Some(1_048_576),
        ),
        (
            r#"{"providerID":"antigravity","id":"claude-opus-5-5","variant":"low"}"#,
            Some(1_000_000),
        ),
        (
            r#"{"providerID":"agy","id":"gemini-4-neon","variant":"low"}"#,
            None,
        ),
    ] {
        let selected = model::Ref::decode(&parse_json(json_ref).unwrap()).unwrap();
        let (catalog, capacity) =
            ambient_connection_with_selection(&fixture.0.join("agy"), &fixture.0, Some(&selected))
                .await
                .unwrap();
        assert_eq!(catalog.models.len(), 6, "{json_ref}");
        assert_eq!(capacity, expected, "{json_ref}");
    }
}

#[tokio::test]
async fn catalog_source_populates_verified_context_capacities_for_all_models() {
    use ycoding_core::tools::builtin::antigravity::CatalogSource;

    let fixture = Fixture::new(
        r#"#!/bin/sh
if [ "$3" = models ]; then
  printf '%s\n' \
    'gemini-4-neon-low    Gemini 4 Neon Low' \
    'gemini-4-neon    Gemini 4 Neon (High)' \
    'gemini-4-carbon-low    Gemini 4 Carbon Low' \
    'gemini-4-carbon    Gemini 4 Carbon (High)' \
    'claude-opus-5-5-low    Claude Opus 5.5 (Low)' \
    'claude-opus-5-5    Claude Opus 5.5 (High)'
  exit 0
fi
marker_dir=$(dirname "$0")
printf '%s\n' launched >> "$marker_dir/launches"
model=gemini-4-neon
thought=high
emit_options() {
  printf '[{"id":"model","name":"Model","type":"select","currentValue":"%s","options":[{"value":"gemini-4-neon","name":"Gemini 4 Neon"},{"value":"gemini-4-carbon","name":"Gemini 4 Carbon"},{"value":"claude-opus-5-5","name":"Claude Opus 5.5"}]},{"id":"thought_level","name":"Thought level","type":"select","currentValue":"%s","options":[{"value":"low","name":"Low"},{"value":"high","name":"High"}]}]' "$model" "$thought"
}
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n -e 's/.*"id":\([0-9][0-9]*\).*/\1/p' -e 's/.*"id":\("[^"]*"\).*/\1/p')
  case "$line" in
  *'"method":"initialize"'*)
    printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"close":{}},"_meta":{"antigravity":{"tier":true,"systemPrompt":{"append":true}}}}}}\n' "$id" ;;
  *'"method":"session/new"'*)
    options=$(emit_options)
    printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"fixture-session","configOptions":%s,"_meta":{"antigravity":{"tier":{"id":"g1-pro-tier","name":"Google AI Pro"}}}}}\n' "$id" "$options"
    printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"usage_update","size":1048576,"used":0}}}' ;;
  *'"method":"session/set_config_option"'*)
    changed_size=0
    case "$line" in
    *'"configId":"model"'*'"value":"gemini-4-neon"'*) model=gemini-4-neon ;;
    *'"configId":"model"'*'"value":"gemini-4-carbon"'*) model=gemini-4-carbon ;;
    *'"configId":"model"'*'"value":"claude-opus-5-5"'*) model=claude-opus-5-5; changed_size=1 ;;
    *) exit 9 ;;
    esac
    options=$(emit_options)
    printf '{"jsonrpc":"2.0","id":%s,"result":{"configOptions":%s}}\n' "$id" "$options"
    printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"config_option_update","configOptions":%s}}}\n' "$options"
    if [ "$changed_size" -eq 1 ]; then
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-session","update":{"sessionUpdate":"usage_update","size":200000,"used":0}}}'
    fi ;;
  *'"method":"session/close"'*)
    printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id" ;;
  *) exit 9 ;;
  esac
done
"#,
    );
    let source = CatalogSource::new(Some(fixture.0.join("agy")), Some(fixture.0.clone()));
    let linked = source.connect().await.unwrap();
    let models = linked.models().unwrap();
    let context = |id: &str| {
        models
            .iter()
            .find(|model| model.id.as_str() == Some(id))
            .map(|model| model.limit.context.get())
    };
    assert_eq!(context("gemini-4-neon"), Some(1_048_576));
    assert_eq!(context("gemini-4-carbon"), Some(1_048_576));
    assert_eq!(context("claude-opus-5-5"), Some(200_000));
    assert_eq!(
        fs::read_to_string(fixture.0.join("launches"))
            .unwrap()
            .lines()
            .count(),
        1,
        "capacities must be probed inside the single verification ACP session"
    );
}
