use super::{
    catalog::{self, Catalog, Origin, ServerSpec},
    server::{Event, Launch, Server, StartError},
};
use crate::{
    exec, platform::filesystem::watcher, resources::config::Configuration,
    session::autonomy::ExecutionMode,
};
use see::sync as watch;
use std::{
    collections::{HashMap, VecDeque},
    ffi::OsString,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError, Weak},
    time::{Duration, Instant},
};
use ycoding_schema::permission;

const RESTART_WINDOW: Duration = Duration::from_secs(300);
const MAX_RESTARTS: usize = 3;
const START_FAILURE_BACKOFF: Duration = Duration::from_secs(30);
const CRASH_BACKOFF: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(5),
    Duration::from_secs(15),
];
const NOTIFY_INTERVAL: Duration = Duration::from_secs(2);

pub struct Options {
    pub max_servers: usize,
    pub watcher: Option<Arc<watcher::Service>>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            max_servers: 8,
            watcher: None,
        }
    }
}

#[derive(Clone)]
pub struct Scope {
    pub location: PathBuf,
    pub catalog: Arc<Catalog>,
    pub configuration: Arc<Configuration>,
    pub execution: ExecutionMode,
    pub restrictions: Vec<permission::Rule>,
    pub notify: Arc<dyn Fn() + Send + Sync>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    location: PathBuf,
    root: PathBuf,
    id: String,
    execution: u8,
    fingerprint: u64,
}

#[derive(Clone)]
pub struct Candidate {
    pub spec: ServerSpec,
    pub root: PathBuf,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub command_line: String,
    key: Key,
}

impl Candidate {
    pub fn id(&self) -> &str {
        &self.spec.id
    }

    pub fn origin(&self) -> Origin {
        self.spec.origin
    }
}

#[derive(Default)]
pub struct Plan {
    pub candidates: Vec<Candidate>,
    pub missing: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
pub struct Unavailable(pub String);

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

type StartResult = Result<Arc<Server>, StartError>;

struct Startup {
    done: watch::Sender<Option<StartResult>>,
}

enum State {
    Starting(Arc<Startup>),
    Ready(Arc<Server>),
    Failed {
        reason: String,
        retry_after: Option<Instant>,
    },
}

struct Slot {
    state: State,
    restarts: VecDeque<Instant>,
    used: u64,
    location: PathBuf,
    origin: Origin,
    command: String,
    root: PathBuf,
    id: String,
}

#[derive(Default)]
struct Inner {
    slots: HashMap<Key, Slot>,
    clock: u64,
}

#[derive(Clone, Debug)]
pub struct Status {
    pub id: String,
    pub root: PathBuf,
    pub origin: Origin,
    pub command: String,
    pub state: &'static str,
    pub detail: Option<String>,
    pub pid: Option<u32>,
    pub server: Option<String>,
    pub uptime_secs: Option<u64>,
    pub open_documents: usize,
    pub diagnostics: [usize; 4],
    pub busy: Vec<String>,
    pub health: Option<String>,
    pub capabilities: Vec<&'static str>,
}

pub struct Service {
    inner: Mutex<Inner>,
    options: Options,
    me: Weak<Service>,
}

struct Notifier {
    notify: Arc<dyn Fn() + Send + Sync>,
    state: Mutex<(Option<Instant>, bool)>,
}

impl Notifier {
    fn poke(self: &Arc<Self>) {
        let wait = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.1 {
                return;
            }
            let wait = state
                .0
                .map(|last| NOTIFY_INTERVAL.saturating_sub(last.elapsed()))
                .unwrap_or_default();
            if wait.is_zero() {
                state.0 = Some(Instant::now());
            } else {
                state.1 = true;
            }
            wait
        };
        if wait.is_zero() {
            (self.notify)();
            return;
        }
        let this = self.clone();
        exec::spawn(async move {
            exec::sleep(wait).await;
            {
                let mut state = this.state.lock().unwrap_or_else(PoisonError::into_inner);
                state.0 = Some(Instant::now());
                state.1 = false;
            }
            (this.notify)();
        })
        .detach();
    }
}

fn fingerprint(spec: &ServerSpec, argv: &[String], restrictions: &[permission::Rule]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    argv.hash(&mut hasher);
    spec.env.hash(&mut hasher);
    spec.initialization.to_string().hash(&mut hasher);
    format!("{restrictions:?}").hash(&mut hasher);
    hasher.finish()
}

fn search_path(spec: &ServerSpec) -> Option<OsString> {
    spec.env
        .get("PATH")
        .map(OsString::from)
        .or_else(|| std::env::var_os("PATH"))
}

impl Service {
    pub fn new(options: Options) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            inner: Mutex::new(Inner::default()),
            options,
            me: me.clone(),
        })
    }

    pub fn plan(&self, scope: &Scope, path: &Path) -> Plan {
        let mut plan = Plan::default();
        for spec in scope.catalog.for_path(path) {
            let root = catalog::find_root(spec, path, &scope.location);
            let resolved = spec.commands.iter().find_map(|argv| {
                let program = argv.first()?;
                let located = catalog::locate(
                    program,
                    search_path(spec).as_deref(),
                    &root,
                    cfg!(windows),
                    std::env::var("PATHEXT").ok().as_deref(),
                )?;
                Some((located, argv.clone()))
            });
            let Some((program, argv)) = resolved else {
                let wanted = spec
                    .commands
                    .iter()
                    .filter_map(|argv| argv.first().cloned())
                    .collect::<Vec<_>>()
                    .join(" or ");
                plan.missing
                    .push((spec.id.clone(), format!("`{wanted}` was not found on PATH")));
                continue;
            };
            let key = Key {
                location: scope.location.clone(),
                root: root.clone(),
                id: spec.id.clone(),
                execution: scope.execution as u8,
                fingerprint: fingerprint(spec, &argv, &scope.restrictions),
            };
            plan.candidates.push(Candidate {
                spec: spec.clone(),
                root,
                program,
                args: argv[1..].to_vec(),
                command_line: catalog::display_command(&argv),
                key,
            });
        }
        plan
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub async fn acquire(
        &self,
        scope: &Scope,
        candidate: &Candidate,
        timeout: Duration,
    ) -> Result<Arc<Server>, Unavailable> {
        let startup = {
            let mut inner = self.lock();
            inner.clock += 1;
            let clock = inner.clock;
            if let Some(slot) = inner.slots.get_mut(&candidate.key) {
                slot.used = clock;
                match &slot.state {
                    State::Ready(server) if server.is_alive() => return Ok(server.clone()),
                    State::Starting(startup) => Some(startup.clone()),
                    State::Failed {
                        reason,
                        retry_after,
                    } if retry_after.is_none_or(|at| at > Instant::now()) => {
                        return Err(Unavailable(match retry_after {
                            None => format!(
                                "{reason}; restarts are exhausted until the Location reloads"
                            ),
                            Some(_) => reason.clone(),
                        }));
                    }
                    _ => None,
                }
            } else {
                None
            }
        };
        let startup = match startup {
            Some(startup) => startup,
            None => self.begin_start(scope, candidate),
        };
        let mut receiver = startup.done.subscribe();
        let waited = exec::timeout(timeout, receiver.wait_for(Option::is_some)).await;
        match waited {
            Ok(Ok(guard)) => match (*guard).as_ref().expect("startup is complete") {
                Ok(server) if server.is_alive() => Ok(server.clone()),
                Ok(_) => Err(Unavailable(
                    "language server exited right after starting".into(),
                )),
                Err(error) => Err(Unavailable(error.to_string())),
            },
            Ok(Err(_)) => Err(Unavailable("language server startup was abandoned".into())),
            Err(_) => Err(Unavailable(format!(
                "language server is still starting after {}s",
                timeout.as_secs()
            ))),
        }
    }

    fn begin_start(&self, scope: &Scope, candidate: &Candidate) -> Arc<Startup> {
        let (done, _) = watch::channel(None);
        let startup = Arc::new(Startup { done });
        let evicted = {
            let mut inner = self.lock();
            inner.clock += 1;
            let clock = inner.clock;
            let restarts = inner
                .slots
                .get(&candidate.key)
                .map(|slot| slot.restarts.clone())
                .unwrap_or_default();
            let live = inner
                .slots
                .values()
                .filter(|slot| matches!(slot.state, State::Ready(_) | State::Starting(_)))
                .count();
            let evicted = (live >= self.options.max_servers.max(1))
                .then(|| {
                    let victim = inner
                        .slots
                        .iter()
                        .filter(|(key, slot)| {
                            **key != candidate.key
                                && matches!(&slot.state, State::Ready(server) if Arc::strong_count(server) == 1)
                        })
                        .min_by_key(|(_, slot)| slot.used)
                        .map(|(key, _)| key.clone())?;
                    inner.slots.remove(&victim)
                })
                .flatten();
            inner.slots.insert(
                candidate.key.clone(),
                Slot {
                    state: State::Starting(startup.clone()),
                    restarts,
                    used: clock,
                    location: scope.location.clone(),
                    origin: candidate.spec.origin,
                    command: candidate.command_line.clone(),
                    root: candidate.root.clone(),
                    id: candidate.spec.id.clone(),
                },
            );
            evicted
        };
        if let Some(Slot {
            state: State::Ready(server),
            ..
        }) = evicted
        {
            tracing::info!(target: "lsp", server = %server.id, root = %server.root.display(), "language server evicted at the process limit");
            exec::spawn(async move { server.shutdown().await }).detach();
        }
        let notifier = Arc::new(Notifier {
            notify: scope.notify.clone(),
            state: Mutex::new((None, false)),
        });
        let launch = Launch {
            spec: candidate.spec.clone(),
            program: candidate.program.clone(),
            args: candidate.args.clone(),
            root: candidate.root.clone(),
            location: scope.location.clone(),
            execution: scope.execution,
            restrictions: scope.restrictions.clone(),
            configuration: scope.configuration.clone(),
            watcher: self.options.watcher.clone(),
        };
        let service = self.me.clone();
        let key = candidate.key.clone();
        let task_startup = startup.clone();
        let started = Instant::now();
        let events_key = key.clone();
        let events_service = service.clone();
        let events_notifier = notifier.clone();
        let events: Arc<dyn Fn(Event) + Send + Sync> = Arc::new(move |event| match event {
            Event::Changed => events_notifier.poke(),
            Event::Closed(closed) => {
                if let Some(service) = events_service.upgrade() {
                    service.closed(&events_key, &closed);
                }
                events_notifier.poke();
            }
        });
        exec::spawn(async move {
            let result = Server::start(launch, events).await;
            if let Some(service) = service.upgrade() {
                service.started(&key, &task_startup, &result, started.elapsed());
            }
            let _ = task_startup.done.send_replace(Some(result));
            notifier.poke();
        })
        .detach();
        startup
    }

    fn started(&self, key: &Key, startup: &Arc<Startup>, result: &StartResult, elapsed: Duration) {
        let mut inner = self.lock();
        let Some(slot) = inner.slots.get_mut(key) else {
            drop(inner);
            if let Ok(server) = result {
                let server = server.clone();
                exec::spawn(async move { server.shutdown().await }).detach();
            }
            return;
        };
        let current =
            matches!(&slot.state, State::Starting(candidate) if Arc::ptr_eq(candidate, startup));
        if !current {
            return;
        }
        match result {
            Ok(server) => {
                tracing::info!(
                    target: "lsp", server = %slot.id, root = %slot.root.display(), pid = server.pid,
                    startup_ms = elapsed.as_millis() as u64, implementation = server.server_name().unwrap_or(""),
                    capabilities = ?server.capability_names(), "language server started"
                );
                slot.state = State::Ready(server.clone());
            }
            Err(error) => {
                tracing::warn!(target: "lsp", server = %slot.id, root = %slot.root.display(), %error, "language server did not start");
                slot.state = State::Failed {
                    reason: error.to_string(),
                    retry_after: Some(Instant::now() + START_FAILURE_BACKOFF),
                };
            }
        }
    }

    fn closed(&self, key: &Key, closed: &Arc<super::client::Closed>) {
        let mut inner = self.lock();
        let Some(slot) = inner.slots.get_mut(key) else {
            return;
        };
        let State::Ready(server) = &slot.state else {
            return;
        };
        if server.is_alive() && !closed.requested {
            return;
        }
        if closed.requested {
            inner.slots.remove(key);
            return;
        }
        let now = Instant::now();
        slot.restarts
            .retain(|at| now.duration_since(*at) < RESTART_WINDOW);
        slot.restarts.push_back(now);
        let attempts = slot.restarts.len();
        let stderr = closed.stderr.chars().take(400).collect::<String>();
        tracing::warn!(
            target: "lsp", server = %slot.id, root = %slot.root.display(), reason = %closed.reason,
            restarts = attempts, stderr = %stderr, "language server exited unexpectedly"
        );
        let reason = if stderr.is_empty() {
            format!("language server {}", closed.reason)
        } else {
            format!("language server {}: {stderr}", closed.reason)
        };
        slot.state = if attempts > MAX_RESTARTS {
            State::Failed {
                reason,
                retry_after: None,
            }
        } else {
            State::Failed {
                reason,
                retry_after: Some(now + CRASH_BACKOFF[(attempts - 1).min(CRASH_BACKOFF.len() - 1)]),
            }
        };
    }

    pub fn running(&self, location: &Path) -> Vec<Arc<Server>> {
        let inner = self.lock();
        let mut servers: Vec<_> = inner
            .slots
            .values()
            .filter(|slot| slot.location == location)
            .filter_map(|slot| match &slot.state {
                State::Ready(server) if server.is_alive() => Some(server.clone()),
                _ => None,
            })
            .collect();
        servers.sort_by(|left, right| (&left.root, &left.id).cmp(&(&right.root, &right.id)));
        servers
    }

    pub async fn status(&self, location: Option<&Path>) -> Vec<Status> {
        let snapshot: Vec<_> = {
            let inner = self.lock();
            inner
                .slots
                .values()
                .filter(|slot| location.is_none_or(|location| slot.location == location))
                .map(|slot| {
                    (
                        slot.id.clone(),
                        slot.root.clone(),
                        slot.origin,
                        slot.command.clone(),
                        match &slot.state {
                            State::Starting(_) => (None, "starting", None),
                            State::Ready(server) => (Some(server.clone()), "ready", None),
                            State::Failed {
                                reason,
                                retry_after,
                            } => (
                                None,
                                if retry_after.is_some() {
                                    "failed"
                                } else {
                                    "disabled"
                                },
                                Some(reason.clone()),
                            ),
                        },
                    )
                })
                .collect()
        };
        let mut statuses = Vec::new();
        for (id, root, origin, command, (server, state, detail)) in snapshot {
            let mut status = Status {
                id,
                root,
                origin,
                command,
                state,
                detail,
                pid: None,
                server: None,
                uptime_secs: None,
                open_documents: 0,
                diagnostics: [0; 4],
                busy: Vec::new(),
                health: None,
                capabilities: Vec::new(),
            };
            if let Some(server) = server {
                let (busy, health) = server.activity_summary();
                status.state = if server.is_alive() {
                    if server.ready() { "ready" } else { "indexing" }
                } else {
                    "stopped"
                };
                status.pid = Some(server.pid);
                status.server = server.server_name().map(str::to_owned);
                status.uptime_secs = Some(server.started.elapsed().as_secs());
                status.open_documents = server.open_documents().await;
                status.diagnostics = server.diagnostic_counts();
                status.busy = busy;
                status.health = health;
                status.capabilities = server.capability_names();
            }
            statuses.push(status);
        }
        statuses.sort_by(|left, right| (&left.root, &left.id).cmp(&(&right.root, &right.id)));
        statuses
    }

    pub async fn reset(&self, location: &Path) {
        let removed: Vec<Slot> = {
            let mut inner = self.lock();
            let keys: Vec<_> = inner
                .slots
                .iter()
                .filter(|(_, slot)| {
                    slot.location == location && !matches!(slot.state, State::Starting(_))
                })
                .map(|(key, _)| key.clone())
                .collect();
            keys.into_iter()
                .filter_map(|key| inner.slots.remove(&key))
                .collect()
        };
        shutdown_slots(removed).await;
    }

    pub async fn close_location(&self, location: &Path) {
        let removed: Vec<Slot> = {
            let mut inner = self.lock();
            let keys: Vec<_> = inner
                .slots
                .iter()
                .filter(|(_, slot)| slot.location == location)
                .map(|(key, _)| key.clone())
                .collect();
            keys.into_iter()
                .filter_map(|key| inner.slots.remove(&key))
                .collect()
        };
        shutdown_slots(removed).await;
    }

    pub async fn shutdown(&self) {
        let removed: Vec<Slot> = std::mem::take(&mut self.lock().slots)
            .into_values()
            .collect();
        shutdown_slots(removed).await;
    }

    pub fn server_count(&self) -> usize {
        self.lock()
            .slots
            .values()
            .filter(|slot| matches!(slot.state, State::Ready(_) | State::Starting(_)))
            .count()
    }
}

async fn shutdown_slots(slots: Vec<Slot>) {
    let mut tasks = Vec::new();
    for slot in slots {
        match slot.state {
            State::Ready(server) => tasks.push(exec::spawn(async move { server.shutdown().await })),
            State::Starting(startup) => tasks.push(exec::spawn(async move {
                let mut receiver = startup.done.subscribe();
                let server = match receiver.wait_for(Option::is_some).await {
                    Ok(guard) => match (*guard).clone() {
                        Some(Ok(server)) => Some(server),
                        _ => None,
                    },
                    Err(_) => None,
                };
                if let Some(server) = server {
                    server.shutdown().await;
                }
            })),
            State::Failed { .. } => {}
        }
    }
    for task in tasks {
        let _ = task.await;
    }
}
