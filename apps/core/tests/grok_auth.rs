use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::TcpListener,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use ycoding_core::resources::{
    auth::{
        Preparation,
        grok::{Client, ISSUER, METHOD},
        integration::{Registry, Revocation},
    },
    credential::{Error, Service},
};
use ycoding_schema::{
    DomainEncode, credential, integration, integration_id::IntegrationMethodId,
    schema::NonNegativeInt,
};
use ycoding_store::{Catalog, Metadata, Options, Store, resources};

const CLIENT_ID: &str = "b1a00492-073a-47ea-816f-4c329264a828";
const SCOPE: &str = "openid profile email offline_access grok-cli:access api:access";
const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";

enum Reply {
    Json(u16, String),
    Drop,
}
struct Expect {
    method: &'static str,
    path: &'static str,
    form: Vec<(&'static str, String)>,
    reply: Reply,
}
fn expect(
    method: &'static str,
    path: &'static str,
    form: &[(&'static str, &str)],
    reply: Reply,
) -> Expect {
    Expect {
        method,
        path,
        form: form
            .iter()
            .map(|(name, value)| (*name, (*value).to_owned()))
            .collect(),
        reply,
    }
}
fn json(status: u16, body: serde_json::Value) -> Reply {
    Reply::Json(status, body.to_string())
}

/// A loopback authorization server that serves an exact script: each request
/// must match the next expectation's method, path and complete form, and any
/// request after the script fails the test.
struct Stub {
    issuer: String,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl Stub {
    fn new(script: impl FnOnce(&str) -> Vec<Expect>) -> Self {
        Self::quiet_for(Duration::from_millis(400), script)
    }
    fn quiet_for(quiet: Duration, script: impl FnOnce(&str) -> Vec<Expect>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let issuer = format!("http://{}", listener.local_addr().unwrap());
        let script = script(&issuer);
        let worker = std::thread::spawn(move || {
            for expected in script {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(10)))
                    .unwrap();
                let (line, headers, body) = read(&mut stream);
                let mut parts = line.split(' ');
                assert_eq!(parts.next(), Some(expected.method), "{line}");
                assert_eq!(parts.next(), Some(expected.path), "{line}");
                let lower = headers.to_ascii_lowercase();
                let agent = if !expected.path.starts_with("/v1/") {
                    concat!("opencode/unknown/", env!("CARGO_PKG_VERSION"), "/ycoding")
                } else {
                    concat!("ycoding/", env!("CARGO_PKG_VERSION"))
                };
                assert!(lower.lines().any(|line| {
                    line.trim() == format!("user-agent: {}", agent.to_ascii_lowercase())
                }));
                if expected.path.starts_with("/v1/") {
                    assert!(
                        lower.contains("authorization: bearer fixture-access\r\n")
                            || lower.ends_with("authorization: bearer fixture-access"),
                        "{headers}"
                    );
                    assert!(!lower.contains("must-not-be-used"), "{headers}");
                } else {
                    assert!(!lower.contains("authorization:"), "{headers}");
                }
                if expected.method == "POST" {
                    assert!(
                        lower.contains("content-type: application/x-www-form-urlencoded"),
                        "{headers}"
                    );
                    assert!(!lower.contains("referer:"));
                    let form = url::form_urlencoded::parse(body.as_bytes())
                        .map(|(name, value)| (name.into_owned(), value.into_owned()))
                        .collect::<Vec<_>>();
                    let wanted = expected
                        .form
                        .iter()
                        .map(|(name, value)| ((*name).to_owned(), value.clone()))
                        .collect::<Vec<_>>();
                    assert_eq!(form, wanted, "{line}");
                }
                match expected.reply {
                    Reply::Json(status, body) => {
                        write!(stream, "HTTP/1.1 {status} Stub\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                    }
                    Reply::Drop => drop(stream),
                }
            }
            listener.set_nonblocking(true).unwrap();
            let deadline = Instant::now() + quiet;
            while Instant::now() < deadline {
                if let Ok((mut stream, _)) = listener.accept() {
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let (line, _, _) = read(&mut stream);
                    panic!("unexpected request: {line}");
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        Self {
            issuer,
            worker: Some(worker),
        }
    }
    fn client(&self) -> Client {
        Client::new(&self.issuer).unwrap()
    }
    fn finish(mut self) {
        self.worker.take().unwrap().join().unwrap();
    }
}
fn read(stream: &mut std::net::TcpStream) -> (String, String, String) {
    let mut request = Vec::new();
    loop {
        let mut buffer = [0; 4096];
        let count = stream.read(&mut buffer).unwrap_or(0);
        if count == 0 {
            break;
        }
        request.extend_from_slice(&buffer[..count]);
        let text = String::from_utf8_lossy(&request);
        if let Some((headers, body)) = text.split_once("\r\n\r\n") {
            let length = headers
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length: ")
                        .and_then(|value| value.trim().parse::<usize>().ok())
                })
                .unwrap_or(0);
            if body.len() >= length {
                break;
            }
        }
    }
    let text = String::from_utf8(request).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let (line, headers) = head.split_once("\r\n").unwrap_or((head, ""));
    (line.to_owned(), headers.to_owned(), body.to_owned())
}

fn document(issuer: &str) -> serde_json::Value {
    serde_json::json!({
        "issuer": issuer,
        "device_authorization_endpoint": format!("{issuer}/oauth2/device/code"),
        "token_endpoint": format!("{issuer}/oauth2/token"),
        "revocation_endpoint": format!("{issuer}/oauth2/revoke"),
        "grant_types_supported": ["authorization_code", "refresh_token", DEVICE_GRANT],
        "token_endpoint_auth_methods_supported": ["client_secret_basic", "none"],
        "scopes_supported": ["openid", "profile", "email", "offline_access", "grok-cli:access", "api:access", "billing:read"],
    })
}
fn discovery(issuer: &str) -> Expect {
    expect(
        "GET",
        "/.well-known/openid-configuration",
        &[],
        json(200, document(issuer)),
    )
}
fn device_request(reply: Reply) -> Expect {
    expect(
        "POST",
        "/oauth2/device/code",
        &[
            ("client_id", CLIENT_ID),
            ("scope", SCOPE),
            ("referrer", "opencode"),
        ],
        reply,
    )
}
fn authorization(interval: u64, expires_in: u64) -> Reply {
    json(
        200,
        serde_json::json!({
            "device_code": "fixture-device-code",
            "user_code": "ABCD-EFGH",
            "verification_uri": "https://accounts.x.ai/oauth2/device",
            "verification_uri_complete": "https://accounts.x.ai/oauth2/device?user_code=ABCD-EFGH",
            "expires_in": expires_in,
            "interval": interval,
        }),
    )
}
fn poll(reply: Reply) -> Expect {
    expect(
        "POST",
        "/oauth2/token",
        &[
            ("grant_type", DEVICE_GRANT),
            ("client_id", CLIENT_ID),
            ("device_code", "fixture-device-code"),
        ],
        reply,
    )
}
fn error(status: u16, code: &str) -> Reply {
    json(status, serde_json::json!({"error": code}))
}
fn issued(refresh: Option<&str>) -> Reply {
    let mut body = serde_json::json!({
        "access_token": "fixture-access",
        "token_type": "Bearer",
        "expires_in": 3600,
    });
    if let Some(refresh) = refresh {
        body["refresh_token"] = refresh.into();
    }
    json(200, body)
}
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis()
        .try_into()
        .unwrap()
}
fn oauth(secret: &resources::Secret) -> credential::OAuth {
    let credential::Value::OAuth(value) = secret.domain().unwrap() else {
        panic!("not an OAuth credential")
    };
    value
}
fn stored(refresh: &str) -> credential::OAuth {
    credential::OAuth {
        method_id: IntegrationMethodId::new(METHOD).unwrap(),
        access: "stale-access".into(),
        refresh: refresh.into(),
        expires: NonNegativeInt::new(1).unwrap(),
        metadata: None,
    }
}

#[test]
fn the_issuer_is_pinned_and_only_loopback_may_use_plain_http() {
    assert!(Client::new(ISSUER).is_ok());
    for issuer in [
        "http://auth.x.ai",
        "https://auth.x.ai/oauth2",
        "https://user:pass@auth.x.ai",
        "https://auth.x.ai?next=1",
    ] {
        assert_eq!(
            Client::new(issuer).unwrap_err(),
            Error::Rejected,
            "{issuer}"
        );
    }
    assert!(Client::new("http://127.0.0.1:9").is_ok());
}

#[compio::test]
async fn discovery_rejects_mismatched_issuers_foreign_endpoints_and_missing_grants() {
    type Change = fn(&mut serde_json::Value, &str);
    let changes: [Change; 7] = [
        |doc, _| doc["issuer"] = "https://auth.x.ai".into(),
        |doc, issuer| doc["issuer"] = format!("{issuer}/").into(),
        |doc, _| doc["token_endpoint"] = "http://127.0.0.2:1/oauth2/token".into(),
        |doc, issuer| {
            doc["device_authorization_endpoint"] = issuer.replacen("http://", "https://", 1).into()
        },
        |doc, _| doc["grant_types_supported"] = serde_json::json!(["refresh_token"]),
        |doc, _| {
            doc["token_endpoint_auth_methods_supported"] =
                serde_json::json!(["client_secret_basic"])
        },
        |doc, _| doc["scopes_supported"] = serde_json::json!(["openid", "profile"]),
    ];
    for change in changes {
        let stub = Stub::new(|issuer| {
            let mut doc = document(issuer);
            change(&mut doc, issuer);
            vec![expect(
                "GET",
                "/.well-known/openid-configuration",
                &[],
                json(200, doc),
            )]
        });
        assert_eq!(stub.client().start(0).await.unwrap_err(), Error::Rejected);
        stub.finish();
    }
}

#[compio::test]
async fn device_start_requires_https_verification_and_bounds_optional_expiry() {
    let replies = [
        serde_json::json!({"device_code":"d","user_code":"U","verification_uri":"http://accounts.example.test/device","expires_in":600}),
        serde_json::json!({"device_code":"d","user_code":"U","verification_uri":"https://accounts.x.ai/oauth2/device","verification_uri_complete":"javascript:alert(1)","expires_in":600}),
        serde_json::json!({"device_code":"d","user_code":"U","verification_uri":"https://accounts.x.ai/oauth2/device","expires_in":0}),
        serde_json::json!({"user_code":"U","verification_uri":"https://accounts.x.ai/oauth2/device","expires_in":600}),
        serde_json::json!({"device_code":"d","verification_uri":"https://accounts.x.ai/oauth2/device","expires_in":600}),
        serde_json::json!({"device_code":"d","user_code":"U","verification_uri":"https://accounts.x.ai/oauth2/device","expires_in":600,"interval":0}),
    ];
    let reasons = [
        Error::GrokDeviceLink,
        Error::GrokDeviceLink,
        Error::GrokDeviceResponse,
        Error::GrokDeviceResponse,
        Error::GrokDeviceResponse,
        Error::GrokDeviceResponse,
    ];
    assert_eq!(replies.len(), reasons.len());
    for (reply, reason) in replies.into_iter().zip(reasons) {
        let stub = Stub::new(|issuer| vec![discovery(issuer), device_request(json(200, reply))]);
        assert_eq!(stub.client().start(0).await.unwrap_err(), reason);
        stub.finish();
    }
    let stub = Stub::new(|issuer| {
        let reply = json(
            200,
            serde_json::json!({"device_code":"d","user_code":"U","verification_uri":"https://accounts.x.ai/oauth2/device"}),
        );
        vec![discovery(issuer), device_request(reply)]
    });
    let device = stub.client().start(0).await.unwrap();
    assert_eq!(device.wait().await.unwrap_err(), Error::Expired);
    stub.finish();
    let stub = Stub::new(|issuer| {
        vec![
            discovery(issuer),
            device_request(error(400, "invalid_client")),
        ]
    });
    assert_eq!(
        stub.client().start(0).await.unwrap_err(),
        Error::GrokDeviceHttp(400)
    );
    stub.finish();
}

#[compio::test]
async fn device_polling_waits_through_pending_and_slow_down_then_stores_bearer_tokens() {
    let stub = Stub::new(|issuer| {
        vec![
            discovery(issuer),
            device_request(authorization(1, 60)),
            poll(error(400, "authorization_pending")),
            poll(error(400, "slow_down")),
            poll(issued(Some("fixture-refresh"))),
        ]
    });
    let device = stub.client().start(now()).await.unwrap();
    let started = Instant::now();
    let secret = device.wait().await.unwrap();
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_secs(13), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(17), "{elapsed:?}");
    let value = oauth(&secret);
    assert_eq!(value.method_id.as_lossless().as_str(), Some(METHOD));
    assert_eq!(value.access.as_str(), Some("fixture-access"));
    assert_eq!(value.refresh.as_str(), Some("fixture-refresh"));
    let expires = value.expires.get() - now();
    assert!((3_590_000..=3_600_000).contains(&expires), "{expires}");
    assert!(!format!("{secret:?}").contains("fixture-access"));
    stub.finish();
}

#[compio::test]
async fn device_polling_stops_on_denial_expiry_and_repeated_transient_failures() {
    for (reply, wanted) in [
        (error(400, "access_denied"), Error::Denied),
        (error(400, "expired_token"), Error::Expired),
        (error(400, "invalid_grant"), Error::Rejected),
    ] {
        let stub = Stub::new(|issuer| {
            vec![
                discovery(issuer),
                device_request(authorization(1, 60)),
                poll(reply),
            ]
        });
        let device = stub.client().start(now()).await.unwrap();
        assert_eq!(device.wait().await.unwrap_err(), wanted);
        stub.finish();
    }
    let stub = Stub::new(|issuer| {
        vec![
            discovery(issuer),
            device_request(authorization(1, 60)),
            poll(error(503, "temporarily_down")),
            poll(Reply::Drop),
            poll(json(502, serde_json::json!({}))),
        ]
    });
    let device = stub.client().start(now()).await.unwrap();
    assert_eq!(device.wait().await.unwrap_err(), Error::UnknownOutcome);
    stub.finish();
    let stub = Stub::new(|issuer| {
        vec![
            discovery(issuer),
            device_request(authorization(1, 60)),
            poll(error(503, "temporarily_down")),
            poll(error(400, "authorization_pending")),
            poll(error(503, "temporarily_down")),
            poll(Reply::Drop),
            poll(issued(Some("fixture-refresh"))),
        ]
    });
    let device = stub.client().start(now()).await.unwrap();
    assert!(device.wait().await.is_ok());
    stub.finish();
    let stub = Stub::new(|issuer| {
        vec![
            discovery(issuer),
            device_request(authorization(5, 1)),
            poll(error(400, "authorization_pending")),
        ]
    });
    let device = stub.client().start(now()).await.unwrap();
    let started = Instant::now();
    assert_eq!(device.wait().await.unwrap_err(), Error::Expired);
    assert!(started.elapsed() < Duration::from_secs(3));
    stub.finish();
}

#[compio::test]
async fn issued_tokens_reject_invalid_type_lifetime_and_missing_credentials() {
    for (body, wanted) in [
        (
            serde_json::json!({"access_token":"a","token_type":"mac","refresh_token":"r","expires_in":60}),
            Error::Rejected,
        ),
        (
            serde_json::json!({"access_token":"a","refresh_token":"r","expires_in":60,"token_type":null}),
            Error::Rejected,
        ),
        (
            serde_json::json!({"access_token":"a","token_type":"bearer","refresh_token":"r","expires_in":0}),
            Error::UnknownOutcome,
        ),
        (
            serde_json::json!({"access_token":"a","token_type":"BEARER","expires_in":60}),
            Error::UnknownOutcome,
        ),
        (
            serde_json::json!({"token_type":"Bearer","refresh_token":"r","expires_in":60}),
            Error::UnknownOutcome,
        ),
    ] {
        let stub = Stub::new(|issuer| {
            vec![
                discovery(issuer),
                device_request(authorization(1, 60)),
                poll(json(200, body)),
            ]
        });
        let device = stub.client().start(now()).await.unwrap();
        assert_eq!(device.wait().await.unwrap_err(), wanted);
        stub.finish();
    }
}

#[compio::test]
async fn refresh_rotates_or_retains_the_refresh_token_and_rejects_invalid_grant() {
    let refresh = |reply| {
        Stub::new(|issuer| {
            vec![
                discovery(issuer),
                expect(
                    "POST",
                    "/oauth2/token",
                    &[
                        ("grant_type", "refresh_token"),
                        ("refresh_token", "old-refresh"),
                        ("client_id", CLIENT_ID),
                    ],
                    reply,
                ),
            ]
        })
    };
    let stub = refresh(issued(Some("new-refresh")));
    let value = oauth(&stub.client().refresh(stored("old-refresh")).await.unwrap());
    assert_eq!(value.refresh.as_str(), Some("new-refresh"));
    assert_eq!(value.access.as_str(), Some("fixture-access"));
    stub.finish();
    let stub = refresh(issued(None));
    let value = oauth(&stub.client().refresh(stored("old-refresh")).await.unwrap());
    assert_eq!(value.refresh.as_str(), Some("old-refresh"));
    stub.finish();
    let stub = refresh(error(400, "invalid_grant"));
    assert_eq!(
        stub.client()
            .refresh(stored("old-refresh"))
            .await
            .unwrap_err(),
        Error::Rejected
    );
    stub.finish();
    let stub = refresh(error(503, "server_error"));
    assert_eq!(
        stub.client()
            .refresh(stored("old-refresh"))
            .await
            .unwrap_err(),
        Error::UnknownOutcome
    );
    stub.finish();
}

struct Fixture {
    store: Store,
    service: Service,
    registry: Registry,
    _registration: ycoding_core::resources::auth::integration::Registration,
}
fn fixture(client: Client) -> Fixture {
    let store = Store::disposable(
        Options::core(),
        Catalog::new(1, resources::TABLES),
        Metadata::new([9; 16], 1),
    )
    .unwrap();
    let service = Service::new(store.client());
    let preparation = Preparation {
        grok: Some(client),
        ..Default::default()
    };
    let registry = Registry::prepared(service.clone(), BTreeMap::new(), preparation.clone(), None);
    let registration = registry
        .transform(move |draft| preparation.register(draft, &BTreeMap::new(), None).unwrap())
        .unwrap();
    Fixture {
        store,
        service,
        registry,
        _registration: registration,
    }
}
impl Fixture {
    async fn profile(&self, refresh: &str) -> ycoding_core::resources::credential::Info {
        self.service
            .create(
                "cred_grok".into(),
                "grok".into(),
                Some("personal".into()),
                resources::Secret::new(credential::Value::OAuth(stored(refresh)).encode()).unwrap(),
                1,
            )
            .await
            .unwrap()
    }
    fn close(self) {
        self.store.shutdown().unwrap();
    }
}

#[compio::test]
async fn the_registry_lists_grok_with_a_remote_subscription_oauth_method() {
    let fixture = fixture(Client::new("http://127.0.0.1:9").unwrap());
    let info = fixture.registry.get(&"grok".into()).unwrap().unwrap();
    assert_eq!(info.name.as_str(), Some("Grok"));
    let methods = info
        .methods
        .iter()
        .map(|method| match method {
            integration::Method::OAuth(method) => (
                method.id.as_lossless().to_utf8().unwrap(),
                method.label.to_utf8().unwrap(),
                method.remote,
            ),
            _ => panic!("Grok exposes only its OAuth method"),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        methods,
        [(
            "subscription".into(),
            "Subscription (OAuth)".into(),
            Some(true)
        )]
    );
    fixture.close();
}

#[compio::test]
async fn registry_refresh_persists_the_rotated_grant() {
    let stub = Stub::new(|issuer| {
        vec![
            discovery(issuer),
            expect(
                "POST",
                "/oauth2/token",
                &[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", "old-refresh"),
                    ("client_id", CLIENT_ID),
                ],
                issued(Some("new-refresh")),
            ),
        ]
    });
    let fixture = fixture(stub.client());
    let profile = fixture.profile("old-refresh").await;
    assert!(matches!(
        fixture.registry.refresh(profile.id(), now()).await.unwrap(),
        integration::RefreshResult::Refreshed { .. }
    ));
    let current = fixture.service.get(profile.id()).unwrap().unwrap();
    assert_eq!(
        oauth(current.secret()).refresh.as_str(),
        Some("new-refresh")
    );
    stub.finish();
    fixture.close();
}

#[compio::test]
async fn removal_always_deletes_locally_and_reports_whether_revocation_was_confirmed() {
    let revoke = |reply| {
        Stub::new(|issuer| {
            vec![
                discovery(issuer),
                expect(
                    "POST",
                    "/oauth2/revoke",
                    &[
                        ("token", "old-refresh"),
                        ("token_type_hint", "refresh_token"),
                        ("client_id", CLIENT_ID),
                    ],
                    reply,
                ),
            ]
        })
    };
    for (reply, wanted) in [
        (json(200, serde_json::json!({})), Revocation::Revoked),
        (error(503, "server_error"), Revocation::Unconfirmed),
        (Reply::Drop, Revocation::Unconfirmed),
    ] {
        let stub = revoke(reply);
        let fixture = fixture(stub.client());
        let profile = fixture.profile("old-refresh").await;
        assert_eq!(
            fixture
                .registry
                .remove(profile.id().clone(), now())
                .await
                .unwrap(),
            wanted
        );
        assert!(fixture.service.list(&"grok".into()).unwrap().is_empty());
        stub.finish();
        fixture.close();
    }
    let stub = Stub::new(|issuer| {
        let mut doc = document(issuer);
        doc.as_object_mut().unwrap().remove("revocation_endpoint");
        vec![expect(
            "GET",
            "/.well-known/openid-configuration",
            &[],
            json(200, doc),
        )]
    });
    let fixture = fixture(stub.client());
    let profile = fixture.profile("old-refresh").await;
    assert_eq!(
        fixture
            .registry
            .remove(profile.id().clone(), now())
            .await
            .unwrap(),
        Revocation::Unconfirmed
    );
    assert!(fixture.service.list(&"grok".into()).unwrap().is_empty());
    stub.finish();
    fixture.close();
}

#[compio::test]
async fn a_cancelled_sign_in_stops_polling_and_never_stores_a_profile() {
    let stub = Stub::quiet_for(Duration::from_secs(3), |issuer| {
        vec![discovery(issuer), device_request(authorization(1, 60))]
    });
    let fixture = fixture(stub.client());
    let attempt = fixture
        .registry
        .connect(
            "grok".into(),
            METHOD.into(),
            integration::Inputs(ycoding_schema::JsonObject::new()),
            None,
            now(),
        )
        .await
        .unwrap();
    assert_eq!(
        attempt.url.as_str(),
        Some("https://accounts.x.ai/oauth2/device?user_code=ABCD-EFGH")
    );
    assert!(attempt.instructions.as_str().is_some_and(|text| {
        text.contains("ABCD-EFGH")
            && !text.contains("fixture-device-code")
            && !text.contains("?user_code=")
    }));
    fixture
        .registry
        .cancel(&"grok".into(), &attempt.attempt_id)
        .await
        .unwrap();
    stub.finish();
    assert!(fixture.service.list(&"grok".into()).unwrap().is_empty());
    fixture.close();
}

#[compio::test]
async fn a_completed_sign_in_stores_one_subscription_profile() {
    let stub = Stub::new(|issuer| {
        vec![
            discovery(issuer),
            device_request(authorization(1, 60)),
            poll(issued(Some("fixture-refresh"))),
        ]
    });
    let fixture = fixture(stub.client());
    let attempt = fixture
        .registry
        .connect(
            "grok".into(),
            METHOD.into(),
            integration::Inputs(ycoding_schema::JsonObject::new()),
            Some("personal".into()),
            now(),
        )
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while fixture.service.list(&"grok".into()).unwrap().is_empty() && Instant::now() < deadline {
        compio::time::sleep(Duration::from_millis(100)).await;
    }
    let profiles = fixture.service.list(&"grok".into()).unwrap();
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0].label().as_str(), Some("personal"));
    assert_eq!(
        oauth(profiles[0].secret()).refresh.as_str(),
        Some("fixture-refresh")
    );
    assert!(matches!(
        fixture
            .registry
            .status(&"grok".into(), &attempt.attempt_id)
            .unwrap(),
        integration::AttemptStatus::Complete(_)
    ));
    stub.finish();
    fixture.close();
}

fn api(models: serde_json::Value, language: Option<serde_json::Value>) -> Stub {
    Stub::new(move |_| {
        let mut script = vec![expect("GET", "/v1/models", &[], json(200, models))];
        if let Some(language) = language {
            script.push(expect(
                "GET",
                "/v1/language-models",
                &[],
                json(200, language),
            ));
        }
        script
    })
}
fn bearer_profile() -> resources::Secret {
    resources::Secret::new(
        credential::Value::OAuth(credential::OAuth {
            method_id: IntegrationMethodId::new(METHOD).unwrap(),
            access: "fixture-access".into(),
            refresh: "fixture-refresh".into(),
            expires: NonNegativeInt::new(9_007_199_254_740_000).unwrap(),
            metadata: None,
        })
        .encode(),
    )
    .unwrap()
}

#[compio::test]
async fn account_models_come_from_the_profile_and_route_with_its_bearer_only() {
    use ycoding_core::resources::{catalog, model};
    let stub = api(
        serde_json::json!({"object":"list","data":[
            {"id":"grok-4.7","object":"model","owned_by":"xai"},
            {"id":"grok-code-fast-2","object":"model","owned_by":"xai"},
            {"id":"grok-imagine-image","object":"model","owned_by":"xai"},
            {"id":"grok-unlisted","object":"model","owned_by":"xai"}
        ]}),
        Some(serde_json::json!({"models":[
            {"id":"grok-4.7-0709","aliases":["grok-4.7"],"input_modalities":["text","image"],"output_modalities":["text"]},
            {"id":"grok-code-fast-2","aliases":[],"input_modalities":["text"],"output_modalities":["text"]},
            {"id":"grok-imagine-image","aliases":[],"input_modalities":["text"],"output_modalities":["image"]}
        ]})),
    );
    let store = Store::disposable(
        Options::core(),
        Catalog::new(1, resources::TABLES),
        Metadata::new([10; 16], 1),
    )
    .unwrap();
    let credentials = Service::new(store.client());
    credentials
        .create(
            "cred_grok".into(),
            "grok".into(),
            Some("personal".into()),
            bearer_profile(),
            1,
        )
        .await
        .unwrap();
    let mut environment = BTreeMap::new();
    environment.insert("XAI_API_KEY".to_owned(), "must-not-be-used".to_owned());
    let mut accounts = catalog::AccountCatalog::new(Default::default(), environment).unwrap();
    accounts
        .endpoints
        .insert("grok".into(), format!("{}/v1", stub.issuer));
    let mut resolved = catalog::Catalog::new(Vec::new());
    let provider = ycoding_schema::provider::Id("grok".into());
    let saved = credentials.all().unwrap();
    assert!(
        resolved
            .get(&provider, &"grok-4.7".into(), None, &saved)
            .is_none()
    );
    accounts
        .reconcile(&mut resolved, &credentials, now(), true)
        .await
        .unwrap();
    stub.finish();
    let mut ids = ["grok-4.7", "grok-code-fast-2"]
        .into_iter()
        .filter_map(|id| resolved.get(&provider, &id.into(), None, &saved))
        .collect::<Vec<_>>();
    assert_eq!(ids.len(), 2);
    for absent in ["grok-imagine-image", "grok-unlisted", "grok-4.7-0709"] {
        assert!(
            resolved
                .get(&provider, &absent.into(), None, &saved)
                .is_none(),
            "{absent}"
        );
    }
    let info = ids.remove(0);
    let levels = ["low", "medium", "high", "xhigh"];
    assert_eq!(
        info.variants
            .iter()
            .map(|v| v.id.as_str().unwrap())
            .collect::<Vec<_>>(),
        levels
    );
    assert_eq!(
        info.profiles.as_ref().unwrap()[0]
            .variants
            .as_ref()
            .unwrap(),
        &levels.map(ycoding_schema::model::VariantId::from)
    );
    assert!(ids[0].variants.is_empty());
    assert!(matches!(
        model::with_variant(info.clone(), Some(&"none".into())),
        Err(model::Error::VariantUnavailable)
    ));
    for effort in levels.into_iter().map(Some).chain([None]) {
        let selected = model::with_variant(info.clone(), effort.map(Into::into).as_ref()).unwrap();
        let routed =
            model::from_catalog_model(&selected, Some(&bearer_profile().domain().unwrap()))
                .unwrap();
        let request = ycoding_ai::llm::Request::new(routed.clone());
        let prepared = routed.route.prepare(&request).unwrap();
        let body: serde_json::Value = serde_json::from_str(&prepared.encoded_body).unwrap();
        assert_eq!(body["reasoning"]["effort"].as_str(), effort);
        assert!(body.get("reasoning_effort").is_none());
        assert_eq!(body["store"], false);
    }
    assert_eq!(info.limit.context.get(), 0, "unknown limits stay unknown");
    assert!(info.cost.is_empty(), "unknown prices stay unknown");
    let wire = model::from_catalog_model(
        &info,
        Some(&match bearer_profile().domain().unwrap() {
            value @ credential::Value::OAuth(_) => value,
            _ => unreachable!(),
        }),
    )
    .unwrap();
    assert_eq!(wire.id.as_str(), Some("grok-4.7"));
    assert_eq!(wire.route.id.as_str(), ycoding_ai::grok::WEBSOCKET_ROUTE_ID);
    assert_eq!(wire.route.endpoint.base_url, ycoding_ai::grok::BASE_URL);
    for refused in [
        None,
        Some(credential::Value::Key(credential::Key {
            key: "must-not-be-used".into(),
            metadata: None,
        })),
        Some(credential::Value::OAuth(credential::OAuth {
            method_id: IntegrationMethodId::new("chatgpt-browser").unwrap(),
            ..oauth(&bearer_profile())
        })),
    ] {
        assert!(matches!(
            model::from_catalog_model(&info, refused.as_ref()),
            Err(model::Error::ProfileUnavailable)
        ));
    }
    credentials.shutdown().await.unwrap();
}

#[compio::test]
async fn discovery_without_capabilities_adds_no_models() {
    use ycoding_core::resources::catalog;
    let stub = Stub::new(|_| {
        vec![
            expect(
                "GET",
                "/v1/models",
                &[],
                json(200, serde_json::json!({"data":[{"id":"grok-4.7"}]})),
            ),
            expect("GET", "/v1/language-models", &[], error(403, "forbidden")),
        ]
    });
    let store = Store::disposable(
        Options::core(),
        Catalog::new(1, resources::TABLES),
        Metadata::new([11; 16], 1),
    )
    .unwrap();
    let credentials = Service::new(store.client());
    credentials
        .create(
            "cred_grok".into(),
            "grok".into(),
            Some("personal".into()),
            bearer_profile(),
            1,
        )
        .await
        .unwrap();
    let mut accounts = catalog::AccountCatalog::new(Default::default(), BTreeMap::new()).unwrap();
    accounts
        .endpoints
        .insert("grok".into(), format!("{}/v1", stub.issuer));
    let mut resolved = catalog::Catalog::new(Vec::new());
    let _ = accounts
        .reconcile(&mut resolved, &credentials, now(), true)
        .await;
    stub.finish();
    let saved = credentials.all().unwrap();
    assert!(
        resolved
            .get(
                &ycoding_schema::provider::Id("grok".into()),
                &"grok-4.7".into(),
                None,
                &saved
            )
            .is_none()
    );
    credentials.shutdown().await.unwrap();
}
