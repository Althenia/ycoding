use async_lock::Barrier;
use compio::{
    BufResult,
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use futures_util::FutureExt;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};
use ycoding_core::exec::{JoinSet, TaskHandle};
use ycoding_core::resources::{
    credential,
    mcp::{
        client::{Connection, Content, Error, Hooks},
        oauth,
    },
};
use ycoding_schema::{
    DomainDecode, DomainEncode, LosslessString, mcp::RemoteConfig, mcp::ServerConfig, parse_json,
    stringify_json,
};
use ycoding_store::{Catalog, Metadata, Options, Store, resources};

const NAME: &str = "oauth";
const CLIENT: &str = r#"{"client_id":"fixture-client"}"#;

type Hook = Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

struct State {
    rotate: bool,
    access: BTreeSet<String>,
    refresh: BTreeSet<String>,
    refresh_requests: Vec<String>,
    unauthorized: usize,
    tool_calls: usize,
    issued: usize,
    discovery: Option<Arc<Barrier>>,
    hook: Option<Hook>,
    token_failure: Option<&'static str>,
}
struct Server {
    url: String,
    state: Arc<Mutex<State>>,
    task: TaskHandle<()>,
}
impl Server {
    async fn new(rotate: bool, access: &[&str], refresh: &[&str]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let base = url.clone();
        let state = Arc::new(Mutex::new(State {
            rotate,
            access: access.iter().map(|value| (*value).to_owned()).collect(),
            refresh: refresh.iter().map(|value| (*value).to_owned()).collect(),
            refresh_requests: Vec::new(),
            unauthorized: 0,
            tool_calls: 0,
            issued: 0,
            discovery: None,
            hook: None,
            token_failure: None,
        }));
        let observed = state.clone();
        let task = ycoding_core::exec::spawn_local(async move {
            let mut connections = JoinSet::new();
            loop {
                let incoming = if connections.is_empty() {
                    listener.accept().await
                } else {
                    let next = futures_util::select! {
                        incoming = listener.accept().fuse() => Some(incoming),
                        done = connections.join_next().fuse() => {
                            done.unwrap().unwrap();
                            None
                        }
                    };
                    let Some(incoming) = next else {
                        continue;
                    };
                    incoming
                };
                let (stream, _) = incoming.unwrap();
                connections.spawn_local(serve(stream, observed.clone(), base.clone()));
            }
        });
        Self { url, state, task }
    }
    fn config(&self) -> ServerConfig {
        ServerConfig::decode(
            &parse_json(&json!({"type":"remote","url":format!("{}/mcp",self.url)}).to_string())
                .unwrap(),
        )
        .unwrap()
    }
    fn remote(&self) -> RemoteConfig {
        let ServerConfig::Remote(config) = self.config() else {
            unreachable!()
        };
        config
    }
    fn integration(&self) -> LosslessString {
        oauth::integration_id(NAME, &self.remote().url).unwrap()
    }
    fn refresh_requests(&self) -> Vec<String> {
        self.state.lock().unwrap().refresh_requests.clone()
    }
    fn revoke_access(&self) {
        self.state.lock().unwrap().access.clear();
    }
    async fn close(mut self) {
        self.task.abort();
        assert!(self.task.await.unwrap_err().is_cancelled());
    }
}

async fn serve(mut stream: TcpStream, state: Arc<Mutex<State>>, base: String) {
    let mut request = Vec::new();
    let end = loop {
        let BufResult(res, buffer) = stream.read(Vec::with_capacity(4096)).await;
        let len = res.unwrap();
        if len == 0 {
            return;
        }
        request.extend_from_slice(&buffer[..len]);
        if let Some(end) = request.windows(4).position(|part| part == b"\r\n\r\n") {
            break end + 4;
        }
    };
    let headers = String::from_utf8(request[..end].to_vec()).unwrap();
    let path = headers.split_whitespace().nth(1).unwrap().to_owned();
    let len = headers
        .lines()
        .find_map(|line| {
            line.split_once(':')
                .filter(|(key, _)| key.eq_ignore_ascii_case("content-length"))
                .map(|(_, value)| value.trim().parse::<usize>().unwrap())
        })
        .unwrap_or(0);
    while request.len() < end + len {
        let BufResult(res, buffer) = stream.read(Vec::with_capacity(4096)).await;
        let len = res.unwrap();
        assert_ne!(len, 0);
        request.extend_from_slice(&buffer[..len]);
    }
    let raw = String::from_utf8(request[end..end + len].to_vec()).unwrap();
    let body = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null);
    let mut challenge = false;
    let (status, payload) = match path.as_str() {
        "/.well-known/oauth-protected-resource" | "/.well-known/oauth-protected-resource/mcp" => (
            200,
            json!({"resource":format!("{base}/mcp"),"authorization_servers":[base.clone()]}),
        ),
        "/.well-known/oauth-authorization-server" => {
            let barrier = state.lock().unwrap().discovery.clone();
            if let Some(barrier) = barrier {
                barrier.wait().await;
            }
            (
                200,
                json!({"issuer":base,"authorization_endpoint":format!("{base}/authorize"),"token_endpoint":format!("{base}/token"),"registration_endpoint":format!("{base}/register"),"response_types_supported":["code"],"grant_types_supported":["authorization_code","refresh_token"],"code_challenge_methods_supported":["S256"],"token_endpoint_auth_methods_supported":["none"]}),
            )
        }
        "/register" => (
            201,
            json!({"client_id":"registered-client","token_endpoint_auth_method":"none","redirect_uris":body["redirect_uris"]}),
        ),
        "/token" => {
            let form = url::form_urlencoded::parse(raw.as_bytes())
                .into_owned()
                .collect::<BTreeMap<_, _>>();
            let presented = form.get("refresh_token").cloned().unwrap_or_default();
            let hook = {
                let mut state = state.lock().unwrap();
                state.refresh_requests.push(presented.clone());
                state.hook.clone()
            };
            if let Some(hook) = hook {
                hook(presented.clone()).await;
            }
            let failure = state.lock().unwrap().token_failure.take();
            if let Some(failure) = failure {
                if failure == "body" {
                    stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 1024\r\nConnection: close\r\n\r\n{\"access_token\":")
                        .await
                        .0
                        .unwrap();
                }
                stream.shutdown().await.unwrap();
                return;
            }
            let mut state = state.lock().unwrap();
            if form.get("grant_type").map(String::as_str) != Some("refresh_token")
                || !state.refresh.contains(&presented)
            {
                (400, json!({"error":"invalid_grant"}))
            } else {
                state.issued += 1;
                let access = format!("access-{}", state.issued);
                state.access.insert(access.clone());
                if state.rotate {
                    state.refresh.remove(&presented);
                    let refresh = format!("refresh-{}", state.issued);
                    state.refresh.insert(refresh.clone());
                    (
                        200,
                        json!({"access_token":access,"token_type":"Bearer","expires_in":3600,"refresh_token":refresh}),
                    )
                } else {
                    (
                        200,
                        json!({"access_token":access,"token_type":"Bearer","expires_in":3600}),
                    )
                }
            }
        }
        "/mcp" => {
            let token = headers
                .lines()
                .find_map(|line| line.strip_prefix("authorization: Bearer "))
                .or_else(|| {
                    headers
                        .lines()
                        .find_map(|line| line.strip_prefix("Authorization: Bearer "))
                })
                .unwrap_or("")
                .to_owned();
            let authorized = {
                let mut state = state.lock().unwrap();
                state.tool_calls += usize::from(body["method"] == "tools/call");
                let authorized = state.access.contains(&token);
                state.unauthorized += usize::from(!authorized);
                authorized
            };
            if !authorized {
                challenge = true;
                (401, json!({}))
            } else if body.get("id").is_none() {
                (202, json!({}))
            } else {
                let result = match body["method"].as_str().unwrap() {
                    "initialize" => {
                        json!({"protocolVersion":"2025-11-25","serverInfo":{"name":"oauth-fixture","version":"1"},"capabilities":{"tools":{}}})
                    }
                    "tools/list" => {
                        json!({"tools":[{"name":"echo","inputSchema":{"type":"object","properties":{}}}]})
                    }
                    "tools/call" => {
                        json!({"content":[{"type":"text","text":format!("served with {token}")}]})
                    }
                    _ => json!({}),
                };
                (
                    200,
                    json!({"jsonrpc":"2.0","id":body["id"],"result":result}),
                )
            }
        }
        _ => (404, json!({})),
    };
    let payload = if status == 202 {
        String::new()
    } else {
        payload.to_string()
    };
    let challenge = if challenge {
        format!(
            "WWW-Authenticate: Bearer resource_metadata=\"{base}/.well-known/oauth-protected-resource\"\r\n"
        )
    } else {
        String::new()
    };
    stream
        .write_all(format!(
            "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{challenge}Connection: close\r\n\r\n{payload}",
            payload.len()
        ))
        .await
        .0
        .unwrap();
}

fn store() -> Store {
    Store::disposable(
        Options::core(),
        Catalog::new(1, resources::TABLES),
        Metadata::new([7; 16], 1),
    )
    .unwrap()
}

fn client() -> Value {
    serde_json::from_str(CLIENT).unwrap()
}

async fn credential(
    credentials: &credential::Service,
    server: &Server,
    id: &str,
    label: &str,
    access: &str,
    refresh: &str,
) -> credential::Info {
    let integration = server.integration();
    let value = oauth::to_credential(
        &integration,
        &server.remote().url,
        &json!({"access_token":access,"refresh_token":refresh,"token_type":"Bearer"}),
        Some(&client()),
        1,
    )
    .unwrap();
    credentials
        .create(id.into(), integration, Some(label.into()), value, 1)
        .await
        .unwrap()
}

struct Stored {
    access: String,
    refresh: String,
    client: Option<Value>,
    issuer: Option<String>,
}
fn stored(credentials: &credential::Service, id: &LosslessString) -> Option<Stored> {
    let info = credentials.get(id).unwrap()?;
    let ycoding_schema::credential::Value::OAuth(value) = info.secret().domain().unwrap() else {
        unreachable!()
    };
    let metadata = value
        .metadata
        .map(|metadata| serde_json::from_str::<Value>(&stringify_json(&metadata.encode())))
        .transpose()
        .unwrap();
    Some(Stored {
        access: value.access.as_str().unwrap().to_owned(),
        refresh: value.refresh.as_str().unwrap().to_owned(),
        client: metadata
            .as_ref()
            .and_then(|metadata| metadata.get("client").cloned()),
        issuer: metadata
            .as_ref()
            .and_then(|metadata| metadata["issuer"].as_str().map(str::to_owned)),
    })
}
fn assert_stored(
    credentials: &credential::Service,
    server: &Server,
    id: &LosslessString,
    access: &str,
    refresh: &str,
) {
    let stored = stored(credentials, id).expect("credential is stored");
    assert_eq!(stored.access, access);
    assert_eq!(stored.refresh, refresh);
    let mut expected_client = client();
    expected_client["issuer"] = json!(server.url);
    assert_eq!(stored.client, Some(expected_client));
    assert_eq!(stored.issuer.as_deref(), Some(server.url.as_str()));
}

async fn connect(server: &Server, credentials: &credential::Service) -> Result<Connection, Error> {
    Connection::connect(
        NAME,
        &server.config(),
        &std::env::temp_dir(),
        "1",
        &BTreeMap::new(),
        Hooks {
            credentials: Some(credentials.clone()),
            ..Hooks::default()
        },
    )
    .await
}

async fn echo(connection: &Connection) -> Vec<String> {
    connection
        .call_tool("echo", json!({}), None)
        .await
        .unwrap()
        .content
        .into_iter()
        .filter_map(|part| match part {
            Content::Text(text) => Some(text),
            Content::Media { .. } => None,
        })
        .collect()
}

async fn bounded<T>(future: impl Future<Output = T>) -> T {
    ycoding_core::exec::timeout(Duration::from_secs(30), future)
        .await
        .expect("MCP OAuth rotation scenario exceeded 30 seconds")
}

#[compio::test]
async fn rejected_access_token_refreshes_and_keeps_refresh_token_a_non_rotating_server_did_not_return()
 {
    bounded(async {
        let server = Server::new(false, &[], &["refresh-0"]).await;
        let store = store();
        let credentials = credential::Service::new(store.client());
        let info = credential(
            &credentials,
            &server,
            "credential",
            "default",
            "expired",
            "refresh-0",
        )
        .await;
        let connection = connect(&server, &credentials).await.unwrap();
        assert_eq!(server.refresh_requests(), ["refresh-0"]);
        assert_stored(&credentials, &server, info.id(), "access-1", "refresh-0");
        connection.close().await.unwrap();
        credentials.shutdown().await.unwrap();
        server.close().await;
    })
    .await;
}

#[compio::test]
async fn each_rotated_refresh_token_is_persisted_and_refreshed_again_mid_session() {
    bounded(async {
        let server = Server::new(true, &[], &["refresh-0"]).await;
        let store = store();
        let credentials = credential::Service::new(store.client());
        let info = credential(
            &credentials,
            &server,
            "credential",
            "default",
            "expired",
            "refresh-0",
        )
        .await;
        let connection = connect(&server, &credentials).await.unwrap();
        assert_stored(&credentials, &server, info.id(), "access-1", "refresh-1");
        server.revoke_access();
        assert_eq!(echo(&connection).await, ["served with access-2"]);
        assert_eq!(server.refresh_requests(), ["refresh-0", "refresh-1"]);
        assert_stored(&credentials, &server, info.id(), "access-2", "refresh-2");
        connection.close().await.unwrap();
        credentials.shutdown().await.unwrap();
        server.close().await;
    })
    .await;
}

#[compio::test]
async fn open_connection_rejects_replacement_before_sending_tool_or_refresh() {
    bounded(async {
        let server = Server::new(
            true,
            &["original", "replacement"],
            &["refresh-0", "refresh-new"],
        )
        .await;
        let store = store();
        let credentials = credential::Service::new(store.client());
        let original = credential(
            &credentials,
            &server,
            "credential",
            "default",
            "original",
            "refresh-0",
        )
        .await;
        let connection = connect(&server, &credentials).await.unwrap();
        let replacement = credential(
            &credentials,
            &server,
            "credential",
            "default",
            "replacement",
            "refresh-new",
        )
        .await;
        assert_eq!(original.id(), replacement.id());
        assert_ne!(
            original.account_generation(),
            replacement.account_generation()
        );
        assert!(connection.call_tool("echo", json!({}), None).await.is_err());
        assert_eq!(server.state.lock().unwrap().tool_calls, 0);
        assert_eq!(
            oauth::refresh(&credentials, &original, &server.remote()).await,
            Err(oauth::Error::NeedsAuth)
        );
        assert!(server.refresh_requests().is_empty());
        assert_eq!(
            credentials.get(original.id()).unwrap().unwrap(),
            replacement
        );
        connection.close().await.unwrap();
        let fresh = connect(&server, &credentials).await.unwrap();
        assert_eq!(echo(&fresh).await, ["served with replacement"]);
        fresh.close().await.unwrap();
        credentials.shutdown().await.unwrap();
        server.close().await;
    })
    .await;
}

#[compio::test]
async fn recycled_credential_id_cannot_move_an_open_connection_between_integrations() {
    bounded(async {
        let server = Server::new(true, &["original", "replacement"], &["refresh-0"]).await;
        let store = store();
        let credentials = credential::Service::new(store.client());
        let original = credential(&credentials, &server, "credential", "default", "original", "refresh-0").await;
        let connection = connect(&server, &credentials).await.unwrap();
        credentials.remove(original.id().clone(), 2).await.unwrap();
        let other = oauth::integration_id("other", &server.remote().url).unwrap();
        let secret = oauth::to_credential(&other, &server.remote().url,
            &json!({"access_token":"replacement", "refresh_token":"refresh-other", "token_type":"Bearer"}), Some(&client()), 3).unwrap();
        let replacement = credentials.create(original.id().clone(), other, None, secret, 3).await.unwrap();
        assert_eq!(original.account_generation(), replacement.account_generation());
        assert_ne!(original.integration_id(), replacement.integration_id());
        assert!(connection.call_tool("echo", json!({}), None).await.is_err());
        assert_eq!(server.state.lock().unwrap().tool_calls, 0);
        assert_eq!(oauth::refresh(&credentials, &original, &server.remote()).await, Err(oauth::Error::NeedsAuth));
        assert!(server.refresh_requests().is_empty());
        assert_eq!(credentials.get(original.id()).unwrap().unwrap(), replacement);
        connection.close().await.unwrap();
        credentials.shutdown().await.unwrap();
        server.close().await;
    }).await;
}

#[compio::test]
async fn connection_holding_a_superseded_token_adopts_another_connections_rotation() {
    bounded(async {
        let server = Server::new(true, &["access-0"], &["refresh-0"]).await;
        let store = store();
        let credentials = credential::Service::new(store.client());
        let info = credential(
            &credentials,
            &server,
            "credential",
            "default",
            "access-0",
            "refresh-0",
        )
        .await;
        let first = connect(&server, &credentials).await.unwrap();
        let second = connect(&server, &credentials).await.unwrap();
        server.state.lock().unwrap().access.remove("access-0");
        assert_eq!(echo(&first).await, ["served with access-1"]);
        let rejected = server.state.lock().unwrap().unauthorized;
        assert_eq!(echo(&second).await, ["served with access-1"]);
        assert_eq!(server.state.lock().unwrap().unauthorized, rejected);
        assert_eq!(server.refresh_requests(), ["refresh-0"]);
        assert_stored(&credentials, &server, info.id(), "access-1", "refresh-1");
        first.close().await.unwrap();
        second.close().await.unwrap();
        credentials.shutdown().await.unwrap();
        server.close().await;
    })
    .await;
}

#[compio::test]
async fn concurrent_requests_on_one_connection_rejected_together_share_one_exchange() {
    bounded(async {
        let server = Server::new(true, &["access-0"], &["refresh-0"]).await;
        let store = store();
        let credentials = credential::Service::new(store.client());
        let info = credential(
            &credentials,
            &server,
            "credential",
            "default",
            "access-0",
            "refresh-0",
        )
        .await;
        let connection = connect(&server, &credentials).await.unwrap();
        server.revoke_access();
        let (first, second) = futures_util::join!(echo(&connection), echo(&connection));
        assert_eq!(first, ["served with access-1"]);
        assert_eq!(second, ["served with access-1"]);
        assert_eq!(server.refresh_requests(), ["refresh-0"]);
        assert_stored(&credentials, &server, info.id(), "access-1", "refresh-1");
        connection.close().await.unwrap();
        credentials.shutdown().await.unwrap();
        server.close().await;
    })
    .await;
}

#[compio::test]
async fn concurrent_requests_on_different_connections_share_one_exchange_of_a_single_use_token() {
    bounded(async {
        let server = Server::new(true, &["access-0"], &["refresh-0"]).await;
        let store = store();
        let credentials = credential::Service::new(store.client());
        let info = credential(
            &credentials,
            &server,
            "credential",
            "default",
            "access-0",
            "refresh-0",
        )
        .await;
        let first = connect(&server, &credentials).await.unwrap();
        let second = connect(&server, &credentials).await.unwrap();
        server.revoke_access();
        server.state.lock().unwrap().discovery = Some(Arc::new(Barrier::new(2)));
        let (one, two) = futures_util::join!(echo(&first), echo(&second));
        assert_eq!(one, ["served with access-1"]);
        assert_eq!(two, ["served with access-1"]);
        assert_eq!(server.refresh_requests(), ["refresh-0"]);
        assert_stored(&credentials, &server, info.id(), "access-1", "refresh-1");
        first.close().await.unwrap();
        second.close().await.unwrap();
        credentials.shutdown().await.unwrap();
        server.close().await;
    })
    .await;
}

#[compio::test]
async fn refresh_with_a_token_this_process_already_exchanged_reuses_that_exchange() {
    bounded(async {
        let server = Server::new(true, &["access-0"], &["refresh-0"]).await;
        let store = store();
        let credentials = credential::Service::new(store.client());
        let stale = credential(
            &credentials,
            &server,
            "credential",
            "default",
            "access-0",
            "refresh-0",
        )
        .await;
        let config = server.remote();
        let first = oauth::refresh(&credentials, &stale, &config).await.unwrap();
        assert_stored(&credentials, &server, first.id(), "access-1", "refresh-1");
        let second = oauth::refresh(&credentials, &stale, &config).await.unwrap();
        assert_eq!(server.refresh_requests(), ["refresh-0"]);
        assert_stored(&credentials, &server, second.id(), "access-1", "refresh-1");
        credentials.shutdown().await.unwrap();
        server.close().await;
    })
    .await;
}

#[compio::test]
async fn failed_refresh_transport_and_body_reads_are_evicted_before_the_next_exchange() {
    bounded(async {
        for failure in ["transport", "body"] {
            let server = Server::new(true, &[], &["refresh-0"]).await;
            server.state.lock().unwrap().token_failure = Some(failure);
            let store = store();
            let credentials = credential::Service::new(store.client());
            let stale = credential(
                &credentials,
                &server,
                "credential",
                "default",
                "expired",
                "refresh-0",
            )
            .await;
            let config = server.remote();
            let error = oauth::refresh(&credentials, &stale, &config)
                .await
                .err()
                .unwrap();
            assert_eq!(
                error,
                if failure == "transport" {
                    oauth::Error::Rejected
                } else {
                    oauth::Error::InvalidTokens
                }
            );
            assert_eq!(server.refresh_requests(), ["refresh-0"]);
            let unchanged = stored(&credentials, stale.id()).unwrap();
            assert_eq!(unchanged.access, "expired");
            assert_eq!(unchanged.refresh, "refresh-0");
            let (first, second) = futures_util::join!(
                oauth::refresh(&credentials, &stale, &config),
                oauth::refresh(&credentials, &stale, &config)
            );
            for recovered in [first, second] {
                let recovered = recovered.unwrap();
                assert_stored(
                    &credentials,
                    &server,
                    recovered.id(),
                    "access-1",
                    "refresh-1",
                );
            }
            assert_eq!(server.refresh_requests(), ["refresh-0", "refresh-0"]);
            credentials.shutdown().await.unwrap();
            server.close().await;
        }
    })
    .await;
}

#[compio::test]
async fn presenting_the_rotated_token_ends_the_reuse_and_a_later_stale_refresh_adopts_the_stored_replacement()
 {
    bounded(async {
        let server = Server::new(true, &["access-0"], &["refresh-0"]).await;
        let store = store();
        let credentials = credential::Service::new(store.client());
        let stale = credential(
            &credentials,
            &server,
            "credential",
            "default",
            "access-0",
            "refresh-0",
        )
        .await;
        let config = server.remote();
        let first = oauth::refresh(&credentials, &stale, &config).await.unwrap();
        let second = oauth::refresh(&credentials, &first, &config).await.unwrap();
        assert_eq!(server.refresh_requests(), ["refresh-0", "refresh-1"]);
        assert_stored(&credentials, &server, second.id(), "access-2", "refresh-2");
        let third = oauth::refresh(&credentials, &stale, &config).await.unwrap();
        assert_eq!(
            server.refresh_requests(),
            ["refresh-0", "refresh-1", "refresh-0", "refresh-2"]
        );
        assert_stored(&credentials, &server, third.id(), "access-3", "refresh-3");
        credentials.shutdown().await.unwrap();
        server.close().await;
    })
    .await;
}

#[compio::test]
async fn refresh_rejected_because_another_process_rotated_first_retries_with_the_stored_rotation() {
    bounded(async {
        let server = Server::new(true, &[], &["refresh-0"]).await;
        let store = store();
        let credentials = credential::Service::new(store.client());
        let info = credential(&credentials, &server, "credential", "default", "expired", "refresh-0").await;
        let hook: Hook = {
            let state = server.state.clone();
            let credentials = credentials.clone();
            let pinned = info.clone();
            let integration = server.integration();
            let url = server.remote().url;
            Arc::new(move |presented| {
                let state = state.clone();
                let credentials = credentials.clone();
                let pinned = pinned.clone();
                let integration = integration.clone();
                let url = url.clone();
                Box::pin(async move {
                    if presented != "refresh-0" {
                        return;
                    }
                    {
                        let mut state = state.lock().unwrap();
                        state.refresh.remove("refresh-0");
                        state.refresh.insert("refresh-other".into());
                    }
                    let value = oauth::to_credential(
                        &integration,
                        &url,
                        &json!({"access_token":"expired-other","refresh_token":"refresh-other","token_type":"Bearer"}),
                        Some(&client()),
                        2,
                    )
                    .unwrap();
                    let rotated = credentials.refresh(pinned.clone(), 2, async move { Ok(value) }).await.unwrap().unwrap();
                    assert_eq!(rotated.account_generation(), pinned.account_generation());
                    assert!(rotated.generation() > pinned.generation());
                })
            })
        };
        server.state.lock().unwrap().hook = Some(hook);
        let connection = connect(&server, &credentials).await.unwrap();
        assert_eq!(server.refresh_requests(), ["refresh-0", "refresh-other"]);
        assert_stored(&credentials, &server, info.id(), "access-1", "refresh-1");
        connection.close().await.unwrap();
        credentials.shutdown().await.unwrap();
        server.close().await;
    })
    .await;
}

#[compio::test]
async fn rejected_refresh_of_the_latest_stored_token_removes_it_and_reports_needs_auth() {
    bounded(async {
        let server = Server::new(true, &[], &[]).await;
        let store = store();
        let credentials = credential::Service::new(store.client());
        let info = credential(
            &credentials,
            &server,
            "credential",
            "default",
            "expired",
            "revoked",
        )
        .await;
        let connection = connect(&server, &credentials).await;
        assert_eq!(connection.err(), Some(Error::NeedsAuth(NAME.into())));
        assert_eq!(server.refresh_requests(), ["revoked"]);
        assert!(credentials.get(info.id()).unwrap().is_none());
        credentials.shutdown().await.unwrap();
        server.close().await;
    })
    .await;
}

#[compio::test]
async fn connects_with_the_active_profile_when_the_integration_stores_several() {
    bounded(async {
        let server = Server::new(true, &["access-work"], &[]).await;
        let store = store();
        let credentials = credential::Service::new(store.client());
        let personal = credential(
            &credentials,
            &server,
            "personal",
            "personal",
            "revoked",
            "revoked",
        )
        .await;
        let work = credential(
            &credentials,
            &server,
            "work",
            "work",
            "access-work",
            "refresh-work",
        )
        .await;
        let connection = connect(&server, &credentials).await.unwrap();
        assert_eq!(echo(&connection).await, ["served with access-work"]);
        assert!(server.refresh_requests().is_empty());
        assert_eq!(
            stored(&credentials, personal.id()).unwrap().access,
            "revoked"
        );
        assert_eq!(
            stored(&credentials, work.id()).unwrap().access,
            "access-work"
        );
        connection.close().await.unwrap();
        credentials.shutdown().await.unwrap();
        server.close().await;
    })
    .await;
}
