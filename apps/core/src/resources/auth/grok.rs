use super::{
    Error,
    integration::{Authorization, Draft, OAuthImplementation},
    now, oauth_secret,
};
use futures_util::StreamExt;
use serde_json::Value;
use std::{fmt, sync::Arc, time::Duration};
use url::Url;
use ycoding_schema::{credential, integration, integration_id::IntegrationMethodId};
use ycoding_store::resources::Secret;

pub const INTEGRATION: &str = "grok";
pub const METHOD: &str = "subscription";
pub const ISSUER: &str = "https://auth.x.ai";
const CLIENT_ID: &str = "b1a00492-073a-47ea-816f-4c329264a828";
const SCOPE: &str = "openid profile email offline_access grok-cli:access api:access";
const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
const REFERRER: &str = "ycoding";
const TIMEOUT: Duration = Duration::from_secs(30);
const REVOKE_TIMEOUT: Duration = Duration::from_secs(5);
const TRANSIENT_LIMIT: u32 = 3;
const RESPONSE_LIMIT: usize = 1024 * 1024;

fn usable_token(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_graphic())
}

fn refresh_token(profile: &credential::OAuth) -> Result<&str, Error> {
    if profile.method_id.as_lossless().as_str() != Some(METHOD) {
        return Err(Error::InvalidCredential);
    }
    profile
        .refresh
        .as_str()
        .filter(|value| usable_token(value))
        .ok_or(Error::InvalidCredential)
}

pub(crate) fn valid_grant(value: Option<&credential::Value>) -> bool {
    matches!(value, Some(credential::Value::OAuth(profile))
        if refresh_token(profile).is_ok()
            && profile.access.as_str().is_some_and(usable_token)
            && now().is_ok_and(|time| profile.expires.get() > time))
}

#[compio::test]
async fn shared_client_does_not_establish_subscription_coverage() {
    let client = Client::production();
    let endpoints = client.pinned_endpoints().unwrap();
    let request = client.device_request(&endpoints.device).unwrap().build();
    assert_eq!(request.method(), http::Method::POST);
    assert_eq!(
        request.url().as_str(),
        "https://auth.x.ai/oauth2/device/code"
    );
    assert_eq!(endpoints.token.as_str(), "https://auth.x.ai/oauth2/token");
    assert_eq!(
        endpoints.revocation.unwrap().as_str(),
        "https://auth.x.ai/oauth2/revoke"
    );
    assert!(!request.headers().contains_key("authorization"));
    assert_eq!(request.headers()["accept"], "application/json");
    assert_eq!(
        request.headers()["content-type"],
        "application/x-www-form-urlencoded"
    );
    assert!(
        request.headers()["user-agent"]
            .to_str()
            .unwrap()
            .starts_with("ycoding/")
    );
    let fields =
        url::form_urlencoded::parse(request.body().as_bytes().unwrap()).collect::<Vec<_>>();
    assert_eq!(fields.len(), 3);
    assert_eq!(fields[0], ("client_id".into(), CLIENT_ID.into()));
    assert_eq!(fields[1], ("scope".into(), SCOPE.into()));
    assert_eq!(fields[2], ("referrer".into(), "ycoding".into()));
    assert!(!valid_grant(None));
}

#[derive(Clone)]
pub struct Client {
    issuer: Url,
    user_agent: String,
    http: crate::exec::HttpClient,
}
impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GrokAuthClient([redacted])")
    }
}

struct Endpoints {
    device: Url,
    token: Url,
    revocation: Option<Url>,
}

enum Reply {
    Status(http::StatusCode, Option<Value>, Duration),
    Unreachable,
}

pub fn register(draft: &mut Draft, client: Client) -> Result<(), Error> {
    let login = client.clone();
    let refresh = client.clone();
    let revoke = client;
    draft.update(INTEGRATION.into(), |reference| {
        reference.name = "Grok".into()
    });
    draft.oauth(OAuthImplementation {
        integration: INTEGRATION.into(),
        method: integration::OAuthMethod {
            id: IntegrationMethodId::new(METHOD).map_err(|_| Error::InvalidCredential)?,
            label: "Subscription (OAuth)".into(),
            prompts: None,
            remote: Some(true),
        },
        authorize: Arc::new(move |_, _| {
            let client = login.clone();
            Box::pin(async move {
                let device = client.start(now()?).await?;
                let url = device.url.clone();
                let instructions = format!(
                    "Open {url} on any device and enter code: {}",
                    device.user_code
                );
                let expires = device.expires;
                Ok(Authorization::automatic(
                    url,
                    instructions,
                    Box::pin(device.wait()),
                    None,
                    Some(expires),
                ))
            })
        }),
        refresh: Some(Arc::new(move |value| {
            let client = refresh.clone();
            Box::pin(async move { client.refresh(value).await })
        })),
        revoke: Some(Arc::new(move |value| {
            let client = revoke.clone();
            Box::pin(async move { client.revoke(value).await })
        })),
        label: None,
    });
    Ok(())
}

impl Client {
    pub fn production() -> Self {
        Self::new(ISSUER).expect("pinned Grok issuer")
    }

    pub fn new(issuer: &str) -> Result<Self, Error> {
        let issuer = Url::parse(issuer).map_err(|_| Error::Rejected)?;
        let loopback = matches!(
            issuer.host(),
            Some(url::Host::Ipv4(address)) if address.is_loopback()
        ) || issuer.host_str() == Some("localhost");
        if !(issuer.as_str().trim_end_matches('/') == ISSUER
            || issuer.scheme() == "http" && loopback)
            || !issuer.username().is_empty()
            || issuer.password().is_some()
            || issuer.path() != "/"
            || issuer.query().is_some()
            || issuer.fragment().is_some()
        {
            return Err(Error::Rejected);
        }
        Ok(Self {
            issuer,
            user_agent: format!("ycoding/{}", env!("CARGO_PKG_VERSION")),
            http: crate::exec::HttpClient::no_redirect(),
        })
    }

    fn issuer(&self) -> &str {
        self.issuer.as_str().trim_end_matches('/')
    }

    async fn exchange(&self, request: cyper::RequestBuilder, limit: Duration) -> Reply {
        let started = std::time::Instant::now();
        let response = match crate::exec::timeout(limit, Box::pin(request.send())).await {
            Ok(Ok(response)) => response,
            _ => return Reply::Unreachable,
        };
        let status = response.status();
        let retry_after = response
            .headers()
            .get(http::header::RETRY_AFTER)
            .and_then(|header| header.to_str().ok())
            .and_then(|value| {
                value
                    .parse::<u64>()
                    .ok()
                    .map(Duration::from_secs)
                    .or_else(|| {
                        let date = chrono::DateTime::parse_from_rfc2822(value).ok()?;
                        (date.to_utc() - chrono::Utc::now()).to_std().ok()
                    })
            })
            .unwrap_or_default()
            .min(Duration::from_secs(1800));
        if response
            .content_length()
            .is_some_and(|length| length > RESPONSE_LIMIT as u64)
        {
            return Reply::Status(status, None, retry_after);
        }
        let read = async {
            let mut bytes = Vec::new();
            let mut stream = std::pin::pin!(response.bytes_stream());
            while let Some(chunk) = stream.next().await {
                let Ok(chunk) = chunk else {
                    return Reply::Unreachable;
                };
                if chunk.len() > RESPONSE_LIMIT - bytes.len() {
                    return Reply::Status(status, None, retry_after);
                }
                bytes.extend_from_slice(&chunk);
            }
            Reply::Status(status, serde_json::from_slice(&bytes).ok(), retry_after)
        };
        crate::exec::timeout(limit.saturating_sub(started.elapsed()), read)
            .await
            .unwrap_or(Reply::Unreachable)
    }

    async fn form(&self, url: &Url, pairs: &[(&str, &str)], limit: Duration) -> Reply {
        let Ok(request) = self.build_form(url, pairs) else {
            return Reply::Unreachable;
        };
        self.exchange(request, limit).await
    }

    fn build_form(
        &self,
        url: &Url,
        pairs: &[(&str, &str)],
    ) -> Result<cyper::RequestBuilder, Error> {
        if url.origin() != self.issuer.origin()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || !matches!(
                url.path(),
                "/oauth2/device/code" | "/oauth2/token" | "/oauth2/revoke"
            )
        {
            return Err(Error::Rejected);
        }
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(pairs.iter().copied())
            .finish();
        self.http
            .post(url.as_str())
            .and_then(|request| request.header("Content-Type", "application/x-www-form-urlencoded"))
            .and_then(|request| request.header("Accept", "application/json"))
            .and_then(|request| request.header("User-Agent", &self.user_agent))
            .map(|request| request.body(body))
            .map_err(|_| Error::UnknownOutcome)
    }

    fn device_request(&self, url: &Url) -> Result<cyper::RequestBuilder, Error> {
        self.build_form(
            url,
            &[
                ("client_id", CLIENT_ID),
                ("scope", SCOPE),
                ("referrer", REFERRER),
            ],
        )
    }

    fn pinned_endpoints(&self) -> Result<Endpoints, Error> {
        let endpoint = |path: &str| self.issuer.join(path).map_err(|_| Error::Rejected);
        Ok(Endpoints {
            device: endpoint("/oauth2/device/code")?,
            token: endpoint("/oauth2/token")?,
            revocation: Some(endpoint("/oauth2/revoke")?),
        })
    }

    async fn discover(&self, limit: Duration) -> Result<Endpoints, Error> {
        if self.issuer() == ISSUER {
            return self.pinned_endpoints();
        }
        let request = self
            .http
            .get(format!(
                "{}/.well-known/openid-configuration",
                self.issuer()
            ))
            .and_then(|request| request.header("Accept", "application/json"))
            .and_then(|request| request.header("User-Agent", &self.user_agent))
            .map_err(|_| Error::UnknownOutcome)?;
        let document = match self.exchange(request, limit).await {
            Reply::Status(status, Some(document), _) if status.is_success() => document,
            Reply::Status(status, _, _) if status.is_server_error() => {
                return Err(Error::UnknownOutcome);
            }
            Reply::Status(..) => return Err(Error::Rejected),
            Reply::Unreachable => return Err(Error::UnknownOutcome),
        };
        if document.get("issuer").and_then(Value::as_str) != Some(self.issuer()) {
            return Err(Error::Rejected);
        }
        let listed = |field: &str, value: &str| {
            document
                .get(field)
                .and_then(Value::as_array)
                .is_some_and(|values| values.iter().any(|item| item.as_str() == Some(value)))
        };
        if !listed("grant_types_supported", DEVICE_GRANT)
            || !listed("grant_types_supported", "refresh_token")
            || !listed("token_endpoint_auth_methods_supported", "none")
            || !SCOPE
                .split(' ')
                .all(|scope| listed("scopes_supported", scope))
        {
            return Err(Error::Rejected);
        }
        let endpoint = |field: &str| -> Result<Option<Url>, Error> {
            let Some(value) = document.get(field) else {
                return Ok(None);
            };
            let url = value
                .as_str()
                .and_then(|value| Url::parse(value).ok())
                .ok_or(Error::Rejected)?;
            if url.origin() != self.issuer.origin()
                || !url.username().is_empty()
                || url.password().is_some()
                || url.fragment().is_some()
            {
                return Err(Error::Rejected);
            }
            Ok(Some(url))
        };
        Ok(Endpoints {
            device: endpoint("device_authorization_endpoint")?.ok_or(Error::Rejected)?,
            token: endpoint("token_endpoint")?.ok_or(Error::Rejected)?,
            revocation: endpoint("revocation_endpoint")?,
        })
    }

    pub async fn start(&self, now: i64) -> Result<Device, Error> {
        let endpoints = self.discover(TIMEOUT).await?;
        let request = self.device_request(&endpoints.device)?;
        let body = match self.exchange(request, TIMEOUT).await {
            Reply::Status(status, Some(body), _) if status.is_success() => body,
            Reply::Status(status, body, _) => {
                return Err(super::classify_token_error(status, body.as_ref()));
            }
            Reply::Unreachable => return Err(Error::UnknownOutcome),
        };
        let text = |field: &str| {
            body.get(field)
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty() && !value.chars().any(char::is_control))
        };
        let verification = |field: &str| -> Result<Option<String>, Error> {
            let Some(value) = body.get(field) else {
                return Ok(None);
            };
            let url = value
                .as_str()
                .and_then(|value| Url::parse(value).ok())
                .filter(|url| {
                    url.scheme() == "https"
                        && (self.issuer.scheme() == "http" || url.origin() == self.issuer.origin())
                        && url.username().is_empty()
                        && url.password().is_none()
                        && url.fragment().is_none()
                })
                .ok_or(Error::Rejected)?;
            Ok(Some(url.into()))
        };
        let device_code = text("device_code").ok_or(Error::Rejected)?;
        let user_code = text("user_code").ok_or(Error::Rejected)?;
        let uri = verification("verification_uri")?.ok_or(Error::Rejected)?;
        let complete = verification("verification_uri_complete")?;
        let expires_in = match body.get("expires_in") {
            None => 600,
            Some(value) => positive_seconds(value).ok_or(Error::Rejected)?.min(1800),
        };
        let interval = match body.get("interval") {
            None | Some(Value::Null) => 5,
            Some(value) => positive_seconds(value).ok_or(Error::Rejected)?,
        };
        Ok(Device {
            client: self.clone(),
            token: endpoints.token,
            device_code: device_code.into(),
            user_code: user_code.into(),
            url: complete.unwrap_or(uri),
            expires: now.saturating_add(expires_in.saturating_mul(1000)),
            interval: interval.saturating_add(3).saturating_mul(1000),
        })
    }

    pub async fn refresh(&self, value: credential::OAuth) -> Result<Secret, Error> {
        let current = refresh_token(&value)?;
        let endpoints = self.discover(TIMEOUT).await?;
        match self
            .form(
                &endpoints.token,
                &[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", current),
                    ("client_id", CLIENT_ID),
                ],
                TIMEOUT,
            )
            .await
        {
            Reply::Status(status, Some(body), _) if status.is_success() => {
                tokens(&body, Some(current), now()?)
            }
            Reply::Status(status, _, _) if status.is_success() => Err(Error::UnknownOutcome),
            Reply::Status(status, body, _) => {
                Err(super::classify_token_error(status, body.as_ref()))
            }
            Reply::Unreachable => Err(Error::UnknownOutcome),
        }
    }

    pub async fn revoke(&self, value: credential::OAuth) -> Result<(), Error> {
        let token = refresh_token(&value)?;
        crate::exec::timeout(REVOKE_TIMEOUT, async {
            let endpoint = self
                .discover(REVOKE_TIMEOUT)
                .await?
                .revocation
                .ok_or(Error::Rejected)?;
            match self
                .form(
                    &endpoint,
                    &[
                        ("token", token),
                        ("token_type_hint", "refresh_token"),
                        ("client_id", CLIENT_ID),
                    ],
                    REVOKE_TIMEOUT,
                )
                .await
            {
                Reply::Status(status, _, _) if status.is_success() => Ok(()),
                _ => Err(Error::UnknownOutcome),
            }
        })
        .await
        .map_err(|_| Error::UnknownOutcome)?
    }
}

pub struct Device {
    client: Client,
    token: Url,
    device_code: String,
    user_code: String,
    url: String,
    expires: i64,
    interval: i64,
}
impl fmt::Debug for Device {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GrokDevice([redacted])")
    }
}
impl Device {
    pub async fn wait(self) -> Result<Secret, Error> {
        let remaining = self.expires.saturating_sub(now()?).max(0) as u64;
        crate::exec::timeout(Duration::from_millis(remaining), self.poll())
            .await
            .map_err(|_| Error::Expired)?
    }

    async fn poll(&self) -> Result<Secret, Error> {
        let mut interval = self.interval;
        let mut transient = 0;
        let mut retry_after = Duration::ZERO;
        loop {
            crate::exec::sleep(Duration::from_millis(interval as u64).max(retry_after)).await;
            retry_after = Duration::ZERO;
            let reply = self
                .client
                .form(
                    &self.token,
                    &[
                        ("grant_type", DEVICE_GRANT),
                        ("device_code", &self.device_code),
                        ("client_id", CLIENT_ID),
                    ],
                    TIMEOUT,
                )
                .await;
            let (status, body) = match reply {
                Reply::Status(status, Some(body), _) if status.is_success() => {
                    return tokens(&body, None, now()?);
                }
                Reply::Status(status, _, _) if status.is_success() => {
                    return Err(Error::UnknownOutcome);
                }
                Reply::Status(status, body, hint) => {
                    retry_after = hint;
                    (status, body)
                }
                Reply::Unreachable => {
                    transient += 1;
                    if transient >= TRANSIENT_LIMIT {
                        return Err(Error::UnknownOutcome);
                    }
                    continue;
                }
            };
            match body
                .as_ref()
                .and_then(|body| body.get("error"))
                .and_then(Value::as_str)
            {
                Some("authorization_pending") => transient = 0,
                Some("slow_down") => {
                    transient = 0;
                    interval = interval.saturating_add(5000);
                }
                Some("access_denied" | "authorization_denied") => return Err(Error::Denied),
                Some("expired_token") => return Err(Error::Expired),
                _ if status.is_server_error() || status == http::StatusCode::TOO_MANY_REQUESTS => {
                    transient += 1;
                    if transient >= TRANSIENT_LIMIT {
                        return Err(Error::UnknownOutcome);
                    }
                }
                _ => return Err(super::classify_token_error(status, body.as_ref())),
            }
        }
    }
}

fn positive_seconds(value: &Value) -> Option<i64> {
    let seconds = match value {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => text.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    (seconds.fract() == 0.0 && (1.0..=1e9).contains(&seconds)).then_some(seconds as i64)
}

fn tokens(body: &Value, current: Option<&str>, now: i64) -> Result<Secret, Error> {
    if let Some(scope) = body.get("scope") {
        let granted = scope.as_str().ok_or(Error::Rejected)?;
        if !["grok-cli:access", "api:access"].iter().all(|required| {
            granted
                .split_ascii_whitespace()
                .any(|name| name == *required)
        }) {
            return Err(Error::Rejected);
        }
    }
    let text = |field: &str| {
        body.get(field)
            .and_then(Value::as_str)
            .filter(|value| usable_token(value))
    };
    if !text("token_type").is_some_and(|kind| kind.eq_ignore_ascii_case("bearer")) {
        return Err(Error::Rejected);
    }
    let access = text("access_token").ok_or(Error::UnknownOutcome)?;
    let refresh = match body.get("refresh_token") {
        None => current,
        Some(_) => text("refresh_token"),
    }
    .ok_or(Error::UnknownOutcome)?;
    let expires_in = body
        .get("expires_in")
        .and_then(positive_seconds)
        .ok_or(Error::UnknownOutcome)?;
    oauth_secret(
        METHOD,
        access,
        refresh,
        now.saturating_add(expires_in.saturating_mul(1000)),
        None,
    )
}
