use crate::{
    auth::{self, Auth, Credential},
    image,
    llm::Usage,
    media, openai_codex,
    route::Executor,
};
use futures_util::{
    StreamExt,
    future::{Either, select},
};
use http::{
    HeaderMap, HeaderValue, StatusCode,
    header::{AUTHORIZATION, CONNECTION, CONTENT_TYPE},
};
use serde::{Deserialize, Serialize, de::IgnoredAny};
use std::{borrow::Cow, pin::pin, time::Duration};
use url::Url;

const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;
const MAX_ERROR_BYTES: usize = 64 * 1024;
const MAX_RESPONSE_BYTES: usize = MAX_IMAGE_BYTES.div_ceil(3) * 4 + 64 * 1024;
const MAX_TRANSFER_TIME: Duration = Duration::from_secs(600);

pub struct Request {
    pub credential: Credential,
    pub account_id: String,
    pub turn_id: String,
    pub prompt: String,
    pub transparent: bool,
    pub images: Vec<image::Input>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("invalid image request")]
    Invalid,
    #[error("ChatGPT authentication failed")]
    Authentication,
    #[error("ChatGPT refused this image request")]
    Refusal,
    #[error("this ChatGPT subscription does not support image generation")]
    Subscription,
    #[error("ChatGPT image quota or rate limit reached")]
    Quota,
    #[error("ChatGPT returned an invalid image response")]
    Malformed,
    #[error("ChatGPT image transfer interrupted")]
    Interrupted,
    #[error("image request or response exceeded its limit")]
    Limit,
    #[error("ChatGPT image service unavailable")]
    Provider,
}

impl Error {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Invalid => "invalid_request",
            Self::Authentication => "authentication",
            Self::Refusal => "refusal",
            Self::Subscription => "subscription",
            Self::Quota => "quota",
            Self::Malformed => "malformed_response",
            Self::Interrupted => "interrupted",
            Self::Limit => "limit",
            Self::Provider => "provider",
        }
    }
}

#[derive(Serialize)]
struct Body<'a> {
    model: &'static str,
    prompt: &'a str,
    quality: &'static str,
    size: &'static str,
    background: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    images: Vec<Reference>,
}

#[derive(Serialize)]
struct Reference {
    image_url: String,
}

fn mime(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if data.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some("image/jpeg");
    }
    if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        return Some("image/webp");
    }
    None
}

impl Request {
    fn headers(&self, url: &Url) -> Result<HeaderMap, Error> {
        let mut headers = HeaderMap::new();
        for (name, value) in openai_codex::headers() {
            headers.insert(
                name,
                HeaderValue::from_str(&value).map_err(|_| Error::Invalid)?,
            );
        }
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        for (name, id) in [
            ("chatgpt-account-id", &self.account_id),
            ("x-codex-image-turn-id", &self.turn_id),
        ] {
            if id.is_empty() || id.len() > 256 || !id.bytes().all(|b| b.is_ascii_graphic()) {
                return Err(Error::Invalid);
            }
            let mut value = HeaderValue::from_str(id).map_err(|_| Error::Invalid)?;
            value.set_sensitive(true);
            headers.insert(name, value);
        }
        let headers = Auth::bearer(self.credential.clone())
            .apply(auth::Input {
                method: "POST",
                url: url.as_str(),
                body: "",
                headers,
            })
            .map_err(|_| Error::Authentication)?;
        if !headers[AUTHORIZATION]
            .as_bytes()
            .strip_prefix(b"Bearer ")
            .is_some_and(|token| !token.is_empty() && token.iter().all(u8::is_ascii_graphic))
        {
            return Err(Error::Authentication);
        }
        Ok(headers)
    }

    pub fn prepare(&self) -> Result<image::Prepared, Error> {
        let prompt = self.prompt.trim();
        if prompt.is_empty() || prompt.contains('\0') {
            return Err(Error::Invalid);
        }
        if prompt.len() > 16 * 1024 || self.images.len() > 5 {
            return Err(Error::Limit);
        }
        let path = if self.images.is_empty() {
            "generations"
        } else {
            "edits"
        };
        let url = Url::parse(&format!("{}/images/{path}", openai_codex::BASE_URL))
            .map_err(|_| Error::Invalid)?;
        let headers = self.headers(&url)?;
        let mut references = Vec::with_capacity(self.images.len());
        let mut total = 0;
        for input in &self.images {
            let image::Input::Bytes { data, media_type } = input else {
                return Err(Error::Invalid);
            };
            if data.len() > MAX_IMAGE_BYTES || total + data.len() > 2 * MAX_IMAGE_BYTES {
                return Err(Error::Limit);
            }
            let kind = mime(data)
                .filter(|kind| Some(*kind) == media_type.as_str())
                .ok_or(Error::Invalid)?;
            references.push((kind, data));
            total += data.len();
        }
        let request = Body {
            model: "gpt-image-2",
            prompt,
            quality: "auto",
            size: "auto",
            background: if self.transparent {
                "transparent"
            } else {
                "opaque"
            },
            images: references
                .into_iter()
                .map(|(kind, data)| Reference {
                    image_url: format!("data:{kind};base64,{}", media::encode(data)),
                })
                .collect(),
        };
        let mut body = Vec::with_capacity(total.div_ceil(3) * 4 + prompt.len() + 512);
        serde_json::to_writer(&mut body, &request).map_err(|_| Error::Invalid)?;
        Ok(image::Prepared { url, headers, body })
    }

    pub async fn generate(&self, executor: &Executor) -> Result<image::Response, Error> {
        send(self.prepare()?, executor).await
    }
}

async fn within<T>(
    timeout: Option<Duration>,
    operation: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    let duration = timeout.unwrap_or(MAX_TRANSFER_TIME).min(MAX_TRANSFER_TIME);
    if duration.is_zero() {
        return Err(Error::Interrupted);
    }
    let timer = compio::runtime::spawn(compio::time::sleep(duration));
    match select(pin!(operation), timer).await {
        Either::Left((result, _)) => result,
        Either::Right(_) => Err(Error::Interrupted),
    }
}

async fn send(
    mut prepared: image::Prepared,
    executor: &Executor,
) -> Result<image::Response, Error> {
    let client = Executor::http_client().map_err(|_| Error::Provider)?;
    prepared
        .headers
        .insert(CONNECTION, HeaderValue::from_static("close"));
    let post = client
        .post(prepared.url)
        .map_err(|_| Error::Invalid)?
        .headers(prepared.headers)
        .body(prepared.body);
    let response = within(executor.request_timeout.or(executor.read_timeout), async {
        post.send().await.map_err(|_| Error::Interrupted)
    })
    .await?;
    let status = response.status();
    if status == StatusCode::PARTIAL_CONTENT {
        return Err(Error::Interrupted);
    }
    let payload = within(executor.read_timeout, read(response)).await?;
    if !status.is_success() {
        return Err(failure(status, &payload));
    }
    parse(&payload)
}

async fn read(mut response: cyper::Response) -> Result<Vec<u8>, Error> {
    let limit = if response.status().is_success() {
        MAX_RESPONSE_BYTES
    } else {
        MAX_ERROR_BYTES
    };
    let length = response.content_length();
    if length.is_some_and(|size| size > limit as u64) {
        return Err(Error::Limit);
    }
    let mut bytes = Vec::with_capacity(length.unwrap_or_default() as usize);
    while let Some(chunk) = response.next().await {
        let chunk = chunk.map_err(|_| Error::Interrupted)?;
        if chunk.len() > limit - bytes.len() {
            return Err(Error::Limit);
        }
        bytes.extend_from_slice(&chunk);
    }
    if length.is_some_and(|size| size != bytes.len() as u64) {
        return Err(Error::Interrupted);
    }
    Ok(bytes)
}

fn failure(status: StatusCode, payload: &[u8]) -> Error {
    if payload.len() > MAX_ERROR_BYTES {
        return Error::Limit;
    }
    if let Ok(value) = serde_json::from_slice::<serde_json::Value>(payload) {
        let error = value
            .get("error")
            .or_else(|| value.get("detail"))
            .unwrap_or(&value);
        for code in [
            error["code"].as_str(),
            error["type"].as_str(),
            error.as_str(),
        ]
        .into_iter()
        .flatten()
        {
            match code {
                "authentication_error"
                | "token_expired"
                | "invalid_token"
                | "session_expired"
                | "invalid_grant" => return Error::Authentication,
                "content_policy_violation"
                | "image_content_policy_violation"
                | "moderation_blocked"
                | "content_filter"
                | "refusal" => return Error::Refusal,
                "subscription_required"
                | "unsupported_subscription"
                | "usage_not_included"
                | "model_not_found"
                | "unsupported_plan" => return Error::Subscription,
                "quota_exceeded"
                | "insufficient_quota"
                | "usage_limit_reached"
                | "rate_limit_exceeded"
                | "rate_limit_error" => return Error::Quota,
                _ => {}
            }
        }
    }
    match status.as_u16() {
        401 => Error::Authentication,
        402 | 403 => Error::Subscription,
        429 => Error::Quota,
        408 | 504 => Error::Interrupted,
        413 => Error::Limit,
        400 | 422 => Error::Invalid,
        _ => Error::Provider,
    }
}

#[derive(Deserialize)]
struct Envelope<'a> {
    #[serde(borrow)]
    data: Option<[Output<'a>; 1]>,
    output_format: Option<&'a str>,
    usage: Option<Reported>,
    error: Option<IgnoredAny>,
    refusal: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct Output<'a> {
    #[serde(borrow)]
    b64_json: Cow<'a, str>,
    output_format: Option<&'a str>,
    url: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct Reported {
    input_tokens: Option<u32>,
    output_tokens: Option<u32>,
    total_tokens: Option<u32>,
}

impl Reported {
    fn usage(self) -> Option<Usage> {
        if self.input_tokens.is_none()
            && self.output_tokens.is_none()
            && self.total_tokens.is_none()
        {
            return None;
        }
        Some(Usage {
            input_tokens: self.input_tokens.map(f64::from),
            output_tokens: self.output_tokens.map(f64::from),
            total_tokens: self.total_tokens.map(f64::from),
            ..Usage::default()
        })
    }
}

pub fn parse(payload: &[u8]) -> Result<image::Response, Error> {
    if payload.len() > MAX_RESPONSE_BYTES {
        return Err(Error::Limit);
    }
    let text = std::str::from_utf8(payload).map_err(|_| Error::Malformed)?;
    if !text.trim_ascii_start().starts_with('{') {
        return Err(Error::Malformed);
    }
    let reply: Envelope<'_> = serde_json::from_str(text).map_err(|_| Error::Malformed)?;
    if reply.error.is_some() {
        return Err(failure(StatusCode::OK, payload));
    }
    if reply.refusal.is_some() {
        return Err(Error::Refusal);
    }
    let [item] = reply.data.ok_or(Error::Malformed)?;
    let encoded: &str = &item.b64_json;
    if item.url.is_some() || encoded.is_empty() || !encoded.len().is_multiple_of(4) {
        return Err(Error::Malformed);
    }
    let padding = usize::from(encoded.ends_with('=')) + usize::from(encoded.ends_with("=="));
    if encoded.len() / 4 * 3 - padding > MAX_IMAGE_BYTES {
        return Err(Error::Limit);
    }
    let bytes = media::decode(encoded).map_err(|_| Error::Malformed)?;
    if padding > 0 && !encoded.ends_with(&media::encode(&bytes[bytes.len() / 3 * 3..])) {
        return Err(Error::Malformed);
    }
    let kind = mime(&bytes).ok_or(Error::Malformed)?;
    for format in [reply.output_format, item.output_format]
        .into_iter()
        .flatten()
    {
        if kind.strip_prefix("image/") != Some(format) {
            return Err(Error::Malformed);
        }
    }
    Ok(image::Response {
        images: vec![image::Generated {
            media_type: kind.into(),
            data: image::Data::Bytes(bytes),
            provider_metadata: None,
        }],
        usage: reply.usage.and_then(Reported::usage),
        provider_metadata: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use compio::{
        BufResult,
        io::{AsyncRead, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };

    const SUCCESS: &str = r#"{"data":[{"b64_json":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg=="}]}"#;

    async fn fixture() -> (TcpListener, image::Prepared) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut prepared = Request {
            credential: Credential::value("fixture-token"),
            account_id: "fixture-account".into(),
            turn_id: "fixture-turn".into(),
            prompt: "A paper crane".into(),
            transparent: true,
            images: Vec::new(),
        }
        .prepare()
        .unwrap();
        prepared.url = Url::parse(&format!(
            "http://{}{}",
            listener.local_addr().unwrap(),
            prepared.url.path()
        ))
        .unwrap();
        (listener, prepared)
    }

    async fn receive(listener: &TcpListener) -> TcpStream {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut bytes = Vec::new();
        loop {
            let BufResult(read, block) = socket.read(Vec::with_capacity(1024)).await;
            let count = read.unwrap();
            assert_ne!(count, 0);
            bytes.extend_from_slice(&block[..count]);
            assert!(bytes.len() <= 4096);
            let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") else {
                continue;
            };
            let head = std::str::from_utf8(&bytes[..end]).unwrap();
            let size = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .unwrap()
                .parse::<usize>()
                .unwrap();
            if bytes.len() < end + 4 + size {
                continue;
            }
            assert_eq!(bytes.len(), end + 4 + size);
            assert!(head.starts_with("POST /backend-api/codex/images/generations HTTP/1.1\r\n"));
            for header in [
                "authorization: Bearer fixture-token",
                "chatgpt-account-id: fixture-account",
                "x-codex-image-turn-id: fixture-turn",
                "content-type: application/json",
            ] {
                assert!(head.lines().any(|line| line == header));
            }
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&bytes[end + 4..]).unwrap(),
                serde_json::json!({
                    "model": "gpt-image-2", "prompt": "A paper crane", "size": "auto",
                    "quality": "auto", "background": "transparent"
                })
            );
            return socket;
        }
    }

    async fn exchange(reply: String) -> Result<image::Response, Error> {
        let (listener, prepared) = fixture().await;
        let peer = async move {
            let mut socket = receive(&listener).await;
            socket.write_all(reply).await.0.unwrap();
        };
        let executor = Executor::default_http();
        let (result, ()) = compio::time::timeout(
            Duration::from_secs(5),
            futures_util::future::join(send(prepared, &executor), peer),
        )
        .await
        .unwrap();
        result
    }

    fn response(status: u16, length: usize, body: &str) -> String {
        format!(
            "HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
        )
    }

    #[compio::test]
    async fn post_classifies_provider_failures_without_echo_or_redirect() {
        let result = exchange(response(200, SUCCESS.len(), SUCCESS))
            .await
            .unwrap();
        assert_eq!(result.images.len(), 1);
        assert_eq!(result.images[0].media_type.as_str(), Some("image/png"));
        for (status, code, expected) in [
            (401, "token_expired", Error::Authentication),
            (403, "subscription_required", Error::Subscription),
            (403, "content_policy_violation", Error::Refusal),
            (400, "moderation_blocked", Error::Refusal),
            (429, "rate_limit_exceeded", Error::Quota),
            (400, "usage_limit_reached", Error::Quota),
            (408, "timeout", Error::Interrupted),
            (500, "server_error", Error::Provider),
        ] {
            let body = format!(
                r#"{{"error":{{"code":"{code}","message":"fixture-token fixture-account A paper crane"}}}}"#
            );
            let error = exchange(response(status, body.len(), &body))
                .await
                .unwrap_err();
            assert_eq!(error, expected, "{status}: {code}");
            let text = format!("{error} {error:?} {}", error.code());
            assert!(!text.contains("fixture") && !text.contains("A paper crane"));
        }
        let redirect = "HTTP/1.1 307 Redirect\r\nLocation: /second\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        assert_eq!(
            exchange(redirect.into()).await.unwrap_err(),
            Error::Provider
        );
    }

    #[compio::test]
    async fn no_settlement_from_a_truncated_or_oversized_body() {
        assert_eq!(
            exchange(response(206, SUCCESS.len(), SUCCESS))
                .await
                .unwrap_err(),
            Error::Interrupted
        );
        for (status, body) in [
            (200, SUCCESS),
            (403, r#"{"error":{"code":"content_policy_violation"}}"#),
        ] {
            let incomplete = response(status, body.len() + 1, body);
            assert_eq!(exchange(incomplete).await.unwrap_err(), Error::Interrupted);
        }
        for (status, limit) in [(200, MAX_RESPONSE_BYTES), (500, MAX_ERROR_BYTES)] {
            let oversized = response(status, limit + 1, "");
            assert_eq!(exchange(oversized).await.unwrap_err(), Error::Limit);
        }
        let chunked = format!(
            "HTTP/1.1 500 Error\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{}\r\n1\r\nx\r\n0\r\n\r\n",
            MAX_ERROR_BYTES,
            "x".repeat(MAX_ERROR_BYTES)
        );
        assert_eq!(exchange(chunked).await.unwrap_err(), Error::Limit);
    }

    #[compio::test]
    async fn cancellation_releases_the_only_request_while_waiting_for_the_image() {
        compio::time::timeout(Duration::from_secs(5), async {
            let (listener, prepared) = fixture().await;
            let running =
                compio::runtime::spawn(
                    async move { send(prepared, &Executor::default_http()).await },
                );
            let mut socket = receive(&listener).await;
            socket
                .write_all(response(200, SUCCESS.len(), &SUCCESS[..12]))
                .await
                .0
                .unwrap();
            assert!(running.cancel().await.is_none());
            let BufResult(closed, _) = socket.read(Vec::with_capacity(1)).await;
            assert!(
                matches!(closed, Ok(0))
                    || closed.is_err_and(|err| err.kind() == std::io::ErrorKind::ConnectionReset)
            );
        })
        .await
        .unwrap();
    }
}
