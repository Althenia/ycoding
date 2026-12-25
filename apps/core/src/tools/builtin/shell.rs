use super::{
    filesystem::{Paths, object, optional_number, path_text, utf8},
    native::definition,
};
use crate::exec::MissedTickBehavior;
use crate::{
    job,
    platform::{self, filesystem},
    resources::config::Configuration,
    session::autonomy::ExecutionMode,
    tools::{
        context::{Context, Progress, policy::LeafPolicy},
        registry::{Failure, Tool, ToolFuture},
    },
};
use futures_channel::oneshot;
use futures_util::FutureExt;
use maitake_sync::WaitQueue;
use std::{
    collections::HashMap,
    future::Future,
    io,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex, Weak},
    task::Poll,
    time::Duration,
};
use ycoding_ai::llm::{ToolDefinition, ToolOutput};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, LosslessString, ObjectEncoder,
    llm::{ToolContent, ToolTextContent},
    schema::Finite,
    session_delivery::Delivery,
    session_id::SessionId,
    session_pending,
    shell::{CreateInput, Id, MAX_MEMORY_LIMIT_MB, Status},
};

pub const MAX_TIMEOUT_MS: u64 = 60 * 60 * 1000;
pub const DEFAULT_TIMEOUT_MS: u64 = 10 * 60 * 1000;
pub const AUTO_BACKGROUND: Duration = Duration::from_secs(5 * 60);
pub const MAX_CAPTURE_BYTES: usize = 1024 * 1024;

const BACKGROUND_STARTED: &str = "The command was moved to the background.";
const BACKGROUND_INSTRUCTION: &str = "You will be notified automatically when the command finishes. DO NOT sleep, poll, or proactively check on its progress.";
const AUTO_BACKGROUND_STEER: &str = "The foreground shell exceeded 300 seconds and was moved to the background. Continue without waiting; completion will be delivered automatically.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    pub session_id: SessionId,
    pub shell_id: String,
    pub call_id: String,
    pub command: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    Steer {
        session_id: SessionId,
        text: String,
    },
    Completed {
        job: Job,
        state: &'static str,
        text: String,
        resume: bool,
    },
}

pub type Lease = Box<dyn Send + Sync>;
pub type NoticeFuture = Pin<Box<dyn Future<Output = io::Result<()>> + Send>>;

pub trait Jobs: Send + Sync {
    fn foreground(&self, job: &Job, background: Arc<WaitQueue>) -> Lease;
    fn background(&self, job: &Job) -> Lease;
    fn deliver(&self, notice: Notice) -> NoticeFuture;
    fn deliver_with_outcome(
        &self,
        notice: Notice,
        _exit: Option<Finite>,
        _timeout: bool,
        _memory_limit: bool,
        _running: bool,
    ) -> NoticeFuture {
        self.deliver(notice)
    }
}

pub type Deliver = Arc<dyn Fn(SessionId, session_pending::Message) -> NoticeFuture + Send + Sync>;

pub struct JobShells {
    jobs: job::Jobs,
    deliver: Deliver,
    quiet: Option<Deliver>,
    holds: Mutex<HashMap<String, Weak<Hold>>>,
}

struct Hold {
    _released: oneshot::Sender<()>,
}

impl JobShells {
    pub fn new(jobs: job::Jobs, deliver: Deliver) -> Self {
        Self {
            jobs,
            deliver,
            quiet: None,
            holds: Mutex::default(),
        }
    }

    pub fn with_quiet_delivery(mut self, deliver: Deliver) -> Self {
        self.quiet = Some(deliver);
        self
    }

    fn hold(&self, job: &Job) -> Arc<Hold> {
        let mut holds = self
            .holds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        holds.retain(|_, hold| hold.strong_count() > 0);
        if let Some(hold) = holds.get(&job.shell_id).and_then(Weak::upgrade) {
            return hold;
        }
        let (released, done) = oneshot::channel::<()>();
        let hold = Arc::new(Hold {
            _released: released,
        });
        holds.insert(job.shell_id.clone(), Arc::downgrade(&hold));
        self.jobs
            .start(job::StartInput {
                id: Some(job.shell_id.clone()),
                kind: "shell".into(),
                title: Some(job.command.clone()),
                metadata: Some(serde_json::Map::from_iter([
                    (
                        "sessionID".into(),
                        job.session_id
                            .as_lossless()
                            .to_utf8()
                            .unwrap_or_default()
                            .into(),
                    ),
                    ("invocationID".into(), job.call_id.clone().into()),
                ])),
                run: Box::pin(async move {
                    let _ = done.await;
                    Ok(String::new())
                }),
            })
            .expect("a job with an explicit identifier starts without generating one");
        hold
    }
}

impl Jobs for JobShells {
    fn foreground(&self, job: &Job, background: Arc<WaitQueue>) -> Lease {
        let hold = self.hold(job);
        let jobs = self.jobs.clone();
        let input = job::BlockInput {
            id: job.shell_id.clone(),
            session_id: job.session_id.clone(),
            background_after: None,
        };
        let mut blocked = Box::pin(async move { jobs.block(input).await });
        match blocked
            .as_mut()
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
        {
            Poll::Ready(result) => signal(result, &background),
            Poll::Pending => {
                crate::exec::spawn(async move { signal(blocked.await, &background) }).detach();
            }
        }
        Box::new(hold)
    }

    fn background(&self, job: &Job) -> Lease {
        let hold = self.hold(job);
        self.jobs.background(&job.shell_id);
        Box::new(hold)
    }

    fn deliver(&self, notice: Notice) -> NoticeFuture {
        self.deliver_with_outcome(notice, None, false, false, false)
    }

    fn deliver_with_outcome(
        &self,
        notice: Notice,
        exit: Option<Finite>,
        timeout: bool,
        memory_limit: bool,
        running: bool,
    ) -> NoticeFuture {
        let (session_id, text, description, metadata, admitted, resume) = match notice {
            Notice::Steer { session_id, text } => (session_id, text, None, None, None, true),
            Notice::Completed {
                job,
                state,
                text,
                resume,
            } => {
                if !running {
                    self.jobs
                        .settle_shell_notice(&job.shell_id, state == "cancelled");
                }
                (
                    job.session_id,
                    format!(
                        "<shell id=\"{}\" state=\"{state}\" command=\"{}\">\n{text}\n</shell>",
                        job.shell_id, job.command
                    ),
                    Some(job.command),
                    Some(
                        ObjectEncoder::new()
                            .field("source", "shell")
                            .field("state", state)
                            .field("shellID", job.shell_id.as_str())
                            .field("invocationID", job.call_id.as_str())
                            .optional("exit", &exit)
                            .optional("timeout", &timeout.then_some(true))
                            .optional("memoryLimit", &memory_limit.then_some(true))
                            .finish(),
                    ),
                    Some(job.shell_id),
                    resume,
                )
            }
        };
        let deliver = match (&self.quiet, resume) {
            (Some(quiet), false) => quiet,
            _ => &self.deliver,
        };
        let delivered = deliver(
            session_id,
            session_pending::Message::Synthetic(session_pending::SyntheticMessage {
                data: session_pending::SyntheticData {
                    text: text.into(),
                    description: description.map(Into::into),
                    metadata: match metadata {
                        Some(JsonValue::Object(metadata)) => Some(metadata),
                        _ => None,
                    },
                },
                delivery: Delivery::Steer,
            }),
        );
        let jobs = self.jobs.clone();
        Box::pin(async move {
            let delivered = delivered.await;
            if delivered
                .as_ref()
                .err()
                .is_none_or(|error| error.kind() == io::ErrorKind::NotFound)
                && let Some(id) = admitted
            {
                jobs.notice_admitted(&id);
            }
            delivered
        })
    }
}

fn signal(result: Option<job::BlockResult>, background: &WaitQueue) {
    if let Some(job::BlockResult::Backgrounded { .. }) = result {
        background.wake();
    }
}

struct Abandoned {
    shell: Arc<platform::shell::Shell>,
    id: Option<Id>,
}

impl Drop for Abandoned {
    fn drop(&mut self) {
        let Some(id) = self.id.take() else {
            return;
        };
        let shell = self.shell.clone();
        crate::exec::spawn(async move {
            let _ = shell
                .remove_for(&id, "owner", "the tool call that ran it was dropped")
                .await;
        })
        .detach();
    }
}

pub struct ShellTool {
    pub shell: Arc<platform::shell::Shell>,
    pub configuration: Arc<Configuration>,
    pub paths: Arc<Paths>,
    pub policy: Arc<LeafPolicy>,
    pub jobs: Arc<dyn Jobs>,
    pub auto_background: Duration,
}

impl Tool for ShellTool {
    fn external_support(&self) -> crate::tools::registry::ExternalSupport {
        crate::tools::registry::ExternalSupport::Session
    }
    fn definition(&self, name: &str) -> ToolDefinition {
        Self::tool_definition(name)
    }
    fn permission(&self) -> Option<&str> {
        Some("shell")
    }
    fn settle(&self, input: JsonValue, context: Context) -> ToolFuture<'_> {
        Box::pin(async move { self.run(parse(&input)?, context).await })
    }
}

fn external_directories(paths: &Paths, command: &str, cwd: &Path) -> Vec<PathBuf> {
    let mut directories = Vec::new();
    let home = std::env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/"));
    let guardrail_paths = crate::process::guardrails::Paths {
        workdir: LosslessString::from(path_text(cwd)),
        project: LosslessString::from(path_text(cwd)),
        home: LosslessString::from(path_text(&home)),
        tmpdir: None,
        trusted_paths: vec![],
    };
    let targets = crate::process::guardrails::shell_file_targets(
        &LosslessString::from(command),
        &guardrail_paths,
    );
    for target in targets {
        let Some(value) = target.as_str() else {
            continue;
        };
        if !Path::new(value).is_absolute() {
            continue;
        }
        let Ok(resolved_target) = paths.resolve(value, false) else {
            continue;
        };
        let resolved = resolved_target.mutation.canonical;
        if filesystem::contains(cwd, &resolved) {
            continue;
        }
        let directory = if std::fs::metadata(&resolved).is_ok_and(|m| m.is_dir()) {
            resolved
        } else if let Some(parent) = resolved.parent() {
            parent.to_path_buf()
        } else {
            continue;
        };
        if !directories.iter().any(|known| known == &directory) {
            directories.push(directory);
        }
    }
    directories
}

impl ShellTool {
    pub fn tool_definition(name: &str) -> ToolDefinition {
        definition(name, include_str!("shell.tool.json"))
    }
}

struct Input {
    command: String,
    workdir: Option<String>,
    timeout: Option<u64>,
    memory_limit_mb: Option<u64>,
    background: bool,
    escalate: bool,
}

struct Outcome {
    output: String,
    exit: Option<Finite>,
    shell_id: Option<LosslessString>,
    truncated: bool,
    timeout: bool,
    memory_limit: bool,
    running: bool,
    killed: bool,
    warnings: Vec<String>,
}

enum Exit {
    Settled(io::Result<()>),
    Signal,
    Deadline,
    Cancelled,
}

impl ShellTool {
    async fn run(&self, input: Input, context: Context) -> Result<ToolOutput, Failure> {
        let command = input.command.clone();
        let unable = |failure: Failure| match failure {
            Failure::Tool { .. } => {
                Failure::message(format!("Unable to execute command: {command}"))
            }
            other => other,
        };
        let generic = || Failure::message(format!("Unable to execute command: {command}"));
        let call_id = context
            .invocation_id()
            .to_utf8()
            .map_err(|_| Failure::message("Invalid tool call identity"))?;
        let target = self
            .paths
            .resolve_off_core(input.workdir.as_deref().unwrap_or("."), true)
            .await
            .map_err(|_| generic())?;
        let cwd = target.mutation.canonical.clone();
        let timeout = match input.timeout {
            None | Some(0) => DEFAULT_TIMEOUT_MS,
            Some(timeout) => timeout,
        };
        let mode = self.shell.execution_mode(&context.session_id);
        let mut escalate = input.escalate && mode == ExecutionMode::Sandboxed;
        let restrictions = || {
            self.policy
                .permissions
                .sandbox_restrictions(&context.session_id, Some(&context.agent))
                .map_err(|error| {
                    Failure::message(format!("Unable to resolve sandbox authority: {error:?}"))
                })
        };
        let prepare = |escalate, restrictions: &[ycoding_schema::permission::Rule]| {
            create_input(&input, &cwd, timeout, &context)
                .map_err(|_| generic())
                .map(|created| {
                    let shell = self.shell.clone();
                    let configuration = self.configuration.clone();
                    let restrictions = restrictions.to_vec();
                    crate::exec::spawn_blocking(move || {
                        shell.prepare_tool(created, &configuration, mode, escalate, &restrictions)
                    })
                })
        };
        let mut escalation = None;
        let rules = restrictions()?;
        let mut prepared = match prepare(escalate, &rules)?.await.map_err(|_| generic())? {
            Ok(prepared) => prepared,
            Err(error) => match unconfinable(&error) {
                Some(reason) => {
                    escalate = true;
                    escalation = Some(reason);
                    prepare(true, &rules)?
                        .await
                        .map_err(|_| generic())?
                        .map_err(|error| prepare_failure(error, &command))?
                }
                None => return Err(prepare_failure(error, &command)),
            },
        };
        let confined = mode == ExecutionMode::Sandboxed && !escalate;
        target
            .authorize_external(&self.policy, &context)
            .await
            .map_err(&unable)?;
        let mut warnings = prepared.warnings.clone();
        let directories = {
            let paths = self.paths.clone();
            let command = command.clone();
            let cwd = cwd.clone();
            crate::exec::spawn_blocking(move || external_directories(&paths, &command, &cwd))
                .await
                .map_err(|_| generic())?
        };
        warnings.extend(directories.iter().map(|directory| {
            format!(
                "Command argument references external directory {}/*. Shell runs with host-user filesystem, process, and network authority; this scan is advisory only.",
                path_text(directory).replace('\\', "/")
            )
        }));
        let (resources, save) = crate::tools::policy::shell_targets(&command);
        self.policy
            .assert(&context, "shell", resources.clone(), save.clone(), None)
            .await
            .map_err(&unable)?;
        if escalate {
            let metadata = escalation.map(|reason| {
                match ObjectEncoder::new()
                    .field("reason", reason.as_str())
                    .finish()
                {
                    JsonValue::Object(metadata) => metadata,
                    _ => unreachable!(),
                }
            });
            self.policy
                .assert(&context, "sandbox_escalation", resources, save, metadata)
                .await
                .map_err(&unable)?;
        }
        if !std::fs::metadata(&cwd).is_ok_and(|metadata| metadata.is_dir()) {
            return Err(generic());
        }
        let metadata = match ObjectEncoder::new()
            .field("workdir", path_text(&cwd).as_str())
            .finish()
        {
            JsonValue::Object(metadata) => Some(metadata),
            _ => unreachable!(),
        };
        let admitted = self
            .policy
            .admit(
                &context,
                "shell",
                vec![command.clone().into()],
                metadata,
                false,
            )
            .await?;
        let reservation = admitted.map_err(|error| {
            Failure::message(
                error
                    .review_message()
                    .or_else(|| error.capacity_message())
                    .unwrap_or_else(|| {
                        format!("Session guardrail rejected shell command: {command}")
                    }),
            )
        })?;
        if confined {
            prepared = prepare(false, &restrictions()?)?
                .await
                .map_err(|_| generic())?
                .map_err(|error| prepare_failure(error, &command))?;
        }
        let info = self
            .shell
            .create(&mut prepared)
            .await
            .map_err(|_| generic())?;
        let id = info.id.clone();
        let job = Job {
            session_id: context.session_id.clone(),
            shell_id: id_text(&id),
            call_id,
            command: command.clone(),
        };
        self.shell
            .retain_until_exit(&id, reservation)
            .map_err(|_| generic())?;
        let Ok(file) = info.file.to_utf8() else {
            let _ = self
                .shell
                .remove_for(&id, "owner", "its output file has no readable name")
                .await;
            return Err(generic());
        };
        let memory_limit_mb = prepared.memory_limit_mb;
        let watch = Watch {
            id: id.clone(),
            file,
            timeout,
            memory_limit_mb,
            confined,
        };
        if input.background {
            return self
                .detach(job, watch, warnings)
                .await
                .map_err(|_| generic());
        }

        let mut abandoned = Abandoned {
            shell: self.shell.clone(),
            id: Some(id.clone()),
        };
        let background = Arc::new(WaitQueue::new());
        let lease = self.jobs.foreground(&job, background.clone());
        let mut waiting = std::pin::pin!(self.shell.wait(&id).fuse());
        let has_deadline = Duration::from_millis(timeout) > self.auto_background;
        let mut deadline = std::pin::pin!(
            async {
                if has_deadline {
                    crate::exec::sleep(self.auto_background).await;
                } else {
                    std::future::pending::<()>().await;
                }
            }
            .fuse()
        );
        let mut ticker = crate::exec::interval_at(
            std::time::Instant::now() + Duration::from_secs(1),
            Duration::from_secs(1),
        );
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut last_progress: Option<(usize, u64, bool)> = None;
        let exit = loop {
            enum Step {
                Settled(io::Result<()>),
                Cancelled,
                Signal,
                Deadline,
                Tick,
            }
            let step = futures_util::select! {
                settled = waiting => Step::Settled(settled.map(drop)),
                () = context.cancellation.cancelled().fuse() => Step::Cancelled,
                _ = background.wait().fuse() => Step::Signal,
                () = deadline => Step::Deadline,
                _ = ticker.tick().fuse() => Step::Tick,
            };
            match step {
                Step::Settled(result) => break Exit::Settled(result),
                Step::Cancelled => break Exit::Cancelled,
                Step::Signal => break Exit::Signal,
                Step::Deadline => break Exit::Deadline,
                Step::Tick => {
                    if let Ok((text, truncated)) = capture(&self.shell, &id, &watch.file).await {
                        let current = (text.len(), output_digest(&text), truncated);
                        if last_progress != Some(current) {
                            last_progress = Some(current);
                            context.report(progress(text, truncated)).await;
                        }
                    }
                }
            }
        };
        if !matches!(exit, Exit::Cancelled) {
            abandoned.id = None;
        }
        match exit {
            Exit::Cancelled => {
                if self
                    .shell
                    .remove_for(&id, "owner", "the run that started it was stopped")
                    .await
                    .is_err()
                {
                    let _ = self.shell.retain_until_exit(&id, lease);
                }
                abandoned.id = None;
                Err(Failure::Cancelled)
            }
            Exit::Settled(Err(_)) => {
                let _ = self.shell.retain_until_exit(&id, lease);
                Err(generic())
            }
            Exit::Settled(Ok(_)) => {
                let mut outcome = settle_shell(&self.shell, &watch)
                    .await
                    .map_err(|_| generic())?;
                outcome.warnings = warnings;
                Ok(outcome.into_output())
            }
            Exit::Signal | Exit::Deadline => {
                let steer = matches!(exit, Exit::Deadline);
                let detached = self.detach(job.clone(), watch, warnings).await;
                if steer {
                    self.jobs
                        .deliver(Notice::Steer {
                            session_id: job.session_id,
                            text: AUTO_BACKGROUND_STEER.into(),
                        })
                        .await
                        .map_err(|_| generic())?;
                }
                detached.map_err(|_| generic())
            }
        }
    }

    async fn detach(
        &self,
        job: Job,
        watch: Watch,
        warnings: Vec<String>,
    ) -> io::Result<ToolOutput> {
        let started = Outcome {
            output: BACKGROUND_STARTED.into(),
            exit: None,
            shell_id: Some(id_text(&watch.id).into()),
            truncated: false,
            timeout: false,
            memory_limit: false,
            running: true,
            killed: false,
            warnings,
        };
        if let Err(error) = self
            .shell
            .notice_owed(&watch.id, job.session_id.clone())
            .await
        {
            let _ = self
                .shell
                .remove_for(
                    &watch.id,
                    "owner",
                    "its completion notice could not be recorded",
                )
                .await;
            return Err(error);
        }
        let lease = self.jobs.background(&job);
        let shell = self.shell.clone();
        let jobs = self.jobs.clone();
        let held = self.shell.hold();
        crate::exec::spawn(async move {
            let _held = held;
            let settled = settle_shell(&shell, &watch).await;
            let outcome = settled.as_ref().ok().filter(|outcome| !outcome.killed);
            let exit = outcome.and_then(|outcome| outcome.exit);
            let timeout = outcome.is_some_and(|outcome| outcome.timeout);
            let memory_limit = outcome.is_some_and(|outcome| outcome.memory_limit);
            let running =
                settled.is_err() && shell.retain_until_exit(&watch.id, lease).unwrap_or(false);
            let (state, text) = match settled {
                Ok(outcome) if outcome.killed => ("cancelled", "Command cancelled".into()),
                Ok(outcome) => ("completed", completion_text(outcome.output, &watch.file)),
                Err(error) if !running && error.kind() == io::ErrorKind::NotFound => {
                    ("cancelled", "Command cancelled".into())
                }
                Err(error) => ("error", error.to_string()),
            };
            let delivered = jobs
                .deliver_with_outcome(
                    Notice::Completed {
                        job,
                        state,
                        text,
                        resume: true,
                    },
                    exit,
                    timeout,
                    memory_limit,
                    running,
                )
                .await;
            if delivered
                .as_ref()
                .err()
                .is_none_or(|error| error.kind() == io::ErrorKind::NotFound)
            {
                let _ = shell.notice_admitted(&watch.id).await;
            }
        })
        .detach();
        Ok(started.into_output())
    }
}

struct Watch {
    id: Id,
    file: String,
    timeout: u64,
    memory_limit_mb: Option<u64>,
    confined: bool,
}

const SANDBOX_DENIAL_MARKERS: [&str; 10] = [
    "operation not permitted",
    "read-only file system",
    "permission denied",
    "could not resolve host",
    "temporary failure in name resolution",
    "network is unreachable",
    "connection refused",
    "couldn't connect",
    "enotfound",
    "eperm",
];

const SANDBOX_HINT: &str = "The sandbox may have blocked this command. Retry with escalate: true to ask permission to run it unconfined.";

fn sandbox_denied(output: &str) -> bool {
    let lower = output.to_lowercase();
    SANDBOX_DENIAL_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
}

impl Outcome {
    fn into_output(self) -> ToolOutput {
        let warnings = if self.warnings.is_empty() {
            String::new()
        } else {
            format!(
                "Warnings:\n{}\n\n",
                self.warnings
                    .iter()
                    .map(|warning| format!("- {warning}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        };
        let model = if self.running {
            BACKGROUND_INSTRUCTION.to_owned()
        } else if self.timeout {
            "Command timed out before completion.".to_owned()
        } else if self.memory_limit {
            "Command exceeded its memory limit before completion.".to_owned()
        } else if let Some(exit) = self.exit {
            format!("Command exited with code {}.", exit.get())
        } else {
            "Command was terminated before it exited.".to_owned()
        };
        ToolOutput {
            structured: ObjectEncoder::new()
                .field("truncated", &self.truncated)
                .optional("exit", &self.exit)
                .optional("shellID", &self.shell_id)
                .optional("timeout", &self.timeout.then_some(true))
                .optional("memoryLimit", &self.memory_limit.then_some(true))
                .finish(),
            content: vec![
                ToolContent::Text(ToolTextContent {
                    text: self.output.into(),
                }),
                ToolContent::Text(ToolTextContent {
                    text: format!("{warnings}{model}").into(),
                }),
            ],
        }
    }
}

fn parse(input: &JsonValue) -> Result<Input, Failure> {
    let object = object(input)?;
    Ok(Input {
        command: utf8(object, "command")?,
        workdir: match object.get(&"workdir".into()) {
            None => None,
            Some(JsonValue::String(_)) => Some(utf8(object, "workdir")?),
            Some(_) => {
                return Err(Failure::message(
                    "Invalid tool input: Expected string at workdir",
                ));
            }
        },
        timeout: optional_number(object, "timeout", 0.0, MAX_TIMEOUT_MS as f64)?
            .map(|value| value as u64),
        memory_limit_mb: optional_number(
            object,
            "memory_limit_mb",
            0.0,
            MAX_MEMORY_LIMIT_MB as f64,
        )?
        .map(|value| value as u64),
        background: match object.get(&"background".into()) {
            None => false,
            Some(JsonValue::Bool(value)) => *value,
            Some(_) => return Err(Failure::message("Invalid tool input: Invalid background")),
        },
        escalate: match object.get(&"escalate".into()) {
            None => false,
            Some(JsonValue::Bool(value)) => *value,
            Some(_) => return Err(Failure::message("Invalid tool input: Invalid escalate")),
        },
    })
}

fn create_input(
    input: &Input,
    cwd: &Path,
    timeout: u64,
    context: &Context,
) -> Result<CreateInput, ycoding_schema::DecodeError> {
    let mut encoder = ObjectEncoder::new()
        .field("command", input.command.as_str())
        .field("cwd", path_text(cwd).as_str())
        .field("timeout", &(timeout as f64));
    if let Some(memory) = input.memory_limit_mb {
        encoder = encoder.field("memoryLimitMb", &(memory as f64));
    }
    CreateInput::decode(
        &encoder
            .field(
                "metadata",
                &ObjectEncoder::new()
                    .field("sessionID", &context.session_id)
                    .field("toolCallID", context.invocation_id())
                    .finish(),
            )
            .finish(),
    )
}

fn unconfinable(error: &io::Error) -> Option<String> {
    error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<crate::platform::sandbox::Unavailable>())
        .map(|unavailable| unavailable.message.clone())
}

fn prepare_failure(error: io::Error, command: &str) -> Failure {
    if error.kind() != io::ErrorKind::Unsupported {
        return Failure::message(format!("Unable to execute command: {command}"));
    }
    Failure::message(error.to_string())
}

fn id_text(id: &Id) -> String {
    match id.encode() {
        JsonValue::String(text) => text.to_utf8().unwrap_or_default(),
        _ => unreachable!("shell identifiers encode as strings"),
    }
}

async fn capture(
    shell: &platform::shell::Shell,
    id: &Id,
    file: &str,
) -> io::Result<(String, bool)> {
    let page = shell.output(id, 0, MAX_CAPTURE_BYTES).await?;
    let truncated = page.size > page.cursor;
    let notice = if truncated {
        format!("\n\n[output truncated; full output saved to: {file}]")
    } else {
        String::new()
    };
    let output = if page.output.is_empty() {
        "(no output)"
    } else {
        page.output.as_str()
    };
    Ok((format!("{output}{notice}"), truncated))
}

fn completion_text(output: String, file: &str) -> String {
    let limit = crate::resources::tool_output_store::MAX_BYTES;
    if output.len() <= limit {
        return output;
    }
    let worst_marker = format!(
        "\n\n[{} bytes omitted; full output saved to: {file}]\n\n",
        output.len()
    )
    .len();
    let keep = limit.saturating_sub(worst_marker);
    let head_len = output.floor_char_boundary(keep / 2);
    let tail_start = output.ceil_char_boundary(output.len().saturating_sub(keep - keep / 2));
    if head_len >= tail_start {
        return output;
    }
    let omitted = tail_start - head_len;
    format!(
        "{}\n\n[{omitted} bytes omitted; full output saved to: {file}]\n\n{}",
        &output[..head_len],
        &output[tail_start..]
    )
}

fn output_digest(text: &str) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn progress(text: String, truncated: bool) -> Progress {
    Progress {
        structured: match ObjectEncoder::new().field("truncated", &truncated).finish() {
            JsonValue::Object(structured) => structured,
            _ => unreachable!(),
        },
        content: vec![ToolContent::Text(ToolTextContent { text: text.into() })],
    }
}

async fn settle_shell(shell: &platform::shell::Shell, watch: &Watch) -> io::Result<Outcome> {
    let settled = shell.wait(&watch.id).await?;
    let outcome = |output: String, truncated: bool| Outcome {
        output,
        exit: settled.exit,
        shell_id: None,
        truncated,
        timeout: false,
        memory_limit: false,
        running: false,
        killed: settled.status == Status::Killed,
        warnings: Vec::new(),
    };
    match settled.status {
        Status::Timeout => Ok(Outcome {
            timeout: true,
            ..outcome(
                format!(
                    "Command exceeded timeout of {} ms. Retry with a larger timeout if the command is expected to take longer.",
                    watch.timeout
                ),
                false,
            )
        }),
        Status::MemoryLimit => Ok(Outcome {
            memory_limit: true,
            exit: None,
            ..outcome(
                format!(
                    "Command was terminated by the {} MiB memory limit.",
                    watch.memory_limit_mb.unwrap_or_default()
                ),
                false,
            )
        }),
        _ => {
            let (mut output, truncated) = capture(shell, &watch.id, &watch.file).await?;
            if watch.confined
                && settled.exit.is_some_and(|exit| exit.get() != 0.0)
                && sandbox_denied(&output)
            {
                output = format!("{output}\n\n[{SANDBOX_HINT}]");
            }
            Ok(outcome(output, truncated))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{completion_text, unconfinable};
    use crate::platform::sandbox::Unavailable;
    use std::io;

    #[test]
    fn only_sandbox_unavailability_escalates() {
        let sandbox: io::Error = Unavailable {
            message: "Sandboxed execution requires bubblewrap.".into(),
        }
        .into();
        assert_eq!(sandbox.kind(), io::ErrorKind::Unsupported);
        assert_eq!(
            sandbox.to_string(),
            "Sandboxed execution requires bubblewrap."
        );
        assert_eq!(
            unconfinable(&sandbox).as_deref(),
            Some("Sandboxed execution requires bubblewrap.")
        );
        let memory = io::Error::new(
            io::ErrorKind::Unsupported,
            "Shell process-tree memory limits are unavailable on Windows",
        );
        assert_eq!(unconfinable(&memory), None);
    }

    #[test]
    fn a_large_background_completion_notice_is_bounded_and_names_the_output_file() {
        let file = "/data/shell/shell_1.log";
        let short = "Finished dev profile\n".to_owned();
        assert_eq!(completion_text(short.clone(), file), short);

        let output = format!("FIRST{}LAST", "é".repeat(400_000));
        let notice = completion_text(output.clone(), file);
        let limit = crate::resources::tool_output_store::MAX_BYTES;
        assert!(notice.len() <= limit + 256, "{}", notice.len());
        assert!(notice.starts_with("FIRSTé"));
        assert!(notice.ends_with("éLAST"));
        assert!(notice.contains(file));
        let (head, rest) = notice.split_once("\n\n[").unwrap();
        let (_, tail) = rest.rsplit_once("]\n\n").unwrap();
        assert!(notice.contains(&format!(
            "{} bytes omitted",
            output.len() - head.len() - tail.len()
        )));
    }
}
