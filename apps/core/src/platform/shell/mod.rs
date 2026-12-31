pub mod ledger;
pub mod paging;
pub mod select;
use super::{
    process::{
        self, Command, Control, GroupSystem, KillOptions, KillSignal, NativeGroupSystem,
        Termination,
    },
    sandbox,
};
use crate::{
    exec::TaskHandle,
    resources::config::{Configuration, Roots},
    session::{
        autonomy::{self, ExecutionMode},
        orchestration::retirement::ResourceOwners,
    },
};
use futures_util::FutureExt;
use see::sync as watch;
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    future::Future,
    io,
    path::{Path, PathBuf},
    pin::{Pin, pin},
    sync::{
        Arc, LazyLock, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue,
    schema::{Finite, NonNegativeInt},
    shell::{CreateInput, Id, Info, Status, Time},
};
#[derive(Clone, Debug)]
pub enum Event {
    Created(Box<Info>),
    Exited(ycoding_schema::shell::ExitedData),
    Deleted(Id),
}
pub type MemorySampleFuture<'a> =
    Pin<Box<dyn Future<Output = io::Result<Option<(String, u64)>>> + Send + 'a>>;
pub trait MemoryProbe: Send + Sync + std::fmt::Debug {
    fn sample(&self, pid: u32) -> MemorySampleFuture<'_>;
}
#[derive(Debug)]
struct NativeProbe;
impl MemoryProbe for NativeProbe {
    fn sample(&self, pid: u32) -> MemorySampleFuture<'_> {
        Box::pin(process::process_group_memory(pid))
    }
}
pub struct Prepared {
    pub warnings: Vec<String>,
    pub memory_limit_mb: Option<u64>,
    state: Option<Preparation>,
    owner: Arc<()>,
}
struct Preparation {
    process: Command,
    input: CreateInput,
    shell: String,
    memory_limit_mb: Option<u64>,
}
static HELD_OUTPUTS: LazyLock<Mutex<BTreeMap<PathBuf, usize>>> = LazyLock::new(Mutex::default);

struct OutputHold(PathBuf);

impl Drop for OutputHold {
    fn drop(&mut self) {
        let mut held = HELD_OUTPUTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(count) = held.get_mut(&self.0) {
            *count -= 1;
            if *count == 0 {
                held.remove(&self.0);
            }
        }
    }
}

fn hold_output_key(key: PathBuf) -> OutputHold {
    *HELD_OUTPUTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .entry(key.clone())
        .or_default() += 1;
    OutputHold(key)
}

pub(crate) fn is_output_held(path: &Path) -> bool {
    let canonical = match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => std::fs::canonicalize(parent).ok().map(|dir| dir.join(name)),
        _ => None,
    };
    let held = HELD_OUTPUTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    held.contains_key(path) || canonical.as_ref().is_some_and(|key| held.contains_key(key))
}

struct Active {
    info: Mutex<Info>,
    file: PathBuf,
    _output_hold: OutputHold,
    size: AtomicUsize,
    control: OnceLock<Control>,
    done: Mutex<watch::Sender<Option<Settlement>>>,
    hidden: AtomicBool,
    restarting: AtomicBool,
    limits: (u64, Option<u64>),
    removing: AtomicBool,
    deleted: AtomicBool,
    retrying: AtomicBool,
    task: maitake_sync::Mutex<Option<TaskHandle<io::Result<()>>>>,
    lifetime: Mutex<Vec<Box<dyn Send>>>,
}
impl Active {
    fn new(
        info: Info,
        file: PathBuf,
        output_hold: OutputHold,
        limits: (u64, Option<u64>),
    ) -> Arc<Self> {
        Arc::new(Self {
            info: Mutex::new(info),
            file,
            _output_hold: output_hold,
            size: AtomicUsize::new(0),
            control: OnceLock::new(),
            done: Mutex::new(watch::channel(None).0),
            hidden: AtomicBool::new(false),
            restarting: AtomicBool::new(false),
            limits,
            removing: AtomicBool::new(false),
            deleted: AtomicBool::new(false),
            retrying: AtomicBool::new(false),
            task: maitake_sync::Mutex::new(None),
            lifetime: Mutex::new(Vec::new()),
        })
    }
    fn control(&self) -> io::Result<&Control> {
        self.control
            .get()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Shell process has not started"))
    }
    fn status(&self) -> io::Result<Status> {
        Ok(self.info.lock().map_err(poison)?.status)
    }
    fn done(&self) -> std::sync::MutexGuard<'_, watch::Sender<Option<Settlement>>> {
        self.done
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    fn settled(&self) -> bool {
        self.done().borrow().is_some()
    }
    fn settle(&self, settlement: Settlement) -> bool {
        self.done().send_if_modified(|value| {
            if value.is_some() {
                return false;
            }
            *value = Some(settlement);
            true
        })
    }
    fn fail(&self, error: &io::Error) {
        let mut done = self.done();
        let _ = done.send_replace(Some(Err((error.kind(), error.to_string()))));
        *done = watch::channel(None).0;
    }
}
const CLEANUP_RETRY_FIRST: Duration = Duration::from_secs(1);
const CLEANUP_RETRY_LAST: Duration = Duration::from_secs(60);
const CLEANUP_RETRIES: usize = 8;
const CLEANUP_PARKED: usize = 256;
const TERMINATION: KillOptions = KillOptions {
    signal: KillSignal::Term,
    force_kill_after: Some(Duration::from_secs(3)),
};
struct State {
    sessions: HashMap<Id, Arc<Active>>,
    exited: VecDeque<Id>,
    undeleted: HashMap<Id, Arc<Active>>,
}
type Settlement = Result<Info, (io::ErrorKind, String)>;
pub struct Shell {
    pub event_source: crate::event_feed::EventSource,
    resources: ResourceOwners,
    directory: PathBuf,
    output_directory: PathBuf,
    canonical_output_directory: PathBuf,
    owner: Arc<()>,
    held: Arc<()>,
    state: Arc<Mutex<State>>,
    events: async_broadcast::Sender<Event>,
    _events_inactive: async_broadcast::InactiveReceiver<Event>,
    ledger: ledger::Ledger,
    ledger_owner: Option<ledger::Process>,
    autonomy: autonomy::Service,
    selection: select::Options,
    system: Arc<dyn GroupSystem>,
    probe: Arc<dyn MemoryProbe>,
    supplemental_paths: Vec<String>,
}
impl Shell {
    pub fn directory(&self) -> &std::path::Path {
        &self.directory
    }
    pub async fn new(
        roots: &Roots,
        directory: PathBuf,
        project: &str,
        store: ycoding_store::Client,
    ) -> io::Result<Self> {
        if project.is_empty()
            || PathBuf::from(project).components().count() != 1
            || matches!(project, "." | "..")
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid project identity",
            ));
        }
        let output_directory = roots.data.join("shell").join(project);
        crate::exec::fs::create_dir_all(&output_directory).await?;
        let canonical_output_directory = crate::exec::spawn_blocking({
            let path = output_directory.clone();
            move || std::fs::canonicalize(&path).unwrap_or(path)
        })
        .await
        .map_err(io::Error::other)?;
        let (mut events, events_rx) = async_broadcast::broadcast(128);
        events.set_overflow(true);
        let _events_inactive = events_rx.deactivate();
        let ledger_owner = ledger::identify(std::process::id()).await;
        if cfg!(target_os = "macos") && ledger_owner.is_none() {
            return Err(io::Error::other("Unable to verify shell owner"));
        }
        let supplemental_paths = resolve_supplemental_paths(roots).await;
        Ok(Self {
            event_source: Default::default(),
            resources: ResourceOwners::default(),
            directory,
            output_directory,
            canonical_output_directory,
            owner: Arc::new(()),
            held: Arc::new(()),
            state: Arc::new(Mutex::new(State {
                sessions: HashMap::new(),
                exited: VecDeque::new(),
                undeleted: HashMap::new(),
            })),
            events,
            _events_inactive,
            ledger: ledger::Ledger::new(store.clone()),
            ledger_owner,
            autonomy: autonomy::Service::new(store),
            selection: select::Options::default(),
            system: Arc::new(NativeGroupSystem),
            probe: Arc::new(NativeProbe),
            supplemental_paths,
        })
    }
    pub fn with_resource_owners(mut self, owners: ResourceOwners) -> Self {
        self.resources = owners;
        self
    }
    pub fn with_memory_probe(mut self, probe: Arc<dyn MemoryProbe>) -> Self {
        self.probe = probe;
        self
    }
    pub fn with_process_system(mut self, system: Arc<dyn GroupSystem>) -> Self {
        self.system = system;
        self
    }
    pub fn subscribe(&self) -> async_broadcast::Receiver<Event> {
        self.events.new_receiver()
    }
    pub fn with_shell_options(mut self, selection: select::Options) -> Self {
        self.selection = selection;
        self
    }
    pub fn with_autonomy(mut self, autonomy: autonomy::Service) -> Self {
        self.autonomy = autonomy;
        self
    }
    pub fn execution_mode(&self, session_id: &ycoding_schema::session::Id) -> ExecutionMode {
        self.autonomy
            .effective(session_id)
            .map(|effective| effective.execution)
            .unwrap_or(ExecutionMode::Sandboxed)
    }
    pub fn prepare(&self, input: CreateInput, config: &Configuration) -> io::Result<Prepared> {
        let execution = input
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.get(&"sessionID".into()))
            .and_then(|value| match value {
                JsonValue::String(id) => ycoding_schema::session::Id::new(id.clone()).ok(),
                _ => None,
            })
            .map(|session_id| self.execution_mode(&session_id))
            .unwrap_or(ExecutionMode::Sandboxed);
        self.prepare_with_execution(input, config, execution)
    }
    pub fn prepare_with_execution(
        &self,
        input: CreateInput,
        config: &Configuration,
        execution: ExecutionMode,
    ) -> io::Result<Prepared> {
        self.prepare_command(input, config, execution, None)
    }
    pub(crate) fn prepare_tool(
        &self,
        input: CreateInput,
        config: &Configuration,
        mode: ExecutionMode,
        escalate: bool,
        restrictions: &[ycoding_schema::permission::Rule],
    ) -> io::Result<Prepared> {
        if mode == ExecutionMode::FullAccess {
            return self.prepare_with_execution(input, config, mode);
        }
        let execution = if escalate {
            ExecutionMode::FullAccess
        } else {
            ExecutionMode::Sandboxed
        };
        self.prepare_command(input, config, execution, Some(restrictions))
    }
    fn prepare_command(
        &self,
        input: CreateInput,
        config: &Configuration,
        execution: ExecutionMode,
        tool_rules: Option<&[ycoding_schema::permission::Rule]>,
    ) -> io::Result<Prepared> {
        let env: std::collections::BTreeMap<_, _> = std::env::vars().collect();
        self.prepare_command_with_env(input, config, execution, tool_rules, env)
    }
    fn prepare_command_with_env(
        &self,
        input: CreateInput,
        config: &Configuration,
        execution: ExecutionMode,
        tool_rules: Option<&[ycoding_schema::permission::Rule]>,
        mut env: std::collections::BTreeMap<String, String>,
    ) -> io::Result<Prepared> {
        if !self.supplemental_paths.is_empty()
            && let Some(merged) = merge_path(
                env.get("PATH").map(String::as_str),
                &self.supplemental_paths,
            )
        {
            env.insert("PATH".into(), merged);
        }
        let configured = config.latest("shell").and_then(|value| match value {
            JsonValue::String(value) => value.as_str(),
            _ => None,
        });
        let shell = select::preferred(configured, &env, &self.selection)
            .to_string_lossy()
            .into_owned();
        let memory_limit_mb = input
            .memory_limit_mb
            .map(|value| value.encode())
            .or_else(|| config.latest("shell_memory_limit_mb").cloned())
            .and_then(|value| match value {
                JsonValue::Number(value) => (value != 0.0).then_some(value as u64),
                _ => None,
            });
        if memory_limit_mb.is_some() && cfg!(windows) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Shell process-tree memory limits are unavailable on Windows",
            ));
        }
        if let Some(memory) = memory_limit_mb {
            env.insert("GOMEMLIMIT".into(), format!("{memory}MiB"));
            env.insert(
                "NODE_OPTIONS".into(),
                format!(
                    "{}--max-old-space-size={memory}",
                    env.get("NODE_OPTIONS")
                        .map(|value| format!("{value} "))
                        .unwrap_or_default()
                ),
            );
        }
        env.insert("TERM".into(), "xterm-256color".into());
        env.insert("YCODING_TERMINAL".into(), "1".into());
        let mut command = Command::new(
            shell.clone(),
            select::args(&shell, &input.command.to_utf8().map_err(io::Error::other)?),
        );
        command.env = env;
        command.stdin = process::Input::Ignore;
        command.kill.force_kill_after = Some(Duration::from_secs(3));
        command.timeout = Duration::from_millis(input.timeout.get() as u64);
        command.cwd = Some(
            input
                .cwd
                .as_ref()
                .map(|cwd| cwd.to_utf8().map(PathBuf::from).map_err(io::Error::other))
                .transpose()?
                .unwrap_or_else(|| self.directory.clone()),
        );
        let mut command = match tool_rules {
            #[cfg(target_os = "macos")]
            Some(rules) => {
                let policy = (execution == ExecutionMode::Sandboxed)
                    .then(|| sandbox::policy_with_restrictions(&self.directory, config, rules));
                sandbox::Backend::agent_shell(command, policy.as_ref())?
            }
            #[cfg(not(target_os = "macos"))]
            Some(rules) => sandbox::prepare_with_restrictions(
                command,
                execution,
                &self.directory,
                config,
                rules,
            )?,
            None => sandbox::prepare(command, execution, &self.directory, config)?,
        };
        command.system = self.system.clone();
        command.group_cleanup = true;
        Ok(Prepared {
            warnings: Vec::new(),
            memory_limit_mb,
            state: Some(Preparation {
                process: command,
                input,
                shell,
                memory_limit_mb,
            }),
            owner: self.owner.clone(),
        })
    }
    fn take(&self, prepared: &mut Prepared) -> io::Result<Preparation> {
        if !Arc::ptr_eq(&self.owner, &prepared.owner) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid shell preparation capability",
            ));
        }
        prepared.state.take().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Shell preparation capability already consumed",
            )
        })
    }
    fn parts(&self) -> Parts {
        Parts {
            state: Arc::downgrade(&self.state),
            events: self.events.clone(),
            event_source: self.event_source.clone(),
            ledger: self.ledger.clone(),
            probe: self.probe.clone(),
        }
    }
    pub async fn create(&self, prepared: &mut Prepared) -> io::Result<Info> {
        let state = self.take(prepared)?;
        let ownership = state.input.metadata.as_ref().and_then(|metadata| {
            match metadata.get(&"sessionID".into()) {
                Some(JsonValue::String(owner)) => Some(self.resources.hold(owner.clone())),
                _ => None,
            }
        });
        let _ = self.retry_cleanup().await;
        let id_text = super::identifier("sh_")?;
        let id =
            Id::decode(&JsonValue::String(id_text.clone().into())).map_err(io::Error::other)?;
        let file_name = format!("{id_text}.out");
        let file = self.output_directory.join(&file_name);
        let output_hold = hold_output_key(self.canonical_output_directory.join(&file_name));
        let stream = crate::exec::spawn_blocking({
            let path = file.clone();
            move || {
                std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)
            }
        })
        .await
        .map_err(io::Error::other)??;
        let cwd = state
            .process
            .cwd
            .clone()
            .unwrap_or_else(|| self.directory.clone());
        let mut process = match process::spawn(state.process).await {
            Ok(process) => process,
            Err(error) => {
                drop(stream);
                crate::exec::fs::remove_file(&file).await?;
                return Err(error);
            }
        };
        let output = process
            .take_output()
            .ok_or_else(|| io::Error::other("Process output already taken"))?;
        if let Some(owner) = &self.ledger_owner
            && let Err(error) = self
                .ledger
                .record(&id, process.pid(), process.leader_started(), owner)
                .await
        {
            drop(output);
            process.terminate(Termination::Killed).await?;
            process.wait().await?;
            drop(stream);
            crate::exec::fs::remove_file(&file).await?;
            return Err(io::Error::other(error));
        }
        let metadata = state.input.metadata.unwrap_or_default();
        let mut info = Info {
            id: id.clone(),
            status: Status::Running,
            command: state.input.command,
            cwd: cwd.to_string_lossy().into_owned().into(),
            shell: state.shell.into(),
            file: file.to_string_lossy().into_owned().into(),
            pid: None,
            exit: None,
            tool_call_id: tool_call_id(&metadata),
            metadata,
            time: Time {
                started: Finite::new(super::now()).map_err(io::Error::other)?,
                completed: None,
            },
        };
        info.pid = Some(NonNegativeInt::new(i64::from(process.pid())).map_err(io::Error::other)?);
        let created = info.clone();
        let active = Active::new(
            info.clone(),
            file,
            output_hold,
            (state.input.timeout.get() as u64, state.memory_limit_mb),
        );
        if let Some(ownership) = ownership {
            active
                .lifetime
                .lock()
                .map_err(poison)?
                .push(Box::new(ownership));
        }
        let _ = active.control.set(process.control());
        self.state
            .lock()
            .map_err(poison)?
            .sessions
            .insert(id, active.clone());
        let parts = self.parts();
        parts.created(&created)?;
        let memory = state.memory_limit_mb;
        let session = active.clone();
        *active.task.lock().await = Some(crate::exec::spawn_local(async move {
            settle_session(&parts, &session, &mut process, stream, output, memory).await
        }));
        Ok(info)
    }
    fn require(&self, id: &Id) -> io::Result<Arc<Active>> {
        self.state
            .lock()
            .map_err(poison)?
            .sessions
            .get(id)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Shell not found"))
    }
    pub(crate) fn retain_until_exit(
        &self,
        id: &Id,
        lease: impl Send + 'static,
    ) -> io::Result<bool> {
        let session = self.require(id)?;
        let info = session.info.lock().map_err(poison)?;
        // A cleanup failure wakes waiters while the process may remain live.
        // Admission ownership follows confirmed process settlement, not that waiter.
        if info.status == Status::Running {
            session
                .lifetime
                .lock()
                .map_err(poison)?
                .push(Box::new(lease));
            return Ok(true);
        }
        Ok(false)
    }
    pub fn wait(&self, id: &Id) -> impl Future<Output = io::Result<Info>> + Send + 'static + use<> {
        let waiting = self.require(id).map(|session| wait(&session));
        async move { waiting?.await }
    }
    pub async fn get(&self, id: &Id) -> io::Result<Info> {
        let session = self.require(id)?;
        let info = session.info.lock().map_err(poison)?.clone();
        if info.status != Status::Running || session.settled() {
            return wait(&session).await;
        }
        Ok(info)
    }
    pub fn list(&self) -> Vec<Info> {
        self.inventory(false)
    }

    pub fn hold(&self) -> Arc<()> {
        self.held.clone()
    }

    pub fn busy(&self) -> bool {
        Arc::strong_count(&self.held) > 1 || !self.list().is_empty()
    }

    pub fn retained(&self) -> Vec<Info> {
        self.inventory(true)
    }

    fn inventory(&self, include_terminal: bool) -> Vec<Info> {
        self.state
            .lock()
            .expect("shell state lock poisoned")
            .sessions
            .values()
            .filter_map(|session| {
                if session.hidden.load(Ordering::Acquire)
                    || session.removing.load(Ordering::Acquire)
                {
                    return None;
                }
                let info = session.info.lock().expect("shell info lock poisoned");
                if info.status == Status::Running {
                    return (!session.settled()).then(|| info.clone());
                }
                include_terminal.then(|| info.clone())
            })
            .collect()
    }

    pub async fn stop(&self, id: &Id) -> io::Result<()> {
        let session = self.require(id)?;
        if session.status()? == Status::Running {
            stopping(id, "client", "stop requested");
            session.control()?.kill(TERMINATION).await?;
        }
        wait(&session).await.map(|_| ())
    }

    pub fn set_hidden(&self, id: &Id, hidden: bool) -> io::Result<()> {
        let session = self.require(id)?;
        if session.status()? == Status::Running || !session.settled() {
            return Err(io::Error::other("Stop the shell before removing it"));
        }
        session.hidden.store(hidden, Ordering::Release);
        Ok(())
    }

    pub fn claim_restart(&self, id: &Id) -> io::Result<(u64, Option<u64>)> {
        let session = self.require(id)?;
        if session.status()? == Status::Running
            || !session.settled()
            || session.hidden.load(Ordering::Acquire)
            || session.restarting.swap(true, Ordering::AcqRel)
        {
            return Err(io::Error::other("Shell unavailable for restart"));
        }
        Ok(session.limits)
    }

    pub fn restart_current(&self, id: &Id) -> bool {
        self.require(id).is_ok_and(|session| {
            session.restarting.load(Ordering::Acquire)
                && !session.hidden.load(Ordering::Acquire)
                && !session.removing.load(Ordering::Acquire)
        })
    }

    pub async fn output(&self, id: &Id, cursor: usize, limit: usize) -> io::Result<paging::Page> {
        let session = self.require(id)?;
        let settled = session.settled();
        let size = session.size.load(Ordering::Acquire);
        paging::read(&session.file, cursor, limit, size, settled).await
    }
    pub async fn timeout(&self, id: &Id, duration: u64) -> io::Result<()> {
        let session = self.require(id)?;
        if session.status()? != Status::Running {
            return Ok(());
        }
        session
            .control()?
            .set_timeout(Duration::from_millis(duration))
            .await
    }
    pub async fn revoke(&self, id: &Id) -> io::Result<()> {
        let session = self.require(id)?;
        if session.status()? != Status::Running {
            return self.remove(id).await;
        }
        if session.removing.swap(true, Ordering::AcqRel) {
            return Err(io::Error::new(io::ErrorKind::NotFound, "Shell not found"));
        }
        let control = match session.control() {
            Ok(control) => control.clone(),
            Err(error) => {
                session.removing.store(false, Ordering::Release);
                return Err(error);
            }
        };
        stopping(id, "client", "removal requested");
        self.state.lock().map_err(poison)?.sessions.remove(id);
        let (parts, state, id) = (self.parts(), self.state.clone(), id.clone());
        crate::exec::spawn_local(async move {
            if let Err(error) = async {
                control.kill(TERMINATION).await?;
                join(&session).await
            }
            .await
            {
                if let Ok(mut state) = state.lock() {
                    state.sessions.insert(id, session.clone());
                }
                session.removing.store(false, Ordering::Release);
                session.fail(&error);
                return;
            }
            if settle_killed(&session).is_ok() {
                let _ = finish_removal(&parts, &id, &session).await;
            }
        })
        .detach();
        Ok(())
    }
    pub async fn remove(&self, id: &Id) -> io::Result<()> {
        self.remove_for(id, "client", "removal requested").await
    }
    pub async fn remove_for(
        &self,
        id: &Id,
        initiator: &'static str,
        reason: &'static str,
    ) -> io::Result<()> {
        let session = self.require(id)?;
        if session.info.lock().map_err(poison)?.status == Status::Running {
            stopping(id, initiator, reason);
            session.removing.store(true, Ordering::Release);
            if let Err(error) = session.control()?.kill(TERMINATION).await {
                session.removing.store(false, Ordering::Release);
                session.fail(&error);
                return Err(error);
            }
            join(&session).await?;
            settle_killed(&session)?;
        } else {
            join(&session).await?;
        }
        {
            let mut state = self.state.lock().map_err(poison)?;
            if state.sessions.remove(id).is_none() {
                return Ok(());
            }
            state.exited.retain(|exited| exited != id);
        }
        finish_removal(&self.parts(), id, &session).await
    }
    pub async fn retry_cleanup(&self) -> io::Result<()> {
        let parked = self
            .state
            .lock()
            .map_err(poison)?
            .undeleted
            .iter()
            .map(|(id, session)| (id.clone(), session.clone()))
            .collect::<Vec<_>>();
        let mut failure = None;
        for (id, session) in parked {
            if let Err(error) = finish_removal(&self.parts(), &id, &session).await {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }
    pub async fn shutdown(&self) -> io::Result<()> {
        let sessions = self
            .state
            .lock()
            .map_err(poison)?
            .sessions
            .iter()
            .map(|(id, session)| (id.clone(), session.clone()))
            .collect::<Vec<_>>();
        let mut failure = None;
        let mut settled = Vec::new();
        for (id, session) in &sessions {
            if session.status()? == Status::Killed && session.settled() {
                continue;
            }
            let running = session.info.lock().map_err(poison)?.status == Status::Running;
            if running {
                stopping(
                    id,
                    "service",
                    "the service stopped or the folder was closed",
                );
            }
            if running && let Err(error) = session.control()?.kill(TERMINATION).await {
                session.fail(&error);
                failure.get_or_insert(error);
                continue;
            }
            settled.push(session);
        }
        for session in settled {
            if let Err(error) = join(session).await {
                failure.get_or_insert(error);
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        self.state.lock().map_err(poison)?.sessions.clear();
        self.retry_cleanup().await
    }
    pub async fn notice_owed(
        &self,
        id: &Id,
        session_id: ycoding_schema::session_id::SessionId,
    ) -> io::Result<()> {
        self.ledger
            .notice_owed(id, session_id)
            .await
            .map_err(io::Error::other)
    }
    pub async fn notice_admitted(&self, id: &Id) -> io::Result<()> {
        let live = match self.require(id) {
            Ok(session) => {
                matches!(session.info.lock().map_err(poison)?.status, Status::Running)
                    && !session.settled()
            }
            Err(_) => false,
        };
        if live {
            return self
                .ledger
                .notice_cleared(id)
                .await
                .map_err(io::Error::other);
        }
        self.ledger
            .notice_admitted(id)
            .await
            .map_err(io::Error::other)
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        if let Ok(state) = self.state.lock() {
            for (id, session) in &state.sessions {
                if let Ok(Status::Running) = session.info.lock().map(|info| info.status)
                    && let Some(control) = session.control.get()
                {
                    stopping(id, "service", "the shell service was dropped");
                    control.terminate_now();
                }
            }
        }
    }
}
fn settle_killed(session: &Active) -> io::Result<()> {
    let killed = {
        let mut info = session.info.lock().map_err(poison)?;
        if info.status == Status::Running {
            info.status = Status::Killed;
            info.exit = None;
            info.time.completed = Some(Finite::new(super::now()).map_err(io::Error::other)?);
        }
        session.lifetime.lock().map_err(poison)?.clear();
        info.clone()
    };
    session.settle(Ok(killed));
    Ok(())
}
async fn finish_removal(parts: &Parts, id: &Id, session: &Arc<Active>) -> io::Result<()> {
    let result = clean_up(parts, id, session).await;
    if result.is_err() && !session.retrying.swap(true, Ordering::AcqRel) {
        let (parts, id, session) = (parts.clone(), id.clone(), session.clone());
        crate::exec::spawn_local(async move {
            let mut delay = CLEANUP_RETRY_FIRST;
            for _ in 0..CLEANUP_RETRIES {
                crate::exec::sleep(delay).await;
                if parts.state.strong_count() == 0 || clean_up(&parts, &id, &session).await.is_ok()
                {
                    break;
                }
                delay = (delay * 2).min(CLEANUP_RETRY_LAST);
            }
            session.retrying.store(false, Ordering::Release);
        })
        .detach();
    }
    result
}
async fn clean_up(parts: &Parts, id: &Id, session: &Arc<Active>) -> io::Result<()> {
    let ledger = parts.ledger.release(id).await.map_err(io::Error::other);
    let file = match crate::exec::fs::remove_file(&session.file).await {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    };
    let deleted = if session.deleted.swap(true, Ordering::AcqRel) {
        Ok(())
    } else {
        parts
            .deleted(id)
            .inspect_err(|_| session.deleted.store(false, Ordering::Release))
    };
    let result = ledger.and(file).and(deleted);
    if let Some(state) = parts.state.upgrade() {
        let mut state = state.lock().map_err(poison)?;
        if result.is_err()
            && (state.undeleted.contains_key(id) || state.undeleted.len() < CLEANUP_PARKED)
        {
            state.undeleted.insert(id.clone(), session.clone());
        } else if result.is_ok() {
            state.undeleted.remove(id);
        }
    }
    result
}
fn wait(session: &Active) -> impl Future<Output = io::Result<Info>> + Send + 'static + use<> {
    let mut done = session.done().subscribe();
    async move {
        loop {
            if let Some(result) = done.borrow_and_update().clone() {
                return result.map_err(|(kind, message)| io::Error::new(kind, message));
            }
            if let Err(error) = done.changed().await {
                if let Some(result) = done.borrow_and_update().clone() {
                    return result.map_err(|(kind, message)| io::Error::new(kind, message));
                }
                return Err(io::Error::other(error));
            }
        }
    }
}
async fn join(session: &Active) -> io::Result<()> {
    if let Some(task) = session.task.lock().await.take() {
        task.await.map_err(io::Error::other)??;
    }
    Ok(())
}
fn stop(control: &process::Control) {
    let control = control.clone();
    crate::exec::spawn(async move {
        let _ = control.terminate(Termination::Killed).await;
    })
    .detach();
}
async fn drive(
    session: &Active,
    process: &mut process::Process,
    stream: std::fs::File,
    output: process::OutputReceiver,
    memory: Option<u64>,
    probe: &Arc<dyn MemoryProbe>,
) -> io::Result<Option<(Info, Option<io::Error>)>> {
    let mut file = Some(stream);
    let control = process.control();
    let capture = async {
        let mut failure = None;
        while let Ok(chunk) = output.recv().await {
            if failure.is_some() {
                continue;
            }
            let len = chunk.bytes.len();
            let bytes = chunk.bytes;
            let mut owned = file.take().expect("shell capture file present");
            let write_result = crate::exec::spawn_blocking(move || {
                use std::io::Write;
                let res = owned.write_all(&bytes);
                (res, owned)
            })
            .await;
            match write_result {
                Ok((Ok(()), returned)) => {
                    file = Some(returned);
                    session.size.fetch_add(len, Ordering::Release);
                }
                Ok((Err(error), returned)) => {
                    file = Some(returned);
                    failure = Some(error);
                    stop(&control);
                }
                Err(error) => {
                    failure = Some(io::Error::other(error));
                    stop(&control);
                }
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        Ok(())
    };
    let started = process.leader_started();
    let monitor = async {
        let (Some(limit), Some(started)) = (memory, started.as_deref()) else {
            return std::future::pending::<io::Result<()>>().await;
        };
        loop {
            match probe.sample(control.pid()).await? {
                Some((current, resident)) if current == started => {
                    if resident > limit * 1024 {
                        return Ok(());
                    }
                }
                _ => {
                    if process::identity(control.pid()).await?.as_deref() == Some(started) {
                        return Err(io::Error::other("Missing memory sample for live shell"));
                    }
                    return std::future::pending().await;
                }
            }
            crate::exec::sleep(Duration::from_millis(250)).await;
        }
    };
    let settle = async {
        enum SettleEvent {
            Exit(io::Result<process::Exit>),
            Monitored(io::Result<()>),
        }
        let event = {
            let mut monitor = pin!(monitor.fuse());
            let mut wait = pin!(process.wait().fuse());
            futures_util::select! {
                exit = wait => SettleEvent::Exit(exit),
                monitored = monitor => SettleEvent::Monitored(monitored),
            }
        };
        match event {
            SettleEvent::Exit(exit) => exit.map(|exit| (exit, None)),
            SettleEvent::Monitored(monitored) => {
                let reason = if monitored.is_err() {
                    Termination::Killed
                } else {
                    Termination::MemoryLimit
                };
                let stopped = control.terminate(reason).await;
                let exit = process.wait().await?;
                let error = if stopped.is_ok() && exit.reason == reason {
                    monitored.err()
                } else {
                    None
                };
                Ok((exit, error))
            }
        }
    };
    let mut failures = control.teardown();
    let mut joined = pin!(futures_util::future::join(settle, capture).fuse());
    let mut watching = true;
    let (exit, capture) = loop {
        if !watching {
            break joined.await;
        }
        enum WatchEvent<T> {
            Done(T),
            Changed(Result<(), see::error::RecvError>),
        }
        let event = {
            let mut changed = pin!(failures.changed().fuse());
            futures_util::select! {
                done = joined => WatchEvent::Done(done),
                changed = changed => WatchEvent::Changed(changed),
            }
        };
        match event {
            WatchEvent::Done(done) => break done,
            WatchEvent::Changed(Ok(())) => {
                let failure = failures.borrow_and_update().failure.clone();
                if let Some((kind, message)) = failure {
                    session.fail(&io::Error::new(kind, message));
                }
            }
            WatchEvent::Changed(Err(_)) => {
                let guard = failures.borrow_and_update();
                if guard.has_changed()
                    && let Some((kind, message)) = guard.failure.clone()
                {
                    drop(guard);
                    session.fail(&io::Error::new(kind, message));
                }
                watching = false;
            }
        }
    };
    let (exit, monitor_error) = exit?;
    let monitor_error = monitor_error.or(capture.err());
    if session.removing.load(Ordering::Acquire) {
        return Ok(None);
    }
    let mut info = session.info.lock().map_err(poison)?;
    info.status = match exit.reason {
        Termination::Exit => Status::Exited,
        Termination::Timeout => Status::Timeout,
        Termination::MemoryLimit => Status::MemoryLimit,
        Termination::Cancelled | Termination::Killed => Status::Killed,
    };
    match exit.reason {
        Termination::Timeout => stopping(&info.id, "timeout", "the command's timeout passed"),
        Termination::MemoryLimit => stopping(
            &info.id,
            "memory limit",
            "the command passed its memory limit",
        ),
        Termination::Exit | Termination::Cancelled | Termination::Killed => {}
    }
    info.exit = (exit.reason == Termination::Exit)
        .then_some(exit.code)
        .flatten()
        .map(|code| Finite::new(f64::from(code)).map_err(io::Error::other))
        .transpose()?;
    info.time.completed = Some(Finite::new(super::now()).map_err(io::Error::other)?);
    session.lifetime.lock().map_err(poison)?.clear();
    Ok(Some((info.clone(), monitor_error)))
}
fn stopping(id: &Id, initiator: &'static str, reason: &'static str) {
    tracing::info!(shell = ?id, initiator, reason, "shell command stopped");
}
fn poison<T>(_: std::sync::PoisonError<T>) -> io::Error {
    io::Error::other("Shell state lock poisoned")
}
#[derive(Clone)]
struct Parts {
    state: std::sync::Weak<Mutex<State>>,
    events: async_broadcast::Sender<Event>,
    event_source: crate::event_feed::EventSource,
    ledger: ledger::Ledger,
    probe: Arc<dyn MemoryProbe>,
}
impl Parts {
    fn created(&self, info: &Info) -> io::Result<()> {
        self.event_source
            .emit(crate::event_feed::Data::ShellCreated(Box::new(
                ycoding_schema::shell::CreatedData { info: info.clone() },
            )))
            .map_err(io::Error::other)?;
        let _ = self
            .events
            .try_broadcast(Event::Created(Box::new(info.clone())));
        Ok(())
    }
    fn deleted(&self, id: &Id) -> io::Result<()> {
        self.event_source
            .emit(crate::event_feed::Data::ShellDeleted(Box::new(
                ycoding_schema::shell::DeletedData { id: id.clone() },
            )))
            .map_err(io::Error::other)?;
        let _ = self.events.try_broadcast(Event::Deleted(id.clone()));
        Ok(())
    }
}
async fn settle_session(
    parts: &Parts,
    session: &Arc<Active>,
    process: &mut process::Process,
    stream: std::fs::File,
    output: process::OutputReceiver,
    memory: Option<u64>,
) -> io::Result<()> {
    let result = drive(session, process, stream, output, memory, &parts.probe).await;
    match result {
        Ok(None) => Ok(()),
        Ok(Some((info, monitor_error))) => {
            let settlement = match monitor_error {
                Some(error) => Err((error.kind(), error.to_string())),
                None => Ok(info.clone()),
            };
            if !session.settle(settlement) {
                return Ok(());
            }
            let exited = ycoding_schema::shell::ExitedData {
                id: info.id.clone(),
                exit: info.exit,
                status: info.status,
            };
            parts
                .event_source
                .emit(crate::event_feed::Data::ShellExited(Box::new(
                    exited.clone(),
                )))
                .map_err(io::Error::other)?;
            let _ = parts.events.try_broadcast(Event::Exited(exited));
            let evicted = if let Some(state) = parts.state.upgrade() {
                let mut state = state.lock().map_err(poison)?;
                state.exited.push_back(info.id);
                if state.exited.len() > 25 {
                    let oldest = state.exited.pop_front().expect("exited retention exceeded");
                    state.sessions.remove(&oldest)
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(evicted) = evicted {
                let id = evicted.info.lock().map_err(poison)?.id.clone();
                let _ = finish_removal(parts, &id, &evicted).await;
            }
            Ok(())
        }
        Err(error) => {
            session.removing.store(false, Ordering::Release);
            session.fail(&error);
            Err(error)
        }
    }
}
fn tool_call_id(
    metadata: &ycoding_schema::shell::Metadata,
) -> Option<ycoding_schema::LosslessString> {
    metadata
        .get(&"toolCallID".into())
        .and_then(|value| match value {
            JsonValue::String(value) if !value.is_empty() => Some(value.clone()),
            _ => None,
        })
}

const LOGIN_PATH_START_MARKER: &[u8] = b"\0__YCODING_PATH_START__\0";
const LOGIN_PATH_END_MARKER: &[u8] = b"\0__YCODING_PATH_END__\0";
const LOGIN_PATH_TIMEOUT: Duration = Duration::from_secs(3);

fn is_minimal_path(path: Option<&str>) -> bool {
    let Some(path) = path.map(str::trim).filter(|value| !value.is_empty()) else {
        return true;
    };
    std::env::split_paths(path).all(|entry| {
        let text = entry.to_string_lossy();
        let trimmed = text.trim_end_matches('/');
        trimmed.is_empty()
            || matches!(
                trimmed,
                "/usr/bin" | "/bin" | "/usr/sbin" | "/sbin" | "/usr/local/bin" | "/usr/local/sbin"
            )
    })
}

fn merge_path(base: Option<&str>, additions: &[String]) -> Option<String> {
    if additions.is_empty() {
        return base
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
    }
    let mut entries: Vec<PathBuf> = base
        .map(std::env::split_paths)
        .into_iter()
        .flatten()
        .filter(|entry| !entry.as_os_str().is_empty())
        .collect();
    let mut seen: std::collections::BTreeSet<String> = entries
        .iter()
        .map(|entry| entry.to_string_lossy().trim_end_matches('/').to_owned())
        .collect();
    let mut to_insert = Vec::new();
    for entry in additions {
        let normalized = entry.trim_end_matches('/');
        if !normalized.is_empty() && seen.insert(normalized.to_owned()) {
            to_insert.push(PathBuf::from(entry));
        }
    }
    if to_insert.is_empty() {
        return base
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
    }
    let insert_at = entries
        .iter()
        .position(|entry| {
            matches!(
                entry.to_string_lossy().trim_end_matches('/'),
                "/usr/bin" | "/bin" | "/usr/sbin" | "/sbin"
            )
        })
        .unwrap_or(entries.len());
    entries.splice(insert_at..insert_at, to_insert);
    std::env::join_paths(entries)
        .ok()
        .and_then(|joined| joined.into_string().ok())
}

#[cfg(unix)]
fn standard_tool_dirs(os_home: &Path, roots_bin: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![
        roots_bin.to_path_buf(),
        os_home.join(".ycoding/bin"),
        os_home.join(".local/share/mise/shims"),
        os_home.join(".local/bin"),
        os_home.join(".cargo/bin"),
    ];
    for system in [
        "/opt/homebrew/bin",
        "/opt/homebrew/sbin",
        "/home/linuxbrew/.linuxbrew/bin",
        "/usr/local/bin",
        "/usr/local/sbin",
    ] {
        dirs.push(PathBuf::from(system));
    }
    dirs
}

#[cfg(unix)]
fn login_shell_program() -> PathBuf {
    use std::{ffi::CStr, os::unix::fs::PermissionsExt};

    let executable = |path: &PathBuf| {
        path.is_absolute()
            && select::posix(&path.to_string_lossy())
            && path
                .metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if let Some(shell) = std::env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(executable)
    {
        return shell;
    }
    let mut record = std::mem::MaybeUninit::uninit();
    let mut result = std::ptr::null_mut();
    let mut buffer = [0; 16384];
    unsafe {
        if libc::getpwuid_r(
            libc::getuid(),
            record.as_mut_ptr(),
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut result,
        ) == 0
            && !result.is_null()
            && !(*result).pw_shell.is_null()
            && let Ok(shell) = CStr::from_ptr((*result).pw_shell).to_str()
            && executable(&PathBuf::from(shell))
        {
            return shell.into();
        }
    }
    if cfg!(target_os = "macos") && Path::new("/bin/zsh").is_file() {
        PathBuf::from("/bin/zsh")
    } else if Path::new("/bin/bash").is_file() {
        PathBuf::from("/bin/bash")
    } else {
        PathBuf::from("/bin/sh")
    }
}

#[cfg(unix)]
fn parse_marked_path(output: &[u8]) -> Vec<String> {
    let Some(end) = output
        .windows(LOGIN_PATH_END_MARKER.len())
        .position(|window| window == LOGIN_PATH_END_MARKER)
    else {
        return Vec::new();
    };
    let Some(start) = output[..end]
        .windows(LOGIN_PATH_START_MARKER.len())
        .rposition(|window| window == LOGIN_PATH_START_MARKER)
    else {
        return Vec::new();
    };
    let raw = String::from_utf8_lossy(&output[start + LOGIN_PATH_START_MARKER.len()..end]);
    std::env::split_paths(raw.as_ref())
        .filter_map(|entry| entry.to_str().map(str::to_owned))
        .filter(|entry| !entry.is_empty())
        .collect()
}

#[cfg(unix)]
async fn resolve_login_path_with_shell(shell: &Path, home: Option<&Path>) -> Vec<String> {
    let script = "printf '\\0__YCODING_PATH_START__\\0%s\\0__YCODING_PATH_END__\\0' \"$PATH\"";
    let shell_str = shell.to_string_lossy().into_owned();
    for flag in ["-ilc", "-lc"] {
        let mut command = Command::new(shell_str.clone(), [flag, script]);
        command.stdin = process::Input::Ignore;
        command.stdout = process::Output::Pipe;
        command.stderr = process::Output::Ignore;
        command.timeout = LOGIN_PATH_TIMEOUT;
        command.kill.force_kill_after = Some(Duration::from_secs(1));
        if let Some(home) = home {
            command.cwd = Some(home.to_path_buf());
        }
        let Ok(result) = process::run(
            command,
            process::RunOptions {
                max_output_bytes: Some(256 * 1024),
                timeout: Some(LOGIN_PATH_TIMEOUT),
                ..Default::default()
            },
        )
        .await
        else {
            continue;
        };
        let parsed = parse_marked_path(&result.stdout);
        if !parsed.is_empty() {
            return parsed;
        }
    }
    Vec::new()
}

#[cfg(unix)]
async fn cached_login_path(home: Option<&Path>) -> Vec<String> {
    static LOGIN_PATH: async_lock::OnceCell<Vec<String>> = async_lock::OnceCell::new();
    LOGIN_PATH
        .get_or_init(|| async {
            let shell = crate::exec::spawn_blocking(login_shell_program)
                .await
                .unwrap_or_else(|_| PathBuf::from("/bin/sh"));
            let home_owned = home.map(Path::to_path_buf);
            let usable_home = match home_owned {
                Some(path) => {
                    let check = path.clone();
                    crate::exec::spawn_blocking(move || check.is_dir())
                        .await
                        .unwrap_or(false)
                        .then_some(path)
                }
                None => None,
            };
            resolve_login_path_with_shell(&shell, usable_home.as_deref()).await
        })
        .await
        .clone()
}

async fn resolve_supplemental_paths(roots: &Roots) -> Vec<String> {
    #[cfg(not(unix))]
    {
        let _ = roots;
        Vec::new()
    }
    #[cfg(unix)]
    {
        let process_path = std::env::var("PATH").ok();
        let mut additions = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut push_dir = |entry: &str| {
            let trimmed = entry.trim_end_matches('/');
            if !entry.is_empty() && seen.insert(trimmed.to_owned()) {
                additions.push(entry.to_owned());
            }
        };
        if is_minimal_path(process_path.as_deref()) {
            for entry in cached_login_path(Some(&roots.os_home)).await {
                push_dir(&entry);
            }
        }
        let os_home = roots.os_home.clone();
        let roots_bin = roots.bin.clone();
        if let Ok(dirs) = crate::exec::spawn_blocking(move || {
            standard_tool_dirs(&os_home, &roots_bin)
                .into_iter()
                .filter(|dir| dir.is_dir())
                .filter_map(|dir| dir.to_str().map(str::to_owned))
                .collect::<Vec<_>>()
        })
        .await
        {
            for dir in dirs {
                push_dir(&dir);
            }
        }
        additions
    }
}

#[cfg(all(test, target_os = "macos"))]
#[compio::test]
async fn full_access_agent_shell_uses_the_configured_shell_directly() {
    let directory = std::env::temp_dir().join(super::identifier("ycoding-shell-").unwrap());
    std::fs::create_dir(&directory).unwrap();
    let roots = Roots::development(&directory).unwrap();
    let config = Configuration::load(crate::resources::config::LoadOptions {
        directory: directory.clone(),
        roots: roots.clone(),
        project: false,
        content: Some(r#"{"shell":"/bin/sh"}"#.into()),
        file: None,
        env: Default::default(),
    })
    .unwrap();
    let store = crate::test_support::store();
    let shell = Shell::new(&roots, directory.clone(), "project", store.client())
        .await
        .unwrap();
    let input = CreateInput::decode(
        &ycoding_schema::parse_json(r#"{"command":"printf ok","timeout":5000}"#).unwrap(),
    )
    .unwrap();
    let prepare = |mode, escalate| {
        let mut prepared = shell
            .prepare_tool(input.clone(), &config, mode, escalate, &[])
            .unwrap();
        shell.take(&mut prepared).unwrap().process
    };
    for escalate in [false, true] {
        let command = prepare(ExecutionMode::FullAccess, escalate);
        assert_eq!(command.program, "/bin/sh");
        assert_eq!(command.args, ["-c", "printf ok"]);

        let sandboxed = prepare(ExecutionMode::Sandboxed, escalate);
        assert_eq!(sandboxed.program, "/usr/bin/sandbox-exec");
        let profile = &sandboxed.args[1];
        assert!(profile.contains("(deny appleevent-send)"));
        assert!(profile.contains(r#"(literal "/usr/bin/open")"#));
        assert_eq!(profile.contains("(deny file-write*)"), !escalate);
        assert_eq!(profile.contains("(deny network*)"), !escalate);
    }
    shell.shutdown().await.unwrap();
    std::fs::remove_dir_all(directory).unwrap();
}

#[cfg(all(test, unix))]
#[compio::test]
async fn stripped_daemon_path_is_supplemented_with_user_tool_dirs() {
    let directory = std::env::temp_dir().join(super::identifier("ycoding-shell-path-").unwrap());
    let home = directory.join("home");
    let cargo_bin = home.join(".cargo/bin");
    std::fs::create_dir_all(&cargo_bin).unwrap();
    let mut env_map = BTreeMap::new();
    env_map.insert("YCODING_TEST_HOME".into(), home.display().to_string());
    let mut roots = Roots::runtime(&home, &directory, &env_map).unwrap();
    roots.os_home = home.clone();
    let config = Configuration::load(crate::resources::config::LoadOptions {
        directory: directory.clone(),
        roots: roots.clone(),
        project: false,
        content: Some(r#"{"shell":"/bin/sh"}"#.into()),
        file: None,
        env: Default::default(),
    })
    .unwrap();
    let store = crate::test_support::store();
    let shell = Shell::new(&roots, directory.clone(), "project", store.client())
        .await
        .unwrap();
    let input = CreateInput::decode(
        &ycoding_schema::parse_json(r#"{"command":"printf ok","timeout":5000}"#).unwrap(),
    )
    .unwrap();
    let mut stripped_env = BTreeMap::new();
    stripped_env.insert("PATH".into(), "/usr/bin:/bin:/usr/sbin:/sbin".into());
    stripped_env.insert("HOME".into(), home.display().to_string());
    let mut prepared = shell
        .prepare_command_with_env(
            input,
            &config,
            ExecutionMode::FullAccess,
            None,
            stripped_env,
        )
        .unwrap();
    let command = shell.take(&mut prepared).unwrap().process;
    let path = command.env.get("PATH").expect("PATH in command env");
    let entries: Vec<_> = std::env::split_paths(path).collect();
    let cargo_pos = entries
        .iter()
        .position(|entry| entry == &cargo_bin)
        .unwrap_or_else(|| {
            panic!(
                "expected {} in supplemented PATH {path}",
                cargo_bin.display()
            )
        });
    let usr_bin_pos = entries
        .iter()
        .position(|entry| entry == Path::new("/usr/bin"))
        .expect("/usr/bin in PATH");
    assert!(
        cargo_pos < usr_bin_pos,
        "expected user tool dir before /usr/bin in {path}"
    );
    shell.shutdown().await.unwrap();
    std::fs::remove_dir_all(directory).unwrap();
}

#[cfg(all(test, unix))]
#[compio::test]
async fn login_path_helper_parses_marked_output_and_merges_before_system_dirs() {
    use std::os::unix::fs::PermissionsExt;

    assert!(is_minimal_path(None));
    assert!(is_minimal_path(Some("")));
    assert!(is_minimal_path(Some("/usr/bin:/bin:/usr/sbin:/sbin")));
    assert!(is_minimal_path(Some("/usr/local/bin:/usr/bin:/bin")));
    assert!(!is_minimal_path(Some("/opt/homebrew/bin:/usr/bin:/bin")));

    let dir = std::env::temp_dir().join(super::identifier("ycoding-login-shell-").unwrap());
    std::fs::create_dir_all(&dir).unwrap();
    let shell_path = dir.join("fake-shell");
    std::fs::write(
        &shell_path,
        "#!/bin/sh\nprintf '\\0__YCODING_PATH_START__\\0/opt/homebrew/bin:/custom/bin:/usr/bin:/bin\\0__YCODING_PATH_END__\\0'\n",
    )
    .unwrap();
    std::fs::set_permissions(&shell_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let resolved = resolve_login_path_with_shell(&shell_path, Some(&dir)).await;
    assert_eq!(
        resolved,
        vec!["/opt/homebrew/bin", "/custom/bin", "/usr/bin", "/bin"]
    );
    let merged = merge_path(
        Some("/user/override:/usr/bin:/bin"),
        &[
            "/opt/homebrew/bin".into(),
            "/user/override".into(),
            "/custom/bin".into(),
        ],
    )
    .unwrap();
    assert_eq!(
        merged,
        "/user/override:/opt/homebrew/bin:/custom/bin:/usr/bin:/bin"
    );
    std::fs::remove_dir_all(dir).unwrap();
}
