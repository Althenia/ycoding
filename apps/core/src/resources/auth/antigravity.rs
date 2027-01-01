use super::{
    Error, base64,
    integration::{Authorization, Draft, OAuthImplementation},
    now, oauth_secret, random_bytes,
};
use openssl::{
    bn::{BigNum, BigNumContext},
    ec::{EcGroup, EcKey, EcPoint},
    ecdsa::EcdsaSig,
    hash::{MessageDigest, hash},
    nid::Nid,
    pkey::{PKey, Private},
    sign::Signer,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use url::Url;
use ycoding_schema::{JsonObject, JsonValue, integration, integration_id::IntegrationMethodId};
use ycoding_store::resources::Secret;

const AUTHORIZE_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const SCOPE: &str = "https://www.googleapis.com/auth/generative-language.peruserquota";
const CALLBACK_PATH: &str = "/oauth2callback";
const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub struct Client {
    id: String,
    secret: String,
    user_agent: String,
    http: crate::exec::HttpClient,
}

pub fn client(environment: &BTreeMap<String, String>) -> Result<Option<Client>, Error> {
    let names = [
        "YCODING_ANTIGRAVITY_CLIENT_ID",
        "YCODING_ANTIGRAVITY_CLIENT_SECRET",
        "YCODING_ANTIGRAVITY_USER_AGENT",
        "YCODING_ANTIGRAVITY_X_GOOG_API_CLIENT",
    ];
    if names.iter().all(|name| !environment.contains_key(*name)) {
        return Ok(None);
    }
    for name in names {
        let value = environment.get(name).ok_or(Error::InvalidCredential)?;
        if value.trim().is_empty() || value.chars().any(char::is_control) {
            return Err(Error::InvalidCredential);
        }
    }
    Ok(Some(Client::from_environment(environment)?))
}

pub fn register(draft: &mut Draft, environment: &BTreeMap<String, String>) -> Result<(), Error> {
    let Some(client) = client(environment)? else {
        return Ok(());
    };
    let login = client.clone();
    let refresh = client.clone();
    draft.update("antigravity".into(), |reference| {
        reference.name = "Antigravity".into()
    });
    draft.oauth(OAuthImplementation {
        integration: "antigravity".into(),
        method: integration::OAuthMethod {
            id: IntegrationMethodId::new("google").map_err(|_| Error::InvalidCredential)?,
            label: "Google AI Ultra plan".into(),
            prompts: None,
            remote: Some(false),
        },
        authorize: Arc::new(move |_, _| {
            let client = login.clone();
            Box::pin(async move {
                let attempt = Attempt::start(client).await?;
                let url = attempt.url.clone();
                Ok(Authorization::automatic(
                    url,
                    "Complete Google authorization in your browser.".into(),
                    Box::pin(attempt.wait()),
                    None,
                    Some(now()?.saturating_add(600_000)),
                ))
            })
        }),
        refresh: Some(Arc::new(move |value| {
            let client = refresh.clone();
            Box::pin(async move { client.refresh(value).await })
        })),
        revoke: None,
        label: None,
    });
    Ok(())
}

impl Client {
    fn from_environment(environment: &BTreeMap<String, String>) -> Result<Self, Error> {
        let value = |name| {
            environment
                .get(name)
                .filter(|value| !value.trim().is_empty() && !value.chars().any(char::is_control))
                .cloned()
                .ok_or(Error::InvalidCredential)
        };
        Ok(Self {
            id: value("YCODING_ANTIGRAVITY_CLIENT_ID")?,
            secret: value("YCODING_ANTIGRAVITY_CLIENT_SECRET")?,
            user_agent: value("YCODING_ANTIGRAVITY_USER_AGENT")?,
            http: crate::exec::HttpClient::new(|| {
                crate::exec::http_client_builder()
                    .use_rustls_default()
                    .no_proxy()
                    .redirect(cyper::redirect::Policy::none())
                    .build()
            }),
        })
    }

    async fn token(
        &self,
        form: &[(&str, &str)],
        key: &PKey<Private>,
        nonce: Option<&str>,
        skew: i64,
        jti: &str,
    ) -> Result<Token, Error> {
        let proof = dpop(key, jti, nonce, skew)?;
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form.iter().copied())
            .finish();
        let request = self
            .http
            .post(TOKEN_URL)
            .and_then(|request| request.header("Accept", "application/json"))
            .and_then(|request| request.header("Content-Type", "application/x-www-form-urlencoded"))
            .and_then(|request| request.header("User-Agent", &self.user_agent))
            .and_then(|request| request.header("DPoP", proof))
            .map(|request| request.body(body))
            .map_err(|_| Error::UnknownOutcome)?;
        let response = crate::exec::timeout(TIMEOUT, request.send())
            .await
            .map_err(|_| Error::UnknownOutcome)?
            .map_err(|_| Error::UnknownOutcome)?;
        let status = response.status();
        let nonce = response
            .headers()
            .get("dpop-nonce")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let server_time = response
            .headers()
            .get("date")
            .and_then(|value| value.to_str().ok())
            .and_then(parse_http_date);
        let bytes = crate::exec::timeout(TIMEOUT, response.bytes())
            .await
            .map_err(|_| Error::UnknownOutcome)?
            .map_err(|_| Error::UnknownOutcome)?;
        let body: Value = serde_json::from_slice(&bytes).map_err(|_| {
            if status.is_success() {
                Error::UnknownOutcome
            } else {
                super::classify_token_error(status, None)
            }
        })?;
        Ok(Token {
            status,
            body,
            nonce,
            server_time,
        })
    }

    pub(crate) async fn refresh(
        &self,
        value: ycoding_schema::credential::OAuth,
    ) -> Result<Secret, Error> {
        let refresh = value.refresh.as_str().ok_or(Error::InvalidCredential)?;
        let metadata = value.metadata.as_ref().ok_or(Error::InvalidCredential)?;
        if metadata
            .get(&"refreshExpiresAt".into())
            .and_then(number)
            .is_some_and(|expires| expires <= now().unwrap_or(i64::MAX))
        {
            return Err(Error::Rejected);
        }
        let key = read_key(metadata)?;
        let mut nonce = metadata
            .get(&"dpopNonce".into())
            .and_then(text)
            .map(str::to_owned);
        let mut nonce_corrected = false;
        let mut clock_corrected = false;
        let mut skew = 0;
        let mut result = self
            .token(
                &[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", refresh),
                    ("client_id", &self.id),
                    ("client_secret", &self.secret),
                ],
                &key,
                nonce.as_deref(),
                skew,
                &base64(&random_bytes(24)?),
            )
            .await?;
        for _ in 0..2 {
            match retry_action(
                result.body.get("error").and_then(Value::as_str),
                result.nonce.as_deref(),
                nonce.as_deref(),
                result.server_time,
                nonce_corrected,
                clock_corrected,
                now()? / 1000,
            ) {
                RetryAction::Nonce(value) => {
                    nonce = Some(value);
                    nonce_corrected = true;
                }
                RetryAction::Clock(value) => {
                    skew = value;
                    clock_corrected = true;
                }
                RetryAction::Stop => break,
            }
            result = self
                .token(
                    &[
                        ("grant_type", "refresh_token"),
                        ("refresh_token", refresh),
                        ("client_id", &self.id),
                        ("client_secret", &self.secret),
                    ],
                    &key,
                    nonce.as_deref(),
                    skew,
                    &base64(&random_bytes(24)?),
                )
                .await?;
        }
        if !result.status.is_success() {
            return Err(super::classify_token_error(
                result.status,
                Some(&result.body),
            ));
        }
        let access = result
            .body
            .get("access_token")
            .and_then(Value::as_str)
            .ok_or(Error::UnknownOutcome)?;
        let expires = now()?.saturating_add(
            result
                .body
                .get("expires_in")
                .and_then(Value::as_i64)
                .unwrap_or(3599)
                .saturating_mul(1000),
        );
        let mut metadata = metadata.clone();
        if let Some(nonce) = result.nonce.or(nonce) {
            metadata.insert("dpopNonce".into(), JsonValue::String(nonce.into()));
        }
        let refresh = refreshed_token(&result.body, refresh);
        oauth_secret("google", access, &refresh, expires, Some(metadata))
    }
}

fn refreshed_token(body: &Value, current: &str) -> String {
    body.get("refresh_token")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or(current)
        .to_owned()
}

#[derive(Debug, PartialEq, Eq)]
enum RetryAction {
    Nonce(String),
    Clock(i64),
    Stop,
}

fn retry_action(
    error: Option<&str>,
    response_nonce: Option<&str>,
    current_nonce: Option<&str>,
    server_time: Option<i64>,
    nonce_corrected: bool,
    clock_corrected: bool,
    local_time: i64,
) -> RetryAction {
    if error == Some("use_dpop_nonce")
        && !nonce_corrected
        && response_nonce.is_some()
        && response_nonce != current_nonce
    {
        return RetryAction::Nonce(response_nonce.unwrap_or_default().into());
    }
    if error == Some("invalid_dpop_proof")
        && !clock_corrected
        && let Some(server_time) = server_time
    {
        return RetryAction::Clock(server_time.saturating_sub(local_time));
    }
    RetryAction::Stop
}

struct Attempt {
    client: Client,
    listener: compio::net::TcpListener,
    redirect: String,
    verifier: String,
    state: String,
    oidc_nonce: String,
    key: PKey<Private>,
    url: String,
}

impl Attempt {
    async fn start(client: Client) -> Result<Self, Error> {
        let listener = crate::exec::spawn_local(async move {
            compio::net::TcpListener::bind(("127.0.0.1", 0)).await
        })
        .await
        .map_err(|_| Error::Rejected)?
        .map_err(|_| Error::Rejected)?;
        let redirect = format!(
            "http://127.0.0.1:{}{CALLBACK_PATH}",
            listener.local_addr().map_err(|_| Error::Rejected)?.port()
        );
        let verifier = base64(&random_bytes(32)?);
        let challenge = pkce_challenge(&verifier)?;
        let state = base64(&random_bytes(32)?);
        let oidc_nonce = base64(&random_bytes(32)?);
        let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).map_err(|_| Error::Rejected)?;
        let key = PKey::from_ec_key(EcKey::generate(&group).map_err(|_| Error::Rejected)?)
            .map_err(|_| Error::Rejected)?;
        let mut url = Url::parse(AUTHORIZE_URL).map_err(|_| Error::Rejected)?;
        url.query_pairs_mut().extend_pairs([
            ("client_id", client.id.as_str()),
            ("redirect_uri", redirect.as_str()),
            ("response_type", "code"),
            ("access_type", "offline"),
            ("prompt", "consent"),
            ("scope", &format!("openid email profile {SCOPE}")),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("state", state.as_str()),
            ("nonce", oidc_nonce.as_str()),
        ]);
        Ok(Self {
            client,
            listener,
            redirect,
            verifier,
            state,
            oidc_nonce,
            key,
            url: url.into(),
        })
    }

    async fn wait(self) -> Result<Secret, Error> {
        let Attempt {
            client,
            listener,
            redirect,
            verifier,
            state,
            oidc_nonce,
            key,
            ..
        } = self;
        let result = crate::exec::timeout(
            Duration::from_secs(600),
            Self::callback(listener, redirect.clone(), state),
        )
        .await
        .map_err(|_| Error::Rejected)??;
        Self::exchange(&client, &redirect, &verifier, &oidc_nonce, &key, &result).await
    }

    async fn callback(
        listener: compio::net::TcpListener,
        redirect: String,
        state: String,
    ) -> Result<String, Error> {
        crate::exec::spawn_local(async move {
            use compio::{
                BufResult,
                io::{AsyncRead, AsyncWriteExt},
            };
            let (mut stream, _) = listener.accept().await.map_err(|_| Error::Rejected)?;
            let mut bytes = Vec::new();
            loop {
                let BufResult(res, chunk) = stream.read(Vec::with_capacity(1024)).await;
                let count = res.map_err(|_| Error::Rejected)?;
                bytes.extend_from_slice(&chunk[..count]);
                if bytes.windows(4).any(|value| value == b"\r\n\r\n") {
                    break;
                }
                if count == 0 || bytes.len() > 16_384 {
                    return Err(Error::Rejected);
                }
            }
            let request = std::str::from_utf8(&bytes).map_err(|_| Error::Rejected)?;
            let path = request
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .ok_or(Error::Rejected)?;
            let callback = Url::parse(&redirect)
                .and_then(|url| url.join(path))
                .map_err(|_| Error::Rejected)?;
            let valid = callback.path() == CALLBACK_PATH
                && callback
                    .query_pairs()
                    .any(|(name, value)| name == "state" && value == state)
                && callback
                    .query_pairs()
                    .any(|(name, value)| name == "code" && !value.is_empty())
                && !callback.query_pairs().any(|(name, _)| name == "error");
            let (status, html) = if valid {
                ("200 OK", "Authorization complete. Return to YCoding.")
            } else {
                ("400 Bad Request", "Authorization failed.")
            };
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
                        html.len()
                    )
                    .into_bytes(),
                )
                .await
                .0
                .map_err(|_| Error::Rejected)?;
            if !valid {
                return Err(Error::Rejected);
            }
            callback
                .query_pairs()
                .find(|(name, _)| name == "code")
                .map(|(_, value)| value.into_owned())
                .ok_or(Error::Rejected)
        })
        .await
        .map_err(|_| Error::Rejected)?
    }

    async fn exchange(
        client: &Client,
        redirect: &str,
        verifier: &str,
        oidc_nonce: &str,
        key: &PKey<Private>,
        code: &str,
    ) -> Result<Secret, Error> {
        let jti = base64(
            hash(MessageDigest::sha256(), code.as_bytes())
                .map_err(|_| Error::Rejected)?
                .as_ref(),
        );
        let result = client
            .token(
                &[
                    ("grant_type", "authorization_code"),
                    ("code", code),
                    ("code_verifier", verifier),
                    ("redirect_uri", redirect),
                    ("client_id", &client.id),
                    ("client_secret", &client.secret),
                ],
                key,
                None,
                0,
                &jti,
            )
            .await?;
        if !result.status.is_success() {
            return Err(super::classify_token_error(
                result.status,
                Some(&result.body),
            ));
        }
        let access = result
            .body
            .get("access_token")
            .and_then(Value::as_str)
            .ok_or(Error::UnknownOutcome)?;
        let refresh = result
            .body
            .get("refresh_token")
            .and_then(Value::as_str)
            .ok_or(Error::UnknownOutcome)?;
        if !result
            .body
            .get("scope")
            .and_then(Value::as_str)
            .is_some_and(|scope| scope.split_ascii_whitespace().any(|value| value == SCOPE))
        {
            return Err(Error::Rejected);
        }
        validate_id_token(
            result.body.get("id_token").and_then(Value::as_str),
            &client.id,
            oidc_nonce,
        )?;
        let expires = now()?.saturating_add(
            result
                .body
                .get("expires_in")
                .and_then(Value::as_i64)
                .unwrap_or(3599)
                .saturating_mul(1000),
        );
        let mut metadata = JsonObject::new();
        metadata.insert("dpopJwk".into(), jwk(key)?);
        if let Some(seconds) = result
            .body
            .get("refresh_token_expires_in")
            .and_then(Value::as_i64)
        {
            metadata.insert(
                "refreshExpiresAt".into(),
                JsonValue::Number(now()?.saturating_add(seconds.saturating_mul(1000)) as f64),
            );
        }
        oauth_secret("google", access, refresh, expires, Some(metadata))
    }
}

struct Token {
    status: http::StatusCode,
    body: Value,
    nonce: Option<String>,
    server_time: Option<i64>,
}

fn pkce_challenge(verifier: &str) -> Result<String, Error> {
    Ok(base64(
        hash(MessageDigest::sha256(), verifier.as_bytes())
            .map_err(|_| Error::Rejected)?
            .as_ref(),
    ))
}

fn dpop(key: &PKey<Private>, jti: &str, nonce: Option<&str>, skew: i64) -> Result<String, Error> {
    let public = public_jwk(key)?;
    let header = json!({"typ":"dpop+jwt","alg":"ES256","jwk":public});
    let mut payload = json!({"jti":jti,"htm":"POST","htu":TOKEN_URL,"iat":now()?/1000+skew});
    if let Some(nonce) = nonce {
        payload["nonce"] = json!(nonce);
    }
    let input = format!(
        "{}.{}",
        base64(header.to_string().as_bytes()),
        base64(payload.to_string().as_bytes())
    );
    let mut signer = Signer::new(MessageDigest::sha256(), key).map_err(|_| Error::Rejected)?;
    signer
        .update(input.as_bytes())
        .map_err(|_| Error::Rejected)?;
    let der = signer.sign_to_vec().map_err(|_| Error::Rejected)?;
    let sig = EcdsaSig::from_der(&der).map_err(|_| Error::Rejected)?;
    let mut raw = pad(sig.r().to_vec(), 32);
    raw.extend(pad(sig.s().to_vec(), 32));
    Ok(format!("{input}.{}", base64(&raw)))
}

fn public_jwk(key: &PKey<Private>) -> Result<Value, Error> {
    let ec = key.ec_key().map_err(|_| Error::Rejected)?;
    let mut context = BigNumContext::new().map_err(|_| Error::Rejected)?;
    let mut x = BigNum::new().map_err(|_| Error::Rejected)?;
    let mut y = BigNum::new().map_err(|_| Error::Rejected)?;
    ec.public_key()
        .affine_coordinates_gfp(ec.group(), &mut x, &mut y, &mut context)
        .map_err(|_| Error::Rejected)?;
    Ok(
        json!({"kty":"EC","crv":"P-256","x":base64(&pad(x.to_vec(),32)),"y":base64(&pad(y.to_vec(),32))}),
    )
}
fn jwk(key: &PKey<Private>) -> Result<JsonValue, Error> {
    let mut value = public_jwk(key)?;
    value["d"] = json!(base64(&pad(
        key.ec_key()
            .map_err(|_| Error::Rejected)?
            .private_key()
            .to_vec(),
        32
    )));
    ycoding_schema::parse_json(&value.to_string()).map_err(|_| Error::Rejected)
}
fn read_key(metadata: &JsonObject) -> Result<PKey<Private>, Error> {
    let jwk = metadata
        .get(&"dpopJwk".into())
        .ok_or(Error::InvalidCredential)?;
    let field = |name| {
        json_text(jwk, name)
            .and_then(super::decode_base64)
            .ok_or(Error::InvalidCredential)
    };
    let group =
        EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).map_err(|_| Error::InvalidCredential)?;
    let x = BigNum::from_slice(&field("x")?).map_err(|_| Error::InvalidCredential)?;
    let y = BigNum::from_slice(&field("y")?).map_err(|_| Error::InvalidCredential)?;
    let d = BigNum::from_slice(&field("d")?).map_err(|_| Error::InvalidCredential)?;
    let mut context = BigNumContext::new().map_err(|_| Error::InvalidCredential)?;
    let mut point = EcPoint::new(&group).map_err(|_| Error::InvalidCredential)?;
    point
        .set_affine_coordinates_gfp(&group, &x, &y, &mut context)
        .map_err(|_| Error::InvalidCredential)?;
    PKey::from_ec_key(
        EcKey::from_private_components(&group, &d, &point).map_err(|_| Error::InvalidCredential)?,
    )
    .map_err(|_| Error::InvalidCredential)
}
fn pad(mut value: Vec<u8>, length: usize) -> Vec<u8> {
    if value.len() < length {
        let mut out = vec![0; length - value.len()];
        out.append(&mut value);
        out
    } else {
        value
    }
}
fn text(value: &JsonValue) -> Option<&str> {
    if let JsonValue::String(value) = value {
        value.as_str()
    } else {
        None
    }
}
fn number(value: &JsonValue) -> Option<i64> {
    if let JsonValue::Number(value) = value {
        Some(*value as i64)
    } else {
        None
    }
}
fn json_text<'a>(value: &'a JsonValue, name: &str) -> Option<&'a str> {
    if let JsonValue::Object(fields) = value {
        fields.get(&name.into()).and_then(text)
    } else {
        None
    }
}
fn parse_http_date(value: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc2822(value)
        .ok()
        .map(|value| value.timestamp())
}
fn validate_id_token(token: Option<&str>, client: &str, nonce: &str) -> Result<(), Error> {
    let claims = token
        .and_then(|token| token.split('.').nth(1))
        .and_then(super::decode_base64)
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .ok_or(Error::Rejected)?;
    let issuer = claims.get("iss").and_then(Value::as_str);
    if !matches!(
        issuer,
        Some("https://accounts.google.com" | "accounts.google.com")
    ) || claims.get("aud").and_then(Value::as_str) != Some(client)
        || claims.get("nonce").and_then(Value::as_str) != Some(nonce)
        || claims
            .get("exp")
            .and_then(Value::as_i64)
            .is_none_or(|expires| expires.saturating_mul(1000) < now().unwrap_or(i64::MAX) - 60_000)
    {
        return Err(Error::Rejected);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_and_dpop_proofs_bind_the_token_endpoint() {
        assert_eq!(
            pkce_challenge("fixture-verifier").unwrap(),
            "8Dw_rXYDuMBDOofOjlxvMNEALsULmI6c47hS_o9Dkqg"
        );
        let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
        let key = PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap();
        let proof = dpop(&key, "fixture-jti", Some("fixture-nonce"), 0).unwrap();
        let parts = proof.split('.').collect::<Vec<_>>();
        assert_eq!(parts.len(), 3);
        let header: Value =
            serde_json::from_slice(&super::super::decode_base64(parts[0]).unwrap()).unwrap();
        let claims: Value =
            serde_json::from_slice(&super::super::decode_base64(parts[1]).unwrap()).unwrap();
        assert_eq!(header["typ"], "dpop+jwt");
        assert_eq!(header["alg"], "ES256");
        assert_eq!(header["jwk"]["crv"], "P-256");
        assert!(header["jwk"].get("d").is_none());
        assert_eq!(claims["htm"], "POST");
        assert_eq!(claims["htu"], TOKEN_URL);
        assert_eq!(claims["jti"], "fixture-jti");
        assert_eq!(claims["nonce"], "fixture-nonce");
        assert_eq!(super::super::decode_base64(parts[2]).unwrap().len(), 64);
    }

    #[compio::test]
    async fn authorization_requests_offline_access() {
        let attempt = Attempt::start(Client {
            id: "fixture-client".into(),
            secret: "fixture-secret".into(),
            user_agent: "fixture-agent".into(),
            http: crate::exec::HttpClient::default_client(),
        })
        .await
        .unwrap();
        let url = Url::parse(&attempt.url).unwrap();
        assert!(
            url.query_pairs()
                .any(|(name, value)| { name == "access_type" && value == "offline" })
        );
        assert!(
            url.query_pairs()
                .any(|(name, value)| name == "prompt" && value == "consent")
        );
    }

    #[test]
    fn id_token_expiration_is_overflow_safe() {
        let claims = json!({
            "iss": "https://accounts.google.com",
            "aud": "fixture-client",
            "nonce": "fixture-nonce",
            "exp": i64::MAX,
        });
        let token = format!("e30.{}.signature", base64(claims.to_string().as_bytes()));
        assert!(validate_id_token(Some(&token), "fixture-client", "fixture-nonce").is_ok());
    }

    #[test]
    fn refresh_token_rotation_replaces_only_with_a_nonempty_token() {
        assert_eq!(
            refreshed_token(&json!({"refresh_token":"rotated"}), "current"),
            "rotated"
        );
        assert_eq!(refreshed_token(&json!({}), "current"), "current");
        assert_eq!(
            refreshed_token(&json!({"refresh_token":""}), "current"),
            "current"
        );
    }

    #[test]
    fn nonce_and_clock_refresh_corrections_are_bounded() {
        assert_eq!(
            retry_action(
                Some("use_dpop_nonce"),
                Some("new"),
                None,
                None,
                false,
                false,
                100
            ),
            RetryAction::Nonce("new".into())
        );
        assert_eq!(
            retry_action(
                Some("use_dpop_nonce"),
                Some("newer"),
                Some("new"),
                None,
                true,
                false,
                100
            ),
            RetryAction::Stop
        );
        assert_eq!(
            retry_action(
                Some("invalid_dpop_proof"),
                None,
                None,
                Some(90),
                false,
                false,
                100
            ),
            RetryAction::Clock(-10)
        );
        assert_eq!(
            retry_action(
                Some("invalid_dpop_proof"),
                None,
                None,
                Some(100),
                false,
                true,
                100
            ),
            RetryAction::Stop
        );
    }
}
