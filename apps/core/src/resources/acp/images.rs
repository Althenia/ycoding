use super::client::{Client, Incoming, PromptResponse};
use crate::{
    exec,
    resources::{
        attachment_store::MAX_BYTES,
        staging::unix::{DIR, FLAGS, open_at},
    },
    tools::{
        builtin::antigravity::{self, acp},
        code_mode::Cancellation,
        context::{Context, policy::LeafPolicy},
    },
};
use agent_client_protocol::{JsonRpcMessage, schema::ProtocolVersion, v1::schema};
use futures_channel::oneshot;
use futures_util::FutureExt;
use openssl::base64::encode_block;
use serde_json::{Value, json};
use std::{
    ffi::CString,
    fs::{File, Metadata},
    io::{Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Component, Path, PathBuf},
    time::{Duration, SystemTime},
};
use ycoding_ai::{image, llm};

const HANDSHAKE: Duration = Duration::from_secs(30);
const PROMPT: Duration = Duration::from_secs(300);

pub(crate) struct Request {
    pub prompt: String,
    pub images: Vec<image::Input>,
    pub target: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Error {
    InvalidInput,
    Unavailable,
    Permission,
    Authentication,
    Subscription,
    Capability,
    Protocol,
    NativePermission,
    NativeExecution,
    Artifact,
    Quota,
    RateLimit,
    Refusal,
    Cancelled,
    Interrupted,
    Timeout,
    Cleanup,
}

impl Error {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::InvalidInput => "invalid_input",
            Self::Unavailable => "unavailable",
            Self::Permission => "permission",
            Self::Authentication => "authentication",
            Self::Subscription => "subscription",
            Self::Capability => "capability",
            Self::Protocol => "protocol",
            Self::NativePermission => "native_permission",
            Self::NativeExecution => "native_execution",
            Self::Artifact => "artifact",
            Self::Quota => "quota",
            Self::RateLimit => "rate_limit",
            Self::Refusal => "refusal",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
            Self::Timeout => "timeout",
            Self::Cleanup => "cleanup",
        }
    }

    fn rpc(error: agent_client_protocol::Error) -> Self {
        use agent_client_protocol::{
            ErrorCode, is_connection_terminated, is_incoming_transport_closed,
        };
        use ycoding_ai::provider_error::{Failure, Reason, classify};
        if is_incoming_transport_closed(&error) || is_connection_terminated(&error) {
            return Self::Interrupted;
        }
        match error.code {
            ErrorCode::AUTH_REQUIRED => return Self::Authentication,
            ErrorCode::REQUEST_CANCELLED => return Self::Cancelled,
            _ => {}
        }
        let data = error.data.unwrap_or_default();
        let mut message = error.message;
        if let Some(detail) = data["message"]
            .as_str()
            .or_else(|| data["error"]["message"].as_str())
        {
            message.push(' ');
            message.push_str(detail);
        }
        let lower = message.to_ascii_lowercase();
        let code = if lower.contains("quota exceeded")
            || lower.contains("insufficient quota")
            || lower.contains("credits exhausted")
        {
            Some("insufficient_quota".to_owned())
        } else {
            data["code"]
                .as_str()
                .or_else(|| data["error"]["code"].as_str())
                .map(str::to_owned)
        };
        let status = data["status"]
            .as_u64()
            .or_else(|| data["error"]["status"].as_u64())
            .and_then(|n| u16::try_from(n).ok());
        match classify(Failure {
            message,
            code,
            status,
            ..Default::default()
        })
        .reason
        {
            Reason::QuotaExceeded => Self::Quota,
            Reason::RateLimit => Self::RateLimit,
            Reason::Authentication => Self::Authentication,
            Reason::ContentPolicy => Self::Refusal,
            _ if status == Some(429) => Self::RateLimit,
            _ => Self::Protocol,
        }
    }
}

fn image_mime(bytes: &[u8]) -> Option<&'static str> {
    match crate::session::attachment_admission::detect(bytes) {
        mime @ ("image/png" | "image/jpeg" | "image/webp") => Some(mime),
        _ => None,
    }
}

impl Request {
    fn validate(&self) -> Result<(), Error> {
        let prompt = self.prompt.trim();
        if prompt.is_empty()
            || prompt.len() > 16 * 1024
            || prompt.contains('\0')
            || self.images.len() > 5
            || self.target.is_some_and(|index| index >= self.images.len())
        {
            return Err(Error::InvalidInput);
        }
        let mut remaining = MAX_BYTES * 2;
        for input in &self.images {
            let image::Input::Bytes { data, media_type } = input else {
                return Err(Error::InvalidInput);
            };
            if data.len() > MAX_BYTES
                || data.len() > remaining
                || image_mime(data).is_none_or(|mime| media_type.as_str() != Some(mime))
            {
                return Err(Error::InvalidInput);
            }
            remaining -= data.len();
        }
        Ok(())
    }

    fn blocks(self, arguments: &Value) -> Result<Vec<schema::ContentBlock>, Error> {
        let roles = match self.target {
            Some(index) => format!(
                "edit image {} (the target); other images are references in the supplied order. Produce one final image",
                index + 1
            ),
            None if self.images.is_empty() => "generate one final image".into(),
            None => "generate one final image from the references in the supplied order".into(),
        };
        let input_rule = if self.images.is_empty() {
            "Do not use other tools or subagents, access files, open links, use MCP or run commands."
        } else {
            "The image-generator must use only the listed image paths as native image inputs. Do not use other tools, subagents, file operations, links, MCP or commands."
        };
        let instruction = format!(
            "Use only the built-in image-generator subagent to {roles}. Call invoke_subagent once with the JSON arguments below verbatim. Copy Prompt exactly, without adding instructions or context. {input_rule} Return the final conversation artifact (file:/// URL), not a preview.\n{arguments}"
        );
        let mut blocks = vec![schema::ContentBlock::from(instruction)];
        for input in self.images {
            let image::Input::Bytes { data, media_type } = input else {
                return Err(Error::InvalidInput);
            };
            blocks.push(schema::ContentBlock::Image(schema::ImageContent::new(
                encode_block(&data),
                media_type.as_str().ok_or(Error::InvalidInput)?,
            )));
        }
        Ok(blocks)
    }
}

async fn current(context: &Context) -> Result<(), Error> {
    if !context.is_current().await || context.cancellation.is_cancelled() {
        return Err(Error::Cancelled);
    }
    Ok(())
}

pub(crate) async fn generate(
    source: &antigravity::CatalogSource,
    policy: &LeafPolicy,
    context: &Context,
    request: Request,
    on_dispatch: impl FnOnce() + Send + 'static,
) -> Result<image::Response, Error> {
    request.validate()?;
    current(context).await?;
    let key = crate::session::run_coordinator::session_key(&context.session_id);
    let source = source.clone();
    let policy = policy.clone();
    let mut owned = context.clone();
    owned.cancellation = Cancellation::default();
    let stop = owned.cancellation.clone();
    let caller = context.cancellation.clone();
    let (mut complete, result) = oneshot::channel();
    exec::try_spawn_pinned(&key, async move {
        let work = connect_and_run(&source, &policy, &owned, request, on_dispatch).fuse();
        futures_util::pin_mut!(work);
        let operation = futures_util::select_biased! {
            _ = complete.cancellation().fuse() => { stop.cancel(); work.await },
            _ = caller.cancelled().fuse() => { stop.cancel(); work.await },
            outcome = &mut work => outcome,
        };
        let _ = complete.send(operation);
    })
    .map_err(|_| Error::Unavailable)?
    .detach();
    let outcome = result.await.map_err(|_| Error::Interrupted)?;
    current(context).await?;
    outcome
}

async fn connect_and_run(
    source: &antigravity::CatalogSource,
    policy: &LeafPolicy,
    context: &Context,
    request: Request,
    on_dispatch: impl FnOnce(),
) -> Result<image::Response, Error> {
    current(context).await?;
    let (mut connection, cwd, home) = futures_util::select_biased! {
        _ = context.cancellation.cancelled().fuse() => return Err(Error::Cancelled),
        connection = acp::connect_images(source, policy, context).fuse() => connection.map_err(|error| match error {
            super::Error::Permission => Error::Permission,
            super::Error::Startup => Error::Unavailable,
            super::Error::Cleanup => Error::Cleanup,
            _ => Error::Protocol,
        })?,
    };
    let result = run_with_home(
        &mut connection.client,
        &cwd,
        &home,
        context,
        request,
        on_dispatch,
    )
    .await;
    let cleanup = connection.shutdown().await;
    current(context).await?;
    let response = result?;
    cleanup.map_err(|_| Error::Cleanup)?;
    Ok(response)
}

fn valid_session(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

async fn run_with_home(
    client: &mut Client,
    cwd: &Path,
    home: &Path,
    context: &Context,
    request: Request,
    on_dispatch: impl FnOnce(),
) -> Result<image::Response, Error> {
    request.validate()?;
    current(context).await?;
    let mut inputs = if request.images.is_empty() {
        None
    } else {
        let cwd = cwd.to_owned();
        Some(
            exec::spawn_blocking(move || Inputs::pin(cwd))
                .await
                .map_err(|_| Error::Interrupted)??,
        )
    };
    let negotiate = async {
        let initialized = client
            .initialize(schema::InitializeRequest::new(ProtocolVersion::V1))
            .await
            .map_err(Error::rpc)?;
        if initialized
            .agent_capabilities
            .session_capabilities
            .close
            .is_none()
            || (!request.images.is_empty() && !client.prompt_capabilities().image)
        {
            return Err(Error::Capability);
        }
        let opening = SystemTime::now();
        let opened = client
            .new_session(schema::NewSessionRequest::new(cwd))
            .await
            .map_err(Error::rpc)?;
        Ok((initialized, opened, opening))
    };
    let (initialized, opened, opening) = futures_util::select_biased! {
        _ = context.cancellation.cancelled().fuse() => return Err(Error::Cancelled),
        result = exec::timeout(HANDSHAKE, negotiate).fuse() => result.map_err(|_| Error::Timeout)??,
    };
    let session = &opened.session_id;
    if !valid_session(&session.0) {
        return Err(Error::Protocol);
    }
    let result = async {
        acp::validate_subscription(&initialized, &opened).map_err(|_| Error::Subscription)?;
        let id = session.clone();
        let home = home.to_owned();
        let connection = client.connection.clone();
        current(context).await?;
        let mut copies = inputs.take();
        let (preparation, staged) = exec::spawn_blocking(move || {
            let prepare = || {
                let brief = match copies.as_mut() {
                    Some(files) => files.stage(&request)?,
                    None => request.prompt.trim().to_owned(),
                };
                let capture = Capture::new(home, &id, opening, &brief)?;
                let request = schema::PromptRequest::new(id, request.blocks(&capture.expected)?)
                    .to_untyped_message()
                    .map_err(|_| Error::Protocol)?;
                Ok::<_, Error>((connection.prepare_request(request), capture))
            };
            (prepare(), copies)
        })
        .await
        .map_err(|_| Error::Interrupted)?;
        inputs = staged;
        let (prepared, capture) = preparation?;
        current(context).await?;
        while let Ok(event) = client.incoming.try_recv() {
            if let Incoming::Request(message, responder) = event {
                reject(message, *responder)?;
                return Err(Error::NativePermission);
            }
        }
        prompt(client, context, session, prepared, capture, on_dispatch).await
    }
    .await;
    let close = if client.is_closed()
        || client.connection.is_incoming_closed()
        || client.connection.termination().is_some()
    {
        Err(Error::Interrupted)
    } else {
        exec::timeout(Duration::from_secs(2), client.close_session(session))
            .await
            .map_err(|_| Error::Cleanup)
            .and_then(|result| result.map_err(|_| Error::Cleanup))
    };
    let cleanup = match inputs {
        Some(files) => exec::spawn_blocking(move || files.clear())
            .await
            .map_err(|_| Error::Cleanup)?,
        None => Ok(()),
    };
    current(context).await?;
    let response = result?;
    close?;
    cleanup?;
    Ok(response)
}

fn reject(
    message: agent_client_protocol::UntypedMessage,
    responder: agent_client_protocol::v1::Responder<Value>,
) -> Result<(), Error> {
    if message.method != "session/request_permission" {
        return responder
            .respond_with_error(agent_client_protocol::Error::method_not_found())
            .map_err(|_| Error::Interrupted);
    }
    let options = &message.params["options"];
    let reject = options.as_array().and_then(|options| {
        let id = options
            .iter()
            .find(|option| option["kind"] == "reject_once")?["optionId"]
            .as_str()
            .filter(|id| !id.is_empty())?;
        (options
            .iter()
            .filter(|option| option["optionId"] == id)
            .count()
            == 1)
            .then_some(id)
    });
    let response = match reject {
        Some(id) => json!({"outcome":{"outcome":"selected","optionId":id}}),
        None => json!({"outcome":{"outcome":"cancelled"}}),
    };
    responder.respond(response).map_err(|_| Error::Interrupted)
}

async fn prompt(
    client: &mut Client,
    context: &Context,
    session: &schema::SessionId,
    prepared: agent_client_protocol::v1::PreparedRequest<Value>,
    mut capture: Capture,
    on_dispatch: impl FnOnce(),
) -> Result<image::Response, Error> {
    let (sender, response) = oneshot::channel();
    let (release, settled) = oneshot::channel::<()>();
    let started = SystemTime::now();
    prepared
        .on_receiving_result(async move |result| {
            if sender.send(result).is_ok() {
                let _ = settled.await;
            }
            Ok(())
        })
        .map_err(|_| Error::Interrupted)?;
    on_dispatch();
    let mut response = response.fuse();
    let deadline = exec::sleep(PROMPT).fuse();
    futures_util::pin_mut!(deadline);
    let result = loop {
        futures_util::select_biased! {
            _ = context.cancellation.cancelled().fuse() => break Err(Error::Cancelled),
            _ = &mut deadline => break Err(Error::Timeout),
            reply = &mut response => break Ok(reply),
            event = client.incoming.recv().fuse() => {
                if let Err(error) = capture.incoming(event.ok_or(Error::Interrupted)?) {
                    break Err(error);
                }
            },
        }
    };
    let reply = match result {
        Ok(reply) => reply.map_err(|_| Error::Interrupted)?,
        Err(error) => {
            drop(release);
            let wait = response.map(|result| {
                let value =
                    result.map_err(|_| agent_client_protocol::Error::internal_error())??;
                Ok(serde_json::from_value::<PromptResponse>(value)?)
            });
            let _ = client.cancel_prompt(session, wait).await;
            return Err(error);
        }
    };
    while let Ok(event) = client.incoming.try_recv() {
        capture.incoming(event)?;
    }
    drop(release);
    let reply: PromptResponse =
        serde_json::from_value(reply.map_err(Error::rpc)?).map_err(|_| Error::Protocol)?;
    match reply.stop_reason {
        schema::StopReason::EndTurn => {}
        schema::StopReason::Refusal => return Err(Error::Refusal),
        schema::StopReason::Cancelled => return Err(Error::Cancelled),
        _ => return Err(Error::Interrupted),
    }
    current(context).await?;
    let image = exec::spawn_blocking(move || capture.finish(started))
        .await
        .map_err(|_| Error::Interrupted)??;
    Ok(image::Response {
        images: vec![image],
        usage: usage(&reply.usage),
        provider_metadata: None,
    })
}

struct Capture {
    session: schema::SessionId,
    expected: Value,
    call: Option<String>,
    completed: bool,
    text: String,
    directory: Directory,
    failure: Option<Error>,
}

impl Capture {
    fn new(
        home: PathBuf,
        session: &schema::SessionId,
        opening: SystemTime,
        brief: &str,
    ) -> Result<Self, Error> {
        let path = home
            .join(".gemini/antigravity-cli/brain")
            .join(session.0.as_ref());
        let directory = Directory::pin(home, path, opening)?;
        Ok(Self {
            session: session.clone(),
            expected: json!({"Prompt":brief, "Role":"Image Generator", "TypeName":"image-generator"}),
            call: None,
            completed: false,
            text: String::new(),
            directory,
            failure: None,
        })
    }

    fn incoming(&mut self, event: Incoming) -> Result<(), Error> {
        match event {
            Incoming::Request(message, responder) => {
                self.failure = Some(Error::NativePermission);
                reject(message, *responder)
            }
            Incoming::Notification(message) => {
                if message.method != "session/update"
                    || message.params["sessionId"].as_str() != Some(self.session.0.as_ref())
                    || self.failure.is_some()
                {
                    return Ok(());
                }
                let update = &message.params["update"];
                match update["sessionUpdate"].as_str() {
                    Some("tool_call" | "tool_call_update") => {
                        if let Err(error) = self.native(update) {
                            self.failure = Some(error);
                            if update["status"] == "in_progress" {
                                return Err(error);
                            }
                        }
                    }
                    Some("agent_message_chunk")
                        if self.completed && update["content"]["type"] == "text" =>
                    {
                        let text = update["content"]["text"].as_str().ok_or(Error::Protocol)?;
                        if self.text.len().saturating_add(text.len()) > 64 * 1024 {
                            self.failure = Some(Error::Artifact);
                        } else {
                            self.text.push_str(text);
                        }
                    }
                    _ => {}
                }
                Ok(())
            }
        }
    }

    fn native(&mut self, update: &Value) -> Result<(), Error> {
        let id = update["toolCallId"]
            .as_str()
            .filter(|id| !id.trim().is_empty() && id.len() <= 128 && !id.contains(char::is_control))
            .ok_or(Error::NativeExecution)?;
        if self.completed
            || update["name"] != "invoke_subagent"
            || update["args"] != self.expected
            || update["rawInput"] != self.expected
        {
            return Err(Error::NativeExecution);
        }
        match (
            self.call.as_deref(),
            update["sessionUpdate"].as_str(),
            update["status"].as_str(),
        ) {
            (None, Some("tool_call"), Some("in_progress")) if update["kind"] == "other" => {
                self.call = Some(id.to_owned());
            }
            (Some(active), Some("tool_call_update"), Some("completed")) if active == id => {
                self.completed = true;
            }
            _ => return Err(Error::NativeExecution),
        }
        Ok(())
    }

    fn finish(self, started: SystemTime) -> Result<image::Generated, Error> {
        if let Some(error) = self.failure {
            return Err(error);
        }
        if !self.completed {
            return Err(Error::NativeExecution);
        }
        self.directory.read(&self.text, started)
    }
}

struct Inputs {
    cwd: PathBuf,
    directory: File,
    files: Vec<(CString, File)>,
}

impl Inputs {
    fn pin(cwd: PathBuf) -> Result<Self, Error> {
        let directory = Directory::open(&cwd, &cwd)?;
        if stat(&directory)?.mode() & 0o077 != 0
            || cwd.to_str().is_none_or(|s| s.contains(char::is_control))
        {
            return Err(Error::Artifact);
        }
        Ok(Self {
            cwd,
            directory,
            files: Vec::new(),
        })
    }

    fn current(&self) -> Result<File, Error> {
        let live = Directory::open(&self.cwd, &self.cwd)?;
        if !same(&stat(&self.directory)?, &stat(&live)?) || stat(&live)?.mode() & 0o077 != 0 {
            return Err(Error::Artifact);
        }
        Ok(live)
    }

    fn stage(&mut self, request: &Request) -> Result<String, Error> {
        self.current()?;
        let mut inputs = Vec::with_capacity(request.images.len());
        for (index, image) in request.images.iter().enumerate() {
            let image::Input::Bytes { data, media_type } = image else {
                return Err(Error::InvalidInput);
            };
            let ext = match media_type.as_str() {
                Some("image/png") => "png",
                Some("image/jpeg") => "jpg",
                Some("image/webp") => "webp",
                _ => return Err(Error::InvalidInput),
            };
            let name = format!("ycoding-input-{}.{ext}", index + 1);
            let leaf = CString::new(name.as_str()).map_err(|_| Error::InvalidInput)?;
            let fd = unsafe {
                libc::openat(
                    self.directory.as_raw_fd(),
                    leaf.as_ptr(),
                    FLAGS | libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
                    0o600 as libc::c_uint,
                )
            };
            if fd < 0 {
                return Err(Error::Artifact);
            }
            let mut file = unsafe { File::from_raw_fd(fd) };
            let write = file.write_all(data);
            self.files.push((leaf, file));
            write.map_err(|_| Error::Artifact)?;
            let role = if request.target == Some(index) {
                "target"
            } else {
                "reference"
            };
            inputs.push(json!({"path": self.cwd.join(name), "role": role}));
        }
        let live = self.current()?;
        for (name, file) in &self.files {
            let entry = open_at(live.as_raw_fd(), name, FLAGS).map_err(|_| Error::Artifact)?;
            let meta = stat(&entry)?;
            if !same(&stat(file)?, &meta)
                || !meta.is_file()
                || !owned(&meta)
                || meta.nlink() != 1
                || meta.mode() & 0o077 != 0
            {
                return Err(Error::Artifact);
            }
        }
        Ok(format!(
            "{}\n\nUse only these local image inputs in order: {}",
            request.prompt.trim(),
            Value::Array(inputs)
        ))
    }

    fn clear(self) -> Result<(), Error> {
        let fd = self.directory.as_raw_fd();
        let mut result = Ok(());
        for (name, file) in self.files {
            let current = open_at(fd, &name, FLAGS).and_then(|f| f.metadata());
            if !matches!((file.metadata(), current), (Ok(a), Ok(b)) if same(&a, &b))
                || unsafe { libc::unlinkat(fd, name.as_ptr(), 0) } != 0
            {
                result = Err(Error::Cleanup);
            }
        }
        result
    }
}

struct Directory {
    home: PathBuf,
    path: PathBuf,
    dir: File,
}

impl Directory {
    fn open(home: &Path, path: &Path) -> Result<File, Error> {
        if !home.is_absolute() || home.parent().is_none() {
            return Err(Error::Artifact);
        }
        let mut dir = File::open("/").map_err(|_| Error::Artifact)?;
        let mut current = PathBuf::from("/");
        for part in path.components().skip(1) {
            let Component::Normal(name) = part else {
                return Err(Error::Artifact);
            };
            let name = CString::new(name.as_bytes()).map_err(|_| Error::Artifact)?;
            dir = open_at(dir.as_raw_fd(), &name, DIR).map_err(|_| Error::Artifact)?;
            current.push(part);
            if current.starts_with(home) && !owned(&stat(&dir)?) {
                return Err(Error::Artifact);
            }
        }
        Ok(dir)
    }

    fn pin(home: PathBuf, path: PathBuf, opening: SystemTime) -> Result<Self, Error> {
        let dir = Self::open(&home, &path)?;
        let created = stat(&dir)?.created().map_err(|_| Error::Artifact)?;
        if created < opening || created > SystemTime::now() {
            return Err(Error::Artifact);
        }
        Ok(Self { home, path, dir })
    }

    fn filename<'a>(&self, text: &'a str) -> Result<&'a str, Error> {
        let root = self.path.to_str().ok_or(Error::Artifact)?;
        let mut result = None;
        for token in text.split(|c: char| c.is_whitespace() || "()[]<>\"'`".contains(c)) {
            let path = token.strip_prefix("file://").unwrap_or(token);
            if !path.starts_with('/') {
                continue;
            }
            let name = path
                .strip_prefix(root)
                .and_then(|tail| tail.strip_prefix('/'))
                .ok_or(Error::Artifact)?;
            if name.is_empty()
                || name.len() > 255
                || name.starts_with('.')
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
                || result
                    .replace(name)
                    .is_some_and(|previous| previous != name)
            {
                return Err(Error::Artifact);
            }
        }
        result.ok_or(Error::Artifact)
    }

    fn read(&self, text: &str, started: SystemTime) -> Result<image::Generated, Error> {
        let name = self.filename(text)?;
        let mime = match name.rsplit_once('.').map(|(_, ext)| ext) {
            Some("png") => "image/png",
            Some("jpg" | "jpeg") => "image/jpeg",
            Some("webp") => "image/webp",
            _ => return Err(Error::Artifact),
        };
        let name = CString::new(name).map_err(|_| Error::Artifact)?;
        let file = open_at(self.dir.as_raw_fd(), &name, FLAGS).map_err(|_| Error::Artifact)?;
        let meta = stat(&file)?;
        let now = SystemTime::now();
        if !meta.is_file()
            || !owned(&meta)
            || meta.nlink() != 1
            || !(1..=MAX_BYTES as u64).contains(&meta.len())
            || !meta
                .created()
                .is_ok_and(|time| time >= started && time <= now)
            || !meta
                .modified()
                .is_ok_and(|time| time >= started && time <= now)
        {
            return Err(Error::Artifact);
        }
        let mut data = Vec::with_capacity(meta.len() as usize);
        (&file)
            .take(meta.len() + 1)
            .read_to_end(&mut data)
            .map_err(|_| Error::Artifact)?;
        let live = Self::open(&self.home, &self.path)?;
        let current = open_at(live.as_raw_fd(), &name, FLAGS).map_err(|_| Error::Artifact)?;
        let after = stat(&current)?;
        if !same(&stat(&self.dir)?, &stat(&live)?)
            || !same(&meta, &after)
            || !owned(&after)
            || after.nlink() != 1
            || meta.len() != after.len()
            || data.len() as u64 != meta.len()
            || (meta.ctime(), meta.ctime_nsec()) != (after.ctime(), after.ctime_nsec())
            || image_mime(&data) != Some(mime)
        {
            return Err(Error::Artifact);
        }
        Ok(image::Generated {
            media_type: mime.into(),
            data: image::Data::Bytes(data),
            provider_metadata: None,
        })
    }
}

fn stat(file: &File) -> Result<Metadata, Error> {
    file.metadata().map_err(|_| Error::Artifact)
}

fn same(a: &Metadata, b: &Metadata) -> bool {
    (a.dev(), a.ino()) == (b.dev(), b.ino())
}

fn owned(meta: &Metadata) -> bool {
    meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o022 == 0
}

fn usage(reported: &Value) -> Option<llm::Usage> {
    const MAX: u64 = (1 << 53) - 1;
    let count = |key: &str| {
        reported[key]
            .as_u64()
            .filter(|&n| n <= MAX)
            .map(|n| n as f64)
    };
    let uncached = count("inputTokens");
    let read = count("cachedReadTokens");
    let write = count("cachedWriteTokens");
    let output = count("outputTokens");
    let reasoning = count("thoughtTokens");
    let total = count("totalTokens");
    if [uncached, read, write, output, reasoning, total]
        .iter()
        .all(Option::is_none)
    {
        return None;
    }
    Some(llm::Usage {
        input_tokens: uncached
            .map(|n| n + read.unwrap_or_default() + write.unwrap_or_default())
            .filter(|&n| n <= MAX as f64),
        non_cached_input_tokens: uncached,
        cache_read_input_tokens: read,
        cache_write_input_tokens: write,
        output_tokens: output
            .map(|n| n + reasoning.unwrap_or_default())
            .filter(|&n| n <= MAX as f64),
        reasoning_tokens: reasoning,
        total_tokens: total,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests;
