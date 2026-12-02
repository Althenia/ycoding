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
            script.replace(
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
            "session/set_config_option"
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
