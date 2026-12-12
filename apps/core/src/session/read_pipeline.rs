#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{orchestration, pending, review, review_fold};
    use ycoding_schema::{
        DomainDecode, ObjectEncoder, event, model, parse_json, session_message, session_pending,
        session_review, tool_invocation,
    };
    use ycoding_store::{
        Metadata, Options, Store, native,
        project::{Directory, Project},
        session::{self as rows, Document},
        workspace_view,
    };

    fn store() -> Store {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([72; 16], 1),
        )
        .unwrap();
        store
            .submit(|tx| {
                ProjectTable::insert(
                    tx,
                    &Project {
                        id: "prj_one".into(),
                        worktree: "/project".into(),
                        vcs: None,
                        name: Some("Workshop".into()),
                        icon_url: None,
                        icon_url_override: None,
                        icon_color: None,
                        time_created: 1,
                        time_updated: 1,
                        time_initialized: None,
                        sandboxes: Vec::new(),
                        commands: None,
                    },
                )?;
                SessionTable::insert(tx, &crate::test_support::record("ses_one"))
            })
            .unwrap()
            .wait()
            .unwrap();
        workspace_view::consume(&store).unwrap();
        store
    }

    struct IdleExecution;

    impl orchestration::Execution for IdleExecution {
        fn wake(&self, _: &session::Id) -> crate::session::run_coordinator::Outcome {
            unreachable!()
        }
        fn resume(&self, _: &session::Id) -> crate::session::run_coordinator::RunFuture {
            unreachable!()
        }
        fn interrupt(&self, _: &session::Id) -> crate::session::run_coordinator::RunFuture {
            unreachable!()
        }
    }

    impl review::Delivery for IdleExecution {
        fn wake(&self, _: &session::Id) {
            unreachable!()
        }
        fn answer_child(&self, _: review::ChildAnswer) -> review::DeliveryFuture<'_> {
            unreachable!()
        }
        fn resolve_recovery(&self, _: review::RecoveryResolution) -> review::DeliveryFuture<'_> {
            unreachable!()
        }
    }

    #[compio::test]
    async fn publishes_warm_projections_before_sync_returns() {
        let store = store();
        let sessions = Service::new(store.client());
        let orchestration = orchestration::Service::new(sessions.clone(), Arc::new(IdleExecution));
        let reviews = review::Service::new(sessions.clone(), Arc::new(IdleExecution));
        let client = store.client();
        let pipeline = ReadPipeline::for_client(&client);
        assert!(Arc::ptr_eq(&pipeline, &sessions.pipeline));
        let id = session::Id::new("ses_one").unwrap();
        let child_id = session::Id::new("ses_child").unwrap();
        let project_id = "prj_one".into();
        assert!(
            sessions
                .project_recorded_staged_async(&project_id)
                .await
                .unwrap()
        );
        assert!(
            sessions
                .pending_list_staged_async(&id)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(sessions.todos_staged_async(&id).await.unwrap().is_empty());
        assert!(reviews.list_staged_async(&id).await.unwrap().is_empty());
        assert!(
            orchestration
                .page_staged_async(&id, None, None)
                .await
                .unwrap()
                .data
                .is_empty()
        );
        let activity = crate::generation_activity::Service::new(0, 0);
        let before = sessions
            .snapshot_staged_async(&id, 100, None, &activity)
            .await
            .unwrap();
        client.submit(|tx| {
            let mut row = crate::test_support::record("ses_one");
            row.title = "Changed".into();
            SessionTable::put(tx, &row)?;
            let mut child = crate::test_support::record("ses_child");
            child.parent_id = Some(row.id.clone());
            SessionTable::insert(tx, &child)?;
            DirectoryTable::insert(tx, &Directory {
                project_id: row.project_id, directory: "/project/docs".into(), type_: None, strategy: None, time_created: 2,
            })?;
            TodoTable::put(tx, &rows::Todo {
                session_id: row.id.clone(), content: "New todo".into(), status: "pending".into(),
                priority: "medium".into(), position: 0, time_created: 2, time_updated: 2,
            })?;
            let message = session_message::Id::new("msg_launch").unwrap();
            TaskTable::put(tx, &rows::Task {
                session_id: child.id.clone(), parent_id: row.id, parent_assistant_message_id: Some(message.as_lossless().clone()),
                tool_call_id: Some("call_launch".into()), source: Some(Document::from_domain(&tool_invocation::Source::Assistant(tool_invocation::AssistantSource {
                    message_id: message, call_id: "call_launch".into(),
                }))?), invocation_id: Some("call_launch".into()), input_id: "msg_child_input".into(),
                description: "Review worker".into(), agent: "build".into(),
                model: Document::from_domain(&model::Ref::decode(&parse_json(r#"{"id":"model","providerID":"test"}"#).unwrap()).unwrap())?,
                prompt_digest: "digest".into(), background: 1, delivery: "steer".into(), state: "running".into(),
                progress: None, progress_time: None, question_id: None, question: None, question_data: None, question_time: None,
                attempt_started: 0, owner_pid: None, owner_started: None, revision: 1, time_created: 2, time_updated: 2, usage_anchor: None,
            })?;
            let deferral = session_review::Deferral::decode(&parse_json(r#"{"itemID":"rvw_pending","kind":"question","reason":"free_text","origin":{"requestID":"frm_options"},"payload":{"type":"form","title":"Options","fields":[{"key":"note","type":"string","required":true}]}}"#).unwrap()).unwrap();
            let data = deferral.encode_into(ObjectEncoder::new().field("sessionID", &child.id)).finish();
            review_fold::append(tx, &child.id, review_fold::DEFERRED, 2, data).map(drop)
        }).unwrap().await.unwrap();
        workspace_view::consume(&client).unwrap();
        sessions
            .admit(pending::Request {
                id: session_message::Id::new("msg_prompt").unwrap(),
                session_id: id.clone(),
                input: session_pending::Message::decode(
                    &parse_json(
                        r#"{"type":"user","data":{"text":"Review this"},"delivery":"steer"}"#,
                    )
                    .unwrap(),
                )
                .unwrap(),
                event_id: event::Id::new("evt_admit").unwrap(),
                created: 3,
            })
            .await
            .unwrap();
        assert_eq!(
            sessions.pending_list_staged_async(&id).await.unwrap().len(),
            1
        );
        assert_eq!(sessions.promote_steers(&id, 4).await.unwrap(), 1);
        pipeline.sync().await.unwrap();

        let snapshots = std::iter::repeat_with(|| client.snapshot())
            .map_while(Result::ok)
            .collect::<Vec<_>>();
        assert!(matches!(client.snapshot(), Err(Error::SnapshotLimit)));
        assert_eq!(sessions.project_list_staged_async().await.unwrap().len(), 1);
        assert_eq!(
            sessions
                .project_directories_staged_async(&project_id)
                .await
                .unwrap()
                .len(),
            1
        );
        let views = sessions
            .workspaces_when_ready_staged_async(false)
            .await
            .unwrap()
            .unwrap();
        let directory = views
            .iter()
            .find(|view| view.directory.as_str() == Some("/project/docs"))
            .unwrap();
        assert_eq!(
            sessions
                .workspace_when_ready_staged_async(&directory.id)
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .id,
            directory.id
        );
        assert!(
            sessions
                .pending_list_staged_async(&id)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            sessions.todos_staged_async(&id).await.unwrap()[0]
                .content
                .as_str(),
            Some("New todo")
        );
        assert_eq!(
            reviews.list_staged_async(&child_id).await.unwrap()[0].session_id,
            child_id
        );
        let page = orchestration
            .page_staged_async(&id, Some(1), None)
            .await
            .unwrap();
        assert_eq!(page.data[0].session_id, child_id);
        assert_eq!(page.summary.running.get(), 1);
        let after = sessions
            .snapshot_staged_async(&id, 100, None, &activity)
            .await
            .unwrap();
        assert_ne!(after.session.title, before.session.title);
        assert_ne!(after.watermark, before.watermark);
        assert_eq!(
            after.messages[0].id().as_lossless().as_str(),
            Some("msg_prompt")
        );
        drop(snapshots);
        let inventory = sessions
            .project_inventory_staged_async(&super::super::project::InventoryQuery {
                limit: 1,
                search: Some("DOcs".into()),
                after: None,
            })
            .await
            .unwrap();
        assert_eq!(
            inventory.data[0].directory.as_lossless().as_str(),
            Some("/project/docs")
        );
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn first_open_uses_the_unobserved_sessions_committed_projection() {
        let store = store();
        let sessions = Service::new(store.client());
        let id = session::Id::new("ses_one").unwrap();
        let client = store.client();
        client
            .submit(|tx| {
                MessageTable::insert(
                    tx,
                    &rows::Message {
                        session_id: "ses_one".into(),
                        id: "msg_unobserved".into(),
                        seq: 1,
                        time_created: 1,
                        time_updated: 1,
                        type_: "synthetic".into(),
                        data: parse_json(r#"{"text":"resident","time":{"created":1}}"#).unwrap(),
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();
        sessions.pipeline.sync().await.unwrap();
        let pins = std::iter::repeat_with(|| client.snapshot())
            .map_while(Result::ok)
            .collect::<Vec<_>>();
        let result = sessions
            .snapshot_staged_async(
                &id,
                1,
                None,
                &crate::generation_activity::Service::new(0, 0),
            )
            .await
            .unwrap();
        assert_eq!(
            result.messages[0].id().as_lossless().as_str(),
            Some("msg_unobserved")
        );
        drop(pins);
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn closing_an_idle_store_stops_the_worker() {
        let store = store();
        let pipeline = ReadPipeline::for_client(&store.client());
        pipeline.sync().await.unwrap();
        store.shutdown().unwrap();
        let completed = pipeline.worker.lock().unwrap().take().unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || send.send(completed.join()).unwrap());
        receive
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap()
            .unwrap();
        assert!(matches!(pipeline.sync().await, Err(Error::Closed)));
    }
}
use super::{
    family,
    history::StagedSessionSnapshot,
    key,
    project::{ProjectSource, StagedProjects},
    review::StagedReviews,
    store::Service,
    todo::Todo,
    workspace_view::{Readiness, StagedViews, readiness_in},
};
use arc_swap::{ArcSwap, ArcSwapOption};
use maitake_sync::WaitQueue;
use std::{
    collections::{HashMap, HashSet},
    fmt,
    hash::{DefaultHasher, Hash, Hasher},
    pin::pin,
    sync::{
        Arc, Condvar, Mutex, OnceLock, PoisonError, Weak,
        atomic::{AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::Instant,
};
use ycoding_schema::{
    LosslessString, session,
    session_orchestration::{Summary, Task},
};
use ycoding_store::{
    Client, Error, Snapshot, TableSpec, WeakClient,
    analytics::{
        facts::{BackfillTable, CursorTable, FactTable},
        operations::{self, Metric, Outcome},
    },
    project::{DirectoryTable, ProjectTable},
    resources::RequestTable,
    session::{
        ContextStateTable, Event, EventTable, InstructionStateTable, JobTable, ManifestTable,
        MessageTable, Pending, PendingTable, SequenceTable, SessionTable, TaskTable, TodoTable,
    },
    workspace_view::ViewTable,
};

const CACHE_CAPACITY: usize = 64;
const MAX_DIRTY_KEYS: usize = 4096;
const TRANSCRIPT_CACHE_BYTES: usize = 64 * 1024 * 1024;

type Registry = Vec<(WeakClient, Weak<ReadPipeline>)>;
type Prepared<T> = Result<Arc<T>, SharedError>;
type Requests<T> = HashMap<session::Id, Arc<OnceLock<Prepared<T>>>>;
type Cached<T> = HashMap<session::Id, Arc<CacheEntry<T>>>;

pub struct ReadPipeline {
    state: Arc<State>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

struct State {
    client: WeakClient,
    dirty: Mutex<DirtyState>,
    changed: Condvar,
    worker_lifetime: Mutex<()>,
    ready_wait: WaitQueue,
    committed_gen: AtomicU64,
    staged_gen: AtomicU64,
    failure: ArcSwapOption<Failure>,
    projects: ArcSwapOption<Prepared<StagedProjects>>,
    workspaces: ArcSwapOption<WorkspaceState>,
    pending: Cache<Vec<Pending>>,
    todos: Cache<Vec<Todo>>,
    reviews: Cache<Option<StagedReviews>>,
    orchestration: Cache<Option<StagedOrchestrationPage>>,
    snapshots: Cache<StagedSessionSnapshot>,
    transcript_dirty: [AtomicU64; CACHE_CAPACITY],
    transcript_all: AtomicU64,
}

struct WorkspaceState {
    readiness: Result<Readiness, SharedError>,
    views: Option<Prepared<StagedViews>>,
}

pub(super) struct StagedOrchestrationPage {
    pub(super) entries: Vec<((u8, i64, i64, String), Task)>,
    pub(super) summary: Summary,
    pub(super) children: HashSet<LosslessString>,
}

#[derive(Clone, Debug)]
struct SharedError(Arc<Error>);

impl fmt::Display for SharedError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl std::error::Error for SharedError {}

impl From<Error> for SharedError {
    fn from(error: Error) -> Self {
        Self(Arc::new(error))
    }
}

impl SharedError {
    fn error(&self) -> Error {
        match self.0.as_ref() {
            Error::Domain { kind, message } => Error::Domain { kind, message },
            Error::Rejected(reason) => Error::Rejected(reason),
            Error::UnregisteredTable(name) => Error::UnregisteredTable(name),
            Error::UnregisteredIndex => Error::UnregisteredIndex,
            Error::SnapshotLimit => Error::SnapshotLimit,
            Error::Closed => Error::Closed,
            Error::WriterFenced => Error::WriterFenced,
            _ => Error::Record(Box::new(self.clone())),
        }
    }
}

struct Failure {
    generation: u64,
    error: SharedError,
}

#[derive(Default)]
struct DirtyState {
    stopped: bool,
    commit_position: u64,
    projection_position: u64,
    waiting_for_durability: bool,
    batch: Batch,
}

#[derive(Default)]
struct Batch {
    changes: Changes,
    pending: Requests<Vec<Pending>>,
    todos: Requests<Vec<Todo>>,
    reviews: Requests<Option<StagedReviews>>,
    orchestration: Requests<Option<StagedOrchestrationPage>>,
    snapshots: Requests<StagedSessionSnapshot>,
}

#[derive(Default)]
struct Changes {
    observed: Option<Instant>,
    message_sessions: HashSet<LosslessString>,
    context: Keys,
    projects: bool,
    views: bool,
    readiness: bool,
    sessions: Keys,
    pending: Keys,
    todos: Keys,
    tasks: Keys,
    messages: Keys,
    sequences: Keys,
    events: Keys,
    jobs: Keys,
    provider_requests: Keys,
    snapshot_sessions: HashSet<LosslessString>,
    review_sessions: HashSet<LosslessString>,
}

#[derive(Default)]
struct Keys {
    all: bool,
    keys: HashSet<Vec<u8>>,
}

impl Keys {
    fn add(&mut self, key: &[u8]) {
        if self.all || self.keys.contains(key) {
            return;
        }
        if self.keys.len() >= MAX_DIRTY_KEYS {
            self.all = true;
        } else {
            self.keys.insert(key.to_vec());
        }
    }

    fn observe(
        &mut self,
        table: &'static str,
        tables: &[&'static str],
        keys: &[(&'static str, Vec<u8>)],
    ) {
        if self.all || !tables.contains(&table) {
            return;
        }
        let mut matching = keys.iter().filter(|(name, _)| *name == table).peekable();
        self.all = matching.peek().is_none();
        for (_, key) in matching {
            self.add(key);
        }
    }

    fn merge_into(self, target: &mut Self) {
        target.all |= self.all;
        for key in self.keys {
            target.add(&key);
        }
    }

    fn contains(&self, key: &[u8]) -> bool {
        self.all || self.keys.contains(key)
    }
}

impl Changes {
    fn merge_into(self, target: &mut Self) {
        target.observed = target.observed.into_iter().chain(self.observed).min();
        self.context.merge_into(&mut target.context);
        target.projects |= self.projects;
        target.views |= self.views;
        target.readiness |= self.readiness;
        self.sessions.merge_into(&mut target.sessions);
        self.pending.merge_into(&mut target.pending);
        self.todos.merge_into(&mut target.todos);
        self.tasks.merge_into(&mut target.tasks);
        if target.message_sessions.len() + self.message_sessions.len() > MAX_DIRTY_KEYS {
            target.messages.all = true;
        } else {
            target.message_sessions.extend(self.message_sessions);
        }
        self.messages.merge_into(&mut target.messages);
        self.sequences.merge_into(&mut target.sequences);
        self.events.merge_into(&mut target.events);
        self.jobs.merge_into(&mut target.jobs);
        self.provider_requests
            .merge_into(&mut target.provider_requests);
        if target.snapshot_sessions.len() + self.snapshot_sessions.len() > MAX_DIRTY_KEYS {
            target.events.all = true;
        } else if !target.events.all {
            target.snapshot_sessions.extend(self.snapshot_sessions);
            target.review_sessions.extend(self.review_sessions);
        }
    }

    fn observe(
        &mut self,
        tables: &[&'static str],
        keys: &[(&'static str, Vec<u8>)],
        events: &[Event],
    ) {
        self.observed.get_or_insert_with(Instant::now);
        self.context.observe(ContextStateTable::NAME, tables, keys);
        self.context
            .observe(InstructionStateTable::NAME, tables, keys);
        self.context.all |= tables.contains(&ManifestTable::NAME);
        self.projects |=
            tables.contains(&ProjectTable::NAME) || tables.contains(&DirectoryTable::NAME);
        self.sessions.observe(SessionTable::NAME, tables, keys);
        self.pending.observe(PendingTable::NAME, tables, keys);
        self.todos.observe(TodoTable::NAME, tables, keys);
        self.tasks.observe(TaskTable::NAME, tables, keys);
        self.messages.observe(MessageTable::NAME, tables, keys);
        if tables.contains(&MessageTable::NAME) {
            for (_, logical) in keys
                .iter()
                .filter(|(name, _)| *name == "session_message_session_seq_idx")
            {
                if self.message_sessions.len() >= MAX_DIRTY_KEYS {
                    self.messages.all = true;
                    break;
                }
                if let Some(id) = first_string(logical) {
                    self.message_sessions.insert(id);
                } else {
                    self.messages.all = true;
                }
            }
            self.messages.all |= self.message_sessions.is_empty();
        }
        self.sequences.observe(SequenceTable::NAME, tables, keys);
        self.events.observe(EventTable::NAME, tables, keys);
        self.jobs.observe(JobTable::NAME, tables, keys);
        self.provider_requests
            .observe(RequestTable::NAME, tables, keys);
        for event in events {
            if self.events.all {
                break;
            }
            if self.snapshot_sessions.len() == MAX_DIRTY_KEYS {
                self.events.all = true;
                break;
            }
            self.events.keys.remove(&key(&event.id));
            self.snapshot_sessions.insert(event.aggregate_id.clone());
            if event.type_.as_str().is_some_and(is_review) {
                self.review_sessions.insert(event.aggregate_id.clone());
            }
        }
    }
}

fn is_review(type_: &str) -> bool {
    type_.starts_with("session.review.")
}

struct Cache<T> {
    entries: ArcSwap<Cached<T>>,
    clock: AtomicU64,
}

struct CacheEntry<T> {
    value: Prepared<T>,
    last_access: Arc<AtomicU64>,
}

type CompletedEntry<T> = (Arc<OnceLock<Prepared<T>>>, Prepared<T>);

struct CacheUpdate<T> {
    entries: Cached<T>,
    completed: Vec<CompletedEntry<T>>,
}

impl<T> Default for Cache<T> {
    fn default() -> Self {
        Self {
            entries: ArcSwap::default(),
            clock: AtomicU64::default(),
        }
    }
}

impl<T> Cache<T> {
    fn get(&self, id: &session::Id) -> Option<Prepared<T>> {
        let entries = self.entries.load();
        let entry = entries.get(id)?;
        entry.last_access.fetch_max(
            self.clock.fetch_add(1, Ordering::Relaxed),
            Ordering::Relaxed,
        );
        Some(entry.value.clone())
    }

    fn stage(
        &self,
        requests: Requests<T>,
        changed: impl FnMut(&session::Id, Option<&T>) -> bool,
        mut load: impl FnMut(&session::Id) -> Result<T, Error>,
    ) -> Option<CacheUpdate<T>> {
        self.stage_resident(
            requests,
            std::iter::empty(),
            changed,
            |id, _| load(id),
            None,
        )
    }

    fn stage_resident(
        &self,
        requests: Requests<T>,
        warm: impl Iterator<Item = session::Id>,
        mut changed: impl FnMut(&session::Id, Option<&T>) -> bool,
        mut load: impl FnMut(&session::Id, Option<&T>) -> Result<T, Error>,
        charge: Option<fn(&T) -> usize>,
    ) -> Option<CacheUpdate<T>> {
        let previous = self.entries.load();
        let mut updated = None;
        let mut completed = Vec::with_capacity(requests.len());
        let mut store = |id: session::Id, value: Prepared<T>, last_access: Arc<AtomicU64>| {
            let entries = updated.get_or_insert_with(|| (**previous).clone());
            if charge.is_some_and(|charge| {
                value
                    .as_deref()
                    .map_or(true, |v| charge(v) > TRANSCRIPT_CACHE_BYTES)
            }) {
                entries.remove(&id);
                return;
            }
            entries.insert(id, Arc::new(CacheEntry { value, last_access }));
            let mut bytes = charge.map_or(0, |charge| {
                entries
                    .values()
                    .filter_map(|e| e.value.as_deref().ok())
                    .map(charge)
                    .sum::<usize>()
            });
            while entries.len() > CACHE_CAPACITY || bytes > TRANSCRIPT_CACHE_BYTES {
                let oldest = entries
                    .iter()
                    .min_by_key(|(_, e)| e.last_access.load(Ordering::Relaxed))
                    .map(|(id, _)| id.clone())
                    .unwrap();
                let entry = entries.remove(&oldest).unwrap();
                bytes -= charge
                    .and_then(|charge| entry.value.as_deref().ok().map(charge))
                    .unwrap_or(0);
            }
        };
        for (id, entry) in previous.iter() {
            if !requests.contains_key(id) && changed(id, entry.value.as_deref().ok()) {
                let value = load(id, entry.value.as_deref().ok())
                    .map(Arc::new)
                    .map_err(Into::into);
                store(id.clone(), value, entry.last_access.clone());
            }
        }
        for id in warm
            .filter(|id| !previous.contains_key(id) && !requests.contains_key(id))
            .take(CACHE_CAPACITY)
        {
            if let Ok(value) = load(&id, None) {
                store(
                    id,
                    Ok(Arc::new(value)),
                    Arc::new(AtomicU64::new(self.clock.fetch_add(1, Ordering::Relaxed))),
                );
            }
        }
        for (id, request) in requests {
            let old = previous.get(&id);
            let value = match old {
                Some(entry) if !changed(&id, entry.value.as_deref().ok()) => entry.value.clone(),
                _ => load(&id, old.and_then(|entry| entry.value.as_deref().ok()))
                    .map(Arc::new)
                    .map_err(Into::into),
            };
            completed.push((request, value.clone()));
            store(
                id,
                value,
                Arc::new(AtomicU64::new(self.clock.fetch_add(1, Ordering::Relaxed))),
            );
        }
        let entries = updated?;
        Some(CacheUpdate { entries, completed })
    }

    fn publish(&self, update: Option<CacheUpdate<T>>) {
        if let Some(update) = update {
            self.entries.store(Arc::new(update.entries));
            for (request, result) in update.completed {
                let _ = request.set(result);
            }
        }
    }
}

impl ReadPipeline {
    pub fn for_client(client: &Client) -> Arc<Self> {
        static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
        let mut registry = REGISTRY
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        registry.retain(|(_, pipeline)| pipeline.strong_count() > 0);
        if let Some(pipeline) = registry.iter().find_map(|(owner, pipeline)| {
            owner
                .refers_to(client)
                .then(|| pipeline.upgrade())
                .flatten()
        }) {
            return pipeline;
        }

        let state = Arc::new(State {
            client: client.downgrade(),
            dirty: Mutex::new(DirtyState {
                batch: Batch {
                    changes: Changes {
                        projects: true,
                        views: true,
                        readiness: true,
                        ..Changes::default()
                    },
                    ..Batch::default()
                },
                ..DirtyState::default()
            }),
            changed: Condvar::new(),
            worker_lifetime: Mutex::new(()),
            ready_wait: WaitQueue::new(),
            committed_gen: AtomicU64::new(1),
            staged_gen: AtomicU64::new(0),
            failure: ArcSwapOption::empty(),
            projects: ArcSwapOption::empty(),
            workspaces: ArcSwapOption::empty(),
            pending: Cache::default(),
            todos: Cache::default(),
            reviews: Cache::default(),
            orchestration: Cache::default(),
            snapshots: Cache::default(),
            transcript_dirty: std::array::from_fn(|_| AtomicU64::new(0)),
            transcript_all: AtomicU64::new(0),
        });
        let observer = Arc::downgrade(&state);
        client.observe_projections(move |tables, keys, events, position| {
            let Some(state) = observer.upgrade() else {
                return false;
            };
            if !events.is_empty()
                || tables.iter().any(|name| {
                    matches!(
                        *name,
                        ContextStateTable::NAME
                            | InstructionStateTable::NAME
                            | ManifestTable::NAME
                            | ProjectTable::NAME
                            | DirectoryTable::NAME
                            | SessionTable::NAME
                            | PendingTable::NAME
                            | TodoTable::NAME
                            | TaskTable::NAME
                            | MessageTable::NAME
                            | SequenceTable::NAME
                            | EventTable::NAME
                            | JobTable::NAME
                            | RequestTable::NAME
                    )
                })
            {
                let mut changes = Changes::default();
                changes.observe(tables, keys, events);
                state.enqueue_at(Some(position), |batch, generation| {
                    state.invalidate_transcripts(&changes, generation);
                    changes.merge_into(&mut batch.changes);
                });
            } else {
                state
                    .dirty
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .projection_position = position;
            }
            true
        });
        let observer = Arc::downgrade(&state);
        client.observe_commits(move |tables| {
            let Some(state) = observer.upgrade() else {
                return false;
            };
            let views = tables.contains(&ViewTable::NAME);
            let readiness = views
                || tables.iter().any(|name| {
                    matches!(
                        *name,
                        CursorTable::NAME | BackfillTable::NAME | FactTable::NAME
                    )
                });
            state.commit(views, readiness);
            true
        });
        let observer = Arc::downgrade(&state);
        client.observe_shutdown(move || {
            if let Some(state) = observer.upgrade() {
                state.stop();
                drop(
                    state
                        .worker_lifetime
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner),
                );
            }
        });

        let runner = state.clone();
        let worker = match thread::Builder::new()
            .name("ycoding-read-pipeline".into())
            .spawn(move || {
                let _finished = runner
                    .worker_lifetime
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let _lifetime = WorkerLifetime(&runner);
                runner.run();
            }) {
            Ok(worker) => Some(worker),
            Err(error) => {
                state.failure.store(Some(Arc::new(Failure {
                    generation: 1,
                    error: Error::Io(error).into(),
                })));
                state.stop();
                None
            }
        };
        let pipeline = Arc::new(Self {
            state,
            worker: Mutex::new(worker),
        });
        registry.push((client.downgrade(), Arc::downgrade(&pipeline)));
        pipeline
    }

    pub async fn sync(&self) -> Result<(), Error> {
        let state = &self.state;
        state.client.ensure_open()?;
        let mut target = state.committed_gen.load(Ordering::Acquire);
        if state.staged_gen.load(Ordering::Acquire) >= target {
            return Ok(());
        }
        if let Some(failure) = state
            .failure
            .load()
            .as_ref()
            .filter(|failure| failure.generation == target)
        {
            target = state.retry(failure.generation)?;
        }
        state
            .wait_for(|staged| (staged >= target).then_some(()), target)
            .await
    }

    pub(super) async fn projects(&self) -> Result<Arc<StagedProjects>, Error> {
        self.sync().await?;
        self.state
            .projects
            .load()
            .as_ref()
            .ok_or(Error::Closed)?
            .as_ref()
            .clone()
            .map_err(|error| error.error())
    }

    pub(super) async fn workspaces(&self) -> Result<Result<Arc<StagedViews>, Readiness>, Error> {
        self.sync().await?;
        let workspaces = self.state.workspaces.load();
        let workspaces = workspaces.as_ref().ok_or(Error::Closed)?;
        match workspaces
            .readiness
            .as_ref()
            .copied()
            .map_err(SharedError::error)?
        {
            Readiness::Ready => Ok(Ok(workspaces
                .views
                .as_ref()
                .ok_or(Error::Closed)?
                .as_ref()
                .map(Arc::clone)
                .map_err(SharedError::error)?)),
            readiness => Ok(Err(readiness)),
        }
    }

    pub(super) async fn pending(&self, id: &session::Id) -> Result<Arc<Vec<Pending>>, Error> {
        self.cached(id, &self.state.pending, |batch| &mut batch.pending)
            .await
    }

    pub(super) async fn todos(&self, id: &session::Id) -> Result<Arc<Vec<Todo>>, Error> {
        self.cached(id, &self.state.todos, |batch| &mut batch.todos)
            .await
    }

    pub(super) async fn reviews(
        &self,
        id: &session::Id,
    ) -> Result<Arc<Option<StagedReviews>>, Error> {
        self.cached(id, &self.state.reviews, |batch| &mut batch.reviews)
            .await
    }

    pub(super) async fn orchestration(
        &self,
        id: &session::Id,
    ) -> Result<Arc<Option<StagedOrchestrationPage>>, Error> {
        self.cached(id, &self.state.orchestration, |batch| {
            &mut batch.orchestration
        })
        .await
    }

    pub(super) fn is_resident_snapshot(
        &self,
        id: &session::Id,
        staged: &Arc<StagedSessionSnapshot>,
    ) -> bool {
        self.state
            .snapshots
            .entries
            .load()
            .get(id)
            .and_then(|entry| entry.value.as_ref().ok())
            .is_some_and(|resident| Arc::ptr_eq(resident, staged))
    }

    pub(super) async fn snapshot(
        &self,
        id: &session::Id,
    ) -> Result<Arc<StagedSessionSnapshot>, Error> {
        self.state.client.ensure_open()?;
        let staged = self.state.staged_gen.load(Ordering::Acquire);
        if self
            .state
            .transcript_generation(id.as_lossless())
            .load(Ordering::Acquire)
            > staged
            || self.state.transcript_all.load(Ordering::Acquire) > staged
        {
            self.sync().await?;
        }
        let hit = self.state.snapshots.get(id);
        operations::record(
            Metric::TranscriptCacheHit,
            u64::from(hit.as_ref().is_some_and(Result::is_ok)),
            Outcome::Ok,
        );
        if let Some(value) = hit {
            return value.map_err(|error| error.error());
        }
        self.request(id, |batch| &mut batch.snapshots).await
    }

    async fn cached<T>(
        &self,
        id: &session::Id,
        cache: &Cache<T>,
        requests: fn(&mut Batch) -> &mut Requests<T>,
    ) -> Result<Arc<T>, Error> {
        self.sync().await?;
        if let Some(value) = cache.get(id) {
            return value.map_err(|error| error.error());
        }
        self.request(id, requests).await
    }

    async fn request<T>(
        &self,
        id: &session::Id,
        requests: fn(&mut Batch) -> &mut Requests<T>,
    ) -> Result<Arc<T>, Error> {
        let state = &self.state;
        let mut request = None;
        let target = state.enqueue(|batch| {
            request = Some(requests(batch).entry(id.clone()).or_default().clone());
        });
        let request = request.ok_or(Error::Closed)?;
        state
            .wait_for(
                |staged| (staged >= target).then(|| request.get()).flatten(),
                target,
            )
            .await?
            .clone()
            .map_err(|error| error.error())
    }
}

impl Drop for ReadPipeline {
    fn drop(&mut self) {
        self.state.stop();
        self.worker
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }
}

struct WorkerLifetime<'a>(&'a State);

impl Drop for WorkerLifetime<'_> {
    fn drop(&mut self) {
        self.0.stop();
    }
}

impl State {
    fn transcript_generation(&self, id: &LosslessString) -> &AtomicU64 {
        let mut hash = DefaultHasher::new();
        id.hash(&mut hash);
        &self.transcript_dirty[(hash.finish() as usize) % CACHE_CAPACITY]
    }

    fn invalidate_transcripts(&self, changes: &Changes, generation: u64) {
        if changes.messages.all
            || changes.sessions.all
            || changes.context.all
            || changes.sequences.all
            || changes.events.all
            || !changes.events.keys.is_empty()
            || changes.jobs.all
            || !changes.jobs.keys.is_empty()
            || changes.provider_requests.all
            || !changes.provider_requests.keys.is_empty()
        {
            self.transcript_all.store(generation, Ordering::Release);
            return;
        }
        for id in changes
            .message_sessions
            .iter()
            .chain(&changes.snapshot_sessions)
        {
            self.transcript_generation(id)
                .store(generation, Ordering::Release);
        }
        for key in changes
            .context
            .keys
            .iter()
            .chain(&changes.sessions.keys)
            .chain(&changes.sequences.keys)
        {
            if let Some(id) = first_string(key) {
                self.transcript_generation(&id)
                    .store(generation, Ordering::Release);
            } else {
                self.transcript_all.store(generation, Ordering::Release);
            }
        }
    }

    fn enqueue(&self, apply: impl FnOnce(&mut Batch)) -> u64 {
        self.enqueue_at(None, |batch, _| apply(batch))
    }

    fn enqueue_at(&self, position: Option<u64>, apply: impl FnOnce(&mut Batch, u64)) -> u64 {
        let mut dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
        if dirty.stopped {
            return self.committed_gen.load(Ordering::Relaxed);
        }
        if let Some(position) = position {
            dirty.projection_position = position;
        }
        apply(
            &mut dirty.batch,
            self.committed_gen.load(Ordering::Relaxed) + 1,
        );
        self.changed.notify_one();
        self.committed_gen.fetch_add(1, Ordering::Release) + 1
    }

    fn retry(&self, failed: u64) -> Result<u64, Error> {
        let dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
        if dirty.stopped {
            return Err(self
                .failure
                .load()
                .as_ref()
                .map_or(Error::Closed, |failure| failure.error.error()));
        }
        let target = self.committed_gen.load(Ordering::Relaxed);
        if target == failed {
            self.committed_gen.store(target + 1, Ordering::Release);
            self.changed.notify_one();
            return Ok(target + 1);
        }
        Ok(target)
    }

    fn commit(&self, views: bool, readiness: bool) {
        let mut dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
        if dirty.stopped {
            return;
        }
        dirty.commit_position += 1;
        if readiness {
            dirty.batch.changes.views |= views;
            dirty.batch.changes.readiness = true;
            self.committed_gen.fetch_add(1, Ordering::Release);
        }
        if readiness || dirty.waiting_for_durability {
            self.changed.notify_one();
        }
    }

    async fn wait_for<T>(
        &self,
        mut ready: impl FnMut(u64) -> Option<T>,
        target: u64,
    ) -> Result<T, Error> {
        loop {
            let mut wait = pin!(self.ready_wait.wait());
            let subscription = wait.as_mut().subscribe();
            self.client.ensure_open()?;
            if let Some(result) = ready(self.staged_gen.load(Ordering::Acquire)) {
                return Ok(result);
            }
            if let Some(failure) = self
                .failure
                .load()
                .as_ref()
                .filter(|failure| failure.generation >= target)
            {
                return Err(failure.error.error());
            }
            if let std::task::Poll::Ready(Err(_)) = subscription {
                return Err(Error::Closed);
            }
            wait.await.map_err(|_| Error::Closed)?;
        }
    }

    fn stop(&self) {
        self.dirty
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .stopped = true;
        self.changed.notify_one();
        self.ready_wait.close();
    }

    fn durable_snapshot(&self) -> Result<Snapshot, Error> {
        loop {
            let position = self
                .dirty
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .commit_position;
            let snapshot = self.client.upgrade().ok_or(Error::Closed)?.snapshot()?;
            if snapshot.versions(&[]).is_some() {
                return Ok(snapshot);
            }
            drop(snapshot);
            let mut dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
            dirty.waiting_for_durability = true;
            dirty = self
                .changed
                .wait_while(dirty, |dirty| {
                    !dirty.stopped && dirty.commit_position == position
                })
                .unwrap_or_else(PoisonError::into_inner);
            dirty.waiting_for_durability = false;
            if dirty.stopped {
                return Err(Error::Closed);
            }
        }
    }

    fn run(&self) {
        let mut source = None;
        let mut deferred = Changes::default();
        let mut processed = 0;
        loop {
            let (mut batch, generation, position) = {
                let dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
                let mut dirty = self
                    .changed
                    .wait_while(dirty, |dirty| {
                        !dirty.stopped && self.committed_gen.load(Ordering::Relaxed) == processed
                    })
                    .unwrap_or_else(PoisonError::into_inner);
                if dirty.stopped {
                    return;
                }
                (
                    std::mem::take(&mut dirty.batch),
                    self.committed_gen.load(Ordering::Relaxed),
                    dirty.projection_position,
                )
            };
            std::mem::take(&mut deferred).merge_into(&mut batch.changes);
            processed = generation;
            let snapshot = match self.durable_snapshot() {
                Ok(snapshot) => snapshot,
                Err(Error::Closed | Error::WriterFenced) => return,
                Err(error) => {
                    deferred = batch.changes;
                    self.fail(generation, error);
                    continue;
                }
            };
            let exact = snapshot.projection_position() == Some(position);
            let observed = batch.changes.observed;
            let stage = self.stage(&snapshot, &mut source, batch, exact);
            let projected = stage.snapshots.is_some();
            drop(snapshot);
            self.publish(stage, source.as_ref());
            if projected && let Some(started) = observed {
                operations::record(
                    Metric::TranscriptProjectionLagMicros,
                    started.elapsed().as_micros() as u64,
                    Outcome::Ok,
                );
            }
            self.staged_gen.store(generation, Ordering::Release);
            self.ready_wait.wake_all();
        }
    }

    fn fail(&self, generation: u64, error: Error) {
        self.failure.store(Some(Arc::new(Failure {
            generation,
            error: error.into(),
        })));
        self.ready_wait.wake_all();
    }
}

struct Publication {
    projects: Option<Result<bool, SharedError>>,
    workspaces: Option<WorkspaceState>,
    pending: Option<CacheUpdate<Vec<Pending>>>,
    todos: Option<CacheUpdate<Vec<Todo>>>,
    reviews: Option<CacheUpdate<Option<StagedReviews>>>,
    orchestration: Option<CacheUpdate<Option<StagedOrchestrationPage>>>,
    snapshots: Option<CacheUpdate<StagedSessionSnapshot>>,
}

impl State {
    fn stage(
        &self,
        snapshot: &Snapshot,
        source: &mut Option<ProjectSource>,
        batch: Batch,
        exact: bool,
    ) -> Publication {
        let changes = batch.changes;
        let projects = Self::update_project_sources(snapshot, source, &changes);
        let workspaces = (changes.readiness || changes.views).then(|| {
            let readiness = readiness_in(snapshot).map_err(SharedError::from);
            let previous = self.workspaces.load();
            let views = previous
                .as_ref()
                .and_then(|previous| previous.views.clone());
            let views = if readiness
                .as_ref()
                .is_ok_and(|ready| *ready == Readiness::Ready)
            {
                if changes.views || views.as_ref().is_none_or(Result::is_err) {
                    Some(
                        StagedViews::load(snapshot)
                            .map(Arc::new)
                            .map_err(Into::into),
                    )
                } else {
                    views
                }
            } else if changes.views {
                None
            } else {
                views
            };
            WorkspaceState { readiness, views }
        });

        let mut changed_pending = HashSet::new();
        let mut all_pending = changes.pending.all;
        for primary in &changes.pending.keys {
            match snapshot.get::<PendingTable>(primary) {
                Ok(Some(row)) => {
                    changed_pending.insert(row.session_id);
                }
                Ok(None) => {}
                Err(_) => {
                    all_pending = true;
                    break;
                }
            }
        }
        let pending = self.pending.stage(
            batch.pending,
            |id, rows| {
                all_pending
                    || changes.sessions.contains(&key(id.as_lossless()))
                    || changed_pending.contains(id.as_lossless())
                    || rows.is_some_and(|rows| {
                        rows.iter()
                            .any(|row| changes.pending.keys.contains(&key(&row.id)))
                    })
            },
            |id| Service::pending_list_in(snapshot, id),
        );

        let todo_sessions = changes
            .todos
            .keys
            .iter()
            .filter_map(|primary| first_string(primary))
            .collect::<HashSet<_>>();
        let todos = self.todos.stage(
            batch.todos,
            |id, _| {
                changes.todos.all
                    || todo_sessions.contains(id.as_lossless())
                    || changes.sessions.contains(&key(id.as_lossless()))
            },
            |id| Service::todos_in(snapshot, id),
        );

        let (mut review_sessions, mut snapshot_sessions) =
            (changes.review_sessions, changes.snapshot_sessions);
        let all_event_sessions = changes.events.all
            || changes.events.keys.iter().any(|primary| {
                let Ok(Some(event)) = snapshot.get::<EventTable>(primary) else {
                    return true;
                };
                if event.type_.as_str().is_some_and(is_review) {
                    review_sessions.insert(event.aggregate_id.clone());
                }
                snapshot_sessions.insert(event.aggregate_id);
                false
            });
        let mut review_owners = review_sessions.clone();
        let mut orchestration_children = review_sessions;
        let mut orchestration_parents = HashSet::new();
        let mut all_tasks = changes.tasks.all;
        for primary in changes.tasks.keys.iter().chain(&changes.sessions.keys) {
            if let Some(id) = first_string(primary) {
                orchestration_children.insert(id.clone());
                review_owners.insert(id);
            }
            match snapshot.get::<TaskTable>(primary) {
                Ok(Some(task)) => {
                    orchestration_parents.insert(task.parent_id);
                }
                Ok(None) | Err(Error::UnregisteredTable(_)) => {}
                Err(_) => {
                    all_tasks = true;
                }
            }
        }

        let mut review_roots = HashSet::new();
        let mut all_reviews = all_event_sessions || all_tasks || changes.sessions.all;
        if !all_reviews && !self.reviews.entries.load().is_empty() {
            let mut reader = family::Reader::Snapshot(snapshot);
            for owner in &review_owners {
                match family::root(&mut reader, owner) {
                    Ok(Some(root)) => {
                        review_roots.insert(root);
                    }
                    Ok(None) => {}
                    Err(_) => {
                        all_reviews = true;
                        break;
                    }
                }
            }
        }
        let reviews = self.reviews.stage(
            batch.reviews,
            |id, cached| {
                let id = id.as_lossless();
                all_reviews
                    || review_owners.contains(id)
                    || review_roots.contains(id)
                    || cached
                        .and_then(Option::as_ref)
                        .is_some_and(|reviews| !reviews.members.is_disjoint(&review_owners))
            },
            |id| StagedReviews::load(snapshot, id),
        );
        let orchestration = self.orchestration.stage(
            batch.orchestration,
            |id, cached| {
                let id = id.as_lossless();
                all_tasks
                    || all_event_sessions
                    || changes.sessions.contains(&key(id))
                    || orchestration_parents.contains(id)
                    || cached
                        .and_then(Option::as_ref)
                        .is_some_and(|page| !page.children.is_disjoint(&orchestration_children))
            },
            |id| StagedOrchestrationPage::load_presented(snapshot, id),
        );

        let warm = changes.message_sessions;
        let all_messages = changes.messages.all;
        let all_snapshots = all_messages
            || all_event_sessions
            || owners::<JobTable>(snapshot, &changes.jobs, &mut snapshot_sessions, |row| {
                row.session_id
            })
            || owners::<RequestTable>(
                snapshot,
                &changes.provider_requests,
                &mut snapshot_sessions,
                |row| row.session_id,
            );
        if !changes.messages.keys.is_empty() || changes.messages.all {
            operations::record(
                Metric::TranscriptDirtyKeys,
                changes.messages.keys.len() as u64,
                Outcome::Ok,
            );
        }
        let snapshots = self.snapshots.stage_resident(
            batch.snapshots,
            warm.iter()
                .filter_map(|id| session::Id::new(id.clone()).ok()),
            |id, _| {
                let primary = key(id.as_lossless());
                all_snapshots
                    || changes.sessions.contains(&primary)
                    || changes.sequences.contains(&primary)
                    || changes.context.contains(&primary)
                    || warm.contains(id.as_lossless())
                    || snapshot_sessions.contains(id.as_lossless())
            },
            |id, previous| {
                let started = Instant::now();
                let reuse = previous.filter(|_| exact && !all_messages);
                if reuse.is_none() {
                    use operations::TranscriptColdReason;
                    (if previous.is_none() {
                        TranscriptColdReason::Cold
                    } else if !exact {
                        TranscriptColdReason::Fence
                    } else {
                        TranscriptColdReason::Overflow
                    })
                    .record();
                }
                let result =
                    StagedSessionSnapshot::load(snapshot, id, reuse, &changes.messages.keys);
                operations::record(
                    Metric::TranscriptProjectionMicros,
                    started.elapsed().as_micros() as u64,
                    if result.is_ok() {
                        Outcome::Ok
                    } else {
                        Outcome::Failed
                    },
                );
                if let Ok(value) = &result {
                    if let Some(old) = previous {
                        operations::record(
                            Metric::TranscriptReplacementReclaimedBytes,
                            old.retained_bytes().saturating_sub(value.retained_bytes()) as u64,
                            Outcome::Ok,
                        );
                    }
                    operations::record(
                        Metric::TranscriptSessionBytes,
                        value.retained_bytes() as u64,
                        Outcome::Ok,
                    );
                }
                result
            },
            Some(StagedSessionSnapshot::retained_bytes),
        );
        if let Some(update) = &snapshots {
            let bytes: usize = update
                .entries
                .values()
                .filter_map(|e| e.value.as_deref().ok())
                .map(StagedSessionSnapshot::retained_bytes)
                .sum();
            operations::record(Metric::TranscriptResidentBytes, bytes as u64, Outcome::Ok);
        }
        Publication {
            projects,
            workspaces,
            pending,
            todos,
            reviews,
            orchestration,
            snapshots,
        }
    }

    fn update_project_sources(
        snapshot: &Snapshot,
        source: &mut Option<ProjectSource>,
        changes: &Changes,
    ) -> Option<Result<bool, SharedError>> {
        let new = source.is_none() || changes.sessions.all;
        if !new && !changes.projects && changes.sessions.keys.is_empty() {
            return None;
        }
        let result: Result<Option<bool>, Error> = (|| {
            if new {
                *source = Some(ProjectSource::load(snapshot)?);
            }
            let source = source.as_mut().expect("project sources loaded");
            let mut changed = new || changes.projects;
            if !new {
                if changes.projects {
                    source.load_projects(snapshot)?;
                }
                for key in &changes.sessions.keys {
                    changed |= source.update_session(snapshot, key)?;
                }
            }
            Ok(changed.then_some(!changes.projects && !new))
        })();
        match result {
            Ok(projection) => projection.map(Ok),
            Err(error) => {
                *source = None;
                Some(Err(error.into()))
            }
        }
    }

    fn publish(&self, publication: Publication, source: Option<&ProjectSource>) {
        if let Some(projects) = publication.projects {
            let projects = projects.and_then(|reuse| {
                let previous = self.projects.load();
                let previous = previous
                    .as_ref()
                    .and_then(|result| result.as_ref().as_ref().ok());
                source
                    .expect("project sources loaded")
                    .stage(previous.filter(|_| reuse).map(Arc::as_ref))
                    .map(Arc::new)
                    .map_err(Into::into)
            });
            self.projects.store(Some(Arc::new(projects)));
        }
        if let Some(workspaces) = publication.workspaces {
            self.workspaces.store(Some(Arc::new(workspaces)));
        }
        self.pending.publish(publication.pending);
        self.todos.publish(publication.todos);
        self.reviews.publish(publication.reviews);
        self.orchestration.publish(publication.orchestration);
        self.snapshots.publish(publication.snapshots);
    }
}

fn owners<T: TableSpec>(
    snapshot: &Snapshot,
    keys: &Keys,
    sessions: &mut HashSet<LosslessString>,
    owner: impl Fn(T::Record) -> LosslessString,
) -> bool {
    keys.all
        || keys.keys.iter().any(|key| {
            let Ok(Some(row)) = snapshot.get::<T>(key) else {
                return true;
            };
            sessions.insert(owner(row));
            false
        })
}

fn first_string(bytes: &[u8]) -> Option<LosslessString> {
    let mut rest = bytes.strip_prefix(&[4])?;
    let mut raw = Vec::new();
    loop {
        let (&byte, tail) = rest.split_first()?;
        rest = tail;
        if byte != 0 {
            raw.push(byte);
            continue;
        }
        let (&escaped, tail) = rest.split_first()?;
        rest = tail;
        match escaped {
            0 => break,
            255 => raw.push(0),
            _ => return None,
        }
    }
    if !raw.len().is_multiple_of(2) {
        return None;
    }
    Some(LosslessString::from_utf16(
        raw.as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_be_bytes)
            .collect(),
    ))
}
