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
        session::{self as rows, Document, MessageTable},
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
    async fn cold_projection_does_not_queue_behind_writer_maintenance() {
        let store = store();
        let (started, entered) = futures_channel::oneshot::channel();
        let (release, held) = std::sync::mpsc::channel();
        let writer = store
            .submit(move |_| {
                let _ = started.send(());
                let _ = held.recv_timeout(std::time::Duration::from_secs(5));
                Ok(())
            })
            .unwrap();
        entered.await.unwrap();
        let pipeline = ReadPipeline::for_client(&store.client());
        let id = session::Id::new("ses_one").unwrap();
        let result =
            crate::exec::timeout(std::time::Duration::from_secs(1), pipeline.todos(&id)).await;
        let _ = release.send(());
        writer.await.unwrap();
        store.shutdown().unwrap();
        assert!(
            result
                .expect("read blocked by maintenance write")
                .unwrap()
                .is_empty()
        );
    }

    #[compio::test]
    async fn unrelated_projection_failure_does_not_poison_warm_session_reads() {
        let store = store();
        let sessions = Service::new(store.client());
        let id = session::Id::new("ses_one").unwrap();
        let pipeline = &sessions.pipeline;
        store
            .submit(|tx| SessionTable::insert(tx, &crate::test_support::record("ses_other")))
            .unwrap()
            .await
            .unwrap();
        let before = pipeline.todos(&id).await.unwrap();
        let pending = pipeline.pending(&id).await.unwrap();
        let pins = std::iter::repeat_with(|| store.snapshot())
            .map_while(Result::ok)
            .collect::<Vec<_>>();
        store
            .submit(|tx| {
                TodoTable::put(
                    tx,
                    &rows::Todo {
                        session_id: "ses_other".into(),
                        content: "Other".into(),
                        status: "pending".into(),
                        priority: "medium".into(),
                        position: 0,
                        time_created: 1,
                        time_updated: 1,
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();
        assert!(matches!(pipeline.sync().await, Err(Error::SnapshotLimit)));
        assert!(Arc::ptr_eq(&before, &pipeline.todos(&id).await.unwrap()));
        assert!(Arc::ptr_eq(&pending, &pipeline.pending(&id).await.unwrap()));
        store
            .submit(|tx| {
                TodoTable::put(
                    tx,
                    &rows::Todo {
                        session_id: "ses_one".into(),
                        content: "Updated".into(),
                        status: "pending".into(),
                        priority: "medium".into(),
                        position: 0,
                        time_created: 1,
                        time_updated: 1,
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();
        assert!(matches!(
            pipeline.todos(&id).await,
            Err(Error::SnapshotLimit)
        ));
        drop(pins);
        assert_eq!(
            pipeline.todos(&id).await.unwrap()[0].content.as_str(),
            Some("Updated")
        );
        store.shutdown().unwrap();
        assert!(matches!(pipeline.todos(&id).await, Err(Error::Closed)));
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
    cow_btree::CowBTreeMap,
    index::{SessionIndex, SessionIndexSnapshot},
    key,
    project::{ProjectSource, StagedProjects},
    review::StagedReviews,
    store::Service,
    todo::Todo,
    workspace_view::{Readiness, StagedViews, readiness_in},
};
use arc_swap::{ArcSwap, ArcSwapOption};
use maitake_sync::{Semaphore, WaitQueue};
use std::{
    collections::{HashMap, HashSet},
    fmt,
    pin::pin,
    sync::{
        Arc, Condvar, Mutex, OnceLock, PoisonError, Weak,
        atomic::{AtomicU64, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
    thread::{self, JoinHandle},
};
use ycoding_schema::{
    LosslessString, session,
    session_orchestration::{Summary, Task},
};
use ycoding_store::{
    Client, Error, Snapshot, TableSpec, WeakClient,
    analytics::facts::{BackfillTable, CursorTable, FactTable},
    project::{DirectoryTable, ProjectTable},
    session::{
        Event, EventTable, Pending, PendingTable, SessionTable, TaskTable, TodoTable,
        TranscriptRebuildTable, TranscriptRetirementTable,
    },
    workspace_view::ViewTable,
};

const CACHE_CAPACITY: usize = 64;
const MAX_DIRTY_KEYS: usize = 4096;

type Registry = Vec<(WeakClient, Weak<ReadPipeline>)>;
type Prepared<T> = Result<Arc<T>, SharedError>;
type Requests<T> = HashMap<session::Id, Weak<OnceLock<Prepared<T>>>>;
type Cached<T> = HashMap<session::Id, Arc<CacheEntry<T>>>;

pub struct ReadPipeline {
    state: Arc<State>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

struct State {
    client: WeakClient,
    dirty: Mutex<DirtyState>,
    changed: Condvar,
    durable: Condvar,
    committed: WaitQueue,
    worker_lifetime: Mutex<()>,
    ready_wait: WaitQueue,
    committed_gen: AtomicU64,
    index: Arc<SessionIndex>,
    previous: ArcSwapOption<Owners>,
    fences: ArcSwap<Fences>,
    workspace_gen: AtomicU64,
    staged_gen: AtomicU64,
    failure: ArcSwapOption<Failure>,
    projects: ArcSwapOption<Prepared<StagedProjects>>,
    workspaces: ArcSwapOption<WorkspaceState>,
    pending: Cache<Vec<Pending>>,
    todos: Cache<Vec<Todo>>,
    reviews: Cache<Option<StagedReviews>>,
    orchestration: Cache<Option<StagedOrchestrationPage>>,
    transcript_cache: super::transcript::Cache,
}

struct WorkspaceState {
    readiness: Result<Readiness, SharedError>,
    views: Option<Prepared<StagedViews>>,
}

pub(super) struct StagedOrchestrationPage {
    pub(super) entries: Vec<((u8, i64, i64, String), Task)>,
    pub(super) summary: Summary,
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
    transcript_maintenance: bool,
    maintenance_ready: bool,
    commit_position: u64,
    batch: Batch,
}

#[derive(Default)]
struct Batch {
    changes: Changes,
    pending: Requests<Vec<Pending>>,
    todos: Requests<Vec<Todo>>,
    reviews: Requests<Option<StagedReviews>>,
    orchestration: Requests<Option<StagedOrchestrationPage>>,
}

#[derive(Default)]
struct Changes {
    projects: bool,
    views: bool,
    readiness: bool,
    sessions: Keys,
    pending: Keys,
    todos: Keys,
    tasks: Keys,
    events: Keys,
    review_sessions: HashSet<LosslessString>,
}

struct Owners {
    pending: CowBTreeMap<LosslessString, LosslessString>,
    tasks: CowBTreeMap<LosslessString, LosslessString>,
    roots: CowBTreeMap<LosslessString, LosslessString>,
}

impl Owners {
    fn from_index(index: Arc<SessionIndexSnapshot>) -> Arc<Self> {
        Arc::new(Self {
            pending: index.status.pending_by_id.clone(),
            tasks: index.status.task_parents.clone(),
            roots: index.sessions.root_by_id.clone(),
        })
    }
}

#[derive(Clone, Default)]
struct Fences {
    projects: u64,
    inventory: u64,
    pending: Fence,
    todos: Fence,
    family: Fence,
}

#[derive(Clone, Default)]
struct Fence {
    all: u64,
    owners: CowBTreeMap<LosslessString, u64>,
}

impl Fence {
    fn target(&self, id: &LosslessString) -> u64 {
        self.owners.get(id).copied().unwrap_or(0).max(self.all)
    }

    fn mark(&mut self, id: &LosslessString, generation: u64) {
        if self.owners.len() >= MAX_DIRTY_KEYS {
            self.all = generation;
            self.owners = CowBTreeMap::new();
        } else if self.all < generation {
            self.owners.insert(id.clone(), generation);
        }
    }
}

impl Fences {
    fn observe(
        &mut self,
        changes: &Changes,
        previous: Option<&Owners>,
        current: Option<&Owners>,
        generation: u64,
    ) {
        if changes.projects {
            self.projects = generation;
        }
        if changes.projects || changes.sessions.all || !changes.sessions.keys.is_empty() {
            self.inventory = generation;
        }
        if changes.todos.all {
            self.todos.all = generation;
        }
        for primary in &changes.todos.keys {
            if let Some(id) = first_string(primary) {
                self.todos.mark(&id, generation);
            } else {
                self.todos.all = generation;
            }
        }
        let incomplete = previous.is_none() || current.is_none();
        if changes.pending.all || (incomplete && !changes.pending.keys.is_empty()) {
            self.pending.all = generation;
        }
        for primary in &changes.pending.keys {
            let mut found = false;
            if let Some(id) = first_string(primary) {
                for index in [previous, current].into_iter().flatten() {
                    if let Some(owner) = index.pending.get(&id) {
                        self.pending.mark(owner, generation);
                        found = true;
                    }
                }
            }
            if !found {
                self.pending.all = generation;
            }
        }
        if changes.tasks.all
            || changes.sessions.all
            || changes.events.all
            || !changes.events.keys.is_empty()
        {
            self.family.all = generation;
            return;
        }
        for id in changes
            .sessions
            .keys
            .iter()
            .chain(&changes.tasks.keys)
            .filter_map(|key| first_string(key))
            .chain(changes.review_sessions.iter().cloned())
        {
            if incomplete {
                self.family.all = generation;
                break;
            }
            self.family.mark(&id, generation);
            for index in [previous, current].into_iter().flatten() {
                if let Some(root) = index.roots.get(&id) {
                    self.family.mark(root, generation);
                }
                if let Some(parent) = index.tasks.get(&id) {
                    self.family.mark(parent, generation);
                }
            }
        }
    }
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
}

impl Changes {
    fn merge_into(self, target: &mut Self) {
        target.projects |= self.projects;
        target.views |= self.views;
        target.readiness |= self.readiness;
        self.sessions.merge_into(&mut target.sessions);
    }

    fn observe(
        &mut self,
        tables: &[&'static str],
        keys: &[(&'static str, Vec<u8>)],
        events: &[Event],
    ) {
        self.projects |=
            tables.contains(&ProjectTable::NAME) || tables.contains(&DirectoryTable::NAME);
        self.sessions.observe(SessionTable::NAME, tables, keys);
        self.pending.observe(PendingTable::NAME, tables, keys);
        self.todos.observe(TodoTable::NAME, tables, keys);
        self.tasks.observe(TaskTable::NAME, tables, keys);
        self.events.observe(EventTable::NAME, tables, keys);
        for event in events {
            self.events.keys.remove(&key(&event.id));
            if event.type_.as_str().is_some_and(is_review) {
                if self.review_sessions.len() == MAX_DIRTY_KEYS {
                    self.events.all = true;
                    break;
                }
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
    misses: Semaphore,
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
            misses: Semaphore::new(CACHE_CAPACITY),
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
        mut requests: Requests<T>,
        fence: &Fence,
        staged: u64,
        mut load: impl FnMut(&session::Id) -> Result<T, Error>,
    ) -> Option<CacheUpdate<T>> {
        requests.retain(|_, request| request.strong_count() != 0);
        let previous = self.entries.load();
        let mut updated = None;
        let mut completed = Vec::with_capacity(requests.len());
        let mut store = |id: session::Id, value: Prepared<T>, last_access: Arc<AtomicU64>| {
            let entries = updated.get_or_insert_with(|| (**previous).clone());
            entries.insert(id, Arc::new(CacheEntry { value, last_access }));
            while entries.len() > CACHE_CAPACITY {
                let oldest = entries
                    .iter()
                    .min_by_key(|(_, entry)| entry.last_access.load(Ordering::Relaxed))
                    .map(|(id, _)| id.clone())
                    .expect("nonempty cache");
                entries.remove(&oldest);
            }
        };
        for (id, entry) in previous.iter() {
            if fence.target(id.as_lossless()) > staged {
                let value = load(id).map(Arc::new).map_err(Into::into);
                if let Some(request) = requests.remove(id).and_then(|request| request.upgrade()) {
                    completed.push((request, value.clone()));
                }
                store(id.clone(), value, entry.last_access.clone());
            }
        }
        for (id, request) in requests {
            let Some(request) = request.upgrade() else {
                continue;
            };
            let value = match previous.get(&id) {
                Some(entry) => entry.value.clone(),
                None => load(&id).map(Arc::new).map_err(Into::into),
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

        let index = SessionIndex::for_client(client);
        let state = Arc::new(State {
            previous: ArcSwapOption::from(index.snapshot().ok().map(Owners::from_index)),
            index,
            client: client.downgrade(),
            dirty: Mutex::new(DirtyState {
                transcript_maintenance: true,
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
            durable: Condvar::new(),
            committed: WaitQueue::new(),
            worker_lifetime: Mutex::new(()),
            ready_wait: WaitQueue::new(),
            committed_gen: AtomicU64::new(1),
            fences: ArcSwap::default(),
            workspace_gen: AtomicU64::new(1),
            staged_gen: AtomicU64::new(0),
            failure: ArcSwapOption::empty(),
            projects: ArcSwapOption::empty(),
            workspaces: ArcSwapOption::empty(),
            pending: Cache::default(),
            todos: Cache::default(),
            reviews: Cache::default(),
            orchestration: Cache::default(),
            transcript_cache: super::transcript::Cache::default(),
        });
        let observer = Arc::downgrade(&state);
        client.observe_projections(move |tables, keys, events, position| {
            let Some(state) = observer.upgrade() else {
                return false;
            };
            state.transcript_cache.observe(position, tables, keys);
            if tables.iter().any(|name| {
                matches!(
                    *name,
                    TranscriptRebuildTable::NAME | TranscriptRetirementTable::NAME
                )
            }) {
                state.schedule_transcript_maintenance();
            }
            if tables.iter().any(|name| {
                matches!(
                    *name,
                    ProjectTable::NAME
                        | DirectoryTable::NAME
                        | SessionTable::NAME
                        | PendingTable::NAME
                        | TodoTable::NAME
                        | TaskTable::NAME
                        | EventTable::NAME
                )
            }) {
                let mut changes = Changes::default();
                changes.observe(tables, keys, events);
                let current = state.index.snapshot().ok().map(Owners::from_index);
                let previous = state.previous.swap(current.clone());
                state.enqueue(|batch, generation| {
                    let mut fences = if state.staged_gen.load(Ordering::Acquire) == generation - 1 {
                        Fences::default()
                    } else {
                        (**state.fences.load()).clone()
                    };
                    fences.observe(
                        &changes,
                        previous.as_deref(),
                        current.as_deref(),
                        generation,
                    );
                    state.fences.store(Arc::new(fences));
                    changes.merge_into(&mut batch.changes);
                });
            }
            true
        });
        state
            .transcript_cache
            .observe(client.projection_position(), &[], &[]);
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
                if !matches!(state.client.ensure_open(), Err(Error::WriterFenced)) {
                    drop(
                        state
                            .worker_lifetime
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner),
                    );
                }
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
        self.sync_through(self.state.committed_gen.load(Ordering::Acquire))
            .await
    }

    async fn sync_through(&self, mut target: u64) -> Result<(), Error> {
        let state = &self.state;
        state.client.ensure_open()?;
        if state.staged_gen.load(Ordering::Acquire) >= target {
            return Ok(());
        }
        if let Some(failure) = state
            .failure
            .load()
            .as_ref()
            .filter(|failure| failure.generation >= target)
        {
            target = state.retry(failure.generation)?;
        }
        state
            .wait_for(|staged| (staged >= target).then_some(()), target)
            .await
    }

    pub(super) async fn projects(&self) -> Result<Arc<StagedProjects>, Error> {
        let target = self.state.fences.load().projects.max(1);
        self.sync_through(target).await?;
        self.prepared_projects()
    }

    pub(super) async fn inventory(&self) -> Result<Arc<StagedProjects>, Error> {
        let target = self.state.fences.load().inventory.max(1);
        self.sync_through(target).await?;
        self.prepared_projects()
    }

    fn prepared_projects(&self) -> Result<Arc<StagedProjects>, Error> {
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
        self.sync_through(self.state.workspace_gen.load(Ordering::Acquire))
            .await?;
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
        self.cached(
            id,
            &self.state.pending,
            |fences| &fences.pending,
            |batch| &mut batch.pending,
        )
        .await
    }

    pub(super) async fn todos(&self, id: &session::Id) -> Result<Arc<Vec<Todo>>, Error> {
        self.cached(
            id,
            &self.state.todos,
            |fences| &fences.todos,
            |batch| &mut batch.todos,
        )
        .await
    }

    pub(super) async fn reviews(
        &self,
        id: &session::Id,
    ) -> Result<Arc<Option<StagedReviews>>, Error> {
        self.cached(
            id,
            &self.state.reviews,
            |fences| &fences.family,
            |batch| &mut batch.reviews,
        )
        .await
    }

    pub(super) async fn orchestration(
        &self,
        id: &session::Id,
    ) -> Result<Arc<Option<StagedOrchestrationPage>>, Error> {
        self.cached(
            id,
            &self.state.orchestration,
            |fences| &fences.family,
            |batch| &mut batch.orchestration,
        )
        .await
    }

    pub(super) async fn read_transcript<T: Send + 'static>(
        &self,
        read: impl FnOnce(Snapshot) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let mut read = read;
        loop {
            let mut commit = pin!(self.state.committed.wait());
            let subscribed = commit.as_mut().subscribe();
            let client = self.state.client.upgrade().ok_or(Error::Closed)?;
            let result = crate::exec::spawn_read_blocking(move || {
                let snapshot = client.transcript_snapshot()?;
                if snapshot.versions(&[]).is_none() {
                    return Ok(Err(read));
                }
                read(snapshot).map(Ok)
            })
            .await
            .map_err(|error| {
                if error.is_overloaded() {
                    Error::QueueFull
                } else {
                    Error::Closed
                }
            })??;
            match result {
                Ok(value) => return Ok(value),
                Err(unstarted) => read = unstarted,
            }
            if subscribed.is_pending() {
                commit.await.map_err(|_| Error::Closed)?;
            } else if matches!(subscribed, Poll::Ready(Err(_))) {
                return Err(Error::Closed);
            }
        }
    }

    pub(super) fn transcript_snapshot(&self) -> Result<Snapshot, Error> {
        self.state.durable_snapshot(true)
    }

    pub(super) fn transcript_cache(&self) -> &super::transcript::Cache {
        &self.state.transcript_cache
    }

    async fn cached<T>(
        &self,
        id: &session::Id,
        cache: &Cache<T>,
        fence: fn(&Fences) -> &Fence,
        requests: fn(&mut Batch) -> &mut Requests<T>,
    ) -> Result<Arc<T>, Error> {
        let target = fence(&self.state.fences.load()).target(id.as_lossless());
        self.sync_through(target).await?;
        if let Some(value) = cache.get(id) {
            return value.map_err(|error| error.error());
        }
        let _slot = cache.misses.acquire(1).await.map_err(|_| Error::Closed)?;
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
        let target = state.enqueue(|batch, _| {
            let entries = requests(batch);
            if entries.len() >= CACHE_CAPACITY {
                entries.retain(|_, entry| entry.strong_count() != 0);
            }
            let entry = entries.entry(id.clone()).or_default();
            request = Some(entry.upgrade().unwrap_or_else(|| {
                let result = Arc::new(OnceLock::new());
                *entry = Arc::downgrade(&result);
                result
            }));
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

impl Wake for State {
    fn wake(self: Arc<Self>) {
        self.dirty
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .maintenance_ready = true;
        self.changed.notify_one();
    }
}

impl State {
    fn enqueue(&self, apply: impl FnOnce(&mut Batch, u64)) -> u64 {
        let mut dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
        if dirty.stopped {
            return self.committed_gen.load(Ordering::Relaxed);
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
            let generation = self.committed_gen.fetch_add(1, Ordering::Release) + 1;
            self.workspace_gen.store(generation, Ordering::Release);
            self.changed.notify_one();
        }
        drop(dirty);
        self.durable.notify_all();
        self.committed.wake_all();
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
        self.durable.notify_all();
        self.ready_wait.close();
        self.committed.close();
    }

    fn durable_snapshot(&self, transcript: bool) -> Result<Snapshot, Error> {
        loop {
            let position = self
                .dirty
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .commit_position;
            let client = self.client.upgrade().ok_or(Error::Closed)?;
            let snapshot = if transcript {
                client.transcript_snapshot()?
            } else {
                client.snapshot()?
            };
            if snapshot.versions(&[]).is_some() {
                return Ok(snapshot);
            }
            drop(snapshot);
            let dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
            let dirty = self
                .durable
                .wait_while(dirty, |dirty| {
                    !dirty.stopped && dirty.commit_position == position
                })
                .unwrap_or_else(PoisonError::into_inner);
            if dirty.stopped {
                return Err(Error::Closed);
            }
        }
    }

    fn schedule_transcript_maintenance(&self) {
        self.dirty
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .transcript_maintenance = true;
        self.changed.notify_one();
    }

    fn run(self: &Arc<Self>) {
        let waker = Waker::from(self.clone());
        let mut work = None;
        let mut source = None;
        let mut deferred = Changes::default();
        let mut processed = 0;
        loop {
            let (mut batch, generation, fences, maintenance) = {
                let dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
                let mut dirty = self
                    .changed
                    .wait_while(dirty, |dirty| {
                        !dirty.stopped
                            && !dirty.maintenance_ready
                            && (work.is_some() || !dirty.transcript_maintenance)
                            && self.committed_gen.load(Ordering::Relaxed) == processed
                    })
                    .unwrap_or_else(PoisonError::into_inner);
                if dirty.stopped {
                    return;
                }
                (
                    std::mem::take(&mut dirty.batch),
                    self.committed_gen.load(Ordering::Relaxed),
                    self.fences.load_full(),
                    if work.is_some() {
                        std::mem::take(&mut dirty.maintenance_ready)
                    } else {
                        dirty.maintenance_ready = false;
                        std::mem::take(&mut dirty.transcript_maintenance)
                    },
                )
            };
            if maintenance {
                if work.is_none()
                    && let Some(client) = self.client.upgrade()
                {
                    work = Some(Box::pin(super::transcript::maintain(client)));
                }
                if let Some(task) = &mut work
                    && let Poll::Ready(result) =
                        task.as_mut().poll(&mut Context::from_waker(&waker))
                {
                    work = None;
                    match result {
                        Ok(true) => self.schedule_transcript_maintenance(),
                        Ok(false)
                        | Err(Error::UnregisteredTable(_) | Error::Closed | Error::WriterFenced) => {
                        }
                        Err(error) => {
                            tracing::warn!("active transcript maintenance did not finish: {error}")
                        }
                    }
                }
            }
            if generation == processed {
                continue;
            }
            std::mem::take(&mut deferred).merge_into(&mut batch.changes);
            processed = generation;
            let recovery = self.index.staging_during_recovery();
            let snapshot = match self.durable_snapshot(false) {
                Ok(snapshot) => snapshot,
                Err(Error::Closed | Error::WriterFenced) => return,
                Err(error) => {
                    deferred = batch.changes;
                    self.fail(generation, error);
                    continue;
                }
            };
            let publication = self.stage(&snapshot, &mut source, batch, &fences);
            drop(snapshot);
            drop(recovery);
            self.publish(publication, source.as_ref());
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
}

impl State {
    fn stage(
        &self,
        snapshot: &Snapshot,
        source: &mut Option<ProjectSource>,
        batch: Batch,
        fences: &Fences,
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

        let staged = self.staged_gen.load(Ordering::Acquire);
        let pending = self
            .pending
            .stage(batch.pending, &fences.pending, staged, |id| {
                Service::pending_list_in(snapshot, id)
            });
        let todos = self.todos.stage(batch.todos, &fences.todos, staged, |id| {
            Service::todos_in(snapshot, id)
        });
        let reviews = self
            .reviews
            .stage(batch.reviews, &fences.family, staged, |id| {
                StagedReviews::load(snapshot, id)
            });
        let orchestration =
            self.orchestration
                .stage(batch.orchestration, &fences.family, staged, |id| {
                    StagedOrchestrationPage::load_presented(snapshot, id)
                });

        Publication {
            projects,
            workspaces,
            pending,
            todos,
            reviews,
            orchestration,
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
    }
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
