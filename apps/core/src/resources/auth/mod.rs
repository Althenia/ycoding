use super::credential::{Error, Info, Service};
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use serde_json::{Value, json};
use std::{
    fmt,
    future::Future,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use url::Url;
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonObject, JsonValue, LosslessString, credential,
    integration_id::IntegrationMethodId, provider, schema::NonNegativeInt,
};
use ycoding_store::resources::Secret;

pub mod antigravity;
mod builtin;
pub mod claude;
pub mod grok;
pub mod integration;
pub mod page;

fn ensure_supported(id: &str) -> Result<(), Error> {
    if provider::is_retired_route(id) {
        return Err(Error::ProviderRetired);
    }
    Ok(())
}

#[derive(Clone, Default)]
pub struct Preparation {
    pub clients: std::collections::BTreeMap<String, Client>,
    pub antigravity: Option<antigravity::Client>,
    pub grok: Option<grok::Client>,
    pub providers: Option<crate::resources::model::ProviderContext>,
}
impl Preparation {
    pub async fn prepare_value(
        &self,
        credentials: &Service,
        stored: Info,
        time: i64,
        claude: Option<&claude::Store>,
    ) -> Result<Secret, Error> {
        let stored = credentials.current_account(&stored)?;
        let integration = stored
            .integration_id()
            .as_str()
            .ok_or(Error::InvalidCredential)?;
        ensure_supported(integration)?;
        if integration == "antigravity" {
            if !stored.needs_refresh(time)? {
                return Ok(stored.secret().clone());
            }
            return self
                .refresh_antigravity(credentials, stored, time)
                .await
                .map(|value| value.secret().clone());
        }
        if integration == grok::INTEGRATION {
            if !stored.needs_refresh(time)? {
                return Ok(stored.secret().clone());
            }
            return self
                .refresh_grok(credentials, stored, time)
                .await
                .map(|value| value.secret().clone());
        }
        let client = self
            .clients
            .get(integration)
            .cloned()
            .map(Ok)
            .unwrap_or_else(|| Client::provider(integration, env!("CARGO_PKG_VERSION")));
        match client {
            Ok(client) => {
                client
                    .prepare_value(credentials, stored, time, claude)
                    .await
            }
            Err(_) if !stored.needs_refresh(time)? => Ok(stored.secret().clone()),
            Err(_) => Err(Error::ProfileUnavailable),
        }
    }
}

impl Preparation {
    async fn refresh_antigravity(
        &self,
        credentials: &Service,
        stored: Info,
        time: i64,
    ) -> Result<Info, Error> {
        let credential::Value::OAuth(value) = stored
            .secret()
            .domain()
            .map_err(|_| Error::InvalidCredential)?
        else {
            return Err(Error::InvalidCredential);
        };
        let client = self.antigravity.clone().ok_or(Error::ProfileUnavailable)?;
        credentials
            .refresh(stored, time, async move { client.refresh(value).await })
            .await?
            .ok_or(Error::ProfileUnavailable)
    }

    fn grok_client(&self) -> grok::Client {
        self.grok.clone().unwrap_or_else(grok::Client::production)
    }

    async fn refresh_grok(
        &self,
        credentials: &Service,
        stored: Info,
        time: i64,
    ) -> Result<Info, Error> {
        let credential::Value::OAuth(value) = stored
            .secret()
            .domain()
            .map_err(|_| Error::InvalidCredential)?
        else {
            return Err(Error::InvalidCredential);
        };
        let client = self.grok_client();
        credentials
            .refresh(stored, time, async move { client.refresh(value).await })
            .await?
            .ok_or(Error::ProfileUnavailable)
    }

    pub async fn refresh_rejected(
        &self,
        credentials: &Service,
        stored: Info,
        time: i64,
        claude: Option<&claude::Store>,
    ) -> Result<(), Error> {
        let stored = credentials.current_account(&stored)?;
        let integration = stored
            .integration_id()
            .as_str()
            .ok_or(Error::InvalidCredential)?;
        ensure_supported(integration)?;
        let value = stored
            .secret()
            .domain()
            .map_err(|_| Error::InvalidCredential)?;
        if !matches!(value, credential::Value::OAuth(_)) {
            return Err(Error::Rejected);
        }
        if integration == "antigravity" {
            return self
                .refresh_antigravity(credentials, stored, time)
                .await
                .map(|_| ());
        }
        if integration == grok::INTEGRATION {
            return self
                .refresh_grok(credentials, stored, time)
                .await
                .map(|_| ());
        }
        if let Some(source) = claude::credential_source(&value) {
            claude
                .ok_or(Error::ProfileUnavailable)?
                .resolve(source, time, true)
                .await?
                .ok_or(Error::Rejected)?;
            return Ok(());
        }
        let client = self
            .clients
            .get(integration)
            .cloned()
            .map(Ok)
            .unwrap_or_else(|| Client::provider(integration, env!("CARGO_PKG_VERSION")))?;
        client
            .refresh_stored(credentials, stored, time)
            .await
            .map(|_| ())
    }
}

const OPENAI_CLIENT: &str = "app_EMoamEEZ73f0CkXaXp7hrann";

async fn join_finished(tasks: Vec<crate::exec::TaskHandle<()>>) -> Result<(), Error> {
    for task in tasks {
        task.await.map_err(|_| Error::UnknownOutcome)?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Pending,
    Complete,
    Failed,
    Denied,
    Expired,
    Cancelled,
    UnknownOutcome,
}

#[derive(Clone, PartialEq)]
pub enum Poll {
    WaitUntil(i64),
    Complete(Secret),
}
impl fmt::Debug for Poll {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WaitUntil(time) => f.debug_tuple("WaitUntil").field(time).finish(),
            Self::Complete(_) => f.write_str("Complete([redacted])"),
        }
    }
}
#[derive(Clone)]
pub enum DeviceFlow {
    Openai,
}
impl fmt::Debug for DeviceFlow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DeviceFlow([redacted])")
    }
}

#[derive(Clone)]
pub struct Client {
    http: crate::exec::HttpClient,
    endpoint: String,
    user_agent: String,
}
impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AuthClient([redacted])")
    }
}
impl Client {
    pub fn new(endpoint: &str, version: &str) -> Result<Self, Error> {
        let mut url = Url::parse(endpoint).map_err(|_| Error::Rejected)?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(Error::Rejected);
        }
        url.set_query(None);
        url.set_fragment(None);
        Ok(Self {
            http: crate::exec::HttpClient::no_redirect(),
            endpoint: url.as_str().trim_end_matches('/').into(),
            user_agent: format!("ycoding/{version}"),
        })
    }
    pub fn provider(provider: &str, version: &str) -> Result<Self, Error> {
        ensure_supported(provider)?;
        Self::new(
            match provider {
                "openai" => "https://auth.openai.com",
                "anthropic" => "https://claude.ai",
                _ => return Err(Error::Rejected),
            },
            version,
        )
    }

    pub async fn login_key(
        &self,
        service: &Service,
        integration: LosslessString,
        label: Option<LosslessString>,
        key: LosslessString,
    ) -> Result<Info, Error> {
        ensure_supported(integration.as_str().unwrap_or_default())?;
        let secret = Secret::new(
            credential::Value::Key(credential::Key {
                key: trimmed_key(key),
                metadata: None,
            })
            .encode(),
        )
        .map_err(|_| Error::InvalidCredential)?;
        service
            .create(credential_id()?, integration, label, secret, now()?)
            .await
    }

    pub async fn enroll_device(
        &self,
        service: Service,
        flow: DeviceFlow,
        label: Option<LosslessString>,
    ) -> Result<Enrollment, Error> {
        let DeviceFlow::Openai = &flow;
        let integration = "openai".into();
        let attempt = self.start_device(flow, now()?).await?;
        let url = attempt.url.clone();
        let instructions = attempt.instructions.clone();
        let (sender, receiver) = see::sync::channel(EnrollmentState {
            status: Status::Pending,
            persisting: false,
            result: None,
        });
        let task = crate::exec::spawn(async move {
            let mut attempt = attempt;
            let result = drive_device(&mut attempt).await;
            let result = match result {
                Ok(secret) => {
                    let _ = sender.send_replace(EnrollmentState {
                        status: Status::Pending,
                        persisting: true,
                        result: None,
                    });
                    match (credential_id(), now()) {
                        (Ok(id), Ok(time)) => {
                            service.create(id, integration, label, secret, time).await
                        }
                        _ => Err(Error::Rejected),
                    }
                }
                Err(error) => Err(error),
            };
            let status = match &result {
                Ok(_) => Status::Complete,
                Err(Error::UnknownOutcome) => Status::UnknownOutcome,
                Err(_) if attempt.status != Status::Complete => attempt.status,
                Err(_) => Status::Failed,
            };
            let _ = sender.send_replace(EnrollmentState {
                status,
                persisting: false,
                result: Some(result),
            });
        });
        Ok(Enrollment {
            url,
            instructions,
            receiver,
            task: Some(task),
            cancelled: false,
        })
    }

    pub async fn start_browser(
        &self,
        provider: &str,
        method: &str,
        port: Option<u16>,
    ) -> Result<BrowserAttempt, Error> {
        ensure_supported(provider)?;
        let (host, default_port, path) = match (provider, method) {
            ("openai", "chatgpt-browser") => ("localhost", 1455, "/auth/callback"),
            _ => return Err(Error::Rejected),
        };
        let bind_port = port.unwrap_or(default_port);
        let listener = crate::exec::spawn_local(async move {
            compio::net::TcpListener::bind((host, bind_port)).await
        })
        .await
        .map_err(|_| Error::Rejected)?
        .map_err(|_| Error::Rejected)?;
        let redirect = format!(
            "http://{host}:{}{path}",
            listener.local_addr().map_err(|_| Error::Rejected)?.port()
        );
        Ok(BrowserAttempt {
            code: self.start_code(provider, method, &redirect)?,
            listener: Some(listener),
        })
    }

    pub async fn start_device(&self, flow: DeviceFlow, now: i64) -> Result<DeviceAttempt, Error> {
        let DeviceFlow::Openai = flow;
        let request = self.json(
            "/api/accounts/deviceauth/usercode",
            json!({"client_id":OPENAI_CLIENT}),
        )?;
        let (status, value) = self.send(request).await?;
        if !status.is_success() {
            return Err(classify_token_error(status, Some(&value)));
        }
        let user = string(&value, "user_code")?;
        let interval = value
            .get("interval")
            .and_then(Value::as_str)
            .and_then(|v| v.trim_start().split(|c: char| !c.is_ascii_digit()).next())
            .and_then(|v| v.parse::<i64>().ok())
            .filter(|v| *v != 0)
            .unwrap_or(5)
            .max(1);
        Ok(DeviceAttempt {
            client: self.clone(),
            url: format!("{}/codex/device", self.endpoint),
            instructions: format!("Enter code: {user}"),
            code: string(&value, "device_auth_id")?.into(),
            user_code: user.into(),
            interval: interval * 1000,
            expires: now.saturating_add(600_000),
            next_poll: now,
            status: Status::Pending,
        })
    }

    pub fn start_code(
        &self,
        provider: &str,
        method: &str,
        redirect: &str,
    ) -> Result<CodeAttempt, Error> {
        ensure_supported(provider)?;
        if (provider, method) != ("openai", "chatgpt-browser") {
            return Err(Error::Rejected);
        }
        let redirect_url = Url::parse(redirect).map_err(|_| Error::Rejected)?;
        if redirect_url.scheme() != "http"
            || !matches!(redirect_url.host_str(), Some("localhost" | "127.0.0.1"))
            || !redirect_url.username().is_empty()
            || redirect_url.password().is_some()
        {
            return Err(Error::Rejected);
        }
        let verifier = random_string(43)?;
        let state = base64(&random_bytes(32)?);
        let challenge = base64(digest::digest(&digest::SHA256, verifier.as_bytes()).as_ref());
        let authorize_url = format!("{}/oauth/authorize", self.endpoint);
        let mut url = Url::parse(&authorize_url).map_err(|_| Error::Rejected)?;
        url.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("client_id", OPENAI_CLIENT),
            ("redirect_uri", redirect),
            ("scope", "openid profile email offline_access"),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("state", &state),
            ("id_token_add_organizations", "true"),
            ("codex_cli_simplified_flow", "true"),
            ("originator", "ycoding"),
        ]);
        Ok(CodeAttempt {
            client: self.clone(),
            method: method.into(),
            redirect: redirect.into(),
            verifier,
            state,
            url: url.into(),
            status: Status::Pending,
        })
    }

    pub async fn prepare(&self, service: &Service, stored: Info, now: i64) -> Result<Info, Error> {
        let stored = service.current_account(&stored)?;
        let integration = stored
            .integration_id()
            .as_str()
            .ok_or(Error::InvalidCredential)?;
        ensure_supported(integration)?;
        let credential::Value::OAuth(value) = stored
            .secret()
            .domain()
            .map_err(|_| Error::InvalidCredential)?
        else {
            return Ok(stored);
        };
        if !stored.needs_refresh(now)? {
            return Ok(stored);
        }
        self.renew(service, stored, value, now).await
    }

    pub async fn refresh_stored(
        &self,
        service: &Service,
        stored: Info,
        now: i64,
    ) -> Result<Info, Error> {
        ensure_supported(stored.integration_id().as_str().unwrap_or_default())?;
        let credential::Value::OAuth(value) = stored
            .secret()
            .domain()
            .map_err(|_| Error::InvalidCredential)?
        else {
            return Err(Error::Rejected);
        };
        self.renew(service, stored, value, now).await
    }

    async fn renew(
        &self,
        service: &Service,
        stored: Info,
        value: credential::OAuth,
        now: i64,
    ) -> Result<Info, Error> {
        let integration = stored
            .integration_id()
            .as_str()
            .ok_or(Error::InvalidCredential)?
            .to_owned();
        if integration != "openai" {
            return Err(Error::Rejected);
        }
        let client = self.clone();
        service
            .refresh(stored, now, async move {
                client.refresh(&integration, value, now).await
            })
            .await?
            .ok_or(Error::ProfileUnavailable)
    }

    pub async fn prepare_value(
        &self,
        service: &Service,
        stored: Info,
        now: i64,
        claude: Option<&claude::Store>,
    ) -> Result<Secret, Error> {
        let stored = self.prepare(service, stored, now).await?;
        let value = stored
            .secret()
            .domain()
            .map_err(|_| Error::InvalidCredential)?;
        if stored.integration_id().as_str() == Some("anthropic")
            && let credential::Value::OAuth(value) = &value
            && value.method_id.as_lossless().as_str() == Some("claude-code")
        {
            let metadata = value.metadata.as_ref().ok_or(Error::ProfileUnavailable)?;
            if metadata.get(&"authKind".into()) != Some(&JsonValue::String("claude-code".into()))
                || metadata.get(&"managed".into()) != Some(&JsonValue::Bool(true))
                || metadata.get(&"requiresLogin".into()) == Some(&JsonValue::Bool(true))
                || value.expires.get() != 9_007_199_254_740_991
                || metadata.get(&"source".into()) != Some(&JsonValue::String(value.access.clone()))
            {
                return Err(Error::ProfileUnavailable);
            }
            let source = value.access.as_str().ok_or(Error::ProfileUnavailable)?;
            let resolved = claude
                .ok_or(Error::ProfileUnavailable)?
                .resolve(source, now, false)
                .await?
                .ok_or(Error::ProfileUnavailable)?;
            service.current_account(&stored)?;
            return oauth_secret(
                "claude-code",
                &resolved.access_token,
                &resolved.refresh_token,
                resolved.expires_at,
                value.metadata.clone(),
            );
        }
        Ok(stored.secret().clone())
    }

    async fn refresh(
        &self,
        provider: &str,
        value: credential::OAuth,
        now: i64,
    ) -> Result<Secret, Error> {
        if provider != "openai" {
            return Err(Error::Rejected);
        }
        let refresh = value.refresh.as_str().ok_or(Error::InvalidCredential)?;
        let (status, tokens) = self
            .send(self.form(
                "/oauth/token",
                &[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", refresh),
                    ("client_id", OPENAI_CLIENT),
                ],
            )?)
            .await?;
        if !status.is_success() {
            return Err(classify_token_error(status, Some(&tokens)));
        }
        token_secret(
            value
                .method_id
                .as_lossless()
                .as_str()
                .ok_or(Error::InvalidCredential)?,
            &tokens,
            now,
            Some(&value),
        )
    }

    fn json(&self, path: &str, value: Value) -> Result<cyper::RequestBuilder, Error> {
        self.http
            .post(format!("{}{path}", self.endpoint))
            .and_then(|request| request.header("Content-Type", "application/json"))
            .and_then(|request| request.header("Accept", "application/json"))
            .and_then(|request| request.header("User-Agent", &self.user_agent))
            .map(|request| request.body(value.to_string()))
            .map_err(|_| Error::UnknownOutcome)
    }
    fn form(&self, path: &str, pairs: &[(&str, &str)]) -> Result<cyper::RequestBuilder, Error> {
        self.http
            .post(format!("{}{path}", self.endpoint))
            .and_then(|request| request.header("Content-Type", "application/x-www-form-urlencoded"))
            .and_then(|request| request.header("Accept", "application/json"))
            .and_then(|request| request.header("User-Agent", &self.user_agent))
            .map(|request| {
                request.body(
                    url::form_urlencoded::Serializer::new(String::new())
                        .extend_pairs(pairs.iter().copied())
                        .finish(),
                )
            })
            .map_err(|_| Error::UnknownOutcome)
    }
    async fn send(
        &self,
        request: cyper::RequestBuilder,
    ) -> Result<(http::StatusCode, Value), Error> {
        let response = crate::exec::timeout(Duration::from_secs(30), Box::pin(request.send()))
            .await
            .map_err(|_| Error::UnknownOutcome)?
            .map_err(|_| Error::UnknownOutcome)?;
        let status = response.status();
        let bytes = crate::exec::timeout(Duration::from_secs(30), response.bytes())
            .await
            .map_err(|_| Error::UnknownOutcome)?
            .map_err(|_| Error::UnknownOutcome)?;
        let value = serde_json::from_slice(&bytes).map_err(|_| {
            if status.is_success() {
                Error::UnknownOutcome
            } else {
                classify_token_error(status, None)
            }
        })?;
        Ok((status, value))
    }
}

impl Error {
    pub fn is_transient(&self) -> bool {
        matches!(self, Self::UnknownOutcome)
    }
}

pub(crate) fn classify_token_error(status: http::StatusCode, body: Option<&Value>) -> Error {
    if let Some(code) = body
        .and_then(|value| value.get("error"))
        .and_then(Value::as_str)
    {
        match code {
            "invalid_grant"
            | "invalid_token"
            | "unauthorized_client"
            | "access_denied"
            | "invalid_client"
            | "invalid_scope" => return Error::Rejected,
            "temporarily_unavailable" | "server_error" | "slow_down" => {
                return Error::UnknownOutcome;
            }
            _ => {}
        }
    }
    if status == http::StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
        Error::UnknownOutcome
    } else {
        Error::Rejected
    }
}

struct EnrollmentState {
    status: Status,
    persisting: bool,
    result: Option<Result<Info, Error>>,
}
pub struct Enrollment {
    url: String,
    instructions: String,
    receiver: see::sync::Receiver<EnrollmentState>,
    task: Option<crate::exec::TaskHandle<()>>,
    cancelled: bool,
}
impl fmt::Debug for Enrollment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Enrollment([redacted])")
    }
}
impl Enrollment {
    pub fn url(&self) -> &str {
        &self.url
    }
    pub fn instructions(&self) -> &str {
        &self.instructions
    }
    pub fn status(&self) -> Status {
        if self.cancelled {
            Status::Cancelled
        } else {
            self.receiver.borrow().status
        }
    }
    pub async fn wait(&mut self) -> Result<Info, Error> {
        if self.cancelled {
            return Err(Error::Rejected);
        }
        loop {
            let result = self.receiver.borrow_and_update().result.clone();
            if let Some(result) = result {
                if let Some(task) = self.task.take() {
                    task.await.map_err(|_| Error::UnknownOutcome)?;
                }
                return result;
            }
            if self.receiver.changed().await.is_err() {
                if let Some(result) = self.receiver.borrow_and_update().result.clone() {
                    if let Some(task) = self.task.take() {
                        task.await.map_err(|_| Error::UnknownOutcome)?;
                    }
                    return result;
                }
                return Err(Error::UnknownOutcome);
            }
        }
    }
    pub async fn cancel(&mut self) -> Result<(), Error> {
        if self.receiver.borrow().persisting || self.status() != Status::Pending {
            return Ok(());
        }
        if let Some(mut task) = self.task.take() {
            task.abort();
            if let Err(error) = task.await
                && !error.is_cancelled()
            {
                return Err(Error::UnknownOutcome);
            }
        }
        self.cancelled = true;
        Ok(())
    }
}
impl Drop for Enrollment {
    fn drop(&mut self) {
        if let Some(task) = &mut self.task {
            task.abort();
        }
    }
}
async fn drive_device(attempt: &mut DeviceAttempt) -> Result<Secret, Error> {
    loop {
        let time = now()?;
        let remaining = attempt.expires.saturating_sub(time).max(0) as u64;
        let poll = crate::exec::timeout(Duration::from_millis(remaining), attempt.poll(time)).await;
        match poll {
            Ok(Ok(Poll::Complete(secret))) => return Ok(secret),
            Ok(Ok(Poll::WaitUntil(next))) => {
                crate::exec::sleep(Duration::from_millis(
                    next.min(attempt.expires).saturating_sub(now()?).max(0) as u64,
                ))
                .await
            }
            Ok(Err(error)) => return Err(error),
            Err(_) if attempt.status == Status::UnknownOutcome => {
                return Err(Error::UnknownOutcome);
            }
            Err(_) => {
                attempt.status = Status::Expired;
                return Err(Error::Rejected);
            }
        }
    }
}

pub struct BrowserAttempt {
    code: CodeAttempt,
    listener: Option<compio::net::TcpListener>,
}
impl fmt::Debug for BrowserAttempt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BrowserAttempt([redacted])")
    }
}
impl BrowserAttempt {
    pub fn url(&self) -> &str {
        self.code.url()
    }
    pub fn status(&self) -> Status {
        self.code.status()
    }
    pub fn cancel(&mut self) {
        self.code.cancel();
        self.listener.take();
    }
    pub async fn wait(&mut self) -> Result<Secret, Error> {
        let Some(listener) = self.listener.take() else {
            return Err(Error::Rejected);
        };
        let result =
            crate::exec::timeout(Duration::from_secs(600), self.accept_callback(listener)).await;
        match result {
            Ok(result) => result,
            Err(_) if self.code.status == Status::UnknownOutcome => Err(Error::UnknownOutcome),
            Err(_) => {
                self.code.status = Status::Expired;
                Err(Error::Rejected)
            }
        }
    }
    async fn accept_callback(
        &mut self,
        listener: compio::net::TcpListener,
    ) -> Result<Secret, Error> {
        let redirect = self.code.redirect.clone();
        let state = self.code.state.clone();
        let callback = crate::exec::spawn_local(async move {
            use compio::{
                BufResult,
                io::{AsyncRead, AsyncWriteExt},
            };
            loop {
                let (mut stream, _) = listener.accept().await.map_err(|_| Error::Rejected)?;
                let mut request = Vec::new();
                loop {
                    let BufResult(res, bytes) = stream.read(Vec::with_capacity(1024)).await;
                    let count = res.map_err(|_| Error::Rejected)?;
                    request.extend_from_slice(&bytes[..count]);
                    if request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                        break;
                    }
                    if count == 0 || request.len() > 16_384 {
                        return Err(Error::Rejected);
                    }
                }
                let request = std::str::from_utf8(&request).map_err(|_| Error::Rejected)?;
                let mut line = request
                    .lines()
                    .next()
                    .ok_or(Error::Rejected)?
                    .split_whitespace();
                line.next().ok_or(Error::Rejected)?;
                let path = line.next().ok_or(Error::Rejected)?;
                let redirect_url = Url::parse(&redirect).map_err(|_| Error::Rejected)?;
                let callback = redirect_url.join(path).map_err(|_| Error::Rejected)?;
                if callback.path() != redirect_url.path() {
                    stream
                        .write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                .as_slice(),
                        )
                        .await
                        .0
                        .map_err(|_| Error::Rejected)?;
                    continue;
                }
                let valid = callback.origin() == redirect_url.origin()
                    && callback
                        .query_pairs()
                        .any(|(name, value)| name == "state" && value == state)
                    && callback
                        .query_pairs()
                        .any(|(name, value)| name == "code" && !value.is_empty())
                    && !callback
                        .query_pairs()
                        .any(|(name, _)| matches!(name.as_ref(), "error" | "error_description"));
                let response = if valid { "200 OK" } else { "400 Bad Request" };
                let html = if valid {
                    page::success(Some("ChatGPT"), true)
                } else {
                    page::error(
                        "Authorization failed. Check the authorization code and state.",
                        Some("ChatGPT"),
                    )
                };
                stream
                    .write_all(
                        format!(
                            "HTTP/1.1 {response}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
                            html.len()
                        )
                        .into_bytes(),
                    )
                    .await
                    .0
                    .map_err(|_| Error::Rejected)?;
                return Ok(callback);
            }
        })
        .await
        .map_err(|_| Error::Rejected)??;
        self.code.complete(callback.as_str(), now()?).await
    }
}

pub struct DeviceAttempt {
    client: Client,
    url: String,
    instructions: String,
    code: String,
    user_code: String,
    interval: i64,
    expires: i64,
    next_poll: i64,
    status: Status,
}
impl fmt::Debug for DeviceAttempt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DeviceAttempt([redacted])")
    }
}
impl DeviceAttempt {
    pub fn url(&self) -> &str {
        &self.url
    }
    pub fn instructions(&self) -> &str {
        &self.instructions
    }
    pub fn status(&self) -> Status {
        self.status
    }
    pub fn expires_at(&self) -> i64 {
        self.expires
    }
    pub fn cancel(&mut self) {
        if self.status == Status::Pending {
            self.status = Status::Cancelled;
        }
    }
    pub async fn poll(&mut self, now: i64) -> Result<Poll, Error> {
        if self.status == Status::UnknownOutcome {
            return Err(Error::UnknownOutcome);
        }
        if self.status != Status::Pending {
            return Err(Error::Rejected);
        }
        if now >= self.expires {
            self.status = Status::Expired;
            return Err(Error::Rejected);
        }
        if now < self.next_poll {
            return Ok(Poll::WaitUntil(self.next_poll));
        }
        self.status = Status::UnknownOutcome;
        let result = self.poll_request(now).await;
        match &result {
            Ok(Poll::Complete(_)) => self.status = Status::Complete,
            Ok(Poll::WaitUntil(_)) => self.status = Status::Pending,
            Err(Error::UnknownOutcome) => {}
            Err(_) if self.status == Status::UnknownOutcome => self.status = Status::Failed,
            Err(_) => {}
        }
        result
    }
    async fn poll_request(&mut self, now: i64) -> Result<Poll, Error> {
        let request = self.client.json(
            "/api/accounts/deviceauth/token",
            json!({"device_auth_id":self.code,"user_code":self.user_code}),
        )?;
        let (status, tokens) = self.client.send(request).await?;
        if status.is_success() {
            let (status, tokens) = self
                .client
                .send(self.client.form(
                    "/oauth/token",
                    &[
                        ("grant_type", "authorization_code"),
                        ("code", string(&tokens, "authorization_code")?),
                        ("code_verifier", string(&tokens, "code_verifier")?),
                        (
                            "redirect_uri",
                            &format!("{}/deviceauth/callback", self.client.endpoint),
                        ),
                        ("client_id", OPENAI_CLIENT),
                    ],
                )?)
                .await?;
            if !status.is_success() {
                return Err(classify_token_error(status, Some(&tokens)));
            }
            return Ok(Poll::Complete(token_secret(
                "chatgpt-headless",
                &tokens,
                now,
                None,
            )?));
        }
        if matches!(status.as_u16(), 403 | 404) {
            return Ok(self.wait(now));
        }
        Err(classify_token_error(status, Some(&tokens)))
    }
    fn wait(&mut self, now: i64) -> Poll {
        self.next_poll = now.saturating_add(self.interval).saturating_add(3000);
        Poll::WaitUntil(self.next_poll)
    }
}

pub struct CodeAttempt {
    client: Client,
    method: String,
    redirect: String,
    verifier: String,
    state: String,
    url: String,
    status: Status,
}

pub struct ManualAttempt<C> {
    service: Service,
    integration: LosslessString,
    label: Option<LosslessString>,
    url: String,
    instructions: String,
    callback: Option<C>,
    status: Status,
    expires: Instant,
}
impl<C> fmt::Debug for ManualAttempt<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ManualAttempt([redacted])")
    }
}
impl<C, F> ManualAttempt<C>
where
    C: FnOnce(String) -> F,
    F: Future<Output = Result<Secret, Error>>,
{
    pub fn new(
        service: Service,
        integration: LosslessString,
        label: Option<LosslessString>,
        url: String,
        instructions: String,
        callback: C,
    ) -> Self {
        Self {
            service,
            integration,
            label,
            url,
            instructions,
            callback: Some(callback),
            status: Status::Pending,
            expires: Instant::now() + Duration::from_secs(600),
        }
    }
    pub fn url(&self) -> &str {
        &self.url
    }
    pub fn instructions(&self) -> &str {
        &self.instructions
    }
    pub fn status(&self) -> Status {
        self.status
    }
    pub fn cancel(&mut self, integration: &LosslessString) {
        if &self.integration == integration && self.status == Status::Pending {
            self.status = Status::Cancelled;
            self.callback.take();
        }
    }
    pub async fn complete(
        &mut self,
        integration: &LosslessString,
        code: Option<String>,
    ) -> Result<(), Error> {
        if &self.integration != integration {
            return Err(Error::Rejected);
        }
        if self.status == Status::UnknownOutcome {
            return Err(Error::UnknownOutcome);
        }
        if self.status == Status::Complete
            || self.status == Status::Failed
            || self.status == Status::Expired
        {
            return Ok(());
        }
        if self.status != Status::Pending {
            return Err(Error::Rejected);
        }
        if Instant::now() >= self.expires {
            self.status = Status::Expired;
            self.callback.take();
            return Ok(());
        }
        let code = code.ok_or(Error::CodeRequired)?;
        let callback = self.callback.take().ok_or(Error::Rejected)?;
        self.status = Status::UnknownOutcome;
        let secret = match callback(code).await {
            Ok(secret) => secret,
            Err(error) => {
                self.status = if error == Error::UnknownOutcome {
                    Status::UnknownOutcome
                } else {
                    Status::Failed
                };
                return Err(error);
            }
        };
        if !matches!(
            secret.domain().map_err(|_| Error::InvalidCredential)?,
            credential::Value::OAuth(_)
        ) {
            self.status = Status::Failed;
            return Err(Error::InvalidCredential);
        }
        let result = self
            .service
            .create(
                credential_id()?,
                self.integration.clone(),
                self.label.clone(),
                secret,
                now()?,
            )
            .await;
        self.status = match &result {
            Ok(_) => Status::Complete,
            Err(Error::UnknownOutcome) => Status::UnknownOutcome,
            Err(_) => Status::Failed,
        };
        result.map(|_| ())
    }
}
impl fmt::Debug for CodeAttempt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CodeAttempt([redacted])")
    }
}
impl CodeAttempt {
    pub fn url(&self) -> &str {
        &self.url
    }
    pub fn status(&self) -> Status {
        self.status
    }
    pub fn cancel(&mut self) {
        if self.status == Status::Pending {
            self.status = Status::Cancelled;
        }
    }
    pub async fn complete(&mut self, callback: &str, now: i64) -> Result<Secret, Error> {
        if self.status == Status::UnknownOutcome {
            return Err(Error::UnknownOutcome);
        }
        if self.status != Status::Pending {
            return Err(Error::Rejected);
        }
        let url = Url::parse(callback).map_err(|_| Error::Rejected)?;
        let code = url
            .query_pairs()
            .find(|(name, _)| name == "code")
            .map(|(_, value)| value.into_owned());
        let state = url
            .query_pairs()
            .find(|(name, _)| name == "state")
            .map(|(_, value)| value.into_owned());
        let redirect = Url::parse(&self.redirect).map_err(|_| Error::Rejected)?;
        if url.origin() != redirect.origin()
            || url.path() != redirect.path()
            || state.as_deref() != Some(&self.state)
            || code.as_ref().is_none_or(String::is_empty)
            || url
                .query_pairs()
                .any(|(name, _)| matches!(name.as_ref(), "error" | "error_description"))
        {
            self.status = Status::Failed;
            return Err(Error::Rejected);
        }
        self.status = Status::UnknownOutcome;
        let result = self
            .exchange(code.as_deref().ok_or(Error::Rejected)?, now)
            .await;
        self.status = match result {
            Ok(_) => Status::Complete,
            Err(Error::UnknownOutcome) => Status::UnknownOutcome,
            Err(_) => Status::Failed,
        };
        result
    }
    async fn exchange(&self, code: &str, now: i64) -> Result<Secret, Error> {
        let (status, tokens) = self
            .client
            .send(self.client.form(
                "/oauth/token",
                &[
                    ("grant_type", "authorization_code"),
                    ("code", code),
                    ("redirect_uri", &self.redirect),
                    ("client_id", OPENAI_CLIENT),
                    ("code_verifier", &self.verifier),
                ],
            )?)
            .await?;
        if !status.is_success() {
            return Err(classify_token_error(status, Some(&tokens)));
        }
        token_secret(&self.method, &tokens, now, None)
    }
}

fn token_secret(
    method: &str,
    tokens: &Value,
    now: i64,
    current: Option<&credential::OAuth>,
) -> Result<Secret, Error> {
    let access = string(tokens, "access_token").map_err(|_| Error::UnknownOutcome)?;
    let refresh = tokens
        .get("refresh_token")
        .and_then(Value::as_str)
        .ok_or(Error::UnknownOutcome)?;
    let seconds = match tokens.get("expires_in") {
        None | Some(Value::Null) => None,
        Some(Value::Number(value)) => Some(value.as_f64().ok_or(Error::UnknownOutcome)?),
        Some(Value::String(value)) => {
            let value = value
                .trim_matches(|c: char| c == '\u{feff}' || c.is_whitespace() && c != '\u{0085}');
            let seconds = if value.is_empty() {
                0.0
            } else if let Some(value) = value
                .strip_prefix("0x")
                .or_else(|| value.strip_prefix("0X"))
            {
                u64::from_str_radix(value, 16).map_err(|_| Error::UnknownOutcome)? as f64
            } else if let Some(value) = value
                .strip_prefix("0o")
                .or_else(|| value.strip_prefix("0O"))
            {
                u64::from_str_radix(value, 8).map_err(|_| Error::UnknownOutcome)? as f64
            } else if let Some(value) = value
                .strip_prefix("0b")
                .or_else(|| value.strip_prefix("0B"))
            {
                u64::from_str_radix(value, 2).map_err(|_| Error::UnknownOutcome)? as f64
            } else {
                value.parse::<f64>().map_err(|_| Error::UnknownOutcome)?
            };
            Some(seconds)
        }
        _ => return Err(Error::UnknownOutcome),
    };
    let expires = now as f64 + seconds.unwrap_or(3600.0) * 1000.0;
    let expires = NonNegativeInt::decode(&JsonValue::Number(expires))
        .map_err(|_| Error::UnknownOutcome)?
        .get();
    let metadata = tokens
        .get("id_token")
        .and_then(Value::as_str)
        .and_then(account_claim)
        .or_else(|| account_claim(access))
        .filter(|account| !account.is_empty())
        .map(|account| {
            let mut metadata = JsonObject::new();
            metadata.insert("accountID".into(), JsonValue::String(account.into()));
            metadata
        })
        .or_else(|| current.and_then(|value| value.metadata.clone()));
    oauth_secret(method, access, refresh, expires, metadata).map_err(|_| Error::UnknownOutcome)
}
pub(super) fn trimmed_key(key: LosslessString) -> LosslessString {
    match key.as_str() {
        Some(text) if text.trim().len() != text.len() => text.trim().to_owned().into(),
        _ => key,
    }
}
fn oauth_secret(
    method: &str,
    access: &str,
    refresh: &str,
    expires: i64,
    metadata: Option<JsonObject>,
) -> Result<Secret, Error> {
    Secret::new(
        credential::Value::OAuth(credential::OAuth {
            method_id: IntegrationMethodId::new(method).map_err(|_| Error::InvalidCredential)?,
            access: access.into(),
            refresh: refresh.into(),
            expires: NonNegativeInt::new(expires).map_err(|_| Error::InvalidCredential)?,
            metadata,
        })
        .encode(),
    )
    .map_err(|_| Error::InvalidCredential)
}
fn string<'a>(value: &'a Value, field: &str) -> Result<&'a str, Error> {
    value
        .get(field)
        .and_then(Value::as_str)
        .ok_or(Error::InvalidCredential)
}
fn account_claim(token: &str) -> Option<String> {
    let value = jwt(token)?;
    if value
        .get("chatgpt_account_id")
        .is_some_and(|value| !value.is_string())
        || value.get("organizations").is_some_and(|value| {
            value.as_array().is_none_or(|organizations| {
                organizations
                    .iter()
                    .any(|organization| organization.get("id").is_none_or(|id| !id.is_string()))
            })
        })
        || value
            .get("https://api.openai.com/auth")
            .is_some_and(|value| {
                value.as_object().is_none_or(|auth| {
                    auth.get("chatgpt_account_id")
                        .is_some_and(|value| !value.is_string())
                })
            })
    {
        return None;
    }
    value
        .get("chatgpt_account_id")
        .and_then(Value::as_str)
        .or_else(|| {
            value
                .get("https://api.openai.com/auth")?
                .get("chatgpt_account_id")?
                .as_str()
        })
        .or_else(|| {
            value
                .get("organizations")?
                .as_array()?
                .first()?
                .get("id")?
                .as_str()
        })
        .map(str::to_owned)
}
fn jwt(token: &str) -> Option<Value> {
    let bytes = decode_base64(token.split('.').nth(1)?)?;
    serde_json::from_slice(&bytes).ok().filter(Value::is_object)
}
const BASE64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
fn base64(bytes: &[u8]) -> String {
    let mut output = String::new();
    for chunk in bytes.chunks(3) {
        let bits = chunk
            .iter()
            .fold(0_u32, |bits, byte| bits << 8 | u32::from(*byte))
            << (8 * (3 - chunk.len()));
        for shift in (0..chunk.len() + 1).map(|index| 18 - 6 * index) {
            output.push(BASE64[((bits >> shift) & 63) as usize] as char);
        }
    }
    output
}
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut bits = 0_u32;
    let mut count = 0;
    for byte in text.bytes().take_while(|byte| *byte != b'=') {
        let value = match byte {
            b'+' => 62,
            b'/' => 63,
            _ => BASE64.iter().position(|candidate| *candidate == byte)? as u32,
        };
        bits = bits << 6 | value;
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
        }
    }
    Some(bytes)
}
fn random_bytes(length: usize) -> Result<Vec<u8>, Error> {
    let mut bytes = vec![0; length];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| Error::Rejected)?;
    Ok(bytes)
}
fn random_string(length: usize) -> Result<String, Error> {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~";
    Ok(random_bytes(length)?
        .into_iter()
        .map(|byte| alphabet[usize::from(byte) % alphabet.len()] as char)
        .collect())
}
fn now() -> Result<i64, Error> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Rejected)?
        .as_millis()
        .try_into()
        .map_err(|_| Error::Rejected)
}
fn credential_id() -> Result<LosslessString, Error> {
    static GENERATOR: LazyLock<Mutex<ycoding_schema::identifier::Generator>> =
        LazyLock::new(|| Mutex::new(ycoding_schema::identifier::Generator::default()));
    let entropy: [u8; 14] = random_bytes(14)?.try_into().map_err(|_| Error::Rejected)?;
    let suffix = GENERATOR
        .lock()
        .map_err(|_| Error::Rejected)?
        .ascending(now()? as f64, entropy)
        .map_err(|_| Error::Rejected)?;
    Ok(format!("cred_{}", suffix.as_str().ok_or(Error::Rejected)?).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::StatusCode;

    #[test]
    fn token_error_classification_separates_permanent_revocation_from_transient_outages() {
        for code in [
            "invalid_grant",
            "invalid_token",
            "unauthorized_client",
            "access_denied",
        ] {
            let error =
                classify_token_error(StatusCode::BAD_REQUEST, Some(&json!({"error": code})));
            assert_eq!(error, Error::Rejected, "{code}");
            assert!(!error.is_transient(), "{code}");
        }
        for (status, body) in [
            (
                StatusCode::TOO_MANY_REQUESTS,
                Some(json!({"error": "rate_limit_exceeded"})),
            ),
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Some(json!({"error": "server_error"})),
            ),
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Some(json!({"error": "temporarily_unavailable"})),
            ),
            (StatusCode::BAD_GATEWAY, None),
            (StatusCode::TOO_MANY_REQUESTS, None),
            (
                StatusCode::BAD_REQUEST,
                Some(json!({"error": "temporarily_unavailable"})),
            ),
        ] {
            let error = classify_token_error(status, body.as_ref());
            assert_eq!(error, Error::UnknownOutcome, "{status:?} {body:?}");
            assert!(error.is_transient(), "{status:?} {body:?}");
        }
        assert_eq!(
            classify_token_error(StatusCode::BAD_REQUEST, None),
            Error::Rejected
        );
    }
}
