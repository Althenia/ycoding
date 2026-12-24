use super::{Future, types::*};
use crate::exec::TaskHandle;
use futures_channel::oneshot;
use see::sync as watch;
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

#[cfg(unix)]
use compio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
};

pub const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
pub const API_VERSION: u64 = 1;

pub trait Launcher: Send + Sync {
    fn launch<'a>(
        &'a self,
        application: &'a Path,
        request: &'a Path,
        response: Option<&'a Path>,
    ) -> Future<'a, Result<(), NativeError>>;
}
pub(crate) async fn run_status_with_timeout(
    program: &'static str,
    args: Vec<std::ffi::OsString>,
    timeout: Duration,
) -> bool {
    crate::exec::spawn_local(async move {
        let mut command = compio::process::Command::new(program);
        command.args(args);
        let _ = command.stdin(std::process::Stdio::null());
        let _ = command.stdout(std::process::Stdio::null());
        let _ = command.stderr(std::process::Stdio::null());
        let Ok(child) = command.spawn() else {
            return false;
        };
        #[cfg(unix)]
        struct KillOnDrop(Option<u32>);
        #[cfg(unix)]
        impl Drop for KillOnDrop {
            fn drop(&mut self) {
                if let Some(pid) = self.0.take() {
                    unsafe {
                        libc::kill(pid as i32, libc::SIGKILL);
                    }
                }
            }
        }
        #[cfg(unix)]
        let mut guard = KillOnDrop(Some(child.id()));
        let result = crate::exec::timeout(timeout, child.wait()).await;
        #[cfg(unix)]
        if result.is_ok() {
            guard.0 = None;
        }
        matches!(result, Ok(Ok(status)) if status.success())
    })
    .await
    .unwrap_or(false)
}

pub struct LaunchServices;
impl Launcher for LaunchServices {
    fn launch<'a>(
        &'a self,
        application: &'a Path,
        request: &'a Path,
        response: Option<&'a Path>,
    ) -> Future<'a, Result<(), NativeError>> {
        Box::pin(async move {
            use super::super::interaction::macos::{BUNDLE_ID, EXECUTABLE, SIGNING_SHA1};
            use std::ffi::OsString;

            let failure =
                |message| NativeError::new(Code::NativeFailure, message, Outcome::NotStarted);
            let executable = application.join("Contents/MacOS").join(EXECUTABLE);
            match crate::exec::fs::metadata(executable).await {
                Ok(metadata) if metadata.is_file() => {}
                Ok(_) => return Err(failure("Native computer helper executable is not a file")),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) =>
                {
                    return Err(NativeError::new(
                        Code::HelperUnavailable,
                        "The installed YCoding Interaction helper is missing",
                        Outcome::NotStarted,
                    ));
                }
                Err(_) => {
                    return Err(failure(
                        "Cannot read the installed YCoding Interaction helper",
                    ));
                }
            }
            let requirement =
                format!("=identifier \"{BUNDLE_ID}\" and certificate leaf = H\"{SIGNING_SHA1}\"");
            let verify_args = vec![
                OsString::from("--verify"),
                OsString::from("--strict"),
                OsString::from("-R"),
                OsString::from(requirement),
                application.as_os_str().to_owned(),
            ];
            if !run_status_with_timeout("/usr/bin/codesign", verify_args, Duration::from_secs(5))
                .await
            {
                return Err(failure(
                    "Native computer helper signature verification failed",
                ));
            }
            let open_args = launch_open_args(application, request, response);
            if run_status_with_timeout("/usr/bin/open", open_args, Duration::from_secs(10)).await {
                return Ok(());
            }
            Err(failure("Native computer helper launch failed"))
        })
    }
}

fn launch_open_args(
    application: &Path,
    request: &Path,
    response: Option<&Path>,
) -> Vec<std::ffi::OsString> {
    use std::ffi::OsString;
    let mut open_args = vec![
        OsString::from("-n"),
        OsString::from("-g"),
        OsString::from("-j"),
        OsString::from("-a"),
        application.as_os_str().to_owned(),
        OsString::from("--args"),
        OsString::from("--computer-control"),
        request.as_os_str().to_owned(),
    ];
    if let Some(response) = response {
        open_args.push(response.as_os_str().to_owned());
    }
    open_args
}

enum ServiceCommand {
    Invoke {
        launcher: Arc<dyn Launcher>,
        application: PathBuf,
        request: Box<Request>,
        signal: watch::Receiver<bool>,
        timeout: Duration,
        reply: oneshot::Sender<Result<Success, NativeError>>,
    },
    Stop(oneshot::Sender<()>),
}

struct ServiceActor {
    sender: async_channel::Sender<ServiceCommand>,
    task: TaskHandle<()>,
}

pub struct NativeClient {
    platform: String,
    application: PathBuf,
    launcher: Arc<dyn Launcher>,
    timeout: Duration,
    tasks: Mutex<Vec<TaskHandle<()>>>,
    actor: Mutex<Option<ServiceActor>>,
}
impl NativeClient {
    pub fn new(
        platform: impl Into<String>,
        application: PathBuf,
        launcher: Arc<dyn Launcher>,
        timeout: Duration,
    ) -> Self {
        Self {
            platform: platform.into(),
            application,
            launcher,
            timeout,
            tasks: Mutex::new(Vec::new()),
            actor: Mutex::new(None),
        }
    }
    fn service_sender(&self) -> async_channel::Sender<ServiceCommand> {
        let mut actor = self.actor.lock().unwrap_or_else(|e| e.into_inner());
        actor
            .get_or_insert_with(|| {
                let (sender, receiver) = async_channel::unbounded();
                let receiver = crate::exec::Drained::new(receiver);
                let task = crate::exec::spawn_local(async move {
                    let mut service = Service::default();
                    while let Ok(command) = receiver.recv().await {
                        match command {
                            ServiceCommand::Invoke {
                                launcher,
                                application,
                                request,
                                signal,
                                timeout,
                                reply,
                            } => {
                                let result = service
                                    .invoke(
                                        launcher.as_ref(),
                                        &application,
                                        *request,
                                        signal,
                                        timeout,
                                    )
                                    .await;
                                let _ = reply.send(result);
                            }
                            ServiceCommand::Stop(reply) => {
                                service.stop().await;
                                let _ = reply.send(());
                                return;
                            }
                        }
                    }
                    service.stop().await;
                });
                ServiceActor { sender, task }
            })
            .sender
            .clone()
    }
    pub async fn invoke(&self, request: Request) -> Result<Success, NativeError> {
        let (_, signal) = watch::channel(false);
        self.invoke_with_signal(request, signal).await
    }
    pub(crate) async fn invoke_with_signal(
        &self,
        request: Request,
        signal: watch::Receiver<bool>,
    ) -> Result<Success, NativeError> {
        if self.platform != "darwin" {
            return Err(NativeError::new(
                Code::UnsupportedPlatform,
                format!("Native computer use has no provider for {}", self.platform),
                Outcome::NotStarted,
            ));
        }
        let launcher = self.launcher.clone();
        let application = self.application.clone();
        let timeout = self.timeout;
        let (sender, receiver) = oneshot::channel();
        let task = if request.operation == Operation::DisplayHold {
            crate::exec::spawn(async move {
                let result = handoff(launcher.as_ref(), &application, request, timeout).await;
                let _ = sender.send(result);
            })
        } else {
            let service = self.service_sender();
            crate::exec::spawn(async move {
                let (reply_tx, reply_rx) = oneshot::channel();
                let result = if service
                    .send(ServiceCommand::Invoke {
                        launcher,
                        application,
                        request: Box::new(request),
                        signal,
                        timeout,
                        reply: reply_tx,
                    })
                    .await
                    .is_ok()
                {
                    reply_rx.await.unwrap_or_else(|_| {
                        Err(NativeError::new(
                            Code::UnknownOutcome,
                            "Native helper settlement task failed",
                            Outcome::Unknown,
                        ))
                    })
                } else {
                    Err(NativeError::new(
                        Code::UnknownOutcome,
                        "Native helper settlement task failed",
                        Outcome::Unknown,
                    ))
                };
                let _ = sender.send(result);
            })
        };
        self.tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(task);
        receiver.await.map_err(|_| {
            NativeError::new(
                Code::UnknownOutcome,
                "Native helper settlement task failed",
                Outcome::Unknown,
            )
        })?
    }
    pub async fn shutdown(&self) -> Result<(), NativeError> {
        let tasks = std::mem::take(&mut *self.tasks.lock().unwrap_or_else(|e| e.into_inner()));
        for task in tasks {
            task.await.map_err(|_| {
                NativeError::new(
                    Code::UnknownOutcome,
                    "Native helper settlement task failed",
                    Outcome::Unknown,
                )
            })?;
        }
        let actor = self.actor.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(actor) = actor {
            let (reply_tx, reply_rx) = oneshot::channel();
            let _ = actor.sender.send(ServiceCommand::Stop(reply_tx)).await;
            let _ = reply_rx.await;
            let _ = actor.task.await;
        }
        Ok(())
    }
}

#[derive(Default)]
struct Service {
    directory: Option<Directory>,
    #[cfg(unix)]
    socket: Option<UnixStream>,
    next_id: u64,
}

#[cfg(unix)]
enum ExchangeError {
    Transport,
    Invalid,
}

impl Service {
    async fn stop(&mut self) {
        #[cfg(unix)]
        if self.socket.is_some() {
            let _ = self
                .exchange("shutdown", serde_json::json!({}), Duration::from_secs(1))
                .await;
            self.socket = None;
        }
        self.directory = None;
    }

    #[cfg(unix)]
    async fn terminate(&mut self) {
        self.socket = None;
        if let Some(directory) = &self.directory
            && let Ok(pid) = crate::exec::fs::read_to_string(directory.0.join("pid")).await
            && let Ok(pid) = pid.trim().parse::<i32>()
            && pid > 0
        {
            let mut command = compio::process::Command::new("/bin/kill");
            command.args(["-TERM", &pid.to_string()]);
            let _ = command.stdin(std::process::Stdio::null());
            let _ = command.stdout(std::process::Stdio::null());
            let _ = command.stderr(std::process::Stdio::null());
            let _ = command.status().await;
        }
        self.directory = None;
    }

    #[cfg(unix)]
    async fn ready(
        &mut self,
        launcher: &dyn Launcher,
        application: &Path,
    ) -> Result<(), NativeError> {
        if self.socket.is_some() {
            return Ok(());
        }
        let launch_failed = || {
            NativeError::new(
                Code::NativeFailure,
                "Native computer helper did not start its service",
                Outcome::NotStarted,
            )
        };
        if self.directory.is_none() {
            self.directory = Some(private_directory().map_err(|_| launch_failed())?);
        }
        let path = self
            .directory
            .as_ref()
            .ok_or_else(launch_failed)?
            .0
            .join("computer-use.sock");
        let existing = UnixStream::connect(&path).await;
        let socket = match existing {
            Ok(socket) => socket,
            Err(_) => {
                self.terminate().await;
                self.directory = Some(private_directory().map_err(|_| launch_failed())?);
                let directory = &self.directory.as_ref().ok_or_else(launch_failed)?.0;
                let handoff = directory.join("service.json");
                private_write(&handoff, &serde_json::json!({"action":"service","controlDirectory":directory,"ownerPID":std::process::id()}).to_string()).map_err(|_| launch_failed())?;
                launcher.launch(application, &handoff, None).await?;
                let path = directory.join("computer-use.sock");
                crate::exec::timeout(Duration::from_secs(5), async {
                    loop {
                        if let Ok(socket) = UnixStream::connect(&path).await {
                            return socket;
                        }
                        crate::exec::sleep(Duration::from_millis(100)).await;
                    }
                })
                .await
                .map_err(|_| launch_failed())?
            }
        };
        self.socket = Some(socket);
        self.next_id = 0;
        let ping = self
            .exchange(
                "ping",
                serde_json::json!({"clientApiVersion":API_VERSION}),
                Duration::from_secs(1),
            )
            .await;
        if matches!(ping, Ok(ref value) if value.get("serverApiVersion").and_then(Value::as_u64) == Some(API_VERSION))
        {
            return Ok(());
        }
        self.terminate().await;
        Err(match ping {
            Err(ExchangeError::Transport) => launch_failed(),
            _ => NativeError::new(
                Code::InvalidResponse,
                "Invalid native computer helper handshake",
                Outcome::NotStarted,
            ),
        })
    }

    #[cfg(unix)]
    async fn exchange(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, ExchangeError> {
        self.next_id += 1;
        let id = self.next_id;
        let bytes = serde_json::json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
            .to_string()
            .into_bytes();
        if bytes.len() > MAX_FRAME_BYTES {
            self.socket = None;
            return Err(ExchangeError::Transport);
        }
        let socket = self.socket.as_mut().ok_or(ExchangeError::Transport)?;
        let result = crate::exec::timeout(timeout, async {
            socket
                .write_all((bytes.len() as u32).to_le_bytes().to_vec())
                .await
                .0
                .map_err(|_| ExchangeError::Transport)?;
            socket
                .write_all(bytes)
                .await
                .0
                .map_err(|_| ExchangeError::Transport)?;
            let length = socket
                .read_u32_le()
                .await
                .map_err(|_| ExchangeError::Transport)? as usize;
            if length == 0 || length > MAX_FRAME_BYTES {
                return Err(ExchangeError::Invalid);
            }
            let compio::BufResult(res, bytes) = socket.read_exact(Vec::with_capacity(length)).await;
            res.map_err(|_| ExchangeError::Transport)?;
            let response: Value =
                serde_json::from_slice(&bytes).map_err(|_| ExchangeError::Invalid)?;
            if response.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
                || response.get("id").and_then(Value::as_u64) != Some(id)
            {
                return Err(ExchangeError::Invalid);
            }
            if let Some(error) = response.get("error") {
                if error.get("message").and_then(Value::as_str).is_none() {
                    return Err(ExchangeError::Invalid);
                }
                return Ok(response);
            }
            if response.get("result").is_none() {
                return Err(ExchangeError::Invalid);
            }
            Ok(response)
        })
        .await;
        if result.is_err() {
            self.socket = None;
            self.terminate().await;
            return Err(ExchangeError::Transport);
        }
        let result = result.map_err(|_| ExchangeError::Transport)?;
        if result.is_err() {
            self.socket = None;
        }
        let response = result?;
        if response.get("error").is_some() {
            return Err(ExchangeError::Invalid);
        }
        response
            .get("result")
            .cloned()
            .ok_or(ExchangeError::Invalid)
    }

    async fn invoke(
        &mut self,
        launcher: &dyn Launcher,
        application: &Path,
        request: Request,
        signal: watch::Receiver<bool>,
        timeout: Duration,
    ) -> Result<Success, NativeError> {
        #[cfg(unix)]
        {
            if *signal.borrow() {
                return Err(settlement_failure(request.operation));
            }
            self.ready(launcher, application).await.map_err(|error| {
                if request.operation.mutating() && error.code == Code::InvalidResponse {
                    settlement_failure(request.operation)
                } else {
                    error
                }
            })?;
            let deadline = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| settlement_failure(request.operation))?
                .as_millis()
                + timeout.as_millis();
            let value = self.exchange("request", serde_json::json!({"deadlineUnixMilliseconds":deadline as u64,"request":request.encode()}), timeout).await.map_err(|error| match error {
                ExchangeError::Invalid if !request.operation.mutating() => invalid_read_response(),
                _ => settlement_failure(request.operation),
            })?;
            decode_response(&value.to_string(), request.operation).map_err(|error| {
                if error.code == Code::InvalidResponse
                    && error.message == "Native computer helper returned invalid output"
                {
                    if request.operation.mutating() {
                        settlement_failure(request.operation)
                    } else {
                        invalid_read_response()
                    }
                } else {
                    error
                }
            })
        }
        #[cfg(not(unix))]
        {
            let _ = (launcher, application, signal, timeout);
            Err(settlement_failure(request.operation))
        }
    }
}

#[cfg(unix)]
fn invalid_read_response() -> NativeError {
    NativeError::new(
        Code::InvalidResponse,
        "Native computer helper returned invalid output",
        Outcome::NotStarted,
    )
}

fn settlement_failure(operation: Operation) -> NativeError {
    NativeError::new(
        if operation.mutating() {
            Code::UnknownOutcome
        } else {
            Code::HelperUnavailable
        },
        if operation.mutating() {
            "Native helper settlement is unknown; inspect the target before any further mutation"
        } else {
            "Native computer helper did not settle the request"
        },
        if operation.mutating() {
            Outcome::Unknown
        } else {
            Outcome::NotStarted
        },
    )
}

fn private_directory() -> std::io::Result<Directory> {
    let suffix = super::super::random::<6>()?
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let directory = std::env::temp_dir().join(format!("ycoding-computer-{suffix}"));
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&directory)?;
    Ok(Directory(directory))
}

fn private_write(path: &Path, value: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(value.as_bytes())
}

struct Directory(PathBuf);
impl Drop for Directory {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            eprintln!("Native helper handoff cleanup failed: {error}");
        }
    }
}

async fn handoff(
    launcher: &dyn Launcher,
    application: &Path,
    request: Request,
    timeout: Duration,
) -> Result<Success, NativeError> {
    let failure = || {
        NativeError::new(
            Code::BackgroundUnavailable,
            "Agent display helper is unavailable",
            Outcome::NotStarted,
        )
    };
    let directory = private_directory().map_err(|_| failure())?;
    let request_path = directory.0.join("request.json");
    let response_path = directory.0.join("response.json");
    private_write(&request_path, &request.encode().to_string()).map_err(|_| failure())?;
    let (changes, events) = async_channel::bounded(16);
    let mut watcher =
        notify::recommended_watcher(move |event: Result<notify::Event, notify::Error>| {
            let _ = changes.try_send(event);
        })
        .map_err(|_| failure())?;
    notify::Watcher::watch(
        &mut watcher,
        &directory.0,
        notify::RecursiveMode::NonRecursive,
    )
    .map_err(|_| failure())?;
    launcher
        .launch(application, &request_path, Some(&response_path))
        .await
        .map_err(|_| failure())?;
    let read = async {
        loop {
            let path = response_path.clone();
            let opened = crate::exec::spawn_blocking(move || {
                use std::io::Read;
                let file = std::fs::File::open(&path)?;
                let mut bytes = Vec::new();
                file.take((MAX_RESPONSE_BYTES + 1) as u64)
                    .read_to_end(&mut bytes)?;
                std::io::Result::Ok(bytes)
            })
            .await
            .map_err(|_| failure())?;
            match opened {
                Ok(bytes) => {
                    if bytes.len() > MAX_RESPONSE_BYTES {
                        return Err(failure());
                    }
                    return Ok(String::from_utf8_lossy(&bytes).into_owned());
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(failure()),
            }
            match events.recv().await {
                Ok(Ok(_)) => {}
                _ => return Err(failure()),
            }
        }
    };
    let output = crate::exec::timeout(timeout, read)
        .await
        .map_err(|_| failure())??;
    decode_response(&output, request.operation).map_err(|error| {
        if error.code == Code::InvalidResponse
            && error.message == "Native computer helper returned invalid output"
        {
            failure()
        } else if error.code == Code::InvalidResponse
            && error.message == "Native computer helper returned a mismatched action"
        {
            NativeError::new(
                Code::InvalidResponse,
                "Agent display helper returned a mismatched action",
                Outcome::Unknown,
            )
        } else {
            error
        }
    })
}

pub fn decode_response(output: &str, expected: Operation) -> Result<Success, NativeError> {
    let invalid = || {
        NativeError::new(
            Code::InvalidResponse,
            "Native computer helper returned invalid output",
            Outcome::Unknown,
        )
    };
    let value: Value = serde_json::from_str(output).map_err(|_| invalid())?;
    let object = value.as_object().ok_or_else(invalid)?;
    match object.get("status").and_then(Value::as_str) {
        Some("error") => {
            let code = object
                .get("code")
                .and_then(Value::as_str)
                .and_then(Code::parse)
                .ok_or_else(invalid)?;
            let message = object
                .get("message")
                .and_then(Value::as_str)
                .ok_or_else(invalid)?
                .into();
            let outcome = match object.get("outcome") {
                None => None,
                Some(Value::String(value)) if value == "not_started" => Some(Outcome::NotStarted),
                Some(Value::String(value)) if value == "unknown" => Some(Outcome::Unknown),
                _ => return Err(invalid()),
            };
            Err(NativeError {
                code,
                message,
                outcome,
            })
        }
        Some("ok") => {
            let action = object
                .get("action")
                .and_then(Value::as_str)
                .and_then(Operation::parse)
                .ok_or_else(invalid)?;
            let revision = object
                .get("revision")
                .and_then(Value::as_str)
                .ok_or_else(invalid)?
                .into();
            validate_success(&value).map_err(|_| invalid())?;
            if action != expected {
                return Err(NativeError::new(
                    Code::InvalidResponse,
                    "Native computer helper returned a mismatched action",
                    Outcome::Unknown,
                ));
            }
            Ok(Success {
                action,
                revision,
                detail: value,
            })
        }
        _ => Err(invalid()),
    }
}

pub fn diff_elements(before: Option<&[Value]>, after: &[Value]) -> String {
    fn path(element: &Value) -> Vec<i64> {
        element["path"]
            .as_array()
            .map(|items| items.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default()
    }
    fn render(sign: &str, element: &Value) -> String {
        let label = serde_json::to_string(element["label"].as_str().unwrap_or("")).unwrap();
        let value = match element.get("value") {
            Some(Value::String(value)) => {
                format!(" value={}", serde_json::to_string(value).unwrap())
            }
            _ => String::new(),
        };
        format!(
            "{sign} [{}] {} {label}{value}{}{}",
            path(element)
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(","),
            element["role"].as_str().unwrap_or(""),
            if element["enabled"].as_bool() == Some(true) {
                ""
            } else {
                " (disabled)"
            },
            if element["focused"].as_bool() == Some(true) {
                " (focused)"
            } else {
                ""
            }
        )
    }
    let mut prior: Vec<(String, &Value)> = before
        .unwrap_or(&[])
        .iter()
        .map(|element| {
            (
                path(element)
                    .iter()
                    .map(i64::to_string)
                    .collect::<Vec<_>>()
                    .join("/"),
                element,
            )
        })
        .collect();
    let mut lines = Vec::new();
    for element in after {
        let key = path(element)
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join("/");
        match prior.iter().position(|(existing, _)| *existing == key) {
            None => lines.push(render("+", element)),
            Some(index) => {
                let previous = prior.remove(index).1;
                if previous["role"] != element["role"]
                    || previous["label"] != element["label"]
                    || previous.get("value") != element.get("value")
                    || previous["enabled"] != element["enabled"]
                    || previous["focused"] != element["focused"]
                {
                    lines.push(render("~", element));
                }
            }
        }
    }
    for (_, element) in prior {
        lines.push(render("-", element));
    }
    lines.join("\n")
}

fn validate_success(value: &Value) -> Result<(), ()> {
    let o = value.as_object().ok_or(())?;
    for name in ["accessible", "exited", "truncated"] {
        if o.get(name).is_some_and(|v| !v.is_boolean()) {
            return Err(());
        }
    }
    for name in ["image", "value"] {
        if o.get(name).is_some_and(|v| !v.is_string()) {
            return Err(());
        }
    }
    for name in ["width", "height", "scale"] {
        if o.get(name).is_some_and(|v| !v.is_number()) {
            return Err(());
        }
    }
    for name in ["pid", "tabIndex"] {
        if o.get(name).is_some_and(|v| !v.is_i64() && !v.is_u64()) {
            return Err(());
        }
    }
    if o.get("effect").is_some_and(|v| {
        !v.as_str()
            .is_some_and(|s| matches!(s, "changed" | "unchanged" | "unverified"))
    }) {
        return Err(());
    }
    if let Some(elements) = o.get("elements") {
        for element in elements.as_array().ok_or(())? {
            for name in ["role", "label"] {
                if !element.get(name).is_some_and(Value::is_string) {
                    return Err(());
                }
            }
            for name in ["enabled", "focused"] {
                if !element.get(name).is_some_and(Value::is_boolean) {
                    return Err(());
                }
            }
            if element.get("value").is_some_and(|v| !v.is_string()) {
                return Err(());
            }
            let frame = element.get("frame").and_then(Value::as_array).ok_or(())?;
            if frame.len() != 4 || !frame.iter().all(Value::is_number) {
                return Err(());
            }
            if !element
                .get("path")
                .and_then(Value::as_array)
                .is_some_and(|v| v.iter().all(|n| n.is_i64() || n.is_u64()))
            {
                return Err(());
            }
            if !element
                .get("actions")
                .and_then(Value::as_array)
                .is_some_and(|v| {
                    v.iter().all(|n| {
                        n.as_str().is_some_and(|s| {
                            matches!(
                                s,
                                "press" | "confirm" | "increment" | "decrement" | "show_menu"
                            )
                        })
                    })
                })
            {
                return Err(());
            }
        }
    }
    if let Some(windows) = o.get("windows") {
        validate_windows(windows)?;
    }
    if let Some(apps) = o.get("apps") {
        for app in apps.as_array().ok_or(())? {
            for name in ["bundle_id", "name"] {
                if !app.get(name).is_some_and(Value::is_string) {
                    return Err(());
                }
            }
            if !app.get("pid").is_some_and(|v| v.is_i64() || v.is_u64()) {
                return Err(());
            }
            for name in ["is_active", "is_hidden"] {
                if !app.get(name).is_some_and(Value::is_boolean) {
                    return Err(());
                }
            }
            validate_windows(app.get("windows").ok_or(())?)?;
        }
    }
    if let Some(windows) = o.get("browserWindows") {
        for window in windows.as_array().ok_or(())? {
            for name in ["window_id", "revision"] {
                if !window.get(name).is_some_and(Value::is_string) {
                    return Err(());
                }
            }
            if !window
                .get("index")
                .is_some_and(|v| v.is_i64() || v.is_u64())
            {
                return Err(());
            }
            for tab in window.get("tabs").and_then(Value::as_array).ok_or(())? {
                for name in ["title", "url"] {
                    if !tab.get(name).is_some_and(Value::is_string) {
                        return Err(());
                    }
                }
                if !tab.get("index").is_some_and(|v| v.is_i64() || v.is_u64())
                    || !tab.get("active").is_some_and(Value::is_boolean)
                {
                    return Err(());
                }
            }
        }
    }
    for name in ["display", "originalFrame"] {
        if let Some(frame) = o.get(name) {
            validate_frame(frame)?;
            if name == "display" && !frame.get("id").is_some_and(|v| v.is_i64() || v.is_u64()) {
                return Err(());
            }
        }
    }
    Ok(())
}
fn validate_frame(frame: &Value) -> Result<(), ()> {
    if ["x", "y", "width", "height"]
        .into_iter()
        .all(|name| frame.get(name).is_some_and(Value::is_number))
    {
        return Ok(());
    }
    Err(())
}
fn validate_windows(windows: &Value) -> Result<(), ()> {
    for window in windows.as_array().ok_or(())? {
        if !window
            .get("window_id")
            .is_some_and(|v| v.is_i64() || v.is_u64())
            || !window.get("title").is_some_and(Value::is_string)
            || !window.get("on_screen").is_some_and(Value::is_boolean)
            || !window
                .get("placement")
                .and_then(Value::as_str)
                .is_some_and(|s| {
                    matches!(
                        s,
                        "current_space" | "other_space" | "full_screen" | "unplaced" | "unknown"
                    )
                })
        {
            return Err(());
        }
        validate_frame(window.get("bounds").ok_or(())?)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn launch_services_starts_computer_control_hidden_and_non_activating() {
        let app = Path::new("/Applications/YCoding Interaction.app");
        let request = Path::new("/tmp/service.json");
        let response = Path::new("/tmp/response.json");

        assert_eq!(
            launch_open_args(app, request, None),
            vec![
                OsString::from("-n"),
                OsString::from("-g"),
                OsString::from("-j"),
                OsString::from("-a"),
                OsString::from("/Applications/YCoding Interaction.app"),
                OsString::from("--args"),
                OsString::from("--computer-control"),
                OsString::from("/tmp/service.json"),
            ]
        );

        assert_eq!(
            launch_open_args(app, request, Some(response)),
            vec![
                OsString::from("-n"),
                OsString::from("-g"),
                OsString::from("-j"),
                OsString::from("-a"),
                OsString::from("/Applications/YCoding Interaction.app"),
                OsString::from("--args"),
                OsString::from("--computer-control"),
                OsString::from("/tmp/service.json"),
                OsString::from("/tmp/response.json"),
            ]
        );
    }
}
