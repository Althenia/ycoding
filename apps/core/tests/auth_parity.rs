use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::TcpListener,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use ycoding_core::resources::{
    auth::{Client, claude},
    credential::Error,
};

struct Fixture {
    endpoint: String,
    requests: Arc<Mutex<Vec<String>>>,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl Fixture {
    fn new(responses: Vec<Option<String>>) -> Self {
        Self::responses(
            responses
                .into_iter()
                .map(|response| response.map(|body| (200, body)))
                .collect(),
        )
    }
    fn responses(responses: Vec<Option<(u16, String)>>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let observed = requests.clone();
        let worker = std::thread::spawn(move || {
            for response in responses {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                let mut bytes = Vec::new();
                loop {
                    let mut buffer = [0; 4096];
                    let count = read_uninterrupted(&mut stream, &mut buffer);
                    bytes.extend_from_slice(&buffer[..count]);
                    let text = String::from_utf8_lossy(&bytes);
                    if let Some((headers, body)) = text.split_once("\r\n\r\n") {
                        let length = headers
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length: ")
                                    .and_then(|value| value.parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        if body.len() >= length {
                            break;
                        }
                    }
                    if count == 0 {
                        break;
                    }
                }
                observed
                    .lock()
                    .unwrap()
                    .push(String::from_utf8(bytes).unwrap());
                if let Some((status, body)) = response {
                    write!(stream, "HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nMetadata-Flavor: Google\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                }
            }
        });
        Self {
            endpoint,
            requests,
            worker: Some(worker),
        }
    }
    fn finish(&mut self) {
        self.worker.take().unwrap().join().unwrap();
    }
}
static NEXT: AtomicU64 = AtomicU64::new(0);

fn read_uninterrupted(stream: &mut impl Read, buffer: &mut [u8]) -> usize {
    loop {
        match stream.read(buffer) {
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            count => return count.unwrap(),
        }
    }
}

fn root() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "ycoding-auth2-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}
const SOURCE: &str = "11111111-1111-4111-8111-111111111111";
fn credentials(expires: i64) -> claude::Credentials {
    claude::Credentials {
        access_token: "fixture-access".into(),
        refresh_token: "fixture-refresh".into(),
        expires_at: expires,
        subscription_type: Some("max".into()),
    }
}
fn profile(root: &std::path::Path, expires: i64) -> PathBuf {
    let directory = claude::profile_directory(root, SOURCE).unwrap();
    std::fs::create_dir_all(&directory).unwrap();
    let file = directory.join(".credentials.json");
    std::fs::write(&file, serde_json::json!({"claudeAiOauth":{"accessToken":"fixture-access","refreshToken":"fixture-refresh","expiresAt":expires,"subscriptionType":"max"},"other":{"keep":true}}).to_string()).unwrap();
    file
}

#[test]
fn managed_paths_nfc_identity_and_redacted_parser() {
    assert_eq!(
        claude::keychain_service(&PathBuf::from("/fixture/Cafe\u{301}/profile")).unwrap(),
        claude::keychain_service(&PathBuf::from("/fixture/Café/profile")).unwrap()
    );
    for value in [
        "../other",
        "Work",
        ".hidden",
        "bad name",
        "",
        &"a".repeat(65),
    ] {
        assert!(claude::profile_directory(&PathBuf::from("/fixture"), value).is_err());
    }
    assert!(claude::profile_directory(&PathBuf::from("relative"), SOURCE).is_err());
    let value = claude::Credentials::parse(
        r#"{"claudeAiOauth":{"accessToken":"fixture-access","refreshToken":"","expiresAt":12.9}}"#,
    )
    .unwrap();
    assert_eq!(value.expires_at, 12);
    for raw in [
        r#"{"mcpOAuth":{}}"#,
        r#"{"accessToken":" ","refreshToken":"r","expiresAt":1}"#,
        "[]",
    ] {
        assert!(claude::Credentials::parse(raw).is_none());
    }
    assert!(!format!("{value:?}").contains("fixture"));
    let update = claude::keychain_update("service\\\"", "account\"", "fixture-access");
    assert!(!update.contains("fixture-access"));
    assert!(update.contains("-U -X 666978747572652d616363657373\n"));
}

#[compio::test]
async fn managed_file_writes_preserve_metadata_permissions_and_reject_symlinks() {
    let root = root();
    let file = profile(&root, 100);
    let source = claude::Source::new(root.clone(), None).unwrap();
    let accounts = source.list().await.unwrap();
    assert_eq!(accounts[0].label, "Claude Max");
    assert_eq!(accounts[0].source, SOURCE);
    let mut next = credentials(200);
    next.access_token = "rotated".into();
    assert!(source.write(SOURCE, &next).await.unwrap());
    let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(raw["other"]["keep"], true);
    assert_eq!(raw["claudeAiOauth"]["accessToken"], "rotated");
    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        std::fs::rename(&file, root.join("saved")).unwrap();
        symlink(root.join("saved"), &file).unwrap();
        assert!(source.read(SOURCE).await.unwrap().is_none());
        assert!(!source.write(SOURCE, &next).await.unwrap());
    }
    std::fs::remove_dir_all(root).unwrap();
}

struct KeychainFixture {
    value: Option<String>,
    reads: Mutex<Vec<String>>,
    writes: Mutex<Vec<String>>,
    deletes: Mutex<Vec<String>>,
}
impl claude::Keychain for KeychainFixture {
    fn read<'a>(
        &'a self,
        service: &'a str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Option<String>, Error>> + Send + 'a>,
    > {
        Box::pin(async move {
            self.reads.lock().unwrap().push(service.into());
            Ok(self.value.clone())
        })
    }
    fn write<'a>(
        &'a self,
        _: &'a str,
        raw: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool, Error>> + Send + 'a>> {
        Box::pin(async move {
            self.writes.lock().unwrap().push(raw.into());
            Ok(true)
        })
    }
    fn delete<'a>(
        &'a self,
        service: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool, Error>> + Send + 'a>> {
        Box::pin(async move {
            self.deletes.lock().unwrap().push(service.into());
            Ok(true)
        })
    }
}
#[compio::test]
async fn exact_keychain_service_missing_only_file_fallback() {
    let root = root();
    let file = profile(&root, 100);
    let keychain = Arc::new(KeychainFixture {
        value: None,
        reads: Mutex::new(Vec::new()),
        writes: Mutex::new(Vec::new()),
        deletes: Mutex::new(Vec::new()),
    });
    let source = claude::Source::new(root.clone(), Some(keychain.clone())).unwrap();
    assert!(source.read(SOURCE).await.unwrap().is_some());
    assert_eq!(
        keychain.reads.lock().unwrap().as_slice(),
        &[claude::keychain_service(file.parent().unwrap()).unwrap()]
    );
    let keychain = Arc::new(KeychainFixture {
        value: Some("invalid".into()),
        reads: Mutex::new(Vec::new()),
        writes: Mutex::new(Vec::new()),
        deletes: Mutex::new(Vec::new()),
    });
    assert!(
        claude::Source::new(root.clone(), Some(keychain))
            .unwrap()
            .read(SOURCE)
            .await
            .unwrap()
            .is_none()
    );
    let keychain = Arc::new(KeychainFixture {
        value: Some(std::fs::read_to_string(&file).unwrap()),
        reads: Mutex::new(Vec::new()),
        writes: Mutex::new(Vec::new()),
        deletes: Mutex::new(Vec::new()),
    });
    assert!(
        claude::Source::new(root.clone(), Some(keychain.clone()))
            .unwrap()
            .write(SOURCE, &credentials(300))
            .await
            .unwrap()
    );
    assert_eq!(keychain.writes.lock().unwrap().len(), 1);
    assert_eq!(
        claude::Credentials::parse(&std::fs::read_to_string(file).unwrap())
            .unwrap()
            .expires_at,
        100
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[compio::test]
async fn managed_cli_isolates_environment_submits_once_and_verifies_status() {
    let root = root();
    let script = r#"import os,json,sys
full_link = 'CLAUDE_CODE_FULL_SIGN_IN_LINK'
assert not any(k.startswith(('ANTHROPIC_','CLAUDE_CODE_','AWS_','GOOGLE_','AZURE_','CLAUDE_PROFILE','CLAUDE_AUTH','CLAUDE_BEDROCK','CLAUDE_VERTEX','CLAUDE_FOUNDRY')) or k in ('CLAUDE_SECURESTORAGE_CONFIG_DIR','USER') for k in os.environ if k != full_link)
if sys.argv[1:] == ['--version']:
 assert full_link not in os.environ
 print('2.1.332 (Claude Code)')
 sys.exit(0)
if sys.argv[1:] == ['--setting-sources','','auth','status']:
 assert full_link not in os.environ
 print(json.dumps({'configDirectory':os.environ['CLAUDE_CONFIG_DIR'],'authMethod':'claude.ai','loggedIn':True}))
 sys.exit(0)
assert sys.argv[1:] == ['--setting-sources','','auth','login','--claudeai']
if os.environ.get(full_link) != '1':
 print("If the browser didn't open, visit: https://claude.ai/oauth/authorize?synthetic-compact-link ",flush=True)
 sys.exit(0)
print("If the browser didn't open, visit: \x1b]8;;https://claude.com/cai/oauth/authorize?state=fixture\x07label\x1b]8;;\x07",flush=True)
assert sys.stdin.readline() == 'code#state\n'
"#;
    let source = claude::Source::new(root.clone(), None).unwrap();
    let mut attempt = claude::Enrollment::start(
        source,
        "work",
        &["/usr/bin/python3".into(), "-c".into(), script.into()],
        &BTreeMap::from([
            ("AWS_PROFILE".into(), "poison".into()),
            ("ANTHROPIC_API_KEY".into(), "poison".into()),
            ("CLAUDE_CODE_FULL_SIGN_IN_LINK".into(), "0".into()),
            ("CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST".into(), "1".into()),
            ("CLAUDE_SECURESTORAGE_CONFIG_DIR".into(), "poison".into()),
        ]),
    )
    .await
    .unwrap_or_else(|error| {
        std::fs::remove_dir_all(&root).unwrap();
        panic!("Claude enrollment must return an approved sign-in link: {error}");
    });
    assert_eq!(
        attempt.url,
        "https://claude.com/cai/oauth/authorize?state=fixture"
    );
    assert!(attempt.submit_code("bad\ncode").await.is_err());
    attempt.submit_code("code#state").await.unwrap();
    assert!(attempt.submit_code("second").await.is_err());
    assert_eq!(attempt.wait().await.unwrap().version(), (2, 1, 332));
    assert_eq!(
        attempt.status(),
        ycoding_core::resources::auth::Status::Complete
    );
    assert!(claude::managed_secret(&attempt.source).is_ok());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&root).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[compio::test]
async fn managed_cli_rejects_foreign_url_empty_store_and_nonzero_exit() {
    let root = root();
    for (url, logged_in, exit, expected) in [
        (
            "https://foreign.invalid/cai/oauth/authorize",
            true,
            0,
            Error::ClaudeCliLoginUnavailable,
        ),
        (
            "https://claude.com/callback",
            true,
            0,
            Error::ClaudeCliLoginUnavailable,
        ),
        (
            "https://platform.claude.com/oauth/authorize",
            true,
            0,
            Error::ClaudeCliLoginUnavailable,
        ),
        (
            "https://claude.com/cai/oauth/authorize",
            false,
            0,
            Error::ClaudeCliUnauthenticated,
        ),
        (
            "https://claude.com/cai/oauth/authorize",
            true,
            1,
            Error::Rejected,
        ),
    ] {
        let (method, status) = if logged_in {
            ("claude.ai", 0)
        } else {
            ("none", 1)
        };
        let script = format!(
            r#"import json,os,sys
if sys.argv[1:] == ['--version']:
 print('2.1.332 (Claude Code)')
 sys.exit(0)
if sys.argv[1:] == ['--setting-sources','','auth','status']:
 print(json.dumps({{'configDirectory':os.environ['CLAUDE_CONFIG_DIR'],'authMethod':'{method}','loggedIn':{status} == 0}}))
 sys.exit({status})
print("If the browser didn't open, visit:\n{url}",flush=True)
sys.exit({exit})
"#
        );
        let result = claude::Enrollment::start(
            claude::Source::new(root.clone(), None).unwrap(),
            "work",
            &["/usr/bin/python3".into(), "-c".into(), script],
            &BTreeMap::new(),
        )
        .await;
        if expected == Error::ClaudeCliLoginUnavailable {
            assert_eq!(result.unwrap_err(), expected);
        } else {
            assert_eq!(result.unwrap().wait().await.unwrap_err(), expected);
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        .try_into()
        .unwrap()
}

#[compio::test]
async fn registry_managed_cli_enrollment_persists_only_source_and_emits_after_storage() {
    let base = now();
    use std::os::unix::fs::PermissionsExt;
    use ycoding_core::resources::{
        auth::integration::{Event, Registry},
        credential::Service,
    };
    use ycoding_store::{Catalog, Metadata, Options, Store, resources};
    let root = root();
    let source = claude::Source::new(root.clone(), None).unwrap();
    let client = Client::new("http://127.0.0.1:1", "fixture").unwrap();
    let managed = claude::Store::new(source.clone(), client);
    let store = Store::disposable(
        Options::core(),
        Catalog::new(1, resources::TABLES),
        Metadata::new([3; 16], 1),
    )
    .unwrap();
    let service = Service::new(store.client());
    let registry = Registry::new(service.clone(), BTreeMap::new());
    let script = r#"import os,json,sys
from pathlib import Path
directory = os.environ['CLAUDE_CONFIG_DIR']
assert Path(directory).is_absolute() and Path.cwd() == Path(directory)
if sys.argv[1:] == ['--version']:
 print('2.1.332 (Claude Code)')
 sys.exit(0)
if sys.argv[1:] == ['--setting-sources','','auth','status']:
 signed_in = 'CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST' not in os.environ and Path('fixture-login-directory').is_file()
 if signed_in:
  assert Path('fixture-login-directory').read_text() == directory
 method = 'api_key' if signed_in and Path('fixture-external').exists() else 'claude.ai' if signed_in else 'none'
 print(json.dumps({'configDirectory':directory,'authMethod':method,'loggedIn':signed_in,'diagnostic':'fixture-private-output'}))
 sys.exit(0 if signed_in else 1)
assert sys.argv[1:] == ['--setting-sources','','auth','login','--claudeai']
print("Sign in at:\nhttps://claude.com/cai/oauth/authorize?state=fixture",flush=True)
code = sys.stdin.readline()
assert code in ('fixture#state\n', 'fixture#external\n')
Path('fixture-login-directory').write_text(directory)
if code == 'fixture#external\n':
 Path('fixture-external').touch()
"#;
    let executable = root.join("fixture-claude");
    std::fs::write(executable.with_extension("py"), script).unwrap();
    std::fs::write(
        &executable,
        "#!/bin/sh\nexec /usr/bin/python3 \"$0.py\" \"$@\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let implementation =
        managed.implementation(vec![executable.display().to_string()], BTreeMap::new());
    let registration = registry
        .transform(move |draft| draft.oauth(implementation.clone()))
        .unwrap();
    let mut events = registry.subscribe();
    let mut next_connection = async || {
        ycoding_core::exec::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let event = events.recv().await.unwrap();
                if !matches!(event, Event::Updated) {
                    return event;
                }
            }
        })
        .await
        .unwrap()
    };
    let attempt = registry
        .connect(
            "anthropic".into(),
            "claude-code".into(),
            ycoding_schema::integration::Inputs(ycoding_schema::JsonObject::new()),
            Some("Work".into()),
            base,
        )
        .await
        .unwrap();
    assert_eq!(attempt.manual_code, Some(true));
    let provider = "anthropic".into();
    registry
        .cancel(&provider, &attempt.attempt_id)
        .await
        .unwrap();
    assert!(service.list(&provider).unwrap().is_empty());
    let attempt = registry
        .connect(
            provider.clone(),
            "claude-code".into(),
            ycoding_schema::integration::Inputs(ycoding_schema::JsonObject::new()),
            Some("Work".into()),
            base,
        )
        .await
        .unwrap();
    registry
        .complete(
            &provider,
            &attempt.attempt_id,
            Some("fixture#state"),
            base + 1,
        )
        .await
        .unwrap();
    assert_eq!(
        next_connection().await,
        Event::ConnectionUpdated("anthropic".into())
    );
    let selected = service.list(&"anthropic".into()).unwrap().pop().unwrap();
    let value = selected.secret().domain().unwrap();
    let profiles = std::fs::read_dir(&root)
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
        .into_iter()
        .filter(|entry| entry.path().is_dir())
        .collect::<Vec<_>>();
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0].file_name(), "work");
    assert!(
        profiles
            .iter()
            .all(|profile| !profile.path().join(".credentials.json").exists())
    );
    assert!(
        matches!(value,ycoding_schema::credential::Value::OAuth(value) if profiles.iter().any(|profile| value.access.as_str() == profile.file_name().to_str()) && value.expires.get() == 9_007_199_254_740_991)
    );
    let directory = |profile: &ycoding_core::resources::credential::Info| {
        let value = profile.secret().domain().unwrap();
        claude::profile_directory(
            &root.canonicalize().unwrap(),
            claude::credential_source(&value).unwrap(),
        )
        .unwrap()
    };
    let read_login = |profile| {
        let path = directory(profile);
        assert_eq!(
            std::fs::read_to_string(path.join("fixture-login-directory")).unwrap(),
            path.to_str().unwrap()
        );
        path
    };
    let original_directory = read_login(&selected);
    assert!(
        source
            .probe_cli_profile(&selected, &executable)
            .await
            .is_ok()
    );
    let reconnect = registry
        .reconnect(
            provider.clone(),
            "claude-code".into(),
            ycoding_schema::integration::Inputs(ycoding_schema::JsonObject::new()),
            selected.id().clone(),
            base + 2,
        )
        .await
        .unwrap();
    registry
        .complete(
            &provider,
            &reconnect.attempt_id,
            Some("fixture#state"),
            base + 3,
        )
        .await
        .unwrap();
    assert_eq!(
        next_connection().await,
        Event::ConnectionUpdated("anthropic".into())
    );
    let reconnected = service.list(&provider).unwrap().pop().unwrap();
    assert_eq!(reconnected.id(), selected.id());
    assert_eq!(reconnected.label(), selected.label());
    assert_eq!(read_login(&reconnected), original_directory);
    assert!(
        source
            .probe_cli_profile(&reconnected, &executable)
            .await
            .is_ok()
    );
    let attempt = registry
        .connect(
            provider.clone(),
            "claude-code".into(),
            ycoding_schema::integration::Inputs(ycoding_schema::JsonObject::new()),
            Some("Personal".into()),
            base + 4,
        )
        .await
        .unwrap();
    registry
        .complete(
            &provider,
            &attempt.attempt_id,
            Some("fixture#external"),
            base + 5,
        )
        .await
        .unwrap();
    let message = ycoding_core::exec::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match registry.status(&provider, &attempt.attempt_id).unwrap() {
                ycoding_schema::integration::AttemptStatus::Pending(_) => {
                    ycoding_core::exec::yield_now().await
                }
                ycoding_schema::integration::AttemptStatus::Failed { message, .. } => {
                    break message;
                }
                _ => panic!("external authentication must not complete enrollment"),
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        message.as_str(),
        Some(Error::ClaudeCliNonSubscription.to_string().as_str())
    );
    assert_eq!(service.list(&provider).unwrap(), [reconnected]);
    for _ in 0..100 {
        if !root.join("personal").exists() {
            break;
        }
        ycoding_core::exec::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(!root.join("personal").exists());
    assert!(root.join("work").is_dir());
    registration.dispose().unwrap();
    registry.shutdown().await.unwrap();
    managed.shutdown().await.unwrap();
    service.shutdown().await.unwrap();
    store.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[compio::test]
async fn managed_refresh_coalesces_and_updates_selected_file() {
    let root = root();
    let file = profile(&root, 0);
    let mut fixture = Fixture::new(vec![Some(
        r#"{"access_token":"rotated","refresh_token":"rotated-refresh","expires_in":3600}"#.into(),
    )]);
    let store = claude::Store::new(
        claude::Source::new(root.clone(), None).unwrap(),
        Client::new(&fixture.endpoint, "fixture").unwrap(),
    );
    let (first, second) = futures_util::join!(
        store.resolve(SOURCE, 100, false),
        store.resolve(SOURCE, 100, false)
    );
    assert_eq!(first.unwrap(), second.unwrap());
    assert_eq!(
        store
            .resolve(SOURCE, 200, false)
            .await
            .unwrap()
            .unwrap()
            .access_token,
        "rotated"
    );
    assert_eq!(
        claude::Credentials::parse(&std::fs::read_to_string(file).unwrap())
            .unwrap()
            .refresh_token,
        "rotated-refresh"
    );
    fixture.finish();
    assert_eq!(fixture.requests.lock().unwrap().len(), 1);
    let request = fixture.requests.lock().unwrap()[0].clone();
    assert!(request.starts_with("POST /v1/oauth/token"));
    assert!(request.contains("grant_type=refresh_token"));
    store.shutdown().await.unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[compio::test]
async fn managed_refresh_adopts_a_same_source_rotation_instead_of_overwriting_or_replaying() {
    let root = root();
    let file = profile(&root, 0);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let worker = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut request = [0; 4096];
        assert!(read_uninterrupted(&mut stream, &mut request) > 0);
        std::fs::write(file,serde_json::json!({"accessToken":"other-process","refreshToken":"other-refresh","expiresAt":9_000_000}).to_string()).unwrap();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
        )
        .unwrap();
    });
    let source = claude::Source::new(root.clone(), None).unwrap();
    let store = claude::Store::new(source.clone(), Client::new(&endpoint, "fixture").unwrap());
    let resolved = store.resolve(SOURCE, 100, false).await.unwrap().unwrap();
    assert_eq!(resolved.access_token, "other-process");
    assert_eq!(source.read(SOURCE).await.unwrap().unwrap(), resolved);
    worker.join().unwrap();
    store.shutdown().await.unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[compio::test]
async fn prepare_managed_profile_resolves_selected_source_before_synchronous_ai_auth() {
    use ycoding_core::resources::credential::Service;
    use ycoding_store::{Catalog, Metadata, Options, Store, resources};
    let root = root();
    profile(&root, 9_000_000);
    let client = Client::new("http://127.0.0.1:1", "fixture").unwrap();
    let managed = claude::Store::new(
        claude::Source::new(root.clone(), None).unwrap(),
        client.clone(),
    );
    let store = Store::disposable(
        Options::core(),
        Catalog::new(1, resources::TABLES),
        Metadata::new([4; 16], 1),
    )
    .unwrap();
    let service = Service::new(store.client());
    let selected = service
        .create(
            "c".into(),
            "anthropic".into(),
            Some("Work".into()),
            claude::managed_secret(SOURCE).unwrap(),
            0,
        )
        .await
        .unwrap();
    let value = client
        .prepare_value(&service, selected.clone(), 100, Some(&managed))
        .await
        .unwrap();
    let ycoding_schema::credential::Value::OAuth(value) = value.domain().unwrap() else {
        panic!()
    };
    assert_eq!(value.access, "fixture-access".into());
    assert_eq!(value.expires.get(), 9_000_000);
    assert_eq!(
        service.get(selected.id()).unwrap().unwrap().secret(),
        selected.secret()
    );
    managed.shutdown().await.unwrap();
    service.shutdown().await.unwrap();
    store.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn profile_names_are_label_slugs_with_free_suffixes() {
    let taken = |names: &[&str]| {
        names
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(claude::profile_name(Some("lostq901"), &[]), "lostq901");
    assert_eq!(
        claude::profile_name(Some(" Muang Thai  Life! "), &[]),
        "muang-thai-life"
    );
    assert_eq!(
        claude::profile_name(Some("Work"), &taken(&["work"])),
        "work-2"
    );
    assert_eq!(
        claude::profile_name(Some("Work"), &taken(&["work", "work-2"])),
        "work-3"
    );
    assert_eq!(claude::profile_name(Some("ทดสอบ"), &[]), "claude");
    assert_eq!(claude::profile_name(None, &taken(&["claude"])), "claude-2");
    assert!(claude::profile_name(Some(&"a".repeat(200)), &[]).len() <= 48);
    for label in ["Work", "a b", "-x-", "x_y"] {
        let name = claude::profile_name(Some(label), &[]);
        assert!(claude::profile_directory(&PathBuf::from("/fixture"), &name).is_ok());
    }
}

#[compio::test]
async fn discard_removes_the_profile_directory_and_keychain_item() {
    let root = root();
    let file = profile(&root, 100);
    let keychain = Arc::new(KeychainFixture {
        value: None,
        reads: Mutex::new(Vec::new()),
        writes: Mutex::new(Vec::new()),
        deletes: Mutex::new(Vec::new()),
    });
    let source = claude::Source::new(root.clone(), Some(keychain.clone())).unwrap();
    let service =
        claude::keychain_service(&std::fs::canonicalize(file.parent().unwrap()).unwrap()).unwrap();
    source.discard(SOURCE).await.unwrap();
    assert!(!file.parent().unwrap().exists());
    assert_eq!(keychain.deletes.lock().unwrap().as_slice(), [service]);
    source.discard(SOURCE).await.unwrap();
    assert!(source.discard("../other").await.is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[compio::test]
async fn failed_enrollment_removes_only_the_directory_it_created() {
    let root = root();
    std::fs::create_dir(root.join("kept")).unwrap();
    for name in ["fresh", "kept"] {
        let result = claude::Enrollment::start(
            claude::Source::new(root.clone(), None).unwrap(),
            name,
            &[
                "/usr/bin/python3".into(),
                "-c".into(),
                "import sys\nsys.exit(1)".into(),
            ],
            &BTreeMap::new(),
        )
        .await;
        assert!(result.is_err());
    }
    for _ in 0..100 {
        if !root.join("fresh").exists() {
            break;
        }
        compio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(!root.join("fresh").exists());
    assert!(root.join("kept").exists());
    std::fs::remove_dir_all(root).unwrap();
}
