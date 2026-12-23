use crate::{convert, locations::LocationServices, services::Environment};
use maitake_sync::semaphore::OwnedPermit;
use prost::{Message, Name};
use std::{
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, PoisonError, atomic::AtomicBool},
    time::{Duration, Instant},
};
use ycoding_core::exec::{self, CorePool, ReadPool, TaskError, WritePriority};
use ycoding_core::ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, LosslessString, session,
};
use ycoding_protocol::connection::{RequestPriority, RequestTurns, request_priority};
use ycoding_protocol::{Asset, AssetMetadata, decode_compatible, decode_strict, limits, v5};

pub type Boxed<T> = Pin<Box<dyn Future<Output = T> + Send>>;

#[derive(Default)]
struct WriteSlotCounts {
    ordinary: usize,
    intent: usize,
    decision: usize,
}

pub(crate) struct WritePermit {
    counts: Arc<Mutex<WriteSlotCounts>>,
    priority: RequestPriority,
}

impl Drop for WritePermit {
    fn drop(&mut self) {
        let mut counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        match self.priority {
            RequestPriority::Ordinary => counts.ordinary -= 1,
            RequestPriority::Intent => counts.intent -= 1,
            RequestPriority::Decision => counts.decision -= 1,
        }
    }
}

#[allow(dead_code)]
pub(crate) enum SlotPermit {
    Read(OwnedPermit),
    Write(WritePermit),
}

pub(crate) struct WriteSlots {
    counts: Arc<Mutex<WriteSlotCounts>>,
}

impl WriteSlots {
    const TOTAL: usize = limits::PENDING_REQUESTS as usize;
    const RESERVED: usize = 4;

    pub(crate) fn new() -> Self {
        Self {
            counts: Arc::new(Mutex::new(WriteSlotCounts::default())),
        }
    }

    #[cfg(test)]
    pub(crate) fn available_permits(&self) -> usize {
        let counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        Self::TOTAL - (counts.ordinary + counts.intent + counts.decision)
    }

    pub(crate) fn acquire(&self, operation: &str) -> Option<WritePermit> {
        let priority = request_priority(operation);
        let mut counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        let used = counts.ordinary + counts.intent + counts.decision;
        let non_decision = counts.ordinary + counts.intent;
        let allowed = match priority {
            RequestPriority::Decision => used < Self::TOTAL,
            RequestPriority::Intent => {
                used < Self::TOTAL && non_decision < Self::TOTAL - Self::RESERVED
            }
            RequestPriority::Ordinary => {
                used < Self::TOTAL
                    && non_decision < Self::TOTAL - Self::RESERVED
                    && counts.ordinary < Self::TOTAL - 2 * Self::RESERVED
            }
        };
        if !allowed {
            return None;
        }
        match priority {
            RequestPriority::Ordinary => counts.ordinary += 1,
            RequestPriority::Intent => counts.intent += 1,
            RequestPriority::Decision => counts.decision += 1,
        }
        Some(WritePermit {
            counts: self.counts.clone(),
            priority,
        })
    }
}

pub(crate) fn operation_priority(operation_id: u32) -> RequestPriority {
    ycoding_protocol::OPERATIONS
        .iter()
        .find(|descriptor| descriptor.operation_id == operation_id)
        .map(|descriptor| request_priority(&descriptor.diagnostic_name))
        .unwrap_or(RequestPriority::Ordinary)
}

pub(crate) fn normal_response_headroom(priority: RequestPriority) -> u64 {
    const RESERVED_BYTES: u64 = 4 * 1024;
    match priority {
        RequestPriority::Decision => 0,
        RequestPriority::Intent => RESERVED_BYTES,
        RequestPriority::Ordinary => 2 * RESERVED_BYTES,
    }
}

pub(crate) fn governor_wake() -> &'static maitake_sync::WaitQueue {
    static DEMAND: std::sync::LazyLock<maitake_sync::WaitQueue> =
        std::sync::LazyLock::new(maitake_sync::WaitQueue::new);
    &DEMAND
}

pub(crate) async fn run_mutation<F>(
    session: Option<&str>,
    operation: &str,
    job: F,
) -> Result<(), TaskError>
where
    F: Future<Output = ()> + Send + 'static,
{
    let priority = match request_priority(operation) {
        RequestPriority::Ordinary => WritePriority::Ordinary,
        RequestPriority::Intent => WritePriority::Session,
        RequestPriority::Decision => {
            exec::governor::Governor::global().signal_control_input(std::time::Instant::now());
            WritePriority::Decision
        }
    };
    if priority != WritePriority::Ordinary
        && matches!(
            exec::governor::Governor::global().current().mode,
            exec::governor::Mode::Idle | exec::governor::Mode::Interactive
        )
    {
        governor_wake().wake();
    }
    match CorePool::global() {
        Some(pool) => {
            let core = match (priority, session) {
                (WritePriority::Decision, Some(key)) => {
                    pool.select_responsive_core(Some(pool.core_for_session(key)))
                }
                (WritePriority::Decision, None) => pool.select_responsive_core(None),
                (_, Some(key)) => pool.core_for_session(key),
                (_, None) => pool.select_responsive_core(None),
            };
            pool.spawn_write_bounded(core, priority, job).await.await
        }
        None => exec::spawn(exec::with_write_priority(priority, job)).await,
    }
}

pub(crate) async fn spawn_session_write<F, T>(session: &str, job: F) -> exec::TaskHandle<T>
where
    F: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    match CorePool::global() {
        Some(pool) => {
            pool.spawn_write_bounded(pool.core_for_session(session), WritePriority::Session, job)
                .await
        }
        None => exec::spawn(exec::with_write_priority(WritePriority::Session, job)),
    }
}

pub(crate) fn session_decision(operation: &str) -> bool {
    ycoding_protocol::connection::independent_session_decision(operation)
        || matches!(operation, "session.form.reply" | "session.form.cancel")
}

pub(crate) fn availability_read_deadline(operation: &str) -> Option<Instant> {
    matches!(
        operation,
        "session.get"
            | "session.list"
            | "session.status"
            | "session.outstanding"
            | "session.snapshot"
            | "workspace.list"
    )
    .then(|| Instant::now() + Duration::from_secs(4))
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ReadFailure {
    Worker(TaskError),
    Deadline,
}

pub(crate) async fn run_read<F>(
    pool: Option<Arc<CorePool>>,
    exclude: Option<usize>,
    worker_bound: Duration,
    deadline: Option<Instant>,
    job: F,
) -> Result<F::Output, ReadFailure>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let run = async {
        if let Some(read_pool) = ReadPool::global() {
            return read_pool
                .run_responsive(worker_bound, job)
                .await
                .map_err(ReadFailure::Worker);
        }
        match pool {
            Some(pool) => pool
                .read_responsive(exclude, worker_bound, job)
                .await
                .map_err(ReadFailure::Worker),
            None => exec::spawn(job).await.map_err(ReadFailure::Worker),
        }
    };
    match deadline {
        Some(deadline) => exec::timeout_at(deadline, run)
            .await
            .map_err(|_| ReadFailure::Deadline)?,
        None => run.await,
    }
}

pub(crate) fn spawn_read_stream(
    job: impl Future<Output = ()> + Send + 'static,
) -> exec::TaskHandle<()> {
    exec::spawn_local(async move {
        if let Err(error) = run_read(
            CorePool::global(),
            None,
            crate::liveness::STALL_BOUND,
            None,
            job,
        )
        .await
        {
            tracing::warn!(?error, "read stream worker stopped");
        }
    })
}

#[derive(Clone)]
pub(crate) struct CompletionSenders<T> {
    read: async_channel::Sender<T>,
    write: async_channel::Sender<T>,
    intent: async_channel::Sender<T>,
    decision: async_channel::Sender<T>,
}

impl<T> CompletionSenders<T> {
    pub(crate) fn read(&self) -> &async_channel::Sender<T> {
        &self.read
    }

    pub(crate) fn for_operation(
        &self,
        mutation: bool,
        operation: &str,
    ) -> &async_channel::Sender<T> {
        if !mutation {
            return &self.read;
        }
        match request_priority(operation) {
            RequestPriority::Decision => &self.decision,
            RequestPriority::Intent => &self.intent,
            RequestPriority::Ordinary => &self.write,
        }
    }
}

pub(crate) fn completion_channels<T>(
    capacity: usize,
) -> (CompletionSenders<T>, CompletionReceivers<T>) {
    let (read, reads) = async_channel::bounded(capacity);
    let (write, writes) = async_channel::bounded(capacity);
    let (intent, intents) = async_channel::bounded(capacity);
    let (decision, decisions) = async_channel::bounded(capacity);
    (
        CompletionSenders {
            read,
            write,
            intent,
            decision,
        },
        CompletionReceivers {
            read: reads,
            write: writes,
            intent: Some(intents),
            decision: Some(decisions),
            turns: RequestTurns::default(),
            read_streak: 0,
        },
    )
}

pub(crate) struct CompletionReceivers<T> {
    read: async_channel::Receiver<T>,
    write: async_channel::Receiver<T>,
    intent: Option<async_channel::Receiver<T>>,
    decision: Option<async_channel::Receiver<T>>,
    turns: RequestTurns,
    read_streak: u8,
}

#[derive(Clone, Copy)]
enum CompletionKind {
    Read,
    OrdinaryWrite,
    Intent,
    Decision,
}

impl<T> CompletionReceivers<T> {
    #[cfg(test)]
    pub(crate) fn new(read: async_channel::Receiver<T>, write: async_channel::Receiver<T>) -> Self {
        Self {
            read,
            write,
            intent: None,
            decision: None,
            turns: RequestTurns::default(),
            read_streak: 0,
        }
    }

    fn record(&mut self, kind: CompletionKind) {
        match kind {
            CompletionKind::Read => {
                self.turns.record(RequestPriority::Ordinary);
                self.read_streak = (self.read_streak + 1).min(4);
            }
            CompletionKind::OrdinaryWrite => {
                self.turns.record(RequestPriority::Ordinary);
                self.read_streak = 0;
            }
            CompletionKind::Intent => self.turns.record(RequestPriority::Intent),
            CompletionKind::Decision => self.turns.record(RequestPriority::Decision),
        }
    }

    fn try_recv_ordinary(&mut self, accept_reads: bool, accept_writes: bool) -> Option<T> {
        let first_read = self.read_streak < 4;
        for is_read in [first_read, !first_read] {
            if is_read {
                if accept_reads && let Ok(value) = self.read.try_recv() {
                    self.record(CompletionKind::Read);
                    return Some(value);
                }
            } else if accept_writes && let Ok(value) = self.write.try_recv() {
                self.record(CompletionKind::OrdinaryWrite);
                return Some(value);
            }
        }
        None
    }

    fn try_recv_available(&mut self, accept_reads: bool, accept_writes: bool) -> Option<T> {
        let mut order = [
            RequestPriority::Decision,
            RequestPriority::Intent,
            RequestPriority::Ordinary,
        ];
        order.sort_by_key(|a| std::cmp::Reverse(self.turns.rank(*a)));
        for priority in order {
            match priority {
                RequestPriority::Decision if accept_writes => {
                    if let Some(rx) = &self.decision
                        && let Ok(value) = rx.try_recv()
                    {
                        self.record(CompletionKind::Decision);
                        return Some(value);
                    }
                }
                RequestPriority::Intent if accept_writes => {
                    if let Some(rx) = &self.intent
                        && let Ok(value) = rx.try_recv()
                    {
                        self.record(CompletionKind::Intent);
                        return Some(value);
                    }
                }
                RequestPriority::Ordinary => {
                    if let Some(value) = self.try_recv_ordinary(accept_reads, accept_writes) {
                        return Some(value);
                    }
                }
                _ => {}
            }
        }
        None
    }

    pub(crate) async fn recv(&mut self) -> Result<T, async_channel::RecvError> {
        self.recv_available(true, true).await
    }

    pub(crate) async fn recv_available(
        &mut self,
        accept_reads: bool,
        accept_writes: bool,
    ) -> Result<T, async_channel::RecvError> {
        if let Some(value) = self.try_recv_available(accept_reads, accept_writes) {
            return Ok(value);
        }
        let (kind, result) = {
            use futures_util::future::{Either, select};
            let decision = std::pin::pin!(async {
                if accept_writes && let Some(rx) = &self.decision {
                    (CompletionKind::Decision, rx.recv().await)
                } else {
                    std::future::pending().await
                }
            });
            let intent = std::pin::pin!(async {
                if accept_writes && let Some(rx) = &self.intent {
                    (CompletionKind::Intent, rx.recv().await)
                } else {
                    std::future::pending().await
                }
            });
            let read = std::pin::pin!(async {
                if accept_reads {
                    (CompletionKind::Read, self.read.recv().await)
                } else {
                    std::future::pending().await
                }
            });
            let write = std::pin::pin!(async {
                if accept_writes {
                    (CompletionKind::OrdinaryWrite, self.write.recv().await)
                } else {
                    std::future::pending().await
                }
            });
            let prefer_intent = self.turns.rank(RequestPriority::Intent)
                > self.turns.rank(RequestPriority::Decision);
            let priority = std::pin::pin!(async {
                if prefer_intent {
                    match select(intent, decision).await {
                        Either::Left((value, _)) | Either::Right((value, _)) => value,
                    }
                } else {
                    match select(decision, intent).await {
                        Either::Left((value, _)) | Either::Right((value, _)) => value,
                    }
                }
            });
            let prefer_read = self.read_streak < 4;
            let ordinary = std::pin::pin!(async {
                if prefer_read {
                    match select(read, write).await {
                        Either::Left((value, _)) | Either::Right((value, _)) => value,
                    }
                } else {
                    match select(write, read).await {
                        Either::Left((value, _)) | Either::Right((value, _)) => value,
                    }
                }
            });
            let prefer_ordinary = self.turns.rank(RequestPriority::Ordinary)
                > self.turns.rank(RequestPriority::Decision);
            if prefer_ordinary {
                match select(ordinary, priority).await {
                    Either::Left((value, _)) | Either::Right((value, _)) => value,
                }
            } else {
                match select(priority, ordinary).await {
                    Either::Left((value, _)) | Either::Right((value, _)) => value,
                }
            }
        };
        if result.is_ok() {
            self.record(kind);
        }
        result
    }
}

type CustomAuthorizer =
    Arc<dyn Fn(&Environment, &v5::Request) -> Result<(), Failure> + Send + Sync>;
type Handler = Arc<dyn Fn(Invocation, Vec<u8>) -> Boxed<Result<Body, Failure>> + Send + Sync>;
type InvocationObserver = Box<dyn Fn(&v5::Request) + Send + Sync>;

enum Authorizer {
    Default,
    Custom(CustomAuthorizer),
}

pub struct Invocation {
    pub environment: Arc<Environment>,
    pub connection_id: String,
    pub scope: v5::Scope,
    pub request_id: String,
    pub remote: bool,
    pub mcp: Option<crate::connector::mcp::Access>,
    pub external: Option<ExternalAdmission>,
    pub cancelled: Arc<AtomicBool>,
}

#[derive(Clone)]
pub struct ExternalAdmission {
    admission: ycoding_core::dots::Admission,
    owner: Option<session::Id>,
}

impl ExternalAdmission {
    pub fn new(admission: ycoding_core::dots::Admission, owner: Option<session::Id>) -> Self {
        Self { admission, owner }
    }

    pub fn admission(&self) -> ycoding_core::dots::Admission {
        self.admission.clone()
    }

    pub(crate) fn validate(&self, environment: &Environment) -> Result<(), Failure> {
        self.admission
            .validate(
                &environment
                    .services
                    .core
                    .as_ref()
                    .ok_or_else(|| Failure::Unavailable("Core is not ready".into()))?
                    .sessions,
                self.owner.as_ref(),
            )
            .map_err(|_| Failure::Unauthorized("Native authority is unavailable".into()))
    }
}

impl Invocation {
    pub fn core(&self) -> Result<&crate::services::Core, Failure> {
        self.environment
            .services
            .core
            .as_ref()
            .ok_or_else(|| Failure::Unavailable("Core is not ready".into()))
    }

    pub fn location(
        &self,
        requested: Option<&v5::LocationQueryLocation>,
    ) -> Result<Arc<LocationServices>, Failure> {
        if self.remote {
            return self.remote_location(requested);
        }
        let core = self.core()?;
        let (directory, workspace) = self.location_key(requested)?;
        core.locations.location(&directory, workspace.as_ref())
    }

    pub async fn location_async(
        &self,
        requested: Option<&v5::LocationQueryLocation>,
    ) -> Result<Arc<LocationServices>, Failure> {
        if self.remote {
            return self.remote_location_async(requested).await;
        }
        let core = self.core()?;
        let (directory, workspace) = self.local_location_key(requested)?;
        core.locations
            .location_async(&directory, workspace.as_ref())
            .await
    }

    pub fn location_key(
        &self,
        requested: Option<&v5::LocationQueryLocation>,
    ) -> Result<(LosslessString, Option<LosslessString>), Failure> {
        if self.remote {
            let location = self.remote_location(requested)?;
            return Ok((
                location.info.directory.as_lossless().clone(),
                location
                    .info
                    .workspace_id
                    .as_ref()
                    .map(|id| id.as_lossless().clone()),
            ));
        }
        self.local_location_key(requested)
    }

    pub async fn location_key_async(
        &self,
        requested: Option<&v5::LocationQueryLocation>,
    ) -> Result<(LosslessString, Option<LosslessString>), Failure> {
        if self.remote {
            let location = self.remote_location_async(requested).await?;
            return Ok((
                location.info.directory.as_lossless().clone(),
                location
                    .info
                    .workspace_id
                    .as_ref()
                    .map(|id| id.as_lossless().clone()),
            ));
        }
        self.local_location_key(requested)
    }

    fn local_location_key(
        &self,
        requested: Option<&v5::LocationQueryLocation>,
    ) -> Result<(LosslessString, Option<LosslessString>), Failure> {
        let Some(v5::scope::Target::Location(scoped)) = &self.scope.target else {
            return Err(Failure::Invalid("request has no Location scope".into()));
        };
        let directory = convert::domain(scoped)?;
        if let Some(requested) = requested.and_then(|requested| requested.directory.as_ref())
            && convert::domain(requested)? != directory
        {
            return Err(Failure::Invalid(
                "Location scope and request parameter disagree".into(),
            ));
        }
        let workspace = requested
            .and_then(|requested| requested.workspace.as_ref())
            .map(convert::domain)
            .transpose()?;
        Ok((directory, workspace))
    }

    pub(crate) async fn location_info_async(
        &self,
        requested: Option<&v5::LocationQueryLocation>,
    ) -> Result<ycoding_core::ycoding_schema::location::Info, Failure> {
        let core = self.core()?;
        let (directory, workspace) = if self.remote {
            if requested.is_some_and(|query| query.directory.is_some() || query.workspace.is_some())
            {
                return Err(Failure::Forbidden(
                    "Remote input cannot select a Location".into(),
                ));
            }
            let reference =
                crate::remote_derived::target::recorded_location_async(core, &self.scope).await?;
            (
                reference.directory.as_lossless().clone(),
                reference.workspace_id.map(|id| id.as_lossless().clone()),
            )
        } else {
            self.local_location_key(requested)?
        };
        core.locations
            .info_async(&directory, workspace.as_ref())
            .await
    }

    pub(crate) async fn default_location_info_async(
        &self,
    ) -> Result<ycoding_core::ycoding_schema::location::Info, Failure> {
        let (directory, workspace) = self.default_location()?;
        self.core()?
            .locations
            .info_async(&directory, workspace.as_ref())
            .await
    }

    fn default_location(&self) -> Result<(LosslessString, Option<LosslessString>), Failure> {
        if let Some(location) = &self.core()?.platform_default_location {
            return Ok((
                location.directory.as_lossless().clone(),
                location
                    .workspace_id
                    .as_ref()
                    .map(|id| id.as_lossless().clone()),
            ));
        }
        let unavailable = || Failure::Unavailable("Default machine placement unavailable".into());
        let mut directory = std::env::current_dir().map_err(|_| unavailable())?;
        if directory.parent().is_none() {
            directory = self
                .core()?
                .roots
                .as_ref()
                .ok_or_else(unavailable)?
                .data
                .clone();
        }
        Ok((directory.to_str().ok_or_else(unavailable)?.into(), None))
    }

    pub(crate) async fn usage_location(
        &self,
        requested: Option<&v5::LocationQueryLocation>,
        refresh: bool,
    ) -> Result<Option<Arc<LocationServices>>, Failure> {
        let core = self.core()?;
        let load = |directory: &LosslessString, workspace: Option<&LosslessString>| {
            core.locations
                .prepare_usage_location(directory, workspace, refresh)
        };
        if !self.remote && !matches!(&self.scope.target, Some(v5::scope::Target::Machine(_))) {
            let (directory, workspace) = self.local_location_key(requested)?;
            return load(&directory, workspace.as_ref());
        }
        if self.remote
            && requested.is_some_and(|query| query.directory.is_some() || query.workspace.is_some())
        {
            return Err(Failure::Forbidden(
                "Remote input cannot select a Location".into(),
            ));
        }
        match &self.scope.target {
            Some(v5::scope::Target::Session(id)) => {
                let id = self.session(&convert::text(id))?;
                crate::remote_derived::target::prepare_session_usage(core, &id, refresh).await
            }
            Some(v5::scope::Target::Form(owner)) => {
                let id = self.form_session(&convert::text(owner))?;
                crate::remote_derived::target::prepare_session_usage(core, &id, refresh).await
            }
            Some(v5::scope::Target::Workspace(id)) => {
                crate::remote_derived::target::prepare_workspace_usage(
                    core,
                    &id.as_str().into(),
                    refresh,
                )
            }
            Some(v5::scope::Target::Machine(_)) => {
                let (directory, workspace) = self.default_location()?;
                if let Some(requested) = requested {
                    let requested_directory = requested
                        .directory
                        .as_ref()
                        .map(convert::domain)
                        .transpose()?;
                    let requested_workspace = requested
                        .workspace
                        .as_ref()
                        .map(convert::domain)
                        .transpose()?;
                    if requested_directory
                        .as_ref()
                        .is_some_and(|value| value != &directory)
                        || requested_workspace
                            .as_ref()
                            .is_some_and(|value| Some(value) != workspace.as_ref())
                    {
                        return Err(Failure::Invalid(
                            "Machine placement and request parameter disagree".into(),
                        ));
                    }
                }
                load(&directory, workspace.as_ref())
            }
            _ => Err(Failure::Forbidden(
                "Remote placement requires a backend scope".into(),
            )),
        }
    }

    async fn remote_location_async(
        &self,
        requested: Option<&v5::LocationQueryLocation>,
    ) -> Result<Arc<LocationServices>, Failure> {
        if requested.is_some_and(|query| query.directory.is_some() || query.workspace.is_some()) {
            return Err(Failure::Forbidden(
                "Remote input cannot select a Location".into(),
            ));
        }
        let core = self.core()?;
        match &self.scope.target {
            Some(v5::scope::Target::Session(id)) => {
                let id = self.session(&convert::text(id))?;
                Ok(crate::remote_derived::target::verify_async(core, &id)
                    .await?
                    .1)
            }
            Some(v5::scope::Target::Form(owner)) => {
                let id = self.form_session(&convert::text(owner))?;
                Ok(crate::remote_derived::target::verify_async(core, &id)
                    .await?
                    .1)
            }
            Some(v5::scope::Target::Workspace(id)) => {
                crate::remote_derived::target::activate_workspace_async(core, &id.as_str().into())
                    .await
            }
            Some(v5::scope::Target::Machine(_)) => {
                let directory = std::env::current_dir().map_err(|_| {
                    Failure::Unavailable("Default machine placement unavailable".into())
                })?;
                let directory = directory.to_str().ok_or_else(|| {
                    Failure::Unavailable("Default machine placement unavailable".into())
                })?;
                core.locations.location_async(&directory.into(), None).await
            }
            _ => Err(Failure::Forbidden(
                "Remote placement requires a backend scope".into(),
            )),
        }
    }

    fn remote_location(
        &self,
        requested: Option<&v5::LocationQueryLocation>,
    ) -> Result<Arc<LocationServices>, Failure> {
        if requested.is_some_and(|query| query.directory.is_some() || query.workspace.is_some()) {
            return Err(Failure::Forbidden(
                "Remote input cannot select a Location".into(),
            ));
        }
        let core = self.core()?;
        match &self.scope.target {
            Some(v5::scope::Target::Session(id)) => {
                let id = self.session(&convert::text(id))?;
                Ok(crate::remote_derived::target::verify(core, &id)?.1)
            }
            Some(v5::scope::Target::Form(owner)) => {
                let id = self.form_session(&convert::text(owner))?;
                Ok(crate::remote_derived::target::verify(core, &id)?.1)
            }
            Some(v5::scope::Target::Workspace(id)) => {
                crate::remote_derived::target::workspace(core, &id.as_str().into())
            }
            Some(v5::scope::Target::Machine(_)) => {
                let directory = std::env::current_dir().map_err(|_| {
                    Failure::Unavailable("Default machine placement unavailable".into())
                })?;
                let directory = directory.to_str().ok_or_else(|| {
                    Failure::Unavailable("Default machine placement unavailable".into())
                })?;
                core.locations.location(&directory.into(), None)
            }
            _ => Err(Failure::Forbidden(
                "Remote placement requires a backend scope".into(),
            )),
        }
    }

    pub fn form_session(&self, id: &v5::LosslessString) -> Result<session::Id, Failure> {
        let id = convert::domain(id)?;
        let Some(v5::scope::Target::Form(scoped)) = &self.scope.target else {
            return Err(Failure::Invalid("request has no Form scope".into()));
        };
        if id != LosslessString::from(scoped.as_str()) {
            return Err(Failure::Invalid(
                "Form scope and request parameter disagree".into(),
            ));
        }
        session::Id::decode(&JsonValue::String(id)).map_err(|_| {
            Failure::Invalid("Form scope must name a Session known to the backend".into())
        })
    }

    pub fn session(&self, id: &v5::LosslessString) -> Result<session::Id, Failure> {
        let id = convert::domain(id)?;
        let Some(v5::scope::Target::Session(scoped)) = &self.scope.target else {
            return Err(Failure::Invalid("request has no Session scope".into()));
        };
        if id != LosslessString::from(scoped.as_str()) {
            return Err(Failure::Invalid(
                "Session scope and request parameter disagree".into(),
            ));
        }
        session::Id::decode(&JsonValue::String(id))
            .map_err(|_| Failure::Invalid("invalid Session ID".into()))
    }
}

pub enum Settled {
    Result(v5::Result),
    Bulk(Bulk),
    Asset { metadata: v5::Result, bulk: Bulk },
}

pub struct Bulk {
    pub request_id: String,
    pub operation_id: u32,
    pub type_name: String,
    pub body: Vec<u8>,
    pub content_kind: v5::ContentKind,
}

pub struct Encoded<R> {
    bytes: Vec<u8>,
    _marker: std::marker::PhantomData<R>,
}

impl<R: Message + Name> Encoded<R> {
    pub(crate) fn byte_len(&self) -> usize {
        self.bytes.len()
    }

    pub fn validate(value: &R) -> Result<Self, &'static str> {
        let bytes = value.encode_to_vec();
        ycoding_protocol::validate_binary(&R::full_name(), &bytes).map_err(|error| error.0)?;
        Ok(Self {
            bytes,
            _marker: std::marker::PhantomData,
        })
    }
}

enum Body {
    Inline(Vec<u8>),
    Bulk(Vec<u8>),
    Validated(Vec<u8>),
    Asset(v5::AssetMetadataResult, Vec<u8>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Failure {
    Coordination {
        message: String,
        reason: &'static str,
    },
    CommandNotFound(ycoding_core::ycoding_schema::LosslessString),
    CommandEvaluation {
        command: ycoding_core::ycoding_schema::LosslessString,
        message: String,
    },
    SkillNotFound(ycoding_core::ycoding_schema::LosslessString),
    SkillConflictNotFound,
    ModelSwitchBlocked(Box<ycoding_core::ycoding_schema::session::ModelSwitchBlocked>),
    ShellNotFound(String),
    PtyNotFound(String),
    PtyConflict(String),
    PtyResourceLimit(String),
    ProjectCopy {
        message: String,
        force_required: bool,
    },
    IntegrationAuthorization,
    ConfigurationWrite(ycoding_core::resources::config::WriteError),
    ConfigurationPartial {
        target: ycoding_core::resources::config::Target,
        registration: bool,
    },
    FrontendPackage(ycoding_core::resources::frontend_package::Error),
    IntegrationCodeRequired,
    WellKnownDiscovery(String),
    McpServerNotFound(ycoding_core::ycoding_schema::LosslessString),
    ProviderNotFound(ycoding_core::ycoding_schema::LosslessString),
    GenerationUnavailable {
        message: String,
        service: Option<ycoding_core::ycoding_schema::LosslessString>,
    },
    TelemetryDisabled,
    RemoteEnrollment(v5::TypedPayload),
    Connector {
        code: i32,
        message: &'static str,
    },
    Invalid(String),
    DotsConversation {
        message: String,
        rejection: Option<Box<ycoding_core::ycoding_schema::dots::Rejection>>,
    },
    InvalidRequest {
        message: String,
        kind: &'static str,
    },
    InvalidField {
        message: String,
        field: &'static str,
    },
    Unauthorized(String),
    Forbidden(String),
    SessionNotFound(String),
    SessionBusy(String),
    QuestionNotFound(String),
    PermissionNotFound(String),
    GuardrailRequestNotFound(String),
    FormNotFound(String),
    ReviewItemNotFound(String),
    FormAlreadySettled(String),
    FormInvalidAnswer {
        id: String,
        message: String,
    },
    MessageNotFound {
        session: String,
        message: String,
    },
    MessageDelete {
        session: LosslessString,
        message: LosslessString,
        reason: Option<v5::MessageDeleteRefusedErrorReason>,
        diagnostic: &'static str,
    },
    PendingInputNotFound {
        session: ycoding_core::ycoding_schema::LosslessString,
        message: ycoding_core::ycoding_schema::LosslessString,
    },
    PendingInputInvalid(ycoding_core::ycoding_schema::LosslessString),
    HistoryPruned {
        session: ycoding_core::ycoding_schema::LosslessString,
        message: ycoding_core::ycoding_schema::LosslessString,
    },
    AttachmentNotFound,
    AttachmentTooLarge,
    InvalidCursor(String),
    Conflict(String),
    SessionPlacementConflict(String),
    GoalStaleCalculation(String),
    InstructionEntryValueTooLarge {
        actual_bytes: i64,
        max_bytes: i64,
        message: ycoding_core::ycoding_schema::LosslessString,
    },
    Unavailable(String),
    Unknown {
        message: String,
        reference: String,
    },
    ServiceUnavailable {
        service: &'static str,
        message: String,
    },
}

#[derive(Debug, PartialEq)]
pub enum RegistrationError {
    UnknownOperation(String),
    TypeMismatch(String),
    Duplicate(String),
}

struct Entry {
    descriptor: v5::OperationDescriptor,
    authorize: Authorizer,
    handler: Option<Handler>,
}

pub struct Dispatcher {
    entries: BTreeMap<u32, Entry>,
    local_invocations: Option<InvocationObserver>,
    #[cfg(test)]
    local_admissions: Option<InvocationObserver>,
}

impl Dispatcher {
    pub fn new(descriptors: Vec<v5::OperationDescriptor>) -> Self {
        Self {
            entries: descriptors
                .into_iter()
                .map(|descriptor| {
                    (
                        descriptor.operation_id,
                        Entry {
                            descriptor,
                            authorize: Authorizer::Default,
                            handler: None,
                        },
                    )
                })
                .collect(),
            local_invocations: None,
            #[cfg(test)]
            local_admissions: None,
        }
    }

    pub fn observe_local_invocations(
        &mut self,
        observer: impl Fn(&v5::Request) + Send + Sync + 'static,
    ) {
        self.local_invocations = Some(Box::new(observer));
    }

    #[cfg(test)]
    pub fn observe_local_admissions(
        &mut self,
        observer: impl Fn(&v5::Request) + Send + Sync + 'static,
    ) {
        self.local_admissions = Some(Box::new(observer));
    }

    pub fn descriptors(&self) -> Vec<v5::OperationDescriptor> {
        self.entries
            .values()
            .map(|entry| entry.descriptor.clone())
            .collect()
    }

    pub fn descriptor(&self, operation_id: u32) -> Option<&v5::OperationDescriptor> {
        self.entries
            .get(&operation_id)
            .map(|entry| &entry.descriptor)
    }

    pub fn operation_id(&self, name: &str) -> Option<u32> {
        self.entries
            .values()
            .find(|entry| entry.descriptor.diagnostic_name == name)
            .map(|entry| entry.descriptor.operation_id)
    }

    pub fn wired(&self) -> Vec<&str> {
        self.entries
            .values()
            .filter(|entry| entry.handler.is_some())
            .map(|entry| entry.descriptor.diagnostic_name.as_str())
            .collect()
    }

    pub fn unwired(&self) -> Vec<&str> {
        self.entries
            .values()
            .filter(|entry| entry.handler.is_none())
            .map(|entry| entry.descriptor.diagnostic_name.as_str())
            .collect()
    }

    pub fn authorize<F>(&mut self, name: &str, authorizer: F) -> Result<(), RegistrationError>
    where
        F: Fn(&Environment, &v5::Request) -> Result<(), Failure> + Send + Sync + 'static,
    {
        self.entry(name)?.authorize = Authorizer::Custom(Arc::new(authorizer));
        Ok(())
    }

    pub fn handle<Q, R, F, Fut>(&mut self, name: &str, handler: F) -> Result<(), RegistrationError>
    where
        Q: Message + Name + Default + 'static,
        R: Message + Name + 'static,
        F: Fn(Invocation, Q) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<R, Failure>> + Send + 'static,
    {
        self.register_handler(name, handler, false)
    }

    pub fn replace<Q, R, F, Fut>(&mut self, name: &str, handler: F) -> Result<(), RegistrationError>
    where
        Q: Message + Name + Default + 'static,
        R: Message + Name + 'static,
        F: Fn(Invocation, Q) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<R, Failure>> + Send + 'static,
    {
        self.register_handler(name, handler, true)
    }

    fn register_handler<Q, R, F, Fut>(
        &mut self,
        name: &str,
        handler: F,
        allow_replace: bool,
    ) -> Result<(), RegistrationError>
    where
        Q: Message + Name + Default + 'static,
        R: Message + Name + 'static,
        F: Fn(Invocation, Q) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<R, Failure>> + Send + 'static,
    {
        let entry = self.entry(name)?;
        if entry.descriptor.request_type != Q::full_name()
            || entry.descriptor.result_type != R::full_name()
        {
            return Err(RegistrationError::TypeMismatch(name.into()));
        }
        if !allow_replace && entry.handler.is_some() {
            return Err(RegistrationError::Duplicate(name.into()));
        }
        let handler = Arc::new(handler);
        entry.handler = Some(Arc::new(move |invocation, payload| {
            let handler = handler.clone();
            Box::pin(async move {
                let decode = if invocation.remote && invocation.mcp.is_none() {
                    decode_compatible::<Q>
                } else {
                    decode_strict::<Q>
                };
                let query = decode(&payload)
                    .map_err(|_| Failure::Invalid("malformed request payload".into()))?;
                handler(invocation, query)
                    .await
                    .map(|result| Body::Inline(result.encode_to_vec()))
            })
        }));
        Ok(())
    }

    pub fn handle_encoded<Q, R, F, Fut>(
        &mut self,
        name: &str,
        handler: F,
    ) -> Result<(), RegistrationError>
    where
        Q: Message + Name + Default + 'static,
        R: Message + Name + Default + 'static,
        F: Fn(Invocation, Q) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Encoded<R>, Failure>> + Send + 'static,
    {
        let entry = self.entry(name)?;
        if entry.descriptor.request_type != Q::full_name()
            || entry.descriptor.result_type != R::full_name()
        {
            return Err(RegistrationError::TypeMismatch(name.into()));
        }
        if entry.handler.is_some() {
            return Err(RegistrationError::Duplicate(name.into()));
        }
        let handler = Arc::new(handler);
        entry.handler = Some(Arc::new(move |invocation, payload| {
            let handler = handler.clone();
            Box::pin(async move {
                let decode = if invocation.remote && invocation.mcp.is_none() {
                    decode_compatible::<Q>
                } else {
                    decode_strict::<Q>
                };
                let query = decode(&payload)
                    .map_err(|_| Failure::Invalid("malformed request payload".into()))?;
                handler(invocation, query)
                    .await
                    .map(|encoded| Body::Validated(encoded.bytes))
            })
        }));
        Ok(())
    }

    pub fn handle_asset<Q, R, F, Fut>(
        &mut self,
        name: &str,
        handler: F,
    ) -> Result<(), RegistrationError>
    where
        Q: Message + Name + Default + 'static,
        R: AssetMetadata + 'static,
        F: Fn(Invocation, Q) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Asset<R>, Failure>> + Send + 'static,
    {
        let entry = self.entry(name)?;
        if entry.descriptor.request_type != Q::full_name()
            || entry.descriptor.result_type != R::full_name()
            || entry.descriptor.streaming != v5::Streaming::AssetBulk as i32
        {
            return Err(RegistrationError::TypeMismatch(name.into()));
        }
        if entry.handler.is_some() {
            return Err(RegistrationError::Duplicate(name.into()));
        }
        let handler = Arc::new(handler);
        entry.handler = Some(Arc::new(move |invocation, payload| {
            let handler = handler.clone();
            Box::pin(async move {
                let decode = if invocation.remote && invocation.mcp.is_none() {
                    decode_compatible::<Q>
                } else {
                    decode_strict::<Q>
                };
                let query = decode(&payload)
                    .map_err(|_| Failure::Invalid("malformed request payload".into()))?;
                let asset = handler(invocation, query).await?;
                let (metadata, bytes) = asset
                    .into_wire()
                    .map_err(|error| Failure::Invalid(error.to_string()))?;
                Ok(Body::Asset(metadata, bytes))
            })
        }));
        Ok(())
    }

    pub async fn invoke(
        &self,
        environment: Arc<Environment>,
        connection_id: String,
        request: v5::Request,
    ) -> Option<Settled> {
        let entry = self.entries.get(&request.operation_id)?;
        if !entry
            .descriptor
            .roles
            .contains(&(v5::PeerRole::LocalClient as i32))
        {
            return None;
        }
        if let Some(observer) = &self.local_invocations {
            observer(&request);
        }
        let request_id = request.request_id.clone();
        let admission_log = PromptAdmissionLog::for_request(entry, &request);
        #[cfg(test)]
        if let Some(observer) = &self.local_admissions {
            observer(&request);
        }
        let outcome = run(
            entry,
            environment,
            connection_id,
            request,
            false,
            None,
            None,
            Arc::new(AtomicBool::new(false)),
        )
        .await;
        if let Some(log) = admission_log {
            log.record(&request_id, &outcome);
        }
        Some(settle(&entry.descriptor, request_id, outcome))
    }

    pub(crate) async fn invoke_external(
        &self,
        environment: Arc<Environment>,
        connection_id: String,
        request: v5::Request,
        external: ExternalAdmission,
    ) -> Option<Settled> {
        let entry = self.entries.get(&request.operation_id)?;
        if !entry.descriptor.roles.iter().any(|role| {
            *role == v5::PeerRole::Relay as i32 || *role == v5::PeerRole::LocalClient as i32
        }) {
            return None;
        }
        let request_id = request.request_id.clone();
        let outcome = run(
            entry,
            environment,
            connection_id,
            request,
            false,
            None,
            Some(external),
            Arc::new(AtomicBool::new(false)),
        )
        .await;
        Some(settle(&entry.descriptor, request_id, outcome))
    }

    pub async fn invoke_remote(
        &self,
        environment: Arc<Environment>,
        connection_id: String,
        peer: &crate::connector::Peer,
        request: v5::Request,
    ) -> Option<Settled> {
        self.dispatch_remote(environment, connection_id, peer, request, None)
            .await
    }

    pub(crate) async fn dispatch_mcp(
        &self,
        environment: Arc<Environment>,
        connection_id: String,
        peer: &crate::connector::Peer,
        request: v5::Request,
        access: crate::connector::mcp::Access,
    ) -> Option<Settled> {
        self.dispatch_remote(environment, connection_id, peer, request, Some(access))
            .await
    }

    async fn dispatch_remote(
        &self,
        environment: Arc<Environment>,
        connection_id: String,
        peer: &crate::connector::Peer,
        request: v5::Request,
        mcp: Option<crate::connector::mcp::Access>,
    ) -> Option<Settled> {
        let entry = self.entries.get(&request.operation_id)?;
        if !entry
            .descriptor
            .roles
            .contains(&(v5::PeerRole::Relay as i32))
            || !entry
                .descriptor
                .roles
                .contains(&(v5::PeerRole::RemoteClient as i32))
        {
            return None;
        }
        let request_id = request.request_id.clone();
        let admission_log = PromptAdmissionLog::for_request(entry, &request);
        let authorized = if peer.authorized()
            && mcp
                .as_ref()
                .is_none_or(|access| access.authorized(&connection_id, peer))
        {
            let validate = if mcp.is_none() {
                ycoding_protocol::validate_compatible
            } else {
                ycoding_protocol::validate_binary
            };
            let validated = validate(&entry.descriptor.request_type, &request.payload)
                .map_err(|_| Failure::Invalid("Invalid remote payload".into()));
            match validated {
                Ok(()) => {
                    crate::connector::operations::authorize(
                        &environment,
                        &entry.descriptor,
                        &request,
                    )
                    .await
                }
                Err(error) => Err(error),
            }
        } else {
            Err(Failure::Unauthorized(
                "Remote peer is no longer authenticated".into(),
            ))
        };
        let outcome = match authorized {
            Ok(())
                if entry.descriptor.streaming == v5::Streaming::Events as i32
                    && !matches!(
                        entry.descriptor.diagnostic_name.as_str(),
                        "event.subscribe" | "session.log"
                    ) =>
            {
                Err(Failure::Unavailable(
                    "Canonical remote stream binding is not ready".into(),
                ))
            }
            Ok(()) => {
                let cancelled = mcp.as_ref().map_or_else(
                    || Arc::new(AtomicBool::new(false)),
                    |access| access.cancellation(),
                );
                run(
                    entry,
                    environment,
                    connection_id,
                    request,
                    true,
                    mcp,
                    None,
                    cancelled,
                )
                .await
            }
            Err(error) => Err(error),
        };
        if let Some(log) = admission_log {
            log.record(&request_id, &outcome);
        }
        Some(settle(&entry.descriptor, request_id, outcome))
    }

    fn entry(&mut self, name: &str) -> Result<&mut Entry, RegistrationError> {
        self.entries
            .values_mut()
            .find(|entry| entry.descriptor.diagnostic_name == name)
            .ok_or_else(|| RegistrationError::UnknownOperation(name.into()))
    }
}

struct PromptAdmissionLog {
    session_ref: Option<String>,
}

impl PromptAdmissionLog {
    fn for_request(entry: &Entry, request: &v5::Request) -> Option<Self> {
        use ycoding_core::session::prompt_cache::sha256;

        (entry.descriptor.diagnostic_name == "session.prompt"
            && tracing::enabled!(tracing::Level::INFO))
        .then(|| Self {
            session_ref: match &request.scope.target {
                Some(v5::scope::Target::Session(id)) => Some(sha256(id)),
                _ => None,
            },
        })
    }

    fn record(self, request_id: &str, result: &Result<Body, Failure>) {
        use ycoding_core::session::prompt_cache::sha256;

        let (outcome, reason, input_ref) = match result {
            Ok(body) => {
                let pending = match body {
                    Body::Inline(bytes) | Body::Bulk(bytes) | Body::Validated(bytes) => {
                        v5::SessionPromptResult::decode(bytes.as_slice()).ok()
                    }
                    Body::Asset(..) => None,
                };
                let outcome = if pending.as_ref().is_some_and(|result| {
                    result.data.delivery == v5::SessionAdmissionReceiptDelivery::Queue as i32
                }) {
                    "queued"
                } else {
                    "accepted"
                };
                let input_ref = pending
                    .and_then(|result| convert::domain(&result.data.id).ok())
                    .and_then(|id| id.to_utf8().ok().map(|id| sha256(&id)));
                (outcome, "admitted", input_ref)
            }
            Err(error) => (
                "rejected",
                match error {
                    Failure::InvalidField { field: "files", .. } => "attachment_invalid",
                    Failure::Invalid(_)
                    | Failure::InvalidField { .. }
                    | Failure::InvalidRequest { .. } => "invalid_request",
                    Failure::SessionNotFound(_) => "session_not_found",
                    Failure::Unauthorized(_) => "unauthorized",
                    Failure::Connector { code: 6, .. } => "subagent_read_only",
                    Failure::Forbidden(_) | Failure::Connector { .. } => "forbidden",
                    Failure::Conflict(_) | Failure::SessionBusy(_) => "conflict",
                    Failure::Unavailable(_) | Failure::ServiceUnavailable { .. } => "unavailable",
                    _ => "rejected",
                },
                None,
            ),
        };
        tracing::info!(
            parent: None,
            outcome,
            reason,
            request_ref = sha256(request_id).as_str(),
            session_ref = self.session_ref.as_deref(),
            input_ref = input_ref.as_deref(),
            "prompt admission"
        );
    }
}

#[allow(clippy::too_many_arguments)]
async fn run(
    entry: &Entry,
    environment: Arc<Environment>,
    connection_id: String,
    request: v5::Request,
    remote: bool,
    mcp: Option<crate::connector::mcp::Access>,
    external: Option<ExternalAdmission>,
    cancelled: Arc<AtomicBool>,
) -> Result<Body, Failure> {
    match &entry.authorize {
        Authorizer::Default => {
            session_exists(&environment, &request, &entry.descriptor).await?;
        }
        Authorizer::Custom(authorize) => {
            authorize(&environment, &request)?;
        }
    }
    if let Some(external) = &external {
        external.validate(&environment)?;
    }
    let handler = entry.handler.as_ref().ok_or_else(|| {
        Failure::Unavailable(format!(
            "{} has no Core service wired to the local bridge",
            entry.descriptor.diagnostic_name
        ))
    })?;
    let body = handler(
        Invocation {
            environment,
            connection_id,
            scope: request.scope,
            request_id: request.request_id,
            remote,
            mcp,
            external,
            cancelled,
        },
        request.payload,
    )
    .await?;
    let (body, already_validated) = match body {
        Body::Inline(body) | Body::Bulk(body) => (body, false),
        Body::Validated(body) => (body, true),
        Body::Asset(metadata, bytes) => return Ok(Body::Asset(metadata, bytes)),
    };
    let inline = body.len() as u64 <= limits::INLINE_BODY_BYTES;
    let bulk = entry.descriptor.streaming == v5::Streaming::TypedBulk as i32
        && body.len() as u64 <= limits::BULK_MESSAGE_BYTES;
    let bounded = if inline || bulk {
        if already_validated {
            Ok(())
        } else {
            ycoding_protocol::validate_binary(&entry.descriptor.result_type, &body)
                .map_err(|error| error.0)
        }
    } else {
        Err("byte limit")
    };
    if let Err(reason) = bounded {
        tracing::warn!(
            operation = %entry.descriptor.diagnostic_name,
            reason,
            "result refused because it is not representable on the wire"
        );
        let message = match reason {
            "byte limit" | "field count limit" => "result exceeds the typed message bound",
            _ => "result is not representable on the wire",
        };
        return Err(Failure::Unavailable(message.into()));
    }
    Ok(if inline {
        Body::Inline(body)
    } else {
        Body::Bulk(body)
    })
}

fn settle(
    descriptor: &v5::OperationDescriptor,
    request_id: String,
    outcome: Result<Body, Failure>,
) -> Settled {
    let outcome = match outcome {
        Ok(Body::Asset(metadata, body)) => {
            return Settled::Asset {
                metadata: v5::Result {
                    request_id: request_id.clone(),
                    operation_id: descriptor.operation_id,
                    settlement: descriptor.settlement,
                    outcome: Some(v5::result::Outcome::AssetMetadata(metadata)),
                },
                bulk: Bulk {
                    request_id,
                    operation_id: descriptor.operation_id,
                    type_name: descriptor.result_type.clone(),
                    body,
                    content_kind: v5::ContentKind::Asset,
                },
            };
        }
        Ok(Body::Bulk(body)) => {
            return Settled::Bulk(Bulk {
                request_id,
                operation_id: descriptor.operation_id,
                type_name: descriptor.result_type.clone(),
                body,
                content_kind: v5::ContentKind::TypedMessage,
            });
        }
        Ok(Body::Inline(payload) | Body::Validated(payload)) => {
            v5::result::Outcome::Success(v5::TypedPayload {
                type_name: descriptor.result_type.clone(),
                payload,
            })
        }
        Err(failure) => v5::result::Outcome::Error(failure.payload(descriptor)),
    };
    Settled::Result(v5::Result {
        request_id,
        operation_id: descriptor.operation_id,
        settlement: descriptor.settlement,
        outcome: Some(outcome),
    })
}

pub(crate) async fn session_info_for_control(
    core: &crate::Core,
    id: &session::Id,
    control: bool,
) -> Result<Option<session::Info>, ycoding_core::ycoding_store::Error> {
    if !control {
        return core
            .sessions
            .get_cached_async(id)
            .await
            .map(|entry| entry.map(|entry| entry.info.clone()));
    }
    match core.sessions.index_snapshot() {
        Ok(snapshot) => Ok(snapshot
            .get(id.as_lossless())
            .map(|entry| entry.info.clone())),
        Err(error) if !ycoding_core::session::index::is_recovering(&error) => Err(error),
        Err(_) => {
            let client = core.locations.client().clone();
            let id = id.clone();
            exec::spawn_blocking(move || {
                use ycoding_core::ycoding_store::{KeyPart, session::SessionTable, tuple_key};
                let snapshot = client.control_snapshot()?;
                let key = tuple_key(&[KeyPart::String(id.as_lossless())]);
                snapshot
                    .get::<SessionTable>(&key)?
                    .map(|row| ycoding_core::session::info::from_row(&row))
                    .transpose()
            })
            .await
            .map_err(|error| {
                if error.is_overloaded() {
                    ycoding_core::ycoding_store::Error::QueueFull
                } else {
                    ycoding_core::ycoding_store::Error::Closed
                }
            })?
        }
    }
}

async fn session_exists(
    environment: &Environment,
    request: &v5::Request,
    descriptor: &v5::OperationDescriptor,
) -> Result<(), Failure> {
    let Some(v5::scope::Target::Session(id)) = &request.scope.target else {
        return Ok(());
    };
    let Some(core) = &environment.services.core else {
        return Err(Failure::Unavailable("Core is not ready".into()));
    };
    let session = session::Id::decode(&JsonValue::String(LosslessString::from(id.as_str())))
        .map_err(|_| Failure::Invalid("invalid Session ID".into()))?;
    let operation = descriptor.diagnostic_name.as_str();
    let mutation = descriptor.mutation == v5::MutationClass::Mutation as i32;
    let control = request_priority(operation) == RequestPriority::Decision;
    match session_info_for_control(core, &session, control).await {
        Ok(Some(info))
            if info.scope == ycoding_core::ycoding_schema::session_scope::Scope::Standalone
                && !matches!(
                    operation,
                    "session.get"
                        | "session.permission.create"
                        | "session.permission.list"
                        | "session.permission.get"
                        | "session.permission.reply"
                        | "session.permission.reject"
                ) =>
        {
            Err(Failure::Invalid(
                "Standalone Session operation is unavailable".into(),
            ))
        }
        Ok(Some(info)) => {
            if mutation
                && operation.starts_with("session.")
                && !matches!(
                    operation,
                    "session.archive"
                        | "session.unarchive"
                        | "session.team.shell.control"
                        | "session.remove"
                        | "session.interrupt"
                        | "session.turn.interrupt"
                        | "session.autonomy.set"
                        | "session.review.decide"
                        | "session.permission.reply"
                        | "session.permission.reject"
                        | "session.question.reply"
                        | "session.question.reject"
                        | "session.guardrail.request.reply"
                        | "session.guardrail.request.cancel"
                        | "session.guardrail.request.retry"
                        | "session.subagent.answer"
                )
                && info.scope != ycoding_core::ycoding_schema::session_scope::Scope::Standalone
            {
                core.locations.session_async(&session).await?;
            }
            Ok(())
        }
        Ok(None) if operation == "session.remove" => Ok(()),
        Ok(None) => Err(Failure::SessionNotFound(id.clone())),
        Err(error) => Err(crate::handlers::store_failure(error, &session)),
    }
}

pub(crate) fn storage_read(operation: &str) -> bool {
    ycoding_protocol::OPERATIONS.iter().any(|descriptor| {
        descriptor.diagnostic_name == operation
            && descriptor.mutation == v5::MutationClass::Read as i32
    })
}

impl Failure {
    pub(crate) fn payload(self, descriptor: &v5::OperationDescriptor) -> v5::TypedPayload {
        if descriptor
            .error_types
            .contains(&v5::ConnectorError::full_name())
        {
            let read = descriptor.mutation == v5::MutationClass::Read as i32;
            let internal = v5::ConnectorErrorCode::InternalError as i32;
            let (code, message) = match self {
                Failure::Connector { code: 10, message } if read => (internal, message),
                Failure::Connector { code, message } => (code, message),
                Failure::Unauthorized(_) => (14, "Remote authentication required"),
                Failure::Forbidden(_) => (12, "Remote operation forbidden"),
                Failure::SessionNotFound(_) => (5, "Session is not available on this backend"),
                Failure::Unavailable(_) | Failure::ServiceUnavailable { .. } if read => {
                    (internal, "Required backend service unavailable")
                }
                Failure::Unavailable(_) => (10, "Required backend service unavailable"),
                Failure::MessageNotFound { .. }
                | Failure::PendingInputNotFound { .. }
                | Failure::FormNotFound(_)
                | Failure::ReviewItemNotFound(_)
                | Failure::QuestionNotFound(_)
                | Failure::PermissionNotFound(_)
                | Failure::GuardrailRequestNotFound(_) => (7, "Requested record not found"),
                _ => (1, "Invalid remote request"),
            };
            return encoded(v5::ConnectorError {
                code,
                message: convert::text(message),
            });
        }
        let declared = |name: String| descriptor.error_types.contains(&name);
        match self {
            Failure::ConfigurationWrite(error) => encoded(v5::ConfigurationWriteError {
                tag: 1,
                code: match error {
                    ycoding_core::resources::config::WriteError::InvalidConfig => 1,
                    ycoding_core::resources::config::WriteError::ScopeNotAllowed => 2,
                    ycoding_core::resources::config::WriteError::ProviderCollision => 3,
                    ycoding_core::resources::config::WriteError::WriteFailed => 4,
                },
            }),
            Failure::ConfigurationPartial {
                target,
                registration,
            } => encoded(v5::ConfigurationPartialFailure {
                tag: 1,
                target: crate::config_ops::target(&target),
                stage: if registration { 2 } else { 1 },
            }),
            Failure::FrontendPackage(error) => encoded(v5::FrontendPackageError {
                tag: 1,
                code: match error {
                    ycoding_core::resources::frontend_package::Error::InvalidPackage => 1,
                    ycoding_core::resources::frontend_package::Error::PermissionDenied => 2,
                    ycoding_core::resources::frontend_package::Error::InstallFailed => 3,
                    ycoding_core::resources::frontend_package::Error::EntrypointMissing => 4,
                    ycoding_core::resources::frontend_package::Error::IntegrityFailed => 5,
                },
            }),
            Failure::CommandNotFound(command) if declared(v5::CommandNotFoundError::full_name()) => {
                encoded(v5::CommandNotFoundError {
                    tag: 1,
                    command: convert::wire(&command),
                    message: convert::text("Command not found"),
                })
            }
            Failure::CommandEvaluation { command, message }
                if declared(v5::CommandEvaluationError::full_name()) =>
            {
                encoded(v5::CommandEvaluationError {
                    tag: 1,
                    command: convert::wire(&command),
                    message: convert::text(&message),
                })
            }
            Failure::SkillNotFound(skill) if declared(v5::SkillNotFoundError::full_name()) => {
                encoded(v5::SkillNotFoundError {
                    tag: 1,
                    skill: convert::wire(&skill),
                    message: convert::text("Skill not found"),
                })
            }
            Failure::SkillConflictNotFound
                if declared(v5::SkillConflictNotFoundError::full_name()) =>
            {
                encoded(v5::SkillConflictNotFoundError {
                    tag: 1,
                    message: convert::text("Active skill conflict not found"),
                })
            }
            Failure::ModelSwitchBlocked(blocked)
                if declared(v5::ModelSwitchBlockedError::full_name()) =>
            {
                encoded(v5::ModelSwitchBlockedError {
                    tag: 1,
                    status: 1,
                    current_model: convert::model_ref(
                        &ycoding_core::ycoding_schema::DomainEncode::encode(&blocked.current_model),
                    )
                    .expect("typed model"),
                    target_model: convert::model_ref(
                        &ycoding_core::ycoding_schema::DomainEncode::encode(&blocked.target_model),
                    )
                    .expect("typed model"),
                    current_context_tokens: blocked.current_context_tokens.get() as u64,
                    target_safe_input_tokens: blocked.target_safe_input_tokens.get() as u64,
                    required_reduction_tokens: blocked.required_reduction_tokens.get() as u64,
                    maximum_safe_summary_boundary: blocked
                        .maximum_safe_summary_boundary
                        .as_ref()
                        .map(|id| convert::wire(id.as_lossless())),
                    reason: 1,
                })
            }
            Failure::CommandNotFound(_)
            | Failure::SkillNotFound(_)
            | Failure::SkillConflictNotFound => invalid("Resource not found", "not_found"),
            Failure::CommandEvaluation { message, .. } => invalid(&message, "evaluation"),
            Failure::ModelSwitchBlocked(_) => {
                invalid("Model switch context window exceeded", "model-switch")
            }
            Failure::ShellNotFound(id) if declared(v5::ShellNotFoundError::full_name()) => {
                encoded(v5::ShellNotFoundError {
                    tag: 1,
                    id: convert::text(&id),
                    message: convert::text(&format!("Shell command not found: {id}")),
                })
            }
            Failure::PtyNotFound(id) if declared(v5::PtyNotFoundError::full_name()) => {
                encoded(v5::PtyNotFoundError {
                    tag: 1,
                    pty_id: convert::text(&id),
                    message: convert::text(&format!("PTY session not found: {id}")),
                })
            }
            Failure::PtyConflict(id) if declared(v5::PtyConflictError::full_name()) => {
                encoded(v5::PtyConflictError {
                    tag: 1,
                    pty_id: convert::text(&id),
                    message: convert::text("PTY control generation or writer fence is stale"),
                })
            }
            Failure::PtyResourceLimit(resource)
                if declared(v5::PtyResourceLimitError::full_name()) =>
            {
                encoded(v5::PtyResourceLimitError {
                    tag: 1,
                    message: convert::text(&format!("PTY {resource} limit reached")),
                    resource: convert::text(&resource),
                })
            }
            Failure::ProjectCopy {
                message,
                force_required,
            } if declared(v5::ProjectCopyError::full_name()) => encoded(v5::ProjectCopyError {
                name: 1,
                data: v5::ProjectCopyErrorData {
                    message: convert::text(&message),
                    force_required: force_required.then_some(true),
                },
            }),
            Failure::ShellNotFound(_) | Failure::PtyNotFound(_) => {
                invalid("Platform session not found", "not_found")
            }
            Failure::PtyConflict(_) => invalid("PTY fence is stale", "conflict"),
            Failure::PtyResourceLimit(_) => invalid("PTY resource limit reached", "unavailable"),
            Failure::ProjectCopy { message, .. } => invalid(&message, "invalid"),
            Failure::IntegrationAuthorization => {
                invalid("Authentication failed", "integration_authorization")
            }
            Failure::IntegrationCodeRequired => invalid(
                "Authorization code is required",
                "integration_code_required",
            ),
            Failure::WellKnownDiscovery(message) => invalid(&message, "well_known_discovery"),
            Failure::McpServerNotFound(server)
                if declared(v5::McpServerNotFoundError::full_name()) =>
            {
                encoded(v5::McpServerNotFoundError {
                    tag: 1,
                    server: convert::wire(&server),
                    message: convert::text(&format!(
                        "MCP server not found: {}",
                        convert::readable(&server)
                    )),
                })
            }
            Failure::McpServerNotFound(_) => invalid("MCP server not found", "not_found"),
            Failure::ProviderNotFound(id) if declared(v5::ProviderNotFoundError::full_name()) => {
                encoded(v5::ProviderNotFoundError {
                    tag: 1,
                    provider_id: convert::wire(&id),
                    message: convert::text(&format!(
                        "Provider not found: {}",
                        convert::readable(&id)
                    )),
                })
            }
            Failure::ProviderNotFound(_) => invalid("Provider not found", "not_found"),
            Failure::GenerationUnavailable { message, service }
                if declared(v5::ServiceUnavailableError::full_name()) =>
            {
                encoded(v5::ServiceUnavailableError {
                    tag: 1,
                    message: convert::text(&message),
                    service: service.as_ref().map(convert::wire),
                })
            }
            Failure::GenerationUnavailable { message, .. } => invalid(&message, "unavailable"),
            Failure::TelemetryDisabled if declared(v5::TelemetryDisabled::full_name()) => {
                encoded(v5::TelemetryDisabled { tag: 1 })
            }
            Failure::TelemetryDisabled => invalid("Telemetry disabled", "disabled"),
            Failure::RemoteEnrollment(payload) => payload,
            Failure::Connector { code, message } => invalid(
                message,
                if code == 6 {
                    "subagent_read_only"
                } else {
                    "forbidden"
                },
            ),
            Failure::Unauthorized(message) => encoded(v5::UnauthorizedError {
                tag: 1,
                message: convert::text(&message),
            }),
            Failure::SessionNotFound(id) if declared(v5::SessionNotFoundError::full_name()) => {
                encoded(v5::SessionNotFoundError {
                    tag: 1,
                    session_id: convert::text(&id),
                    message: convert::text(&format!("Session not found: {id}")),
                })
            }
            Failure::SessionNotFound(_) => invalid("Session not found", "not_found"),
            Failure::SessionBusy(id) if declared(v5::SessionBusyError::full_name()) => {
                encoded(v5::SessionBusyError {
                    tag: 1,
                    session_id: convert::text(&id),
                    message: convert::text(&format!("Session is busy: {id}")),
                })
            }
            Failure::SessionBusy(_) => invalid("Session is busy", "conflict"),
            Failure::Forbidden(message) if declared(v5::ForbiddenError::full_name()) => {
                encoded(v5::ForbiddenError {
                    tag: 1,
                    message: convert::text(&message),
                })
            }
            Failure::Forbidden(message) => invalid(&message, "forbidden"),
            Failure::QuestionNotFound(id) if declared(v5::QuestionNotFoundError::full_name()) => {
                encoded(v5::QuestionNotFoundError {
                    tag: 1,
                    message: convert::text(&format!("Question not found: {id}")),
                    request_id: convert::text(&id),
                })
            }
            Failure::QuestionNotFound(_) => invalid("Question not found", "not_found"),
            Failure::PermissionNotFound(id)
                if declared(v5::PermissionNotFoundError::full_name()) =>
            {
                encoded(v5::PermissionNotFoundError {
                    tag: 1,
                    message: convert::text(&format!("Permission request not found: {id}")),
                    request_id: convert::text(&id),
                })
            }
            Failure::PermissionNotFound(_) => invalid("Permission request not found", "not_found"),
            Failure::GuardrailRequestNotFound(id)
                if declared(v5::GuardrailRequestNotFoundError::full_name()) =>
            {
                encoded(v5::GuardrailRequestNotFoundError {
                    tag: 1,
                    message: convert::text(&format!("Guardrail request not found: {id}")),
                    request_id: convert::text(&id),
                })
            }
            Failure::GuardrailRequestNotFound(_) => {
                invalid("Guardrail request not found", "not_found")
            }
            Failure::FormNotFound(id) if declared(v5::FormNotFoundError::full_name()) => {
                encoded(v5::FormNotFoundError {
                    tag: 1,
                    message: convert::text(&format!("Form not found: {id}")),
                    id: convert::text(&id),
                })
            }
            Failure::FormNotFound(_) => invalid("Form not found", "not_found"),
            Failure::ReviewItemNotFound(id)
                if declared(v5::ReviewItemNotFoundError::full_name()) =>
            {
                encoded(v5::ReviewItemNotFoundError {
                    tag: 1,
                    item_id: convert::text(&id),
                    message: convert::text(&format!("Review item not found: {id}")),
                })
            }
            Failure::ReviewItemNotFound(_) => invalid("Review item not found", "not_found"),
            Failure::FormAlreadySettled(id)
                if declared(v5::FormAlreadySettledError::full_name()) =>
            {
                encoded(v5::FormAlreadySettledError {
                    tag: 1,
                    message: convert::text(&format!("Form already settled: {id}")),
                    id: convert::text(&id),
                })
            }
            Failure::FormAlreadySettled(_) => invalid("Form already settled", "conflict"),
            Failure::FormInvalidAnswer { id, message }
                if declared(v5::FormInvalidAnswerError::full_name()) =>
            {
                encoded(v5::FormInvalidAnswerError {
                    tag: 1,
                    id: convert::text(&id),
                    message: convert::text(&message),
                })
            }
            Failure::FormInvalidAnswer { message, .. } => invalid(&message, "invalid_answer"),
            Failure::InvalidField { message, field } => encoded(v5::InvalidRequestError {
                tag: 1,
                message: convert::text(&message),
                kind: None,
                field: Some(convert::text(field)),
                rejection: None,
            }),
            Failure::MessageNotFound { session, message }
                if declared(v5::MessageNotFoundError::full_name()) =>
            {
                encoded(v5::MessageNotFoundError {
                    tag: 1,
                    session_id: convert::text(&session),
                    message_id: convert::text(&message),
                    message: convert::text("Message not found"),
                })
            }
            Failure::MessageNotFound { .. } => invalid("Message not found", "not_found"),
            Failure::MessageDelete {
                session,
                message,
                reason,
                diagnostic,
            } => match reason {
                Some(reason) => encoded(v5::MessageDeleteRefusedError {
                    tag: 1,
                    session_id: convert::wire(&session),
                    message_id: convert::wire(&message),
                    reason: reason as i32,
                    message: convert::text(diagnostic),
                }),
                None => encoded(v5::MessageNotFoundError {
                    tag: 1,
                    session_id: convert::wire(&session),
                    message_id: convert::wire(&message),
                    message: convert::text(diagnostic),
                }),
            },
            Failure::PendingInputNotFound { session, message }
                if declared(v5::PendingInputNotFoundError::full_name()) =>
            {
                let diagnostic = ycoding_core::ycoding_schema::LosslessString::from_utf16(
                    "Pending input not found: "
                        .encode_utf16()
                        .chain(message.code_units())
                        .collect::<Vec<_>>(),
                );
                encoded(v5::PendingInputNotFoundError {
                    tag: 1,
                    session_id: convert::wire(&session),
                    message_id: convert::wire(&message),
                    message: convert::wire(&diagnostic),
                })
            }
            Failure::PendingInputNotFound { .. } => invalid("Pending input not found", "not_found"),
            Failure::PendingInputInvalid(message) => {
                let diagnostic = ycoding_core::ycoding_schema::LosslessString::from_utf16(
                    "Only user input can be changed while pending: "
                        .encode_utf16()
                        .chain(message.code_units())
                        .collect::<Vec<_>>(),
                );
                encoded(v5::InvalidRequestError {
                    tag: 1,
                    message: convert::wire(&diagnostic),
                    kind: Some(convert::text("pending_input_not_user")),
                    field: Some(convert::text("messageID")),
                    rejection: None,
                })
            }
            Failure::HistoryPruned { session, message }
                if declared(v5::HistoryPrunedError::full_name()) =>
            {
                let diagnostic = ycoding_core::ycoding_schema::LosslessString::from_utf16(
                    "Message "
                        .encode_utf16()
                        .chain(message.code_units())
                        .chain(" is not in the retained history of session ".encode_utf16())
                        .chain(session.code_units())
                        .chain(
                            "; history through the compaction checkpoint was removed"
                                .encode_utf16(),
                        )
                        .collect(),
                );
                encoded(v5::HistoryPrunedError {
                    tag: 1,
                    session_id: convert::wire(&session),
                    message_id: convert::wire(&message),
                    message: convert::wire(&diagnostic),
                })
            }
            Failure::HistoryPruned { .. } => {
                invalid("Session history was pruned", "history_pruned")
            }
            Failure::AttachmentNotFound if declared(v5::AttachmentNotFoundError::full_name()) => {
                encoded(v5::AttachmentNotFoundError {
                    tag: 1,
                    message: convert::text("Attachment not found in this Session"),
                })
            }
            Failure::AttachmentNotFound => invalid("Attachment not found", "not_found"),
            Failure::AttachmentTooLarge if declared(v5::AttachmentTooLargeError::full_name()) => {
                encoded(v5::AttachmentTooLargeError {
                    tag: 1,
                    message: convert::text("Attachment exceeds the read size limit"),
                })
            }
            Failure::AttachmentTooLarge => invalid("Attachment is too large", "too_large"),
            Failure::InvalidCursor(message) if declared(v5::InvalidCursorError::full_name()) => {
                encoded(v5::InvalidCursorError {
                    tag: 1,
                    message: convert::text(&message),
                })
            }
            Failure::InvalidCursor(message) => invalid(&message, "invalid_cursor"),
            Failure::Conflict(message) if declared(v5::ConflictError::full_name()) => {
                encoded(v5::ConflictError {
                    tag: 1,
                    message: convert::text(&message),
                    resource: None,
                })
            }
            Failure::Conflict(message) => invalid(&message, "conflict"),
            Failure::SessionPlacementConflict(resource)
                if declared(v5::ConflictError::full_name()) =>
            {
                encoded(v5::ConflictError {
                    tag: 1,
                    message: convert::text("Session ID belongs to a different placement"),
                    resource: Some(convert::text(&resource)),
                })
            }
            Failure::SessionPlacementConflict(_) => {
                invalid("Session ID belongs to a different placement", "conflict")
            }
            Failure::Coordination { message, reason }
                if declared(v5::CoordinationError::full_name()) =>
            {
                encoded(v5::CoordinationError {
                    tag: 1,
                    reason: convert::text(reason),
                    message: convert::text(&message),
                })
            }
            Failure::Coordination { message, .. } => invalid(&message, "coordination"),
            Failure::GoalStaleCalculation(resource) if declared(v5::ConflictError::full_name()) => {
                encoded(v5::ConflictError {
                    tag: 1,
                    message: convert::text(
                        "The goal request conflicts with the current goal or autonomy revision. Refresh the session before retrying.",
                    ),
                    resource: Some(convert::text(&resource)),
                })
            }
            Failure::GoalStaleCalculation(_) => {
                invalid("Goal request generation conflicts", "conflict")
            }
            Failure::InstructionEntryValueTooLarge {
                actual_bytes,
                max_bytes,
                message,
            } if declared(v5::InstructionEntryValueTooLargeError::full_name()) => {
                encoded(v5::InstructionEntryValueTooLargeError {
                    tag: 1,
                    actual_bytes,
                    max_bytes,
                    message: convert::wire(&message),
                })
            }
            Failure::InstructionEntryValueTooLarge { .. } => {
                invalid("Instruction entry value is too large", "too_large")
            }
            Failure::Invalid(message) => encoded(v5::InvalidRequestError {
                tag: 1,
                message: convert::text(&message),
                kind: None,
                field: None,
                rejection: None,
            }),
            Failure::DotsConversation { message, rejection } => {
                let rejection = rejection
                    .map(|rejection| {
                        let bytes = ycoding_protocol::domain_json::encode(
                            &v5::DotsRejection::full_name(),
                            &convert::json_domain(&rejection.encode()),
                            limits::INLINE_BODY_BYTES as usize,
                        )
                        .map_err(|_| ())?;
                        v5::DotsRejection::decode(bytes.as_slice()).map_err(|_| ())
                    })
                    .transpose();
                match rejection {
                    Ok(rejection) => encoded(v5::InvalidRequestError {
                        tag: 1,
                        message: convert::text(&message),
                        kind: None,
                        field: None,
                        rejection,
                    }),
                    Err(()) => Failure::Unavailable(
                        "Dots conversation rejection cannot be represented".into(),
                    )
                    .payload(descriptor),
                }
            }
            Failure::InvalidRequest { message, kind } => invalid(&message, kind),
            Failure::ServiceUnavailable { service, message }
                if declared(v5::ServiceUnavailableError::full_name()) =>
            {
                encoded(v5::ServiceUnavailableError {
                    tag: 1,
                    message: convert::text(&message),
                    service: Some(convert::text(service)),
                })
            }
            Failure::ServiceUnavailable { message, .. } => {
                Failure::Unavailable(message).payload(descriptor)
            }
            Failure::Unknown { message, reference } if declared(v5::UnknownError::full_name()) => {
                encoded(v5::UnknownError {
                    tag: 1,
                    message: convert::text(&message),
                    r#ref: Some(convert::text(&reference)),
                })
            }
            Failure::Unknown { message, .. } => Failure::Unavailable(message).payload(descriptor),
            Failure::Unavailable(message) if declared(v5::ServiceUnavailableError::full_name()) => {
                encoded(v5::ServiceUnavailableError {
                    tag: 1,
                    message: convert::text(&message),
                    service: None,
                })
            }
            Failure::Unavailable(message) if declared(v5::UnknownError::full_name()) => {
                encoded(v5::UnknownError {
                    tag: 1,
                    message: convert::text(&message),
                    r#ref: None,
                })
            }
            Failure::Unavailable(message) => invalid(&message, "unavailable"),
        }
    }
}

fn invalid(message: &str, kind: &str) -> v5::TypedPayload {
    encoded(v5::InvalidRequestError {
        tag: 1,
        message: convert::text(message),
        kind: Some(convert::text(kind)),
        field: None,
        rejection: None,
    })
}

fn encoded<T: Message + Name>(error: T) -> v5::TypedPayload {
    v5::TypedPayload {
        type_name: T::full_name(),
        payload: error.encode_to_vec(),
    }
}

#[cfg(test)]
mod read_deadline_tests {
    use super::*;

    #[compio::test]
    async fn completions_prefer_reads_but_admit_a_waiting_write() {
        let (read, reads) = async_channel::bounded(8);
        let (write, writes) = async_channel::bounded(1);
        for value in 0..6 {
            read.try_send(value).unwrap();
        }
        write.try_send(6).unwrap();
        let mut results = CompletionReceivers::new(reads, writes);
        for expected in [0, 1, 2, 3, 6, 4, 5] {
            assert_eq!(results.recv().await.unwrap(), expected);
        }
        read.try_send(7).unwrap();
        write.try_send(8).unwrap();
        assert_eq!(results.recv_available(false, true).await.unwrap(), 8);
        assert_eq!(results.recv_available(true, false).await.unwrap(), 7);
    }

    #[compio::test]
    async fn interrupt_preempts_optional_cpu_before_its_handler_runs() {
        use ycoding_core::exec::governor::{GaugeSample, Governor};
        let governor = Governor::global();
        let demand = GaugeSample {
            active_sessions: 3,
            burst_demand: true,
            ..Default::default()
        };
        governor.evaluate(demand, std::time::Instant::now());
        let before = governor.current().revision;
        super::run_mutation(Some("ses_control"), "session.interrupt", async move {
            let policy = Governor::global().current();
            assert!(policy.revision > before);
            assert!(policy.optional_cpu_permits <= 1);
        })
        .await
        .unwrap();
    }

    #[compio::test]
    async fn critical_writes_completions_prioritize_decisions_and_intents_with_bounded_fairness() {
        let (senders, mut results) = completion_channels(8);
        for value in ["r0", "r1"] {
            senders
                .for_operation(false, "session.list")
                .try_send(value)
                .unwrap();
        }
        senders
            .for_operation(true, "session.rename")
            .try_send("w0")
            .unwrap();
        for value in ["i0", "i1", "i2", "i3", "i4"] {
            senders
                .for_operation(true, "session.switchModel")
                .try_send(value)
                .unwrap();
        }
        for value in ["d0", "d1", "d2", "d3", "d4"] {
            senders
                .for_operation(true, "session.permission.reply")
                .try_send(value)
                .unwrap();
        }
        let mut received = Vec::new();
        for _ in 0..13 {
            received.push(results.recv().await.unwrap());
        }
        assert_eq!(
            received,
            [
                "d0", "d1", "d2", "d3", "d4", "i0", "i1", "i2", "i3", "r0", "i4", "r1", "w0"
            ]
        );
    }

    #[compio::test]
    async fn availability_deadline_cancels_pending_work_on_a_responsive_core() {
        let pool = CorePool::new(1).unwrap();
        let (started, entered) = async_channel::bounded(1);
        let (sentinel, dropped) = async_channel::bounded::<()>(1);
        let read = exec::spawn_local(run_read(
            Some(pool.clone()),
            None,
            Duration::from_secs(15),
            Some(Instant::now() + Duration::from_millis(500)),
            async move {
                started.send(()).await.unwrap();
                std::future::pending::<()>().await;
                drop(sentinel);
            },
        ));
        assert_eq!(
            exec::timeout(Duration::from_secs(2), entered.recv())
                .await
                .unwrap(),
            Ok(())
        );
        let sibling = run_read(
            Some(pool.clone()),
            None,
            Duration::from_secs(15),
            availability_read_deadline("session.get"),
            async { "sibling" },
        );
        assert_eq!(sibling.await, Ok("sibling"));
        assert_eq!(
            exec::timeout(Duration::from_secs(2), read)
                .await
                .unwrap()
                .unwrap(),
            Err(ReadFailure::Deadline),
        );
        assert!(
            exec::timeout(Duration::from_secs(2), dropped.recv())
                .await
                .unwrap()
                .is_err()
        );
        assert!(availability_read_deadline("session.wait").is_none());
        assert!(availability_read_deadline("session.log").is_none());
        pool.shutdown();
    }

    #[test]
    fn session_get_uses_v5_unavailable_discriminator_not_bad_input() {
        let descriptor = ycoding_protocol::OPERATIONS
            .iter()
            .find(|descriptor| descriptor.diagnostic_name == "session.get")
            .unwrap();
        let unavailable = Failure::Unavailable("Read did not complete".into()).payload(descriptor);
        assert!(descriptor.error_types.contains(&unavailable.type_name));
        assert_eq!(unavailable.type_name, v5::InvalidRequestError::full_name());
        let error = decode_strict::<v5::InvalidRequestError>(&unavailable.payload).unwrap();
        assert_eq!(error.kind, Some(convert::text("unavailable")));
        assert_eq!(error.message, convert::text("Read did not complete"));
    }

    #[test]
    fn connector_inventory_read_failure_does_not_report_the_agent_offline() {
        for operation in ["session.status", "workspace.list"] {
            let descriptor = ycoding_protocol::OPERATIONS
                .iter()
                .find(|descriptor| descriptor.diagnostic_name == operation)
                .unwrap();
            for (failure, message) in [
                (
                    Failure::Unavailable("Private diagnostic".into()),
                    "Required backend service unavailable",
                ),
                (
                    Failure::ServiceUnavailable {
                        service: "test",
                        message: "Private diagnostic".into(),
                    },
                    "Required backend service unavailable",
                ),
                (
                    Failure::Connector {
                        code: 10,
                        message: "Workspace service did not answer",
                    },
                    "Workspace service did not answer",
                ),
            ] {
                let unavailable = failure.payload(descriptor);
                let error = decode_strict::<v5::ConnectorError>(&unavailable.payload).unwrap();
                assert_eq!(error.code, v5::ConnectorErrorCode::InternalError as i32);
                assert_eq!(error.message, convert::text(message));
            }
        }
    }
}

#[cfg(test)]
mod reserved_context_tests {
    use super::*;
    use std::collections::BTreeSet;
    use ycoding_protocol::domain_json;

    const CONTEXT: &str = "ycoding.v5.McpEvents_RequestContext";

    fn wire(request: &str, epoch: &str) -> v5::McpEventsRequestContext {
        v5::McpEventsRequestContext {
            request_id: convert::text(request),
            principal: v5::McpEventsRequestContextPrincipal {
                owner_id: convert::text("owner-a"),
                device_id: convert::text("device-a"),
                client_id: convert::text("client-a"),
            },
            epoch: convert::text(epoch),
        }
    }

    fn varint(mut value: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        loop {
            let low = (value & 0x7f) as u8;
            value >>= 7;
            if value == 0 {
                bytes.push(low);
                return bytes;
            }
            bytes.push(low | 0x80);
        }
    }

    fn prompt(reserved: Option<&v5::McpEventsRequestContext>) -> Vec<u8> {
        let params = Message::encode_to_vec(&v5::SessionPromptRequestParams {
            session_id: convert::text("ses_gate"),
        });
        let mut payload = Message::encode_to_vec(&v5::SessionPromptRequestPayload {
            text_upload: None,
            id: Some(convert::text("msg_gate")),
            text: convert::text("hello"),
            files: None,
            agents: None,
            metadata: None,
            delivery: None,
            resume: None,
        });
        if let Some(context) = reserved {
            let context = Message::encode_to_vec(context);
            payload.push(0x42);
            payload.extend(varint(context.len()));
            payload.extend(context);
        }
        let mut frame = vec![0x0a];
        frame.extend(varint(params.len()));
        frame.extend(params);
        frame.push(0x12);
        frame.extend(varint(payload.len()));
        frame.extend(payload);
        frame
    }

    fn accepted(payload: &[u8]) -> [bool; 2] {
        let dispatcher = Dispatcher::new(ycoding_protocol::OPERATIONS.clone());
        let entry = dispatcher
            .entries
            .values()
            .find(|entry| entry.descriptor.diagnostic_name == "session.prompt")
            .unwrap();
        [
            ycoding_protocol::validate_binary(&entry.descriptor.request_type, payload).is_ok(),
            ycoding_protocol::validate_compatible(&entry.descriptor.request_type, payload).is_ok(),
        ]
    }

    fn reaches_context(name: &str, seen: &mut BTreeSet<String>) -> bool {
        if name == CONTEXT {
            return true;
        }
        if !seen.insert(name.to_owned()) {
            return false;
        }
        domain_json::message(name).is_some_and(|message| {
            message
                .fields
                .iter()
                .filter(|field| field.kind == 11)
                .any(|field| reaches_context(field.target, seen))
        })
    }

    #[test]
    fn the_reserved_prompt_field_rejects_any_supplied_context_and_the_context_free_prompt_passes() {
        assert_eq!(accepted(&prompt(None)), [true, true]);
        let long = wire(&format!("relay-frame-7-{}", "x".repeat(130)), "epoch-gate");
        assert!(Message::encode_to_vec(&long).len() > 127);
        for forged in [
            wire("relay-frame-7", "epoch-gate"),
            wire("relay-frame-8", "epoch-other"),
            long,
        ] {
            assert_eq!(accepted(&prompt(Some(&forged))), [false, false]);
        }
    }

    #[test]
    fn no_request_message_can_carry_a_relay_request_context() {
        for descriptor in ycoding_protocol::OPERATIONS.iter() {
            assert!(
                !reaches_context(&descriptor.request_type, &mut BTreeSet::new()),
                "{}",
                descriptor.diagnostic_name
            );
        }
    }
}
