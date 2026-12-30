use super::{callback::Issuer, skills::encode_base64, validation};
use crate::resources::credential::{Info, McpChallenge, Service};
use async_lock::OnceCell;
use compio::net::TcpListener;
use futures_util::StreamExt;
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    future::Future,
    sync::{Arc, LazyLock, Mutex, PoisonError},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use url::Url;
use ycoding_schema::{
    DomainEncode, LosslessString, credential,
    mcp::{OAuth, OAuthConfig, RemoteConfig},
    parse_json, stringify_json,
};
use ycoding_store::resources::Secret;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Disabled,
    InvalidConfiguration,
    Discovery,
    Registration,
    InvalidTokens,
    NeedsAuth,
    Rejected,
    StateMismatch,
    IssuerMismatch,
    CodeRequired,
    Callback,
    Storage,
    Random,
}
impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "MCP OAuth failed: {self:?}")
    }
}
impl std::error::Error for Error {}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_millis().min(i64::MAX as u128) as i64)
}

pub fn integration_id(name: &str, server_url: &LosslessString) -> Result<LosslessString, Error> {
    let input = format!(
        "{name}\0{}",
        server_url
            .to_utf8()
            .map_err(|_| Error::InvalidConfiguration)?
    );
    let hash = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, input.as_bytes())
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    Ok(format!("mcp_{}", &hash[..16]).into())
}

pub fn to_credential(
    method_id: &LosslessString,
    server_url: &LosslessString,
    tokens: &Value,
    client: Option<&Value>,
    now: i64,
) -> Result<Secret, Error> {
    save_tokens(method_id, server_url, tokens, client, None, now)
}

fn save_tokens(
    method_id: &LosslessString,
    server_url: &LosslessString,
    tokens: &Value,
    client: Option<&Value>,
    requested: Option<&str>,
    now: i64,
) -> Result<Secret, Error> {
    validate_tokens(tokens)?;
    let seconds = tokens
        .get("expires_in")
        .map(expires_in)
        .transpose()?
        .unwrap_or(0.0);
    let expires = if seconds == 0.0 {
        0.0
    } else {
        now as f64 + seconds * 1000.0
    };
    let mut metadata = json!({"serverUrl":server_url.to_utf8().map_err(|_| Error::InvalidConfiguration)?,"tokenType":tokens["token_type"]});
    if let Some(scope) = tokens["scope"].as_str().filter(|value| !value.is_empty()) {
        metadata["scope"] = json!(scope);
    }
    if let Some(scope) = requested.filter(|scope| Some(*scope) != tokens["scope"].as_str()) {
        metadata["requestedScope"] = json!(scope);
    }
    if let Some(issuer) = tokens["issuer"].as_str().filter(|value| !value.is_empty()) {
        metadata["issuer"] = json!(issuer);
    }
    if let Some(client) = client {
        metadata["client"] = client.clone();
    }
    let value = json!({"type":"oauth","methodID":method_id.to_utf8().map_err(|_| Error::InvalidConfiguration)?,"access":tokens["access_token"],"refresh":tokens["refresh_token"].as_str().unwrap_or(""),"expires":expires,"metadata":metadata});
    Secret::new(parse_json(&value.to_string()).map_err(|_| Error::InvalidTokens)?)
        .map_err(|_| Error::InvalidTokens)
}

fn token_metadata(credential: &credential::OAuth) -> Result<Value, Error> {
    Ok(credential
        .metadata
        .as_ref()
        .map(|value| serde_json::from_str::<Value>(&stringify_json(&value.encode())))
        .transpose()
        .map_err(|_| Error::InvalidTokens)?
        .unwrap_or_else(|| json!({})))
}

fn profile_metadata(info: &Info) -> Result<Value, Error> {
    let credential::Value::OAuth(value) =
        info.secret().domain().map_err(|_| Error::InvalidTokens)?
    else {
        return Err(Error::InvalidTokens);
    };
    token_metadata(&value)
}

pub fn to_tokens(credential: &credential::OAuth, now: i64) -> Result<Value, Error> {
    let metadata = token_metadata(credential)?;
    let mut tokens = json!({"access_token":credential.access.to_utf8().map_err(|_| Error::InvalidTokens)?,"token_type":metadata["tokenType"].as_str().unwrap_or("Bearer")});
    if !credential.refresh.is_empty() {
        tokens["refresh_token"] = json!(
            credential
                .refresh
                .to_utf8()
                .map_err(|_| Error::InvalidTokens)?
        );
    }
    if credential.expires.get() != 0 {
        tokens["expires_in"] = json!(credential.expires.get().saturating_sub(now).max(0) / 1000);
    }
    if let Some(scope) = metadata["scope"].as_str() {
        tokens["scope"] = json!(scope);
    }
    if let Some(issuer) = metadata["issuer"].as_str() {
        tokens["issuer"] = json!(issuer);
    }
    Ok(tokens)
}

fn validate_tokens(tokens: &Value) -> Result<(), Error> {
    if tokens["access_token"].as_str().is_none()
        || tokens["token_type"].as_str().is_none()
        || tokens
            .get("refresh_token")
            .is_some_and(|value| !value.is_string())
        || tokens.get("scope").is_some_and(|value| !value.is_string())
    {
        return Err(Error::InvalidTokens);
    }
    Ok(())
}

fn expires_in(value: &Value) -> Result<f64, Error> {
    let number = match value {
        Value::Null => 0.0,
        Value::Bool(value) => u8::from(*value) as f64,
        Value::Number(value) => value.as_f64().ok_or(Error::InvalidTokens)?,
        Value::Array(values) if values.is_empty() => 0.0,
        Value::Array(values) if values.len() == 1 && !values[0].is_boolean() => {
            expires_in(&values[0])?
        }
        Value::String(value) => {
            let text = crate::resources::discovery::trim(value);
            if text.is_empty() {
                return Ok(0.0);
            }
            if let Some((digits, radix)) = [
                ("0x", 16),
                ("0X", 16),
                ("0b", 2),
                ("0B", 2),
                ("0o", 8),
                ("0O", 8),
            ]
            .into_iter()
            .find_map(|(prefix, radix)| text.strip_prefix(prefix).map(|digits| (digits, radix)))
            {
                if digits.is_empty() {
                    return Err(Error::InvalidTokens);
                }
                digits.chars().try_fold(0.0, |number, digit| {
                    Ok(number * radix as f64
                        + digit.to_digit(radix).ok_or(Error::InvalidTokens)? as f64)
                })?
            } else {
                text.parse().map_err(|_| Error::InvalidTokens)?
            }
        }
        _ => return Err(Error::InvalidTokens),
    };
    if !number.is_finite() {
        return Err(Error::InvalidTokens);
    }
    Ok(number)
}

struct Discovery {
    issuer: Issuer,
    metadata: Value,
    resource: Url,
    scope: Option<String>,
}

impl Discovery {
    fn require_code_flow(&self) -> Result<(), Error> {
        if !self.metadata["response_types_supported"]
            .as_array()
            .is_some_and(|types| types.iter().any(|v| v == "code"))
            || !self.metadata["code_challenge_methods_supported"]
                .as_array()
                .is_some_and(|methods| methods.iter().any(|v| v == "S256"))
        {
            return Err(Error::Discovery);
        }
        Ok(())
    }

    fn endpoint(&self, field: &str) -> Result<Url, Error> {
        validation::endpoint(self.metadata[field].as_str().ok_or(Error::Discovery)?)
    }

    fn matches(&self, metadata: &Value) -> bool {
        [metadata.get("issuer"), metadata["client"].get("issuer")]
            .into_iter()
            .flatten()
            .all(|value| value.as_str() == Some(self.issuer.value.as_str()))
    }
}

const HTTP_TIMEOUT: Duration = Duration::from_secs(30);

static HTTP: LazyLock<crate::exec::HttpClient> =
    LazyLock::new(crate::exec::HttpClient::no_redirect);

fn http() -> Result<cyper::Client, Error> {
    HTTP.client().map_err(|_| Error::Discovery)
}

fn options(config: &RemoteConfig) -> Result<Option<&OAuthConfig>, Error> {
    match &config.oauth {
        Some(OAuth::Disabled) => Err(Error::Disabled),
        Some(OAuth::Config(config)) => Ok(Some(config)),
        None => Ok(None),
    }
}

fn string(value: Option<&LosslessString>) -> Result<Option<String>, Error> {
    value
        .map(LosslessString::to_utf8)
        .transpose()
        .map_err(|_| Error::InvalidConfiguration)
}

async fn discover(
    config: &RemoteConfig,
    advertised: Option<&Url>,
    challenged_scope: Option<&str>,
) -> Result<Discovery, Error> {
    let client = http()?;
    let server_url = validation::endpoint(
        &config
            .url
            .to_utf8()
            .map_err(|_| Error::InvalidConfiguration)?,
    )
    .map_err(|_| Error::InvalidConfiguration)?;
    let protected = match protected_metadata(&client, &server_url, advertised).await {
        Ok(metadata) => Some(metadata),
        Err(error) if advertised.is_some() => return Err(error),
        Err(_) => None,
    };
    let issuer = protected
        .as_ref()
        .and_then(|metadata| metadata["authorization_servers"].as_array())
        .and_then(|servers| servers.first())
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| server_url.origin().ascii_serialization());
    let server = validation::endpoint(&issuer)?;
    if server.query().is_some() {
        return Err(Error::Discovery);
    }
    let resource = protected
        .as_ref()
        .map(|metadata| {
            let resource =
                validation::endpoint(metadata["resource"].as_str().ok_or(Error::Discovery)?)?;
            if resource.origin() != server_url.origin()
                || !(resource.path() == "/"
                    || server_url.path() == resource.path()
                    || server_url
                        .path()
                        .starts_with(&format!("{}/", resource.path().trim_end_matches('/'))))
            {
                return Err(Error::Discovery);
            }
            Ok(resource)
        })
        .transpose()?
        .unwrap_or(server_url);
    let path = server.path().trim_end_matches('/');
    let paths = if path.is_empty() {
        vec![
            ("/.well-known/oauth-authorization-server".to_owned(), false),
            ("/.well-known/openid-configuration".to_owned(), true),
        ]
    } else {
        vec![
            (
                format!("/.well-known/oauth-authorization-server{path}"),
                false,
            ),
            (format!("/.well-known/openid-configuration{path}"), true),
            (format!("{path}/.well-known/openid-configuration"), true),
        ]
    };
    let mut metadata = None;
    for (path, oidc) in paths {
        let mut endpoint = server.clone();
        endpoint.set_path(&path);
        let request = client
            .get(endpoint)
            .map_err(|_| Error::Discovery)?
            .header("MCP-Protocol-Version", super::client::MODERN_VERSION)
            .map_err(|_| Error::Discovery)?
            .header("Accept", "application/json")
            .map_err(|_| Error::Discovery)?;
        let response = crate::exec::timeout(HTTP_TIMEOUT, request.send())
            .await
            .map_err(|_| Error::Discovery)?
            .map_err(|_| Error::Discovery)?;
        if response.status().is_client_error() {
            continue;
        }
        if !response.status().is_success() {
            return Err(Error::Discovery);
        }
        let value = response_json(response, || Error::Discovery).await?;
        validation::authorization(&value, oidc)?;
        if value["issuer"].as_str() != Some(issuer.as_str()) {
            return Err(Error::IssuerMismatch);
        }
        metadata = Some(value);
        break;
    }
    let metadata = metadata.ok_or(Error::Discovery)?;
    let configured = string(options(config)?.and_then(|options| options.scope.as_ref()))?
        .filter(|scope| !scope.is_empty());
    let resource_scope = protected
        .as_ref()
        .and_then(|metadata| metadata["scopes_supported"].as_array())
        .map(|scopes| {
            scopes
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|scope| !scope.is_empty());
    let mut scope = challenged_scope
        .filter(|scope| !scope.is_empty())
        .map(str::to_owned)
        .or(configured)
        .or(resource_scope);
    if let Some(scope) = &mut scope
        && metadata["scopes_supported"]
            .as_array()
            .is_some_and(|scopes| scopes.iter().any(|scope| scope == "offline_access"))
        && !scope.split(' ').any(|scope| scope == "offline_access")
    {
        scope.push_str(" offline_access");
    }
    Ok(Discovery {
        issuer: Issuer {
            value: issuer,
            required: metadata["authorization_response_iss_parameter_supported"] == true,
        },
        metadata,
        resource,
        scope,
    })
}

async fn protected_metadata(
    client: &cyper::Client,
    server_url: &Url,
    advertised: Option<&Url>,
) -> Result<Value, Error> {
    let path = server_url.path().trim_end_matches('/');
    let mut metadata_url = server_url
        .join(&format!("/.well-known/oauth-protected-resource{path}"))
        .map_err(|_| Error::Discovery)?;
    metadata_url.set_query(server_url.query());
    let metadata_url = advertised.cloned().unwrap_or(metadata_url);
    let request = client
        .get(metadata_url)
        .map_err(|_| Error::Discovery)?
        .header("MCP-Protocol-Version", super::client::MODERN_VERSION)
        .map_err(|_| Error::Discovery)?;
    let mut response = crate::exec::timeout(HTTP_TIMEOUT, request.send())
        .await
        .map_err(|_| Error::Discovery)?
        .map_err(|_| Error::Discovery)?;
    if advertised.is_none() && response.status().is_client_error() && !path.is_empty() {
        let fallback = client
            .get(
                server_url
                    .join("/.well-known/oauth-protected-resource")
                    .map_err(|_| Error::Discovery)?,
            )
            .map_err(|_| Error::Discovery)?
            .header("MCP-Protocol-Version", super::client::MODERN_VERSION)
            .map_err(|_| Error::Discovery)?;
        response = crate::exec::timeout(HTTP_TIMEOUT, fallback.send())
            .await
            .map_err(|_| Error::Discovery)?
            .map_err(|_| Error::Discovery)?;
    }
    if response.status().is_success() {
        let value = response_json(response, || Error::Discovery).await?;
        validation::protected(&value)?;
        Ok(value)
    } else {
        Err(Error::Discovery)
    }
}

pub(crate) fn header_field<'a>(header: &'a str, name: &str) -> Option<&'a str> {
    let (scheme, mut fields) = header.trim().split_once(char::is_whitespace)?;
    if !scheme.eq_ignore_ascii_case("Bearer") {
        return None;
    }
    let mut found = None;
    while !fields.trim().is_empty() {
        let (key, rest) = fields.split_once('=')?;
        let rest = rest.trim_start();
        let (value, remaining) = match rest.strip_prefix('"') {
            Some(quoted) => {
                let (value, next) = quoted.split_once('"')?;
                (value, next.trim_start())
            }
            None => rest.split_at(rest.find(',').unwrap_or(rest.len())),
        };
        if key.trim().eq_ignore_ascii_case(name) && found.replace(value.trim_end()).is_some() {
            return None;
        }
        if remaining.is_empty() {
            break;
        }
        fields = remaining.strip_prefix(',')?;
    }
    found
}

fn metadata_url(challenge: &str) -> Result<Option<Url>, Error> {
    header_field(challenge, "resource_metadata")
        .map(validation::endpoint)
        .transpose()
}

fn requested_scopes(metadata: &Value) -> impl Iterator<Item = &str> {
    ["requestedScope", "scope"]
        .into_iter()
        .filter_map(|field| metadata[field].as_str())
        .flat_map(str::split_ascii_whitespace)
}

fn combined_scope<'a>(scopes: impl Iterator<Item = &'a str>) -> Result<Option<String>, Error> {
    let mut seen = BTreeSet::new();
    let mut combined = String::new();
    for scope in scopes {
        if !scope
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\\'))
        {
            return Err(Error::Discovery);
        }
        if seen.insert(scope) {
            if !combined.is_empty() {
                combined.push(' ');
            }
            combined.push_str(scope);
            if combined.len() > 8192 {
                return Err(Error::Discovery);
            }
        }
    }
    Ok((!combined.is_empty()).then_some(combined))
}

pub(crate) async fn prepare_authorization(
    service: &Service,
    name: &str,
    config: &RemoteConfig,
    challenge: &str,
    current: Option<&Info>,
) -> Result<(), Error> {
    let integration = integration_id(name, &config.url)?;
    if current.is_some_and(|info| info.integration_id() != &integration) {
        return Err(Error::InvalidConfiguration);
    }
    let resource_metadata = metadata_url(challenge)?;
    let mut discovery = discover(
        config,
        resource_metadata.as_ref(),
        header_field(challenge, "scope"),
    )
    .await?;
    discovery.require_code_flow()?;
    let metadata = current
        .map(profile_metadata)
        .transpose()?
        .filter(|metadata| discovery.matches(metadata));
    let known_client = metadata.as_ref().is_some_and(|value| {
        value["client"]["client_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
    });
    discovery.scope = combined_scope(
        metadata.iter().flat_map(requested_scopes).chain(
            discovery
                .scope
                .as_deref()
                .into_iter()
                .flat_map(str::split_ascii_whitespace),
        ),
    )?;
    if static_client(config)?.is_none() && !known_client {
        let redirect = string(options(config)?.and_then(|options| options.redirect_uri.as_ref()))?
            .unwrap_or_else(|| "http://127.0.0.1/callback".into());
        register(&discovery, &redirect).await?;
    }
    service
        .remember_mcp_challenge(
            &integration,
            current,
            McpChallenge {
                issuer: discovery.issuer.value,
                resource_metadata,
                scope: discovery.scope,
            },
        )
        .map_err(|_| Error::Storage)
}

fn static_client(config: &RemoteConfig) -> Result<Option<Value>, Error> {
    let options = options(config)?;
    let Some(id) =
        string(options.and_then(|options| options.client_id.as_ref()))?.filter(|id| !id.is_empty())
    else {
        return Ok(None);
    };
    let mut client = json!({"client_id":id});
    if let Some(secret) = string(options.and_then(|options| options.client_secret.as_ref()))? {
        client["client_secret"] = json!(secret);
    }
    Ok(Some(client))
}

async fn register(discovery: &Discovery, redirect: &str) -> Result<Value, Error> {
    discovery.require_code_flow()?;
    let mut metadata = json!({"client_name":"ycoding","redirect_uris":[redirect],"grant_types":["authorization_code","refresh_token"],"response_types":["code"],"token_endpoint_auth_method":"none"});
    metadata["application_type"] = json!(if validation::loopback_redirect(redirect) {
        "native"
    } else {
        "web"
    });
    if let Some(scope) = &discovery.scope {
        metadata["scope"] = json!(scope);
    }
    let request = http()?
        .post(discovery.endpoint("registration_endpoint")?)
        .map_err(|_| Error::Registration)?
        .header("Content-Type", "application/json")
        .map_err(|_| Error::Registration)?
        .body(metadata.to_string());
    let response = crate::exec::timeout(HTTP_TIMEOUT, request.send())
        .await
        .map_err(|_| Error::Registration)?
        .map_err(|_| Error::Registration)?;
    if !response.status().is_success() {
        return Err(Error::Registration);
    }
    let client = response_json(response, || Error::Registration).await?;
    let mut client = validation::client(client, redirect)?;
    client["issuer"] = json!(discovery.issuer.value);
    Ok(client)
}

fn auth_method<'a>(client: &'a Value, discovery: &Discovery) -> &'a str {
    let supported = discovery.metadata["token_endpoint_auth_methods_supported"].as_array();
    let supports =
        |method: &str| supported.is_some_and(|methods| methods.iter().any(|value| value == method));
    let empty = supported.is_none_or(Vec::is_empty);
    if let Some(method) = client["token_endpoint_auth_method"].as_str()
        && ["client_secret_basic", "client_secret_post", "none"].contains(&method)
        && (empty || supports(method))
    {
        return method;
    }
    let has_secret = client.get("client_secret").is_some();
    if empty {
        return if has_secret {
            "client_secret_basic"
        } else {
            "none"
        };
    }
    if has_secret && supports("client_secret_basic") {
        return "client_secret_basic";
    }
    if has_secret && supports("client_secret_post") {
        return "client_secret_post";
    }
    if supports("none") {
        return "none";
    }
    if has_secret {
        "client_secret_post"
    } else {
        "none"
    }
}

fn prepare_token_request(
    discovery: &Discovery,
    client: &Value,
    mut fields: Vec<(String, String)>,
) -> Result<(Url, Option<String>, String), Error> {
    let id = client["client_id"]
        .as_str()
        .ok_or(Error::InvalidConfiguration)?;
    let endpoint = discovery.endpoint("token_endpoint")?;
    let mut authorization = None;
    match auth_method(client, discovery) {
        "client_secret_basic" => {
            let secret = client["client_secret"]
                .as_str()
                .filter(|secret| !secret.is_empty())
                .ok_or(Error::InvalidConfiguration)?;
            authorization = Some(format!(
                "Basic {}",
                encode_base64(format!("{id}:{secret}").as_bytes(), false)
            ));
        }
        "client_secret_post" => {
            fields.push(("client_id".into(), id.into()));
            if let Some(secret) = client["client_secret"]
                .as_str()
                .filter(|secret| !secret.is_empty())
            {
                fields.push(("client_secret".into(), secret.into()));
            }
        }
        _ => fields.push(("client_id".into(), id.into())),
    }
    fields.push(("resource".into(), discovery.resource.to_string()));
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields)
        .finish();
    Ok((endpoint, authorization, body))
}

async fn response_json<F: Fn() -> Error>(
    mut response: cyper::Response,
    error: F,
) -> Result<Value, Error> {
    const LIMIT: usize = 1024 * 1024;
    if response
        .content_length()
        .is_some_and(|size| size > LIMIT as u64)
    {
        return Err(error());
    }
    crate::exec::timeout(HTTP_TIMEOUT, async {
        let mut body = Vec::new();
        while let Some(chunk) = response.next().await {
            let chunk = chunk.map_err(|_| error())?;
            if chunk.len() > LIMIT - body.len() {
                return Err(error());
            }
            body.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&body).map_err(|_| error())
    })
    .await
    .map_err(|_| error())?
}

async fn send_token_request(
    endpoint: Url,
    authorization: Option<String>,
    body: String,
    issuer: &str,
) -> Result<Value, Error> {
    let mut request = http()?
        .post(endpoint)
        .map_err(|_| Error::Rejected)?
        .header("Content-Type", "application/x-www-form-urlencoded")
        .map_err(|_| Error::Rejected)?
        .header("Accept", "application/json")
        .map_err(|_| Error::Rejected)?;
    if let Some(authorization) = authorization {
        request = request
            .header("Authorization", authorization)
            .map_err(|_| Error::Rejected)?;
    }
    let response = crate::exec::timeout(HTTP_TIMEOUT, request.body(body).send())
        .await
        .map_err(|_| Error::Rejected)?
        .map_err(|_| Error::Rejected)?;
    let status = response.status();
    let mut value = response_json(response, || Error::InvalidTokens).await?;
    if !status.is_success() {
        return Err(
            if ["invalid_grant", "invalid_client", "unauthorized_client"]
                .contains(&value["error"].as_str().unwrap_or(""))
            {
                Error::NeedsAuth
            } else {
                Error::Rejected
            },
        );
    }
    validate_tokens(&value)?;
    value["issuer"] = json!(issuer);
    Ok(value)
}

async fn token(
    discovery: &Discovery,
    client: &Value,
    fields: Vec<(String, String)>,
) -> Result<Value, Error> {
    let (endpoint, authorization, body) = prepare_token_request(discovery, client, fields)?;
    let mut tokens =
        send_token_request(endpoint, authorization, body, &discovery.issuer.value).await?;
    if tokens.get("scope").is_none()
        && let Some(scope) = &discovery.scope
    {
        tokens["scope"] = json!(scope);
    }
    Ok(tokens)
}

const ROTATION_TTL: Duration = Duration::from_secs(60);
const MAX_ROTATIONS: usize = 128;

type ExchangeKey = [u8; 32];
type Exchange = Arc<OnceCell<Result<Value, Error>>>;

struct PendingExchange {
    cell: Exchange,
    waiters: usize,
    rotated_key: Option<ExchangeKey>,
}

struct Exchanges {
    pending: BTreeMap<ExchangeKey, PendingExchange>,
    rotations: BTreeMap<ExchangeKey, (ExchangeKey, Instant)>,
}

impl Exchanges {
    fn prune(&mut self, now: Instant) {
        let expired: Vec<(ExchangeKey, ExchangeKey)> = self
            .rotations
            .iter()
            .filter_map(|(rotated_key, (exchange_key, inserted_at))| {
                (now.saturating_duration_since(*inserted_at) >= ROTATION_TTL)
                    .then_some((*rotated_key, *exchange_key))
            })
            .collect();
        for (rotated_key, exchange_key) in expired {
            if self
                .pending
                .get(&exchange_key)
                .is_some_and(|entry| entry.waiters > 0)
            {
                continue;
            }
            self.rotations.remove(&rotated_key);
            if self
                .pending
                .get(&exchange_key)
                .is_some_and(|entry| entry.rotated_key == Some(rotated_key))
            {
                self.pending.remove(&exchange_key);
            }
        }
        if self.rotations.len() > MAX_ROTATIONS {
            let mut evictable: Vec<(Instant, ExchangeKey, ExchangeKey)> = self
                .rotations
                .iter()
                .filter_map(|(rotated_key, (exchange_key, inserted_at))| {
                    self.pending
                        .get(exchange_key)
                        .is_none_or(|entry| entry.waiters == 0)
                        .then_some((*inserted_at, *rotated_key, *exchange_key))
                })
                .collect();
            evictable.sort_by_key(|(inserted_at, _, _)| *inserted_at);
            let excess = self.rotations.len().saturating_sub(MAX_ROTATIONS);
            for (_, rotated_key, exchange_key) in evictable.into_iter().take(excess) {
                self.rotations.remove(&rotated_key);
                if self
                    .pending
                    .get(&exchange_key)
                    .is_some_and(|entry| entry.rotated_key == Some(rotated_key))
                {
                    self.pending.remove(&exchange_key);
                }
            }
        }
    }
}

static EXCHANGES: Mutex<Exchanges> = Mutex::new(Exchanges {
    pending: BTreeMap::new(),
    rotations: BTreeMap::new(),
});

fn exchange_hash(parts: &[&str]) -> ExchangeKey {
    let mut context = ring::digest::Context::new(&ring::digest::SHA256);
    for part in parts {
        context.update(&(part.len() as u64).to_be_bytes());
        context.update(part.as_bytes());
    }
    context
        .finish()
        .as_ref()
        .try_into()
        .expect("SHA-256 digest length")
}

fn account_exchange_key(
    info: &Info,
    issuer: &str,
    endpoint: &str,
    authorization: &str,
    body: &str,
) -> ExchangeKey {
    exchange_hash(&[
        issuer,
        endpoint,
        authorization,
        body,
        info.integration_id().as_str().unwrap_or_default(),
        &ycoding_schema::stringify_json(&ycoding_schema::JsonValue::String(info.id().clone())),
        &info.account_generation().to_string(),
    ])
}

struct ExchangeGuard {
    key: ExchangeKey,
    cell: Exchange,
}

impl Drop for ExchangeGuard {
    fn drop(&mut self) {
        let mut exchanges = EXCHANGES.lock().unwrap_or_else(PoisonError::into_inner);
        let remove = if let Some(entry) = exchanges.pending.get_mut(&self.key)
            && Arc::ptr_eq(&entry.cell, &self.cell)
        {
            entry.waiters = entry.waiters.saturating_sub(1);
            entry.waiters == 0 && entry.rotated_key.is_none()
        } else {
            false
        };
        if remove {
            exchanges.pending.remove(&self.key);
        }
        exchanges.prune(Instant::now());
    }
}

/// Exchanges a refresh token once per process. Identical in-flight requests share one exchange, and
/// a response that rotated the token stays reusable until a request presents the rotated token or
/// the bounded retention window expires.
async fn shared_exchange(
    endpoint: &str,
    key: ExchangeKey,
    refresh: &str,
    send: impl Future<Output = Result<Value, Error>>,
) -> Result<(Value, bool), Error> {
    let cell = {
        let mut exchanges = EXCHANGES.lock().unwrap_or_else(PoisonError::into_inner);
        exchanges.prune(Instant::now());
        let presented = exchange_hash(&[endpoint, refresh]);
        if let Some((superseded, _)) = exchanges.rotations.remove(&presented) {
            let remove = if let Some(entry) = exchanges.pending.get_mut(&superseded) {
                entry.rotated_key = None;
                entry.waiters == 0
            } else {
                false
            };
            if remove {
                exchanges.pending.remove(&superseded);
            }
        }
        let entry = exchanges
            .pending
            .entry(key)
            .or_insert_with(|| PendingExchange {
                cell: Arc::new(OnceCell::new()),
                waiters: 0,
                rotated_key: None,
            });
        entry.waiters += 1;
        Arc::clone(&entry.cell)
    };
    let guard = ExchangeGuard {
        key,
        cell: Arc::clone(&cell),
    };
    let mut is_leader = false;
    let result = cell
        .get_or_init(|| async {
            is_leader = true;
            let result = send.await;
            let rotated = result
                .as_ref()
                .ok()
                .and_then(|tokens| tokens["refresh_token"].as_str())
                .filter(|rotated| *rotated != refresh);
            let mut exchanges = EXCHANGES.lock().unwrap_or_else(PoisonError::into_inner);
            let now = Instant::now();
            match rotated {
                Some(rotated) => {
                    let rotated_key = exchange_hash(&[endpoint, rotated]);
                    if let Some(entry) = exchanges.pending.get_mut(&key)
                        && Arc::ptr_eq(&entry.cell, &cell)
                    {
                        entry.rotated_key = Some(rotated_key);
                    }
                    exchanges.rotations.insert(rotated_key, (key, now));
                    exchanges.prune(now);
                }
                None => {
                    if exchanges
                        .pending
                        .get(&key)
                        .is_some_and(|pending| Arc::ptr_eq(&pending.cell, &cell))
                    {
                        exchanges.pending.remove(&key);
                    }
                }
            }
            result
        })
        .await
        .clone();
    drop(guard);
    result.map(|tokens| (tokens, is_leader))
}

pub struct Attempt {
    url: String,
    callback: super::callback::Callback,
    redirect: Url,
    verifier: String,
    discovery: Discovery,
    client: Value,
    registered: bool,
    method: LosslessString,
    server_url: LosslessString,
}
impl fmt::Debug for Attempt {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("McpOAuthAttempt([redacted])")
    }
}
impl Attempt {
    pub fn url(&self) -> &str {
        &self.url
    }
    pub async fn finish(mut self) -> Result<Secret, Error> {
        let result = async {
            let code = self.callback.wait().await?;
            let tokens = token(
                &self.discovery,
                &self.client,
                vec![
                    ("grant_type".into(), "authorization_code".into()),
                    ("code".into(), code),
                    ("code_verifier".into(), self.verifier.clone()),
                    ("redirect_uri".into(), self.redirect.to_string()),
                ],
            )
            .await?;
            save_tokens(
                &self.method,
                &self.server_url,
                &tokens,
                self.registered.then_some(&self.client),
                self.discovery.scope.as_deref(),
                now(),
            )
        }
        .await;
        self.callback.close().await?;
        result
    }
    pub async fn cancel(mut self) -> Result<(), Error> {
        self.callback.close().await
    }
}

pub async fn authorize(name: &str, config: &RemoteConfig) -> Result<Attempt, Error> {
    authorize_profile(name, config, None, None).await
}

pub(super) async fn authorize_profile(
    name: &str,
    config: &RemoteConfig,
    credentials: Option<Service>,
    label: Option<LosslessString>,
) -> Result<Attempt, Error> {
    let options = options(config)?;
    let method = integration_id(name, &config.url)?;
    let configured_client = static_client(config)?;
    let (challenge, prior_issuers) = if let Some(service) = credentials {
        let id = method.clone();
        let check_static = configured_client.is_some();
        crate::exec::spawn_read_blocking(move || {
            let profiles = service.list(&id).map_err(|_| Error::Storage)?;
            let label = label.unwrap_or_else(|| "default".into());
            let mut matching = profiles.iter().filter(|info| info.label() == &label);
            let profile = matching.next();
            if matching.next().is_some() {
                return Err(Error::InvalidConfiguration);
            }
            let mut issuers = BTreeSet::new();
            if check_static {
                for info in &profiles {
                    let metadata = profile_metadata(info)?;
                    if metadata.get("client").is_none()
                        && let Some(issuer) = metadata.get("issuer")
                    {
                        issuers.insert(issuer.as_str().ok_or(Error::InvalidTokens)?.to_owned());
                    }
                }
            }
            let challenge = service
                .take_mcp_challenge(&id, profile)
                .map_err(|_| Error::Storage)?;
            Ok((challenge, issuers))
        })
        .await
        .map_err(|_| Error::Storage)??
    } else {
        (None, BTreeSet::new())
    };
    let discovery = discover(
        config,
        challenge
            .as_ref()
            .and_then(|challenge| challenge.resource_metadata.as_ref()),
        challenge
            .as_ref()
            .and_then(|challenge| challenge.scope.as_deref()),
    )
    .await?;
    if challenge.is_some_and(|challenge| challenge.issuer != discovery.issuer.value)
        || prior_issuers
            .iter()
            .any(|issuer| issuer != &discovery.issuer.value)
    {
        return Err(Error::IssuerMismatch);
    }
    discovery.require_code_flow()?;
    let configured_redirect = string(options.and_then(|config| config.redirect_uri.as_ref()))?
        .map(|value| Url::parse(&value).map_err(|_| Error::InvalidConfiguration))
        .transpose()?;
    let port = options
        .and_then(|config| config.callback_port)
        .map(|port| port.get() as u16)
        .or_else(|| configured_redirect.as_ref().and_then(Url::port))
        .unwrap_or(0);
    let listener = crate::exec::spawn_local(async move {
        TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await
    })
    .await
    .map_err(|_| Error::Callback)?
    .map_err(|_| Error::Callback)?;
    let redirect = match configured_redirect {
        Some(redirect) => redirect,
        None => Url::parse(&format!(
            "http://127.0.0.1:{}/callback",
            listener.local_addr().map_err(|_| Error::Callback)?.port()
        ))
        .map_err(|_| Error::Callback)?,
    };
    let registered = configured_client.is_none();
    let client = if let Some(client) = configured_client {
        client
    } else {
        register(&discovery, redirect.as_str()).await?
    };
    let mut random = [0; 32];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| Error::Random)?;
    let state = encode_base64(&random, true);
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| Error::Random)?;
    let verifier = encode_base64(&random, true);
    let challenge = encode_base64(
        ring::digest::digest(&ring::digest::SHA256, verifier.as_bytes()).as_ref(),
        true,
    );
    let mut url = discovery.endpoint("authorization_endpoint")?;
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair(
            "client_id",
            client["client_id"].as_str().ok_or(Error::Registration)?,
        )
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("redirect_uri", redirect.as_str())
        .append_pair("state", &state);
    if let Some(scope) = &discovery.scope {
        url.query_pairs_mut().append_pair("scope", scope);
        if scope.split(' ').any(|scope| scope == "offline_access") {
            url.query_pairs_mut().append_pair("prompt", "consent");
        }
    }
    url.query_pairs_mut()
        .append_pair("resource", discovery.resource.as_str());
    Ok(Attempt {
        url: url.into(),
        callback: super::callback::Callback::new(
            listener,
            redirect.clone(),
            state,
            name.into(),
            discovery.issuer.clone(),
        ),
        redirect,
        verifier,
        discovery,
        client,
        registered,
        method,
        server_url: config.url.clone(),
    })
}

pub fn stored(service: &Service, name: &str, config: &RemoteConfig) -> Result<Option<Info>, Error> {
    options(config)?;
    Ok(service
        .active(&integration_id(name, &config.url)?)
        .map_err(|_| Error::Storage)?
        .filter(|info| matches!(info.secret().domain(), Ok(credential::Value::OAuth(_)))))
}

pub(super) async fn current_account(
    service: &Service,
    expected: &Info,
) -> Result<Option<Info>, Error> {
    let service = service.clone();
    let id = expected.id().clone();
    let current = crate::exec::spawn_read_blocking(move || service.get(&id))
        .await
        .map_err(|_| Error::Storage)?
        .map_err(|_| Error::Storage)?;
    if current.as_ref().is_some_and(|info| {
        info.integration_id() != expected.integration_id()
            || info.account_generation() != expected.account_generation()
    }) {
        return Err(Error::NeedsAuth);
    }
    Ok(current)
}

pub async fn refresh(service: &Service, info: &Info, config: &RemoteConfig) -> Result<Info, Error> {
    renew(service, info, config, None).await
}

/// Refreshes the stored credential. A rejected refresh token removes the credential only while it is
/// still the stored one; when another holder already replaced it, the replacement is refreshed once instead.
pub(crate) async fn renew(
    service: &Service,
    info: &Info,
    config: &RemoteConfig,
    challenge: Option<&str>,
) -> Result<Info, Error> {
    if !info
        .integration_id()
        .as_str()
        .is_some_and(|id| id.starts_with("mcp_"))
        || current_account(service, info).await?.is_none()
    {
        return Err(Error::NeedsAuth);
    }
    let mut current = info.clone();
    let mut replaced = false;
    loop {
        if refresh_token(&current)?.is_empty() {
            return Err(Error::NeedsAuth);
        }
        if let Some(scope) = challenge.and_then(|challenge| header_field(challenge, "scope")) {
            let metadata = profile_metadata(&current)?;
            if let Some(granted) = metadata["scope"]
                .as_str()
                .or_else(|| metadata["requestedScope"].as_str())
            {
                let held = granted.split_ascii_whitespace().collect::<BTreeSet<_>>();
                if scope
                    .split_ascii_whitespace()
                    .any(|required| !held.contains(required))
                {
                    return Err(Error::NeedsAuth);
                }
            }
        }
        match Box::pin(exchange_refresh(service, &current, config, challenge)).await {
            Err(Error::IssuerMismatch) => return Err(Error::NeedsAuth),
            Err(Error::NeedsAuth) => {
                let Some(latest) = current_account(service, &current).await? else {
                    return Err(Error::NeedsAuth);
                };
                if latest.generation() == current.generation() {
                    if service
                        .remove_mcp_if_matching(&current, now())
                        .await
                        .map_err(|_| Error::Storage)?
                    {
                        return Err(Error::NeedsAuth);
                    }
                    let Some(latest) = current_account(service, &current).await? else {
                        return Err(Error::NeedsAuth);
                    };
                    if replaced || refresh_token(&latest)? == refresh_token(&current)? {
                        return Err(Error::NeedsAuth);
                    }
                    replaced = true;
                    current = latest;
                    continue;
                }
                if replaced || refresh_token(&latest)? == refresh_token(&current)? {
                    return Err(Error::NeedsAuth);
                }
                replaced = true;
                current = latest;
            }
            result => return result,
        }
    }
}

fn refresh_token(info: &Info) -> Result<String, Error> {
    let credential::Value::OAuth(value) =
        info.secret().domain().map_err(|_| Error::InvalidTokens)?
    else {
        return Err(Error::InvalidTokens);
    };
    value.refresh.to_utf8().map_err(|_| Error::InvalidTokens)
}

async fn exchange_refresh(
    service: &Service,
    info: &Info,
    config: &RemoteConfig,
    challenge: Option<&str>,
) -> Result<Info, Error> {
    let credential::Value::OAuth(current) =
        info.secret().domain().map_err(|_| Error::InvalidTokens)?
    else {
        return Err(Error::InvalidTokens);
    };
    let metadata = token_metadata(&current)?;
    if metadata
        .get("serverUrl")
        .is_some_and(|value| value.as_str() != config.url.as_str())
    {
        return Err(Error::IssuerMismatch);
    }
    let advertised = challenge.map(metadata_url).transpose()?.flatten();
    let discovery = Box::pin(discover(
        config,
        advertised.as_ref(),
        challenge.and_then(|header| header_field(header, "scope")),
    ))
    .await?;
    if !discovery.matches(&metadata) {
        return Err(Error::IssuerMismatch);
    }
    let configured = static_client(config)?;
    if configured.is_none()
        && metadata
            .get("client")
            .is_some_and(|client| !client.is_object())
    {
        return Err(Error::InvalidConfiguration);
    }
    let registered = configured.is_none();
    let mut client = match configured.or_else(|| metadata.get("client").cloned()) {
        Some(client) => client,
        None => {
            let redirect =
                string(options(config)?.and_then(|options| options.redirect_uri.as_ref()))?
                    .unwrap_or_else(|| "http://127.0.0.1/callback".into());
            Box::pin(register(&discovery, &redirect)).await?
        }
    };
    client["issuer"] = json!(discovery.issuer.value);
    let current_refresh = current
        .refresh
        .to_utf8()
        .map_err(|_| Error::InvalidTokens)?;
    let (endpoint, authorization, body) = prepare_token_request(
        &discovery,
        &client,
        vec![
            ("grant_type".into(), "refresh_token".into()),
            ("refresh_token".into(), current_refresh.clone()),
        ],
    )?;
    let key = account_exchange_key(
        info,
        &discovery.issuer.value,
        endpoint.as_str(),
        authorization.as_deref().unwrap_or(""),
        &body,
    );
    let mut leader_info = None;
    let (tokens, is_leader) = shared_exchange(endpoint.as_str(), key, &current_refresh, async {
        let mut tokens = Box::pin(send_token_request(
            endpoint.clone(),
            authorization,
            body,
            &discovery.issuer.value,
        ))
        .await?;
        if tokens.get("refresh_token").is_none() {
            tokens["refresh_token"] = json!(current_refresh.as_str());
        }
        if tokens.get("scope").is_none()
            && let Some(scope) = metadata["scope"].as_str()
        {
            tokens["scope"] = json!(scope);
        }
        let value = save_tokens(
            current.method_id.as_lossless(),
            &config.url,
            &tokens,
            registered.then_some(&client),
            metadata["requestedScope"]
                .as_str()
                .or_else(|| metadata["scope"].as_str()),
            now(),
        )?;
        leader_info = service
            .rotate_mcp_if_matching(info, value, now())
            .await
            .map_err(|_| Error::Storage)?;
        Ok(tokens)
    })
    .await?;
    if is_leader {
        return match leader_info {
            Some(updated) => Ok(updated),
            None => current_account(service, info)
                .await?
                .ok_or(Error::NeedsAuth),
        };
    }
    let latest = current_account(service, info)
        .await?
        .ok_or(Error::NeedsAuth)?;
    if latest.generation() != info.generation() {
        return Ok(latest);
    }
    if matches!(
        latest.secret().domain(),
        Ok(credential::Value::OAuth(stored))
            if stored.access.as_str() == tokens["access_token"].as_str()
                && stored.refresh.as_str() == tokens["refresh_token"].as_str()
    ) {
        return Ok(latest);
    }
    let value = save_tokens(
        current.method_id.as_lossless(),
        &config.url,
        &tokens,
        registered.then_some(&client),
        metadata["requestedScope"]
            .as_str()
            .or_else(|| metadata["scope"].as_str()),
        now(),
    )?;
    match service
        .rotate_mcp_if_matching(info, value, now())
        .await
        .map_err(|_| Error::Storage)?
    {
        Some(updated) => Ok(updated),
        None => current_account(service, info)
            .await?
            .ok_or(Error::NeedsAuth),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::{TaskHandle, spawn, yield_now};
    use async_lock::Barrier;
    use compio::{
        BufResult,
        io::{AsyncRead, AsyncWriteExt},
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use ycoding_schema::DomainDecode;
    use ycoding_store::{Catalog, Metadata, Options, Store, resources};

    #[derive(Clone)]
    struct TokenGate {
        trigger: Arc<Mutex<Option<futures_channel::oneshot::Sender<()>>>>,
        release: Arc<Mutex<Option<futures_channel::oneshot::Receiver<()>>>>,
    }

    impl TokenGate {
        fn pair() -> (
            Self,
            futures_channel::oneshot::Receiver<()>,
            futures_channel::oneshot::Sender<()>,
        ) {
            let (trigger_tx, trigger_rx) = futures_channel::oneshot::channel();
            let (done_tx, done_rx) = futures_channel::oneshot::channel();
            (
                Self {
                    trigger: Arc::new(Mutex::new(Some(trigger_tx))),
                    release: Arc::new(Mutex::new(Some(done_rx))),
                },
                trigger_rx,
                done_tx,
            )
        }
    }

    struct MockOAuthServer {
        url: String,
        token_hits: Arc<AtomicUsize>,
        task: TaskHandle<()>,
    }

    impl MockOAuthServer {
        async fn spawn(
            rotate: bool,
            reject_refresh: bool,
            token_gate: Option<TokenGate>,
            discovery_barrier: Option<Arc<Barrier>>,
        ) -> Self {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let base = format!("http://127.0.0.1:{port}");
            let token_hits = Arc::new(AtomicUsize::new(0));
            let hits = Arc::clone(&token_hits);
            let issuer = base.clone();
            let task = crate::exec::spawn_local(async move {
                loop {
                    let Ok((mut stream, _)) = listener.accept().await else {
                        break;
                    };
                    let hits = Arc::clone(&hits);
                    let issuer = issuer.clone();
                    let token_gate = token_gate.clone();
                    let discovery_barrier = discovery_barrier.clone();
                    crate::exec::spawn_local(async move {
                        let BufResult(res, buf) = stream.read(Vec::with_capacity(16 * 1024)).await;
                        let n = res.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let path = req
                            .lines()
                            .next()
                            .and_then(|line| line.split_whitespace().nth(1))
                            .unwrap_or("/");
                        let (status, body) = if path
                            .starts_with("/.well-known/oauth-protected-resource")
                        {
                            (404, json!({}))
                        } else if path.starts_with("/.well-known/oauth-authorization-server") {
                            if let Some(barrier) = discovery_barrier {
                                barrier.wait().await;
                            }
                            (
                                200,
                                json!({
                                    "issuer": issuer,
                                    "authorization_endpoint": format!("{issuer}/authorize"),
                                    "token_endpoint": format!("{issuer}/token"),
                                    "response_types_supported": ["code"],
                                    "code_challenge_methods_supported": ["S256"],
                                    "token_endpoint_auth_methods_supported": ["client_secret_post"]
                                }),
                            )
                        } else if path == "/token" {
                            let count = hits.fetch_add(1, Ordering::SeqCst) + 1;
                            if let Some(gate) = token_gate {
                                if let Some(tx) = gate.trigger.lock().unwrap().take() {
                                    let _ = tx.send(());
                                }
                                let rx = gate.release.lock().unwrap().take();
                                if let Some(rx) = rx {
                                    let _ = rx.await;
                                }
                            }
                            if reject_refresh {
                                (400, json!({"error": "invalid_grant"}))
                            } else if rotate {
                                (
                                    200,
                                    json!({
                                        "access_token": format!("access-{count}"),
                                        "refresh_token": format!("refresh-{count}"),
                                        "token_type": "Bearer",
                                        "expires_in": 3600
                                    }),
                                )
                            } else {
                                (
                                    200,
                                    json!({
                                        "access_token": format!("access-{count}"),
                                        "token_type": "Bearer",
                                        "expires_in": 3600
                                    }),
                                )
                            }
                        } else {
                            (404, json!({}))
                        };
                        let payload = body.to_string();
                        let response = format!(
                            "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                            payload.len()
                        );
                        let _ = stream.write_all(response.into_bytes()).await;
                    })
                    .detach();
                }
            });
            Self {
                url: format!("{base}/mcp"),
                token_hits,
                task,
            }
        }

        fn config(&self) -> RemoteConfig {
            RemoteConfig::decode(
                &parse_json(&json!({"type": "remote", "url": self.url}).to_string()).unwrap(),
            )
            .unwrap()
        }
    }

    impl Drop for MockOAuthServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    fn test_store() -> Store {
        Store::disposable(
            Options::core(),
            Catalog::new(1, resources::TABLES),
            Metadata::new([9; 16], 1),
        )
        .unwrap()
    }

    #[compio::test]
    async fn concurrent_renew_bumps_only_token_generation_once_and_clears_exchanges() {
        let (gate, trigger_rx, done_tx) = TokenGate::pair();
        let server =
            MockOAuthServer::spawn(false, false, Some(gate), Some(Arc::new(Barrier::new(2)))).await;
        let config = server.config();
        let store = test_store();
        let credentials = Service::new(store.client());
        let method = integration_id("concurrent-oauth", &config.url).unwrap();
        let secret = to_credential(
            &method,
            &config.url,
            &json!({"access_token": "old", "refresh_token": "r-nonrot", "token_type": "Bearer", "expires_in": 1}),
            Some(&json!({"client_id": "cid", "client_secret": "csec", "token_endpoint_auth_method": "client_secret_post"})),
            1,
        )
        .unwrap();
        let info = credentials
            .create("cred-concurrent".into(), method, None, secret, 1)
            .await
            .unwrap();
        assert_eq!(info.account_generation(), 0);

        let token_endpoint = server.url.replace("/mcp", "/token");
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs([
                ("grant_type", "refresh_token"),
                ("refresh_token", "r-nonrot"),
                ("client_id", "cid"),
                ("client_secret", "csec"),
                ("resource", server.url.as_str()),
            ])
            .finish();
        let issuer = server.url.strip_suffix("/mcp").unwrap();
        let key = account_exchange_key(&info, issuer, &token_endpoint, "", &body);

        let release_task = spawn(async move {
            trigger_rx.await.unwrap();
            loop {
                let waiters = EXCHANGES
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .pending
                    .get(&key)
                    .map_or(0, |entry| entry.waiters);
                if waiters >= 2 {
                    break;
                }
                yield_now().await;
            }
            let _ = done_tx.send(());
        });

        let (first, second) = futures_util::join!(
            renew(&credentials, &info, &config, None),
            renew(&credentials, &info, &config, None),
        );
        release_task.await.unwrap();
        let first = first.unwrap();
        let second = second.unwrap();
        assert_eq!(server.token_hits.load(Ordering::SeqCst), 1);
        assert_eq!(first.generation(), 1);
        assert_eq!(first.account_generation(), info.account_generation());
        assert_eq!(first, second);
        assert_eq!(credentials.get(info.id()).unwrap().unwrap(), first);

        assert!(
            !EXCHANGES
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pending
                .contains_key(&key)
        );

        credentials.shutdown().await.unwrap();
    }

    #[compio::test]
    async fn invalid_grant_does_not_delete_concurrent_reauth() {
        let store = test_store();
        let credentials = Service::new(store.client());
        let (gate, trigger_rx, done_tx) = TokenGate::pair();
        let server = MockOAuthServer::spawn(false, true, Some(gate), None).await;
        let config = server.config();
        let method = integration_id("reauth-guard", &config.url).unwrap();
        let initial = to_credential(
            &method,
            &config.url,
            &json!({"access_token": "stale", "refresh_token": "r-stale", "token_type": "Bearer"}),
            Some(&json!({"client_id": "cid", "client_secret": "csec", "token_endpoint_auth_method": "client_secret_post"})),
            1,
        )
        .unwrap();
        let info = credentials
            .create("cred-reauth".into(), method.clone(), None, initial, 1)
            .await
            .unwrap();

        let reauth_secret = to_credential(
            &method,
            &config.url,
            &json!({"access_token": "interactive-fresh", "refresh_token": "r-stale", "token_type": "Bearer"}),
            Some(&json!({"client_id": "cid", "client_secret": "csec", "token_endpoint_auth_method": "client_secret_post"})),
            2,
        )
        .unwrap();
        let reauth_creds = credentials.clone();
        let reauth_id = info.id().clone();
        let reauth_task = spawn(async move {
            trigger_rx.await.unwrap();
            reauth_creds
                .create(reauth_id, method, None, reauth_secret, 2)
                .await
                .unwrap();
            let _ = done_tx.send(());
        });
        let outcome = renew(&credentials, &info, &config, None).await;
        assert_eq!(outcome, Err(Error::NeedsAuth));
        reauth_task.await.unwrap();

        let stored = credentials.get(info.id()).unwrap().unwrap();
        let credential::Value::OAuth(oauth) = stored.secret().domain().unwrap() else {
            panic!("expected oauth credential");
        };
        assert_eq!(oauth.access.as_str(), Some("interactive-fresh"));
        credentials.shutdown().await.unwrap();
    }

    #[compio::test]
    async fn cas_persistence_does_not_clobber_concurrent_reauth() {
        let store = test_store();
        let credentials = Service::new(store.client());
        let (gate, trigger_rx, done_tx) = TokenGate::pair();
        let server = MockOAuthServer::spawn(false, false, Some(gate), None).await;
        let config = server.config();
        let method = integration_id("cas-reauth", &config.url).unwrap();
        let initial = to_credential(
            &method,
            &config.url,
            &json!({"access_token": "stale", "refresh_token": "r-cas", "token_type": "Bearer"}),
            Some(&json!({"client_id": "cid", "client_secret": "csec", "token_endpoint_auth_method": "client_secret_post"})),
            1,
        )
        .unwrap();
        let info = credentials
            .create("cred-cas".into(), method.clone(), None, initial, 1)
            .await
            .unwrap();

        let reauth_secret = to_credential(
            &method,
            &config.url,
            &json!({"access_token": "interactive-winner", "refresh_token": "r-new", "token_type": "Bearer"}),
            Some(&json!({"client_id": "cid", "client_secret": "csec", "token_endpoint_auth_method": "client_secret_post"})),
            2,
        )
        .unwrap();
        let reauth_creds = credentials.clone();
        let reauth_id = info.id().clone();
        let reauth_task = spawn(async move {
            trigger_rx.await.unwrap();
            reauth_creds
                .create(reauth_id, method, None, reauth_secret, 2)
                .await
                .unwrap();
            let _ = done_tx.send(());
        });
        let returned = renew(&credentials, &info, &config, None).await;
        reauth_task.await.unwrap();
        assert_eq!(returned, Err(Error::NeedsAuth));
        let stored = credentials.get(info.id()).unwrap().unwrap();
        let credential::Value::OAuth(stored_oauth) = stored.secret().domain().unwrap() else {
            panic!("expected oauth credential");
        };
        assert_eq!(stored_oauth.access.as_str(), Some("interactive-winner"));
        credentials.shutdown().await.unwrap();
    }

    #[test]
    fn exchanges_prune_evicts_expired_and_excess_rotations() {
        let mut exchanges = Exchanges {
            pending: BTreeMap::new(),
            rotations: BTreeMap::new(),
        };
        let base = Instant::now();
        let expired_key = exchange_hash(&["expired"]);
        let expired_rot = exchange_hash(&["expired-rot"]);
        exchanges.pending.insert(
            expired_key,
            PendingExchange {
                cell: Arc::new(OnceCell::new()),
                waiters: 0,
                rotated_key: Some(expired_rot),
            },
        );
        exchanges.rotations.insert(expired_rot, (expired_key, base));
        exchanges.prune(base + ROTATION_TTL + Duration::from_secs(1));
        assert!(exchanges.pending.is_empty());
        assert!(exchanges.rotations.is_empty());

        for i in 0..(MAX_ROTATIONS + 10) {
            let key = exchange_hash(&[&format!("k-{i}")]);
            let rot = exchange_hash(&[&format!("r-{i}")]);
            exchanges.pending.insert(
                key,
                PendingExchange {
                    cell: Arc::new(OnceCell::new()),
                    waiters: 0,
                    rotated_key: Some(rot),
                },
            );
            exchanges
                .rotations
                .insert(rot, (key, base + Duration::from_millis(i as u64)));
        }
        exchanges.prune(base + Duration::from_secs(1));
        assert_eq!(exchanges.rotations.len(), MAX_ROTATIONS);
        assert_eq!(exchanges.pending.len(), MAX_ROTATIONS);
    }
}
