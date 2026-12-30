use super::{
    oauth,
    protocol::{
        ClientJsonRpcMessage, EVENT_STREAM_MIME_TYPE, ErrorData, HEADER_LAST_EVENT_ID,
        HEADER_SESSION_ID, JSON_MIME_TYPE, JsonRpcMessage, ServerJsonRpcMessage, SseDecoder,
        SseEvent, validate_custom_header,
    },
    session::TransportError,
};
use crate::{
    exec::CancellationToken,
    resources::credential::{Info, Service},
};
use futures_util::StreamExt;
use http::{
    HeaderMap, StatusCode,
    header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderName, HeaderValue, WWW_AUTHENTICATE},
};
use maitake_sync::Mutex;
use std::{
    borrow::Cow,
    collections::{BTreeSet, HashMap, VecDeque},
    fmt,
    future::Future,
    sync::Arc,
};
use ycoding_schema::{credential, mcp::RemoteConfig};

#[derive(thiserror::Error)]
pub(crate) enum StreamableHttpError {
    #[error("SSE error: {0}")]
    Sse(String),
    #[error("Client error: {0}")]
    Client(#[from] cyper::Error),
    #[error("unexpected end of stream")]
    UnexpectedEndOfStream,
    #[error("unexpected server response: {0}")]
    UnexpectedServerResponse(Cow<'static, str>),
    #[error("Unexpected content type: {0:?}")]
    UnexpectedContentType(Option<String>),
    #[error("Server does not support SSE")]
    ServerDoesNotSupportSse,
    #[error("Deserialize error: {0}")]
    Deserialize(#[from] serde_json::Error),
    #[error("Transport channel closed")]
    TransportChannelClosed,
    #[error("Credential store error: {0}")]
    CredentialStore(String),
    #[error("authorization required")]
    AuthRequired { www_authenticate_header: String },
    #[error("insufficient scope")]
    InsufficientScope { www_authenticate_header: String },
    #[error("Header name '{0}' is reserved and conflicts with default headers")]
    ReservedHeaderConflict(String),
    #[error("Session expired (HTTP 404)")]
    SessionExpired,
    #[error("Session recovery timed out")]
    SessionRecoveryTimeout,
    #[error("Control POST timed out")]
    ControlRequestTimeout,
}

impl fmt::Debug for StreamableHttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl TransportError for StreamableHttpError {
    fn auth_challenge(&self) -> Option<&str> {
        match self {
            Self::AuthRequired {
                www_authenticate_header,
            }
            | Self::InsufficientScope {
                www_authenticate_header,
            } => Some(www_authenticate_header),
            _ => None,
        }
    }
}

pub(crate) struct SseStream {
    response: cyper::Response,
    decoder: SseDecoder,
    pending: VecDeque<SseEvent>,
    finished: bool,
}

impl SseStream {
    pub(crate) fn new(response: cyper::Response, max_event_size: usize) -> Self {
        Self {
            response,
            decoder: SseDecoder::new(max_event_size),
            pending: VecDeque::new(),
            finished: false,
        }
    }

    pub(crate) async fn next(&mut self) -> Option<Result<SseEvent, StreamableHttpError>> {
        if let Some(event) = self.pending.pop_front() {
            return Some(Ok(event));
        }
        if self.finished {
            return None;
        }
        loop {
            match self.response.next().await {
                Some(Ok(chunk)) => match self.decoder.push(&chunk) {
                    Ok(events) => {
                        self.pending.extend(events);
                        if let Some(event) = self.pending.pop_front() {
                            return Some(Ok(event));
                        }
                    }
                    Err(error) => {
                        self.finished = true;
                        return Some(Err(StreamableHttpError::Sse(error)));
                    }
                },
                None => {
                    self.finished = true;
                    return None;
                }
                Some(Err(error)) => {
                    self.finished = true;
                    return Some(Err(StreamableHttpError::Client(error)));
                }
            }
        }
    }
}

pub(crate) enum StreamableHttpPostResponse {
    Accepted,
    Json(ServerJsonRpcMessage, Option<String>),
    Sse(Box<SseStream>, Option<String>),
}

impl fmt::Debug for StreamableHttpPostResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Accepted => f.write_str("Accepted"),
            Self::Json(message, session) => {
                f.debug_tuple("Json").field(message).field(session).finish()
            }
            Self::Sse(_, session) => f.debug_tuple("Sse").field(session).finish(),
        }
    }
}

impl StreamableHttpPostResponse {
    pub(crate) async fn expect_initialized(
        self,
    ) -> Result<(ServerJsonRpcMessage, Option<String>), StreamableHttpError> {
        match self {
            Self::Json(message, session) => Ok((message, session)),
            Self::Sse(mut stream, session) => {
                while let Some(event) = stream.next().await {
                    let event = event?;
                    let payload = event.data.unwrap_or_default();
                    if payload.trim().is_empty() {
                        continue;
                    }
                    let message = super::transport::server_message(payload.as_bytes())?;
                    if matches!(
                        message,
                        ServerJsonRpcMessage::Response(_) | ServerJsonRpcMessage::Error(_)
                    ) {
                        return Ok((message, session));
                    }
                }
                Err(StreamableHttpError::UnexpectedServerResponse(
                    "empty sse stream".into(),
                ))
            }
            Self::Accepted => Err(StreamableHttpError::UnexpectedServerResponse(
                "expect initialized, accepted".into(),
            )),
        }
    }

    pub(crate) fn expect_accepted_or_json(self) -> Result<(), StreamableHttpError> {
        match self {
            Self::Accepted | Self::Json(..) => Ok(()),
            other => Err(StreamableHttpError::UnexpectedServerResponse(
                format!("expect accepted or json, got {other:?}").into(),
            )),
        }
    }
}

pub(crate) trait StreamableHttpClient: Clone + Send + Sync + 'static {
    fn post_message_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        max_sse_event_size: usize,
    ) -> impl Future<Output = Result<StreamableHttpPostResponse, StreamableHttpError>> + Send + '_;

    fn get_stream_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        max_sse_event_size: usize,
    ) -> impl Future<Output = Result<SseStream, StreamableHttpError>> + Send + '_;

    fn delete_session(
        &self,
        uri: Arc<str>,
        session_id: Arc<str>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> impl Future<Output = Result<(), StreamableHttpError>> + Send + '_;
}

fn apply_custom_headers(
    mut builder: cyper::RequestBuilder,
    custom_headers: HashMap<HeaderName, HeaderValue>,
) -> Result<cyper::RequestBuilder, StreamableHttpError> {
    for (name, value) in custom_headers {
        validate_custom_header(&name).map_err(StreamableHttpError::ReservedHeaderConflict)?;
        builder = builder.header(name, value)?;
    }
    Ok(builder)
}

fn parse_json_rpc_error(body: &str) -> Option<ServerJsonRpcMessage> {
    match serde_json::from_str::<ServerJsonRpcMessage>(body) {
        Ok(message @ JsonRpcMessage::Error(_)) => Some(message),
        _ => None,
    }
}

fn legacy_discover_response(
    message: &ClientJsonRpcMessage,
    session_was_attached: bool,
    status: StatusCode,
    body: &str,
) -> Option<StreamableHttpPostResponse> {
    if session_was_attached
        || !status.is_client_error()
        || matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
    {
        return None;
    }
    let ClientJsonRpcMessage::Request(request) = message else {
        return None;
    };
    if request.method != "server/discover" {
        return None;
    }
    let error = match serde_json::from_str::<ServerJsonRpcMessage>(body) {
        Ok(ServerJsonRpcMessage::Error(error)) => error.error,
        _ => {
            ErrorData::invalid_request(format!("server/discover rejected with HTTP {status}"), None)
        }
    };
    Some(StreamableHttpPostResponse::Json(
        ServerJsonRpcMessage::error(error, Some(request.id.clone())),
        None,
    ))
}

async fn bounded_body(
    mut response: cyper::Response,
    limit: usize,
) -> Result<Vec<u8>, StreamableHttpError> {
    let oversized = || {
        StreamableHttpError::UnexpectedServerResponse(Cow::Borrowed(
            "MCP response exceeds the size limit",
        ))
    };
    if response
        .content_length()
        .is_some_and(|len| len > limit as u64)
    {
        return Err(oversized());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.next().await {
        let chunk = chunk?;
        if chunk.len() > limit - body.len() {
            return Err(oversized());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn auth_challenge_error(
    status: StatusCode,
    headers: &HeaderMap,
) -> Result<Option<StreamableHttpError>, StreamableHttpError> {
    if !matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
        return Ok(None);
    }
    let Some(header) = headers.get(WWW_AUTHENTICATE) else {
        return Ok(None);
    };
    let challenge = header
        .to_str()
        .map_err(|_| {
            StreamableHttpError::UnexpectedServerResponse(
                "invalid www-authenticate header value".into(),
            )
        })?
        .to_owned();
    Ok(Some(if status == StatusCode::UNAUTHORIZED {
        StreamableHttpError::AuthRequired {
            www_authenticate_header: challenge,
        }
    } else {
        StreamableHttpError::InsufficientScope {
            www_authenticate_header: challenge,
        }
    }))
}

async fn raw_post_message(
    client: &crate::exec::HttpClient,
    uri: &str,
    message: &ClientJsonRpcMessage,
    session_id: Option<&str>,
    auth_token: Option<&str>,
    custom_headers: HashMap<HeaderName, HeaderValue>,
    max_sse_event_size: usize,
) -> Result<StreamableHttpPostResponse, StreamableHttpError> {
    let mut request = client.post(uri)?.header(
        ACCEPT,
        format!("{EVENT_STREAM_MIME_TYPE}, {JSON_MIME_TYPE}"),
    )?;
    if let Some(token) = auth_token {
        request = request.bearer_auth(token)?;
    }
    request = apply_custom_headers(request, custom_headers)?;
    let session_was_attached = session_id.is_some();
    if let Some(session_id) = session_id {
        request = request.header(HEADER_SESSION_ID, session_id)?;
    }
    let payload = serde_json::to_vec(message)?;
    let response = request
        .header(CONTENT_TYPE, JSON_MIME_TYPE)?
        .body(payload)
        .send()
        .await?;
    let status = response.status();
    if let Some(error) = auth_challenge_error(status, response.headers())? {
        return Err(error);
    }
    if matches!(status, StatusCode::ACCEPTED | StatusCode::NO_CONTENT) {
        return Ok(StreamableHttpPostResponse::Accepted);
    }
    if status == StatusCode::NOT_FOUND && session_was_attached {
        return Err(StreamableHttpError::SessionExpired);
    }
    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .map(|ct| String::from_utf8_lossy(ct.as_bytes()).into_owned());
    let content_length = response.content_length();
    let response_session_id = response
        .headers()
        .get(HEADER_SESSION_ID)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let is_one_way = matches!(
        message,
        ClientJsonRpcMessage::Notification(_)
            | ClientJsonRpcMessage::Response(_)
            | ClientJsonRpcMessage::Error(_)
    );
    if status.is_success() && content_length == Some(0) && is_one_way {
        return Ok(StreamableHttpPostResponse::Accepted);
    }
    if !status.is_success() {
        let body = bounded_body(response, 1024 * 1024).await?;
        let body = String::from_utf8_lossy(&body);
        if let Some(response) =
            legacy_discover_response(message, session_was_attached, status, &body)
        {
            return Ok(response);
        }
        if content_type
            .as_deref()
            .is_some_and(|ct| ct.as_bytes().starts_with(JSON_MIME_TYPE.as_bytes()))
            && let Some(parsed) = parse_json_rpc_error(&body)
        {
            return Ok(StreamableHttpPostResponse::Json(
                parsed,
                response_session_id,
            ));
        }
        return Err(StreamableHttpError::UnexpectedServerResponse(Cow::Owned(
            format!("HTTP {status}"),
        )));
    }
    let limit = if matches!(message, ClientJsonRpcMessage::Request(req) if req.method == "resources/read")
    {
        super::skills::MAX_READ_FRAME
    } else {
        max_sse_event_size
    };
    match content_type.as_deref() {
        Some(ct) if ct.as_bytes().starts_with(EVENT_STREAM_MIME_TYPE.as_bytes()) => {
            Ok(StreamableHttpPostResponse::Sse(
                Box::new(SseStream::new(response, limit)),
                response_session_id,
            ))
        }
        Some(ct) if ct.as_bytes().starts_with(JSON_MIME_TYPE.as_bytes()) => {
            let body = bounded_body(response, limit).await?;
            match super::transport::server_message(&body) {
                Ok(parsed) => Ok(StreamableHttpPostResponse::Json(
                    parsed,
                    response_session_id,
                )),
                Err(_) if is_one_way => Ok(StreamableHttpPostResponse::Accepted),
                Err(_) => Err(StreamableHttpError::UnexpectedServerResponse(
                    Cow::Borrowed("invalid MCP JSON response"),
                )),
            }
        }
        _ => Err(StreamableHttpError::UnexpectedContentType(content_type)),
    }
}

async fn raw_get_stream(
    client: &crate::exec::HttpClient,
    uri: &str,
    session_id: Option<&str>,
    last_event_id: Option<&str>,
    auth_token: Option<&str>,
    custom_headers: HashMap<HeaderName, HeaderValue>,
    max_sse_event_size: usize,
) -> Result<SseStream, StreamableHttpError> {
    let mut request = client.get(uri)?.header(
        ACCEPT,
        format!("{EVENT_STREAM_MIME_TYPE}, {JSON_MIME_TYPE}"),
    )?;
    let session_was_attached = session_id.is_some();
    if let Some(session_id) = session_id {
        request = request.header(HEADER_SESSION_ID, session_id)?;
    }
    if let Some(last_event_id) = last_event_id {
        request = request.header(HEADER_LAST_EVENT_ID, last_event_id)?;
    }
    if let Some(token) = auth_token {
        request = request.bearer_auth(token)?;
    }
    request = apply_custom_headers(request, custom_headers)?;
    let response = request.send().await?;
    let status = response.status();
    if status == StatusCode::METHOD_NOT_ALLOWED {
        return Err(StreamableHttpError::ServerDoesNotSupportSse);
    }
    if status == StatusCode::NOT_FOUND && session_was_attached {
        return Err(StreamableHttpError::SessionExpired);
    }
    if let Some(error) = auth_challenge_error(status, response.headers())? {
        return Err(error);
    }
    if !status.is_success() {
        return Err(StreamableHttpError::UnexpectedServerResponse(Cow::Owned(
            format!("HTTP {status}"),
        )));
    }
    match response.headers().get(CONTENT_TYPE) {
        Some(ct)
            if ct.as_bytes().starts_with(EVENT_STREAM_MIME_TYPE.as_bytes())
                || ct.as_bytes().starts_with(JSON_MIME_TYPE.as_bytes()) => {}
        Some(ct) => {
            return Err(StreamableHttpError::UnexpectedContentType(Some(
                String::from_utf8_lossy(ct.as_bytes()).into_owned(),
            )));
        }
        None => return Err(StreamableHttpError::UnexpectedContentType(None)),
    }
    Ok(SseStream::new(response, max_sse_event_size))
}

async fn raw_delete_session(
    client: &crate::exec::HttpClient,
    uri: &str,
    session_id: &str,
    auth_token: Option<&str>,
    custom_headers: HashMap<HeaderName, HeaderValue>,
) -> Result<(), StreamableHttpError> {
    let mut request = client.delete(uri)?.header(HEADER_SESSION_ID, session_id)?;
    if let Some(token) = auth_token {
        request = request.bearer_auth(token)?;
    }
    request = apply_custom_headers(request, custom_headers)?;
    let response = request.send().await?;
    if response.status() == StatusCode::METHOD_NOT_ALLOWED {
        return Ok(());
    }
    if !response.status().is_success() {
        return Err(StreamableHttpError::UnexpectedServerResponse(Cow::Owned(
            format!("HTTP {}", response.status()),
        )));
    }
    Ok(())
}

struct Authentication {
    service: Service,
    name: String,
    config: RemoteConfig,
    current: Option<Info>,
    revoked: CancellationToken,
}

impl Authentication {
    async fn lookup(&self) -> Result<Option<Info>, StreamableHttpError> {
        let Some(expected) = &self.current else {
            return Ok(None);
        };
        oauth::current_account(&self.service, expected)
            .await
            .map_err(|error| match error {
                oauth::Error::NeedsAuth => Self::account_changed(),
                _ => StreamableHttpError::CredentialStore("MCP credential storage failed".into()),
            })
    }

    fn account_changed() -> StreamableHttpError {
        StreamableHttpError::AuthRequired {
            www_authenticate_header: String::new(),
        }
    }

    async fn reload(&mut self) -> Result<(), StreamableHttpError> {
        if self.current.is_some() {
            let Some(current) = self.lookup().await? else {
                self.revoked.cancel();
                return Err(Self::account_changed());
            };
            self.current = Some(current);
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(crate) struct Http {
    client: crate::exec::HttpClient,
    authentication: Option<Arc<Mutex<Authentication>>>,
}

impl Http {
    async fn post_app(
        &self,
        uri: &str,
        message: &ClientJsonRpcMessage,
        session: Option<&str>,
        token: Option<&str>,
        custom: HashMap<HeaderName, HeaderValue>,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError> {
        let ClientJsonRpcMessage::Request(request) = message else {
            return Err(StreamableHttpError::UnexpectedEndOfStream);
        };
        let mut post = self
            .client
            .post(uri)?
            .header(ACCEPT, "application/json, text/event-stream")?;
        if let Some(token) = token {
            post = post.bearer_auth(token)?;
        }
        if let Some(session) = session {
            post = post.header(HEADER_SESSION_ID, session)?;
        }
        post = apply_custom_headers(post, custom)?;
        let payload = serde_json::to_vec(message)?;
        let mut response = post
            .header(CONTENT_TYPE, JSON_MIME_TYPE)?
            .body(payload)
            .send()
            .await?;
        let status = response.status();
        if status == StatusCode::NOT_FOUND && session.is_some() {
            return Err(StreamableHttpError::SessionExpired);
        }
        if let Some(error) = auth_challenge_error(status, response.headers())? {
            return Err(error);
        }
        if !status.is_success() {
            return Err(StreamableHttpError::UnexpectedServerResponse(Cow::Owned(
                format!("HTTP {status}"),
            )));
        }
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        let streaming = content_type.starts_with(EVENT_STREAM_MIME_TYPE);
        if !streaming && !content_type.starts_with(JSON_MIME_TYPE) {
            return Err(StreamableHttpError::UnexpectedContentType(Some(
                content_type.to_owned(),
            )));
        }
        let mut buffer = Vec::new();
        let mut sse = ycoding_ai::framing::Sse::default();
        let mut remaining = 2 * 1024 * 1024_usize;
        while let Some(chunk) = response.next().await {
            let chunk = chunk?;
            remaining = remaining
                .checked_sub(chunk.len())
                .ok_or(StreamableHttpError::UnexpectedEndOfStream)?;
            if streaming {
                for frame in sse.push(&chunk) {
                    let frame = frame.map_err(|error| StreamableHttpError::Sse(error.message))?;
                    let message = super::transport::server_message(frame.as_bytes())?;
                    if matches!(&message, ServerJsonRpcMessage::Response(result) if result.id == request.id)
                        || matches!(&message, ServerJsonRpcMessage::Error(result) if result.id.as_ref() == Some(&request.id))
                    {
                        return Ok(StreamableHttpPostResponse::Json(message, None));
                    }
                }
            } else {
                buffer.extend_from_slice(&chunk);
            }
        }
        if streaming {
            return Err(StreamableHttpError::UnexpectedEndOfStream);
        }
        Ok(StreamableHttpPostResponse::Json(
            super::transport::server_message(&buffer)?,
            None,
        ))
    }

    pub(crate) async fn new(
        name: &str,
        config: &RemoteConfig,
        service: Option<&Service>,
        revoked: CancellationToken,
    ) -> Result<Self, oauth::Error> {
        let service =
            service.filter(|_| !matches!(config.oauth, Some(ycoding_schema::mcp::OAuth::Disabled)));
        let authentication = if let Some(service) = service {
            let service = service.clone();
            let name = name.to_owned();
            let config = config.clone();
            Some(
                crate::exec::spawn_read_blocking(move || {
                    let current = oauth::stored(&service, &name, &config)?;
                    Ok::<_, oauth::Error>(Arc::new(Mutex::new(Authentication {
                        service,
                        name,
                        config,
                        current,
                        revoked,
                    })))
                })
                .await
                .map_err(|_| oauth::Error::Storage)??,
            )
        } else {
            None
        };
        Ok(Self {
            client: crate::exec::HttpClient::default_client(),
            authentication,
        })
    }

    async fn call<T, F, Fut>(
        &self,
        auth: Option<String>,
        invoke: F,
    ) -> Result<T, StreamableHttpError>
    where
        F: Fn(Option<String>) -> Fut + Send + Sync,
        Fut: Future<Output = Result<T, StreamableHttpError>> + Send,
        T: Send,
    {
        let Some(authentication) = &self.authentication else {
            return invoke(auth).await;
        };
        let mut expected = {
            let mut authentication = authentication.lock().await;
            authentication.reload().await?;
            authentication.current.clone()
        };
        let mut token = access(expected.as_ref())?.or(auth);
        let mut completed_auth = false;
        let mut attempted_scopes = BTreeSet::new();
        loop {
            let result = invoke(token).await;
            if result.is_ok() {
                return result;
            }
            let upscoping = matches!(&result, Err(StreamableHttpError::InsufficientScope { .. }));
            let challenge = match &result {
                Err(StreamableHttpError::AuthRequired {
                    www_authenticate_header,
                }) => Some(www_authenticate_header.clone()),
                Err(StreamableHttpError::InsufficientScope {
                    www_authenticate_header,
                }) if oauth::header_field(www_authenticate_header, "error")
                    == Some("insufficient_scope") =>
                {
                    Some(www_authenticate_header.clone())
                }
                _ => None,
            };
            let Some(challenge) = challenge else {
                return result;
            };
            if upscoping {
                let scopes = oauth::header_field(&challenge, "scope")
                    .unwrap_or_default()
                    .split_ascii_whitespace()
                    .map(str::to_owned)
                    .collect::<BTreeSet<_>>();
                if attempted_scopes.len() >= 2 || !attempted_scopes.insert(scopes) {
                    return result;
                }
            } else if completed_auth {
                return result;
            }
            let mut authentication = authentication.lock().await;
            authentication.reload().await?;
            let mut prepared = false;
            let renewed = match (&authentication.current, &expected) {
                (Some(current), Some(expected))
                    if current.generation() != expected.generation() =>
                {
                    Ok(current.clone())
                }
                (Some(current), _) => {
                    Box::pin(oauth::renew(
                        &authentication.service,
                        current,
                        &authentication.config,
                        Some(&challenge),
                    ))
                    .await
                }
                (None, _) => {
                    Box::pin(oauth::prepare_authorization(
                        &authentication.service,
                        &authentication.name,
                        &authentication.config,
                        &challenge,
                        None,
                    ))
                    .await
                    .map_err(|_| {
                        StreamableHttpError::UnexpectedServerResponse(
                            "MCP OAuth authorization preparation failed".into(),
                        )
                    })?;
                    prepared = true;
                    Err(oauth::Error::NeedsAuth)
                }
            };
            match renewed {
                Ok(info) => authentication.current = Some(info),
                Err(oauth::Error::NeedsAuth) => {
                    if !prepared {
                        let current = authentication.lookup().await?;
                        let _revoked = current
                            .is_none()
                            .then(|| authentication.revoked.clone().drop_guard());
                        Box::pin(oauth::prepare_authorization(
                            &authentication.service,
                            &authentication.name,
                            &authentication.config,
                            &challenge,
                            current.as_ref(),
                        ))
                        .await
                        .map_err(|_| {
                            StreamableHttpError::UnexpectedServerResponse(
                                "MCP OAuth authorization preparation failed".into(),
                            )
                        })?;
                    }
                    return Err(StreamableHttpError::AuthRequired {
                        www_authenticate_header: challenge,
                    });
                }
                Err(oauth::Error::Storage) => {
                    return Err(StreamableHttpError::CredentialStore(
                        "MCP credential storage failed".into(),
                    ));
                }
                Err(_) => {
                    return Err(StreamableHttpError::UnexpectedServerResponse(
                        "MCP OAuth authentication failed".into(),
                    ));
                }
            }
            if !upscoping {
                completed_auth = true;
            }
            expected = authentication.current.clone();
            token = access(authentication.current.as_ref())?;
            drop(authentication);
        }
    }
}

fn access(info: Option<&Info>) -> Result<Option<String>, StreamableHttpError> {
    info.map(|info| {
        let credential::Value::OAuth(value) = info.secret().domain().map_err(|_| {
            StreamableHttpError::UnexpectedServerResponse("Invalid MCP credential".into())
        })?
        else {
            return Err(StreamableHttpError::UnexpectedServerResponse(
                "Invalid MCP credential".into(),
            ));
        };
        value.access.to_utf8().map_err(|_| {
            StreamableHttpError::UnexpectedServerResponse("Invalid MCP credential".into())
        })
    })
    .transpose()
}

fn headers(
    mut headers: HashMap<HeaderName, HeaderValue>,
    token: &Option<String>,
) -> HashMap<HeaderName, HeaderValue> {
    if token.is_some() {
        headers.remove(&AUTHORIZATION);
    }
    headers
}

impl StreamableHttpClient for Http {
    async fn post_message_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        auth: Option<String>,
        custom: HashMap<HeaderName, HeaderValue>,
        max: usize,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError> {
        if super::transport::app_read(&message) {
            return self
                .call(auth, |token| {
                    let custom = headers(custom.clone(), &token);
                    let (uri, message, session) = (&uri, &message, session.as_deref());
                    async move {
                        Box::pin(self.post_app(uri, message, session, token.as_deref(), custom))
                            .await
                    }
                })
                .await;
        }
        self.call(auth, |token| {
            let custom = headers(custom.clone(), &token);
            let (uri, message, session) = (&uri, &message, session.as_deref());
            async move {
                Box::pin(raw_post_message(
                    &self.client,
                    uri,
                    message,
                    session,
                    token.as_deref(),
                    custom,
                    max,
                ))
                .await
            }
        })
        .await
    }

    async fn get_stream_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        session: Option<Arc<str>>,
        last: Option<String>,
        auth: Option<String>,
        custom: HashMap<HeaderName, HeaderValue>,
        max: usize,
    ) -> Result<SseStream, StreamableHttpError> {
        self.call(auth, |token| {
            let custom = headers(custom.clone(), &token);
            let (uri, session, last) = (&uri, session.as_deref(), last.as_deref());
            async move {
                Box::pin(raw_get_stream(
                    &self.client,
                    uri,
                    session,
                    last,
                    token.as_deref(),
                    custom,
                    max,
                ))
                .await
            }
        })
        .await
    }

    async fn delete_session(
        &self,
        uri: Arc<str>,
        session: Arc<str>,
        auth: Option<String>,
        custom: HashMap<HeaderName, HeaderValue>,
    ) -> Result<(), StreamableHttpError> {
        self.call(auth, |token| {
            let custom = headers(custom.clone(), &token);
            let (uri, session) = (&uri, session.as_ref());
            async move {
                raw_delete_session(&self.client, uri, session, token.as_deref(), custom).await
            }
        })
        .await
    }
}
