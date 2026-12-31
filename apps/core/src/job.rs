use crate::exec::TaskHandle;
use crate::session::activity::{Source, Tracked, TrackedGuard};
use futures_util::FutureExt;
use see::sync as watch;
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    future::Future,
    pin::Pin,
    sync::{Arc, Weak},
    time::Duration,
};
use ycoding_schema::{JsonValue, LosslessString, ObjectEncoder, session};

const SHELL_OBSERVATION_LIMIT: usize = 8;
const SHELL_OBSERVATION_ID_BYTES: usize = 128;
const SHELL_COMMAND_PREVIEW_BYTES: usize = 160;

pub type Run = Pin<Box<dyn Future<Output = Result<String, String>> + Send>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Running,
    Completed,
    Error,
    Cancelled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackgroundReason {
    Request,
    Deadline,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    pub id: String,
    pub kind: String,
    pub title: Option<String>,
    pub status: Status,
    pub started_at: u64,
    pub completed_at: Option<u64>,
    pub output: Option<String>,
    pub error: Option<String>,
    pub metadata: Option<Map<String, Value>>,
}

pub struct StartInput {
    pub id: Option<String>,
    pub kind: String,
    pub title: Option<String>,
    pub metadata: Option<Map<String, Value>>,
    pub run: Run,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WaitResult {
    pub info: Option<Info>,
    pub timed_out: bool,
}

#[derive(Clone, Debug)]
pub struct BlockInput {
    pub id: String,
    pub session_id: session::Id,
    pub background_after: Option<Duration>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BlockResult {
    Finished(Info),
    Backgrounded {
        info: Info,
        reason: BackgroundReason,
    },
}

#[derive(Clone, Debug)]
struct Signal {
    info: Info,
    reason: BackgroundReason,
}

struct Active {
    stop: Option<crate::tools::code_mode::Cancellation>,
    sequence: u64,
    token: u64,
    info: Info,
    done: watch::Sender<Option<Info>>,
    backgrounded: watch::Sender<Option<Signal>>,
    task: Option<TaskHandle<()>>,
    blocking: HashMap<session::Id, usize>,
    is_backgrounded: bool,
    notice_pending: bool,
    reason: Option<BackgroundReason>,
}

impl Info {
    fn shell_session(&self) -> Option<session::Id> {
        if self.kind != "shell" {
            return None;
        }
        let id = self.metadata.as_ref()?.get("sessionID")?.as_str()?;
        session::Id::new(id).ok()
    }
}

#[derive(Default)]
struct State {
    jobs: HashMap<String, Active>,
    counter: u64,
}

#[derive(Default)]
struct Inner {
    state: Tracked<State>,
}

impl State {
    fn shell_sessions(&self, include_pending_notices: bool) -> BTreeSet<session::Id> {
        self.jobs
            .values()
            .filter(|job| {
                job.info.status == Status::Running
                    || (include_pending_notices && job.notice_pending)
            })
            .filter_map(|job| job.info.shell_session())
            .collect()
    }
}

#[derive(Clone, Default)]
pub struct Jobs(Arc<Inner>);

impl Jobs {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn list(&self) -> Vec<Info> {
        let state = self.0.lock();
        let mut jobs = state.jobs.values().collect::<Vec<_>>();
        jobs.sort_by_key(|job| (job.info.started_at, job.sequence));
        jobs.into_iter().map(|job| job.info.clone()).collect()
    }

    pub fn get(&self, id: &str) -> Option<Info> {
        self.0.lock().jobs.get(id).map(|job| job.info.clone())
    }

    pub fn outstanding_sessions(&self) -> BTreeSet<session::Id> {
        self.shell_sessions(true)
    }

    pub(crate) fn shell_sessions(&self, include_pending_notices: bool) -> BTreeSet<session::Id> {
        self.0.lock().shell_sessions(include_pending_notices)
    }

    pub(crate) fn shell_observation(&self, visible: impl Fn(&session::Id) -> bool) -> JsonValue {
        let state = self.0.lock();
        let mut count = 0;
        let mut selected = BTreeMap::new();
        for job in state.jobs.values() {
            if job.info.status != Status::Running {
                continue;
            }
            let Some(owner) = job.info.shell_session().filter(&visible) else {
                continue;
            };
            count += 1;
            if job.info.id.len() > SHELL_OBSERVATION_ID_BYTES
                || owner
                    .as_lossless()
                    .as_str()
                    .is_none_or(|id| id.len() > SHELL_OBSERVATION_ID_BYTES)
            {
                continue;
            }
            selected.insert(job.sequence, (job, owner));
            if selected.len() > SHELL_OBSERVATION_LIMIT {
                selected.pop_last();
            }
        }
        let jobs = selected
            .into_values()
            .map(|(job, owner)| {
                let preview = job.info.title.as_ref().map(|command| {
                    let end =
                        command.floor_char_boundary(SHELL_COMMAND_PREVIEW_BYTES.min(command.len()));
                    LosslessString::from(&command[..end])
                });
                let invocation = job.info.metadata.as_ref().and_then(|metadata| {
                    let id = metadata.get("invocationID")?.as_str()?;
                    (id.len() <= SHELL_OBSERVATION_ID_BYTES).then(|| LosslessString::from(id))
                });
                ObjectEncoder::new()
                    .field("sessionID", &owner)
                    .field("shellID", job.info.id.as_str())
                    .optional("invocationID", &invocation)
                    .field("backgrounded", &job.is_backgrounded)
                    .optional("commandPreview", &preview)
                    .finish()
            })
            .collect::<Vec<_>>();
        ObjectEncoder::new()
            .field("count", &(count as f64))
            .field("omitted", &((count - jobs.len()) as f64))
            .field("jobs", &jobs)
            .finish()
    }

    /// Publishes live shells as running and shells with an undelivered notice
    /// as owed whenever the job state changes.
    pub fn bind_live(&self, running: Source, owed: Source) {
        let ids = |sessions: BTreeSet<session::Id>| {
            sessions
                .into_iter()
                .map(|id| id.as_lossless().clone())
                .collect()
        };
        self.0.state.bind(move |state| {
            running.publish(ids(state.shell_sessions(false)));
            owed.publish(ids(state.shell_sessions(true)));
        });
    }

    pub fn notice_admitted(&self, id: &str) {
        if let Some(job) = self.0.lock().jobs.get_mut(id) {
            job.notice_pending = false;
        }
    }

    pub fn start(&self, input: StartInput) -> std::io::Result<Info> {
        self.start_with_stop(input, None)
    }

    pub(crate) fn request_stop(&self, id: &str) -> bool {
        let stop = self
            .0
            .lock()
            .jobs
            .get(id)
            .filter(|job| job.info.status == Status::Running)
            .and_then(|job| job.stop.clone());
        if let Some(stop) = stop {
            stop.cancel();
            return true;
        }
        false
    }

    pub(crate) fn start_with_stop(
        &self,
        input: StartInput,
        stop: Option<crate::tools::code_mode::Cancellation>,
    ) -> std::io::Result<Info> {
        let id = match input.id {
            Some(id) => id,
            None => crate::platform::identifier("job_")?,
        };
        let mut state = self.0.lock();
        if let Some(existing) = state.jobs.get(&id)
            && existing.info.status == Status::Running
        {
            if stop.is_some() {
                return Err(std::io::ErrorKind::AlreadyExists.into());
            }
            return Ok(existing.info.clone());
        }
        state.counter += 1;
        let (sequence, token) = (state.counter, state.counter);
        let info = Info {
            id: id.clone(),
            kind: input.kind,
            title: input.title,
            status: Status::Running,
            started_at: crate::platform::now() as u64,
            completed_at: None,
            output: None,
            error: None,
            metadata: input.metadata,
        };
        let task = crate::exec::spawn({
            let finisher = Finisher {
                inner: Arc::downgrade(&self.0),
                id: id.clone(),
                token,
                armed: true,
            };
            let run = input.run;
            async move { finisher.finish(run.await) }
        });
        state.jobs.insert(
            id,
            Active {
                stop,
                sequence,
                token,
                info: info.clone(),
                done: watch::channel(None).0,
                backgrounded: watch::channel(None).0,
                task: Some(task),
                blocking: HashMap::new(),
                is_backgrounded: false,
                notice_pending: false,
                reason: None,
            },
        );
        Ok(info)
    }

    pub async fn wait(&self, id: &str, timeout: Option<Duration>) -> WaitResult {
        let (snapshot, done) = {
            let state = self.0.lock();
            let Some(job) = state.jobs.get(id) else {
                return WaitResult {
                    info: None,
                    timed_out: false,
                };
            };
            if job.info.status != Status::Running {
                return WaitResult {
                    info: Some(job.info.clone()),
                    timed_out: false,
                };
            }
            (job.info.clone(), job.done.subscribe())
        };
        let timed_out = || WaitResult {
            info: Some(snapshot.clone()),
            timed_out: true,
        };
        let settled = |info: Option<Info>| WaitResult {
            info: Some(info.unwrap_or_else(|| snapshot.clone())),
            timed_out: false,
        };
        match timeout {
            None => settled(watched(done).await),
            Some(duration) if duration.is_zero() => timed_out(),
            Some(duration) => match crate::exec::timeout(duration, watched(done)).await {
                Ok(info) => settled(info),
                Err(_) => timed_out(),
            },
        }
    }

    pub async fn block(&self, input: BlockInput) -> Option<BlockResult> {
        self.block_inner(input, false).await
    }

    pub(crate) async fn block_owned(&self, input: BlockInput) -> Option<BlockResult> {
        self.block_inner(input, true).await
    }

    async fn block_inner(&self, input: BlockInput, owned: bool) -> Option<BlockResult> {
        let (done, backgrounded, token) = {
            let mut state = self.0.lock();
            let job = state.jobs.get_mut(&input.id)?;
            if job.info.status != Status::Running {
                return Some(BlockResult::Finished(job.info.clone()));
            }
            if job.is_backgrounded {
                return Some(BlockResult::Backgrounded {
                    info: job.info.clone(),
                    reason: job.reason.unwrap_or(BackgroundReason::Request),
                });
            }
            *job.blocking.entry(input.session_id.clone()).or_default() += 1;
            (
                job.done.subscribe(),
                job.backgrounded.subscribe(),
                job.token,
            )
        };
        let _release = Release {
            inner: self.0.clone(),
            id: input.id.clone(),
            session_id: input.session_id.clone(),
            token,
            owned,
        };
        let finished = async {
            let Some(info) = watched(done).await else {
                return std::future::pending::<BlockResult>().await;
            };
            if !self
                .0
                .lock()
                .jobs
                .get(&input.id)
                .is_some_and(|job| job.is_backgrounded)
            {
                return BlockResult::Finished(info);
            }
            match watched(backgrounded.clone()).await {
                Some(signal) => signal.into(),
                None => std::future::pending::<BlockResult>().await,
            }
        };
        let signalled = async {
            match watched(backgrounded.clone()).await {
                Some(signal) => signal.into(),
                None => std::future::pending::<BlockResult>().await,
            }
        };
        let deadline = async {
            let Some(after) = input.background_after else {
                return std::future::pending::<BlockResult>().await;
            };
            crate::exec::sleep(after).await;
            self.0.background(&input.id, BackgroundReason::Deadline);
            std::future::pending::<BlockResult>().await
        };
        let finished = finished.fuse();
        let signalled = signalled.fuse();
        let deadline = deadline.fuse();
        futures_util::pin_mut!(finished, signalled, deadline);
        Some(futures_util::select! {
            result = finished => result,
            result = signalled => result,
            result = deadline => result,
        })
    }

    pub fn background(&self, id: &str) -> Option<Info> {
        self.0.background(id, BackgroundReason::Request)
    }

    pub fn background_all(&self, session_id: &session::Id, kind: Option<&str>) -> Vec<Info> {
        let mut state = self.0.lock();
        let mut ids = state
            .jobs
            .iter()
            .filter(|(_, job)| {
                job.info.status == Status::Running
                    && !job.is_backgrounded
                    && kind.is_none_or(|kind| job.info.kind == kind)
                    && job.blocking.contains_key(session_id)
            })
            .map(|(id, job)| (job.sequence, id.clone()))
            .collect::<Vec<_>>();
        ids.sort();
        ids.into_iter()
            .filter_map(|(_, id)| {
                state
                    .jobs
                    .get_mut(&id)
                    .map(|job| job.background(BackgroundReason::Request))
            })
            .collect()
    }

    pub async fn cancel(&self, id: &str) -> Option<Info> {
        let (info, task) = self.cancel_active(id)?;
        if let Some(mut task) = task {
            task.abort();
            let _ = task.await;
        }
        Some(info)
    }

    pub(crate) fn mark_cancelled(&self, id: &str) {
        drop(self.cancel_active(id));
    }

    fn cancel_active(&self, id: &str) -> Option<(Info, Option<TaskHandle<()>>)> {
        let mut state = self.0.lock();
        let job = state.jobs.get_mut(id)?;
        let task = (job.info.status == Status::Running)
            .then(|| job.finish(Status::Cancelled))
            .flatten();
        Some((job.info.clone(), task))
    }

    pub(crate) fn settle_shell_notice(&self, id: &str, cancelled: bool) {
        let task = {
            let mut state = self.0.lock();
            let Some(job) = state.jobs.get_mut(id) else {
                return;
            };
            if job.info.status != Status::Running || job.info.kind != "shell" {
                return;
            }
            let status = if cancelled {
                Status::Cancelled
            } else {
                job.info.output = Some(String::new());
                Status::Completed
            };
            job.finish(status)
        };
        drop(task);
    }

    pub fn close(&self) {
        self.0.abort_all();
    }
    pub async fn shutdown(&self) -> std::io::Result<()> {
        let mut tasks = self
            .0
            .lock()
            .jobs
            .values_mut()
            .filter_map(|job| job.task.take())
            .collect::<Vec<_>>();
        for task in &mut tasks {
            task.abort();
        }
        for task in tasks {
            if task.await.is_err_and(|error| !error.is_cancelled()) {
                return Err(std::io::Error::other("Job shutdown failed"));
            }
        }
        Ok(())
    }
}

impl Inner {
    fn lock(&self) -> TrackedGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn background(&self, id: &str, reason: BackgroundReason) -> Option<Info> {
        let mut state = self.lock();
        let job = state.jobs.get_mut(id)?;
        if job.info.status != Status::Running {
            if job.info.kind != "shell" {
                return None;
            }
            job.notice_pending = true;
            return Some(job.info.clone());
        }
        if job.is_backgrounded {
            return Some(job.info.clone());
        }
        Some(job.background(reason))
    }

    fn abort_all(&self) {
        for job in self.lock().jobs.values_mut() {
            if let Some(mut task) = job.task.take() {
                task.abort();
            }
        }
    }

    fn settle(&self, id: &str, token: u64, result: Result<String, String>) {
        let mut state = self.lock();
        let Some(job) = state.jobs.get_mut(id) else {
            return;
        };
        if job.token != token || job.info.status != Status::Running {
            return;
        }
        job.blocking.clear();
        job.info.completed_at = Some(crate::platform::now() as u64);
        match result {
            Ok(output) => {
                job.info.status = Status::Completed;
                job.info.output = Some(output);
            }
            Err(error) => {
                job.info.status = Status::Error;
                job.info.error = Some(error);
            }
        }
        job.task = None;
        let _ = job.done.send_replace(Some(job.info.clone()));
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.abort_all();
    }
}

impl Active {
    fn finish(&mut self, status: Status) -> Option<TaskHandle<()>> {
        self.blocking.clear();
        self.info.status = status;
        self.info.completed_at = Some(crate::platform::now() as u64);
        let _ = self.done.send_replace(Some(self.info.clone()));
        self.task.take()
    }

    fn background(&mut self, reason: BackgroundReason) -> Info {
        self.is_backgrounded = true;
        self.notice_pending = self.info.kind == "shell";
        self.reason = Some(reason);
        self.blocking.clear();
        let _ = self.backgrounded.send_replace(Some(Signal {
            info: self.info.clone(),
            reason,
        }));
        self.info.clone()
    }
}

impl From<Signal> for BlockResult {
    fn from(signal: Signal) -> Self {
        Self::Backgrounded {
            info: signal.info,
            reason: signal.reason,
        }
    }
}

struct Finisher {
    inner: Weak<Inner>,
    id: String,
    token: u64,
    armed: bool,
}

impl Finisher {
    fn finish(mut self, result: Result<String, String>) {
        self.armed = false;
        if let Some(inner) = self.inner.upgrade() {
            inner.settle(&self.id, self.token, result);
        }
    }
}

impl Drop for Finisher {
    fn drop(&mut self) {
        if self.armed
            && std::thread::panicking()
            && let Some(inner) = self.inner.upgrade()
        {
            inner.settle(&self.id, self.token, Err("Job panicked".into()));
        }
    }
}

struct Release {
    inner: Arc<Inner>,
    id: String,
    session_id: session::Id,
    token: u64,
    owned: bool,
}

impl Drop for Release {
    fn drop(&mut self) {
        let mut state = self.inner.lock();
        let Some(job) = state.jobs.get_mut(&self.id) else {
            return;
        };
        if job.token != self.token || job.info.status != Status::Running || job.is_backgrounded {
            return;
        }
        match job.blocking.get_mut(&self.session_id) {
            Some(count) if *count > 1 => *count -= 1,
            Some(_) => {
                job.blocking.remove(&self.session_id);
            }
            None => {}
        }
        if self.owned && job.blocking.is_empty() {
            let task = job.finish(Status::Cancelled);
            drop(state);
            drop(task);
        }
    }
}

async fn watched<T: Clone>(mut receiver: watch::Receiver<Option<T>>) -> Option<T> {
    let waited = receiver
        .wait_for(Option::is_some)
        .await
        .map(|v| (*v).clone());
    match waited {
        Ok(value) => value,
        Err(_) => (*receiver.borrow_and_update()).clone(),
    }
}
