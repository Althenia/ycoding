use super::{
    error::{BoxFuture, DecisionBy, DecisionKind, DecisionReply, DecisionTrace, ExecutorError},
    policy::SEP,
    value::{concat, os_text},
};
use crate::{platform::diff, session::projector};
use async_channel as mpsc;
use futures_util::{FutureExt, future::Shared};
use maitake_sync::{Semaphore, semaphore::OwnedPermit};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use ycoding_schema::{JsonValue, LosslessString, ObjectEncoder, session};
use ycoding_store::session::NewEvent;

pub const OUTPUT_CAP_BYTES: usize = 1024 * 1024;
pub const CONTENT_CAP_BYTES: usize = 1024 * 1024;

pub trait ProcessRecording: Send + Sync {
    fn output(&self, chunk: &[u8]);
    fn ended(&self, exit_code: Option<i64>, sandbox_denied: bool);
}
#[derive(Clone, Debug)]
pub struct ProcessRecord {
    pub process_id: LosslessString,
    pub command: LosslessString,
    pub shell: String,
    pub cwd: String,
    pub thread_id: Option<LosslessString>,
    pub tool_call_id: Option<LosslessString>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteOperation {
    Write,
    CreateDirectory,
    Remove,
    Copy,
}
#[derive(Clone, Debug)]
pub struct WriteRecord {
    pub operation: WriteOperation,
    pub path: String,
    pub destination: Option<String>,
    pub bytes: Option<u64>,
    pub before: Option<Vec<u8>>,
    pub after: Option<Vec<u8>>,
}
#[derive(Clone, Copy)]
pub enum RecordKind {
    Operation,
    Process,
    Denial,
}

pub trait Recorder: Send + Sync {
    fn reserve(
        self: Arc<Self>,
        kind: RecordKind,
    ) -> BoxFuture<'static, Result<Box<dyn Record>, ExecutorError>>;
}

pub trait Record: Send + Sync {
    fn process(self: Box<Self>, input: ProcessRecord) -> Arc<dyn ProcessRecording>;
    fn read(self: Box<Self>, path: &str, bytes: u64);
    fn write(self: Box<Self>, input: WriteRecord);
    fn http(
        self: Box<Self>,
        method: &LosslessString,
        url: &LosslessString,
        status: Option<u16>,
        bytes: u64,
    );
    fn denied(self: Box<Self>, action: &str, subject: &LosslessString, trace: &DecisionTrace);
}

pub type CommandHook = Arc<dyn Fn(LosslessString) -> BoxFuture<'static, ()> + Send + Sync>;

pub(crate) struct TranscriptOptions {
    pub session_id: session::Id,
    pub store: crate::session::store::Service,
    pub directory: Arc<dyn Fn() -> String + Send + Sync>,
    pub shell_directory: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    pub command: Option<CommandHook>,
    pub record_reads: bool,
}

pub(crate) const OPERATION_CAPACITY: usize = 16;
const PROCESS_CAPACITY: usize = super::executor::DEFAULT_MAX_LIVE_PROCESSES;
const DENIAL_CAPACITY: usize = 8;
const QUEUE_CAPACITY: usize = OPERATION_CAPACITY * 2 + PROCESS_CAPACITY * 2 + DENIAL_CAPACITY;

struct Job {
    work: BoxFuture<'static, Result<(), ()>>,
    queued: Instant,
    _permit: Arc<OwnedPermit>,
}

struct Ticket {
    queue: mpsc::Sender<Job>,
    permit: Arc<OwnedPermit>,
    failed: Arc<AtomicBool>,
}

impl Ticket {
    fn enqueue(&self, work: BoxFuture<'static, Result<(), ()>>) {
        let job = Job {
            work,
            queued: Instant::now(),
            _permit: self.permit.clone(),
        };
        if self.queue.try_send(job).is_err() {
            self.failed.store(true, Ordering::Release);
            tracing::warn!("CCA transcript submission failed");
        }
    }
}

pub(crate) struct SessionTranscript {
    options: Arc<TranscriptOptions>,
    queue: Mutex<Option<mpsc::Sender<Job>>>,
    operations: Arc<Semaphore>,
    processes: Arc<Semaphore>,
    denials: Arc<Semaphore>,
    failed: Arc<AtomicBool>,
    worker: Shared<crate::exec::TaskHandle<()>>,
}

struct Slot {
    transcript: Arc<TranscriptOptions>,
    ticket: Ticket,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}
fn inside(directory: &str, target: &str) -> Option<String> {
    let prefix = if directory.ends_with(SEP) {
        directory.to_owned()
    } else {
        format!("{directory}{SEP}")
    };
    let relative = target.strip_prefix(&prefix)?;
    (!relative.is_empty() && relative != ".." && !relative.starts_with(&format!("..{SEP}")))
        .then(|| relative.to_owned())
}

impl SessionTranscript {
    pub(crate) fn new(options: TranscriptOptions) -> Arc<Self> {
        let (queue, jobs) = mpsc::bounded::<Job>(QUEUE_CAPACITY);
        let failed = Arc::new(AtomicBool::new(false));
        let worker_failed = failed.clone();
        let worker = crate::exec::spawn(async move {
            while let Ok(job) = jobs.recv().await {
                let wait = job.queued.elapsed();
                let started = Instant::now();
                if !matches!(
                    std::panic::AssertUnwindSafe(job.work).catch_unwind().await,
                    Ok(Ok(()))
                ) {
                    worker_failed.store(true, Ordering::Release);
                    tracing::warn!("CCA transcript recording failed");
                }
                tracing::trace!(
                    wait_us = wait.as_micros() as u64,
                    execution_us = started.elapsed().as_micros() as u64,
                    "CCA transcript job"
                );
            }
        });
        Arc::new(Self {
            options: Arc::new(options),
            queue: Mutex::new(Some(queue)),
            failed,
            operations: Arc::new(Semaphore::new(OPERATION_CAPACITY)),
            processes: Arc::new(Semaphore::new(PROCESS_CAPACITY)),
            denials: Arc::new(Semaphore::new(DENIAL_CAPACITY)),
            worker: worker.shared(),
        })
    }

    pub(crate) fn stop(&self) {
        self.operations.close();
        self.processes.close();
        self.denials.close();
        self.queue
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
    }

    pub(crate) async fn shutdown(&self) -> Result<(), ExecutorError> {
        self.stop();
        if self.worker.clone().await.is_err() {
            tracing::warn!("CCA transcript worker failed");
            return Err(ExecutorError::internal());
        }
        if self.failed.load(Ordering::Acquire) {
            return Err(ExecutorError::internal());
        }
        Ok(())
    }
}

impl TranscriptOptions {
    fn publish(&self, type_: &'static str, data: JsonValue) -> BoxFuture<'static, Result<(), ()>> {
        let store = self.store.clone();
        let aggregate = self.session_id.as_lossless().clone();
        Box::pin(async move {
            let id = projector::random_event_id()
                .map_err(|_| ())?
                .as_lossless()
                .clone();
            let event = NewEvent {
                id,
                aggregate_id: aggregate,
                created: now_ms(),
                type_: type_.into(),
                data,
            };
            store.publish(event).await.map(|_| ()).map_err(|_| ())
        })
    }

    fn synthetic(&self, ticket: &Ticket, text: LosslessString, dots: JsonValue) {
        let metadata = ObjectEncoder::new().field("dots", &dots).finish();
        let data = ObjectEncoder::new()
            .field("sessionID", &self.session_id)
            .field("text", &text)
            .field("description", &text)
            .field("metadata", &metadata)
            .finish();
        let work = self.publish("session.synthetic.1", data);
        ticket.enqueue(work);
    }

    fn shown(&self, target: &str) -> String {
        inside(&(self.directory)(), target).unwrap_or_else(|| target.to_owned())
    }

    fn file_change(relative: String, before: &[u8], after: &[u8]) -> Option<JsonValue> {
        if before.len() > CONTENT_CAP_BYTES
            || after.len() > CONTENT_CAP_BYTES
            || before.contains(&0)
            || after.contains(&0)
        {
            return None;
        }

        let previous = String::from_utf8_lossy(before).into_owned();
        let next = String::from_utf8_lossy(after).into_owned();
        let parts = diff::diff_lines(&previous, &next);
        let additions: usize = parts
            .iter()
            .filter(|part| part.added)
            .map(|part| part.count)
            .sum();
        let deletions: usize = parts
            .iter()
            .filter(|part| part.removed)
            .map(|part| part.count)
            .sum();
        let portable = relative.split(SEP).collect::<Vec<_>>().join("/");
        let patch = diff::create_two_files_patch(&relative, &relative, &previous, &next);
        Some(
            ObjectEncoder::new()
                .field("path", portable.as_str())
                .field("patch", patch.as_str())
                .field("additions", &(additions as f64))
                .field("deletions", &(deletions as f64))
                .finish(),
        )
    }
}

struct Recording {
    transcript: Arc<TranscriptOptions>,
    info: ShellInfoParts,
    state: Mutex<RecordingState>,
}
struct ShellInfoParts {
    id: String,
    command: LosslessString,
    cwd: String,
    shell: String,
    file: PathBuf,
    started: i64,
    thread_id: Option<LosslessString>,
    tool_call_id: Option<LosslessString>,
    process_id: LosslessString,
}
#[derive(Default)]
struct RecordingState {
    captured: Vec<u8>,
    total: usize,
    ticket: Option<Ticket>,
}

fn dots_metadata(parts: &ShellInfoParts, sandbox_denied: Option<bool>) -> JsonValue {
    let dots = ObjectEncoder::new()
        .optional("threadId", &parts.thread_id)
        .optional("toolCallId", &parts.tool_call_id)
        .field("processId", &parts.process_id)
        .field("cwd", parts.cwd.as_str());
    let dots = match sandbox_denied {
        Some(flag) => dots.field("sandboxDenied", &flag),
        None => dots,
    };
    ObjectEncoder::new().field("dots", &dots.finish()).finish()
}
fn shell_info(parts: &ShellInfoParts, exited: Option<(Option<i64>, bool)>) -> JsonValue {
    let encoder = ObjectEncoder::new()
        .field("id", parts.id.as_str())
        .field(
            "status",
            if exited.is_some() {
                "exited"
            } else {
                "running"
            },
        )
        .field("command", &parts.command)
        .field("cwd", parts.cwd.as_str())
        .field("shell", parts.shell.as_str())
        .field("file", &*parts.file.to_string_lossy());
    let exit = exited.and_then(|(code, _)| code).map(|code| code as f64);
    let encoder = encoder.optional("exit", &exit).field(
        "metadata",
        &dots_metadata(parts, exited.map(|(_, denied)| denied)),
    );
    let time = match exited {
        Some(_) => ObjectEncoder::new()
            .field("started", &(parts.started as f64))
            .field("completed", &(now_ms() as f64))
            .finish(),
        None => ObjectEncoder::new()
            .field("started", &(parts.started as f64))
            .finish(),
    };
    encoder.field("time", &time).finish()
}

impl ProcessRecording for Recording {
    fn output(&self, chunk: &[u8]) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if state.ticket.is_none() {
            return;
        }
        state.total += chunk.len();
        let room = OUTPUT_CAP_BYTES.saturating_sub(state.captured.len());
        if room == 0 {
            return;
        }
        let kept = &chunk[..chunk.len().min(room)];
        state.captured.extend_from_slice(kept);
    }
    fn ended(&self, exit_code: Option<i64>, sandbox_denied: bool) {
        let (output, total, ticket) = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            let Some(ticket) = state.ticket.take() else {
                return;
            };
            (std::mem::take(&mut state.captured), state.total, ticket)
        };
        let file = self.info.file.clone();
        let text = String::from_utf8_lossy(&output);
        let info = shell_info(&self.info, Some((exit_code, sandbox_denied)));
        let data = ObjectEncoder::new()
            .field("sessionID", &self.transcript.session_id)
            .field("shell", &info)
            .field(
                "output",
                &ObjectEncoder::new()
                    .field("output", text.as_ref())
                    .field("cursor", &(output.len() as f64))
                    .field("size", &(output.len() as f64))
                    .field("truncated", &(total > output.len()))
                    .finish(),
            )
            .finish();
        let publish = self.transcript.publish("session.shell.ended.1", data);
        ticket.enqueue(Box::pin(async move {
            let written = crate::exec::fs::write_owned(file, output).await;
            publish.await.and(written.map_err(|_| ()))
        }));
    }
}

impl Recorder for SessionTranscript {
    fn reserve(
        self: Arc<Self>,
        kind: RecordKind,
    ) -> BoxFuture<'static, Result<Box<dyn Record>, ExecutorError>> {
        Box::pin(async move {
            let capacity = match kind {
                RecordKind::Operation => &self.operations,
                RecordKind::Process => &self.processes,
                RecordKind::Denial => &self.denials,
            };
            let admission = Instant::now();
            let permit = capacity
                .acquire_owned(1)
                .await
                .map_err(|_| ExecutorError::session_closed())?;
            tracing::trace!(
                admission_us = admission.elapsed().as_micros() as u64,
                "CCA transcript admission"
            );
            let queue = self
                .queue
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone()
                .ok_or_else(ExecutorError::session_closed)?;
            let ticket = Ticket {
                queue,
                permit: Arc::new(permit),
                failed: self.failed.clone(),
            };
            Ok(Box::new(Slot {
                transcript: self.options.clone(),
                ticket,
            }) as Box<dyn Record>)
        })
    }
}

impl Record for Slot {
    fn process(self: Box<Self>, input: ProcessRecord) -> Arc<dyn ProcessRecording> {
        let id = crate::platform::identifier("sh_")
            .unwrap_or_else(|_| format!("sh_{}", super::encoding::random_hex(12)));
        let file = (self.transcript.shell_directory)().join(format!("{id}.out"));
        let parts = ShellInfoParts {
            id,
            command: input.command.clone(),
            cwd: input.cwd,
            shell: input.shell,
            file: file.clone(),
            started: now_ms(),
            thread_id: input.thread_id,
            tool_call_id: input.tool_call_id,
            process_id: input.process_id,
        };
        let started = ObjectEncoder::new()
            .field("sessionID", &self.transcript.session_id)
            .field("shell", &shell_info(&parts, None))
            .finish();
        let publish = self.transcript.publish("session.shell.started.1", started);
        let hook = self
            .transcript
            .command
            .clone()
            .map(|hook| hook(input.command));
        let ticket = self.ticket;
        ticket.enqueue(Box::pin(async move {
            let prepared = async {
                if let Some(parent) = file.parent() {
                    crate::exec::fs::create_dir_all(parent).await?;
                }
                crate::exec::fs::write(&file, b"").await
            }
            .await;
            let published = publish.await;
            if let Some(hook) = hook {
                hook.await;
            }
            published.and(prepared.map_err(|_| ()))
        }));
        Arc::new(Recording {
            transcript: self.transcript.clone(),
            info: parts,
            state: Mutex::new(RecordingState {
                ticket: Some(ticket),
                ..RecordingState::default()
            }),
        })
    }

    fn read(self: Box<Self>, path: &str, bytes: u64) {
        if !self.transcript.record_reads {
            return;
        }
        let dots = ObjectEncoder::new()
            .field("operation", "read")
            .field("path", path)
            .field("bytes", &(bytes as f64))
            .finish();
        self.transcript.synthetic(
            &self.ticket,
            format!("Read {bytes} bytes from {}", self.transcript.shown(path)).into(),
            dots,
        );
    }

    fn write(self: Box<Self>, input: WriteRecord) {
        let target = self.transcript.shown(&input.path);
        let text = match input.operation {
            WriteOperation::Write => {
                format!("Wrote {} bytes to {target}", input.bytes.unwrap_or(0))
            }
            WriteOperation::CreateDirectory => format!("Created directory {target}"),
            WriteOperation::Remove => format!("Removed {target}"),
            WriteOperation::Copy => format!(
                "Copied {target} to {}",
                self.transcript
                    .shown(input.destination.as_deref().unwrap_or(""))
            ),
        };
        let operation = match input.operation {
            WriteOperation::Write => "write",
            WriteOperation::CreateDirectory => "createDirectory",
            WriteOperation::Remove => "remove",
            WriteOperation::Copy => "copy",
        };
        let destination = input.destination.as_deref().map(LosslessString::from);
        let bytes = input.bytes.map(|bytes| bytes as f64);
        let dots = ObjectEncoder::new()
            .field("operation", operation)
            .field("path", input.path.as_str())
            .optional("destination", &destination)
            .optional("bytes", &bytes)
            .finish();
        let ticket = self.ticket;
        self.transcript.synthetic(&ticket, text.into(), dots);
        if let (Some(before), Some(after), Some(relative)) = (
            input.before,
            input.after,
            inside(&(self.transcript.directory)(), &input.path),
        ) {
            let transcript = self.transcript;
            ticket.enqueue(Box::pin(async move {
                let change = crate::exec::spawn_blocking(move || {
                    TranscriptOptions::file_change(relative, &before, &after)
                })
                .await
                .map_err(|_| ())?;
                if let Some(change) = change {
                    let data = ObjectEncoder::new()
                        .field("sessionID", &transcript.session_id)
                        .field("change", &change)
                        .finish();
                    transcript
                        .publish("session.file-change.recorded.1", data)
                        .await?;
                }
                Ok(())
            }));
        }
    }

    fn http(
        self: Box<Self>,
        method: &LosslessString,
        url: &LosslessString,
        status: Option<u16>,
        bytes: u64,
    ) {
        let parsed = url::Url::parse(&os_text(url)).ok();
        let origin = parsed
            .as_ref()
            .map(|url| url.origin().ascii_serialization())
            .unwrap_or_default();
        let origin = if origin == "null" {
            String::new()
        } else {
            origin
        };
        let pathname = parsed
            .as_ref()
            .map(|url| url.path().to_owned())
            .unwrap_or_default();
        let outcome = match status {
            None => "failed".to_owned(),
            Some(status) => format!("{status} ({bytes} bytes)"),
        };
        let status_value = status.map(|status| status as f64);
        let dots = ObjectEncoder::new()
            .field("operation", "http")
            .field("method", method)
            .field("origin", origin.as_str())
            .field("path", pathname.as_str())
            .optional("status", &status_value)
            .field("bytes", &(bytes as f64))
            .finish();
        self.transcript.synthetic(
            &self.ticket,
            concat(&[
                &"HTTP ".into(),
                method,
                &format!(" {origin}{pathname} → {outcome}").into(),
            ]),
            dots,
        );
    }

    fn denied(self: Box<Self>, action: &str, subject: &LosslessString, trace: &DecisionTrace) {
        let steps = trace
            .iter()
            .map(|step| {
                let request = step.request_id.as_deref().map(LosslessString::from);
                ObjectEncoder::new()
                    .field(
                        "kind",
                        match step.kind {
                            DecisionKind::Permission => "permission",
                            DecisionKind::Guardrail => "guardrail",
                        },
                    )
                    .optional("requestID", &request)
                    .field(
                        "reply",
                        match step.reply {
                            DecisionReply::Allow => "allow",
                            DecisionReply::Once => "once",
                            DecisionReply::Always => "always",
                            DecisionReply::Reject => "reject",
                            DecisionReply::Expired => "expired",
                        },
                    )
                    .field(
                        "by",
                        match step.by {
                            DecisionBy::Rule => "rule",
                            DecisionBy::User => "user",
                            DecisionBy::Auto => "auto",
                            DecisionBy::Expired => "expired",
                        },
                    )
                    .finish()
            })
            .collect::<Vec<_>>();
        let dots = ObjectEncoder::new()
            .field("operation", "denied")
            .field("action", action)
            .field("subject", subject)
            .field("trace", &JsonValue::Array(steps))
            .finish();
        let clipped = LosslessString::from_utf16(subject.code_units().take(200).collect());
        self.transcript.synthetic(
            &self.ticket,
            concat(&[&format!("Denied {action} ").into(), &clipped]),
            dots,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[compio::test]
    async fn cca_transcript_closed_sender_never_reports_successful_drain() {
        let store = crate::test_support::store();
        let transcript = SessionTranscript::new(TranscriptOptions {
            session_id: session::Id::new("ses_one").unwrap(),
            store: crate::session::store::Service::new(store.client()),
            directory: Arc::new(|| "/project".into()),
            shell_directory: Arc::new(PathBuf::new),
            command: None,
            record_reads: true,
        });
        let accepted = transcript
            .clone()
            .reserve(RecordKind::Operation)
            .await
            .unwrap();
        {
            let queue = transcript.queue.lock().unwrap();
            let sender = queue.as_ref().unwrap();
            assert_eq!(sender.capacity(), Some(QUEUE_CAPACITY));
            assert!(sender.close());
        }
        accepted.read("/project/test", 1);
        assert_eq!(transcript.shutdown().await, Err(ExecutorError::internal()));
        assert_eq!(transcript.shutdown().await, Err(ExecutorError::internal()));
    }
}
