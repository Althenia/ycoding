use crate::{
    backend::{Backend, NativeBackend},
    client::ClientFactory,
    connection::{self, Lifecycle, Notice},
    folders::{directory_on_disk, https_url, register},
    pending::{PendingAnswer, display},
    preferences::{self, Preferences},
    resources::Bundle,
    ui::{self, Application, Intent},
    workspace::{
        self, AtRevision, Draft, DraftTarget, INVALID_DATA, PageInput, Revision, SessionItem,
        Source, Workspace, WorkspaceError, array, check_location, field, location_request, machine,
        not_confirmed, not_sent, pick, sanitize, session_params, session_record, session_scope,
        shell_owner, text, validate_session,
    },
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    future::{Future, poll_fn},
    path::PathBuf,
    sync::{Arc, Mutex},
    task::Poll,
    thread,
};
use tokio::{
    sync::mpsc,
    task::{AbortHandle, JoinSet},
};

pub const APP_VERSION: &str = match option_env!("YCODING_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

#[derive(Debug, thiserror::Error)]
pub enum ApplicationError {
    #[error("Could not start the Desktop controller.")]
    Worker,
    #[error(transparent)]
    Workspace(#[from] WorkspaceError),
}

type Snapshot = Arc<Mutex<Arc<ui::State>>>;
type NativeCommand = (Option<connection::Selection>, Arc<Lifecycle>);

pub struct DesktopApplication {
    commands: Mutex<Option<mpsc::Sender<Intent>>>,
    snapshot: Snapshot,
    worker: Mutex<Option<thread::JoinHandle<()>>>,
}

impl DesktopApplication {
    pub fn new(
        app_root: PathBuf,
        preferences_path: PathBuf,
        factory: Arc<dyn ClientFactory>,
    ) -> Result<Self, ApplicationError> {
        let backend = Arc::new(NativeBackend::new(Bundle::new(app_root, APP_VERSION)));
        Self::start(backend, factory, preferences_path, None)
    }

    pub fn start(
        backend: Arc<dyn Backend>,
        factory: Arc<dyn ClientFactory>,
        preferences_path: PathBuf,
        default_directory: Option<String>,
    ) -> Result<Self, ApplicationError> {
        let workspace = Workspace::new(default_directory)?;
        let (commands, receiver) = mpsc::channel(64);
        let snapshot = Snapshot::default();
        let output = snapshot.clone();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| ApplicationError::Worker)?;
        let worker = thread::Builder::new()
            .name("ycoding-desktop-controller".into())
            .spawn(move || {
                runtime.block_on(run(
                    workspace,
                    backend,
                    factory,
                    preferences_path,
                    output,
                    receiver,
                ));
            })
            .map_err(|_| ApplicationError::Worker)?;
        Ok(Self {
            commands: Mutex::new(Some(commands)),
            snapshot,
            worker: Mutex::new(Some(worker)),
        })
    }
}

impl Application for DesktopApplication {
    fn submit(&self, intent: Intent) -> Result<(), &'static str> {
        lock(&self.commands)
            .as_ref()
            .ok_or("Desktop is closing.")?
            .try_send(intent)
            .map_err(|_| "Desktop could not accept the action. Try again.")
    }

    fn snapshot(&self) -> Arc<ui::State> {
        lock(&self.snapshot).clone()
    }

    fn shutdown(&self) {
        lock(&self.commands).take();
        if let Some(worker) = lock(&self.worker).take() {
            if worker.join().is_err() {
                update(&self.snapshot, |state| {
                    state.notice = Some("The Desktop controller stopped unexpectedly.".into())
                });
            }
        }
    }
}

impl Drop for DesktopApplication {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn lock<T>(value: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    value
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
fn update(snapshot: &Snapshot, update: impl FnOnce(&mut ui::State)) {
    update(Arc::make_mut(&mut lock(snapshot)));
}

#[derive(Default)]
struct View {
    selected: Option<String>,
    search: String,
    refresh: Option<AbortHandle>,
    active_reads: Reads,
    pending_draft: Option<ui::Draft>,
    model_request: u64,
}

#[derive(Default, Clone, Copy)]
struct Reads {
    rail: bool,
    chat: bool,
    page: bool,
    directories: bool,
}

impl Reads {
    const ALL: Self = Self {
        rail: true,
        chat: true,
        page: true,
        directories: true,
    };

    fn union(&mut self, other: Self) {
        self.rail |= other.rail;
        self.chat |= other.chat;
        self.page |= other.page;
        self.directories |= other.directories;
    }
}

enum Job {
    Refresh(u64),
    Mutation {
        revision: u64,
        outcome: Result<(), WorkspaceError>,
    },
    Send {
        draft: ui::Draft,
        outcome: Result<workspace::AtRevision<String>, WorkspaceError>,
    },
    Models {
        token: u64,
        revision: u64,
        source: ui::ModelSource,
        outcome: Result<AtRevision<workspace::Models>, WorkspaceError>,
    },
    Opened {
        revision: u64,
        outcome: Result<AtRevision<crate::folders::OpenedDirectory>, WorkspaceError>,
    },
    Switched {
        revision: u64,
        session_id: String,
        outcome: Result<(), WorkspaceError>,
    },
    Connection,
}

impl View {
    fn cancel_refresh(&mut self, pending: &mut Reads) {
        if let Some(refresh) = self.refresh.take() {
            refresh.abort();
            pending.union(std::mem::take(&mut self.active_reads));
        }
    }
}

async fn run(
    workspace: Workspace,
    backend: Arc<dyn Backend>,
    factory: Arc<dyn ClientFactory>,
    preferences_path: PathBuf,
    snapshot: Snapshot,
    mut commands: mpsc::Receiver<Intent>,
) {
    let (notice_tx, mut notices) = mpsc::unbounded_channel();
    let binding = workspace.clone();
    let lifecycle = Arc::new(Lifecycle::new(backend, factory, move |notice| {
        match &notice {
            Notice::Ready { ready, client } => {
                if binding.connect(ready.revision, client.clone()).is_err() {
                    return;
                }
            }
            Notice::State(_) => binding.disconnect(),
            Notice::Event { revision, .. } if binding.revision() != Some(*revision) => return,
            Notice::Event { .. } => {}
        }
        let _ = notice_tx.send(notice);
    }));
    let mut jobs = JoinSet::new();
    let mut view = View::default();
    let mut pending_reads = Reads::default();
    let mut read_id = 0u64;
    let mut cursor = None;
    let mut preferences = match Preferences::load(&preferences_path) {
        Ok(preferences) => {
            update(&snapshot, |state| {
                state.settings = ui_settings(&preferences)
            });
            begin_connection(
                &mut jobs,
                (Some(preferences.selection()), lifecycle.clone()),
            )
            .await;
            preferences
        }
        Err(error) => {
            update(&snapshot, |state| state.notice = Some(error.to_string()));
            Preferences::default()
        }
    };
    loop {
        tokio::select! {
            biased;
            intent = commands.recv() => {
                let Some(intent) = intent else { break; };
                match intent {
                    Intent::Connect(selection) => {
                        let native = match native_selection(selection) {
                            Ok(selection) => selection,
                            Err(error) => { update(&snapshot, |state| state.notice = Some(error.to_string())); continue; }
                        };
                        match Preferences::save(&preferences_path,&native) {
                            Ok(value) => preferences = value,
                            Err(error) => {
                                preferences.mode = Some(native.mode());
                                if let connection::Selection::Shared(origin) = &native { preferences.shared_endpoint = origin.clone(); }
                                update(&snapshot, |state| state.notice = Some(error.to_string()));
                            }
                        }
                        update(&snapshot, |state| state.settings = ui_settings(&preferences));
                        workspace.disconnect();
                        begin_connection(&mut jobs,(Some(native),lifecycle.clone())).await;
                    }
                    Intent::RetryConnection => {
                        workspace.disconnect();
                        begin_connection(&mut jobs,(Some(preferences.selection()),lifecycle.clone())).await;
                    }
                    Intent::Disconnect => {
                        workspace.disconnect();
                        begin_connection(&mut jobs,(None,lifecycle.clone())).await;
                    }
                    Intent::Show(page) => {
                        view.cancel_refresh(&mut pending_reads);
                        update(&snapshot, |state| { state.page = page; state.workspace = ui::Read::Unavailable; });
                        pending_reads.page = true;
                    }
                    Intent::FindSessions(search) => {
                        view.cancel_refresh(&mut pending_reads);
                        view.search = search;
                        cursor = None;
                        pending_reads.rail = true;
                    }
                    Intent::MoreSessions { revision, cursor: next } => {
                        let visible = lock(&snapshot);
                        let allowed = matches!(&visible.sessions, ui::Read::Ready(page) if page.revision == revision && page.value.next.as_deref() == Some(next.as_str()));
                        drop(visible);
                        if workspace.revision() != Some(revision) || !allowed { continue; }
                        cursor = Some((revision,next));
                        pending_reads.rail = true;
                    }
                    Intent::SelectSession { revision, session_id } => {
                        if workspace.revision() != Some(revision) || workspace::validate_session(&session_id).is_err() { continue; }
                        view.cancel_refresh(&mut pending_reads);
                        view.model_request = view.model_request.wrapping_add(1);
                        view.selected = Some(session_id);
                        update(&snapshot, |state| { clear_chat(state); state.page = ui::Page::Chat; state.models = ui::Read::Unavailable; });
                        pending_reads.chat = true;
                    }
                    Intent::NewChat => {
                        view.cancel_refresh(&mut pending_reads);
                        view.model_request = view.model_request.wrapping_add(1);
                        view.selected = None;
                        update(&snapshot, |state| { clear_chat(state); state.page = ui::Page::Chat; state.models = ui::Read::Unavailable; });
                        pending_reads.chat = true;
                        pending_reads.directories = true;
                    }
                    Intent::Refresh => pending_reads = Reads::ALL,
                    Intent::Stop { revision, session_id } => {
                        let workspace = workspace.clone();
                        jobs.spawn(async move { Job::Mutation { revision, outcome: workspace.stop_at_revision(revision,&session_id).await } });
                    }
                    Intent::Pin { revision, session_id, pinned } => {
                        let workspace = workspace.clone();
                        jobs.spawn(async move { Job::Mutation { revision, outcome: workspace.pin(revision,&session_id,pinned).await } });
                    }
                    Intent::Answer(answer) => {
                        let Some(selected_session_id) = view.selected.clone() else { continue; };
                        let workspace = workspace.clone();
                        jobs.spawn(async move { Job::Mutation { revision: answer.revision, outcome: workspace.answer(PendingAnswer { revision: answer.revision, selected_session_id, owner_session_id: answer.owner_session_id, request_id: answer.request_id, decision: answer.decision }).await } });
                    }
                    Intent::RecoverGuardrail { revision, owner_session_id, request_id, action } => {
                        if view.selected.as_deref() != Some(owner_session_id.as_str()) { continue; }
                        let workspace = workspace.clone();
                        let choice = match action { ui::GuardrailRecovery::Cancel => crate::pending::GuardrailRecovery::Cancel, ui::GuardrailRecovery::Retry => crate::pending::GuardrailRecovery::Retry };
                        jobs.spawn(async move { Job::Mutation { revision, outcome: workspace.recover_guardrail(revision,&owner_session_id,&request_id,choice).await } });
                    }
                    Intent::ReadModels { revision,source } => {
                        if workspace.revision() != Some(revision) { continue; }
                        view.model_request = view.model_request.wrapping_add(1);
                        start_models(&mut jobs,&workspace,&snapshot,view.model_request,revision,source);
                    }
                    Intent::SwitchModel { revision,session_id,choice } => {
                        let workspace = workspace.clone();
                        let choice = workspace::ModelChoice { identity:workspace::ModelIdentity { id:choice.identity.id,provider_id:choice.identity.provider_id }, variant:choice.variant, profile:choice.profile };
                        jobs.spawn(async move {
                            let outcome = workspace.switch_model(revision,&session_id,choice).await;
                            Job::Switched { revision,session_id,outcome }
                        });
                    }
                    Intent::OpenDirectory { revision,directory } => {
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            let outcome = async {
                                directory_on_disk(&directory).map_err(|_| WorkspaceError::NotSent("Choose an existing absolute directory."))?;
                                let lease = workspace.lease(Some(revision),true)?;
                                register(&workspace,&lease,&directory).await
                            }.await;
                            Job::Opened { revision,outcome }
                        });
                    }
                    Intent::Send(draft) => {
                        let allowed = if let Some(held) = &view.pending_draft {
                            let settled = matches!(&lock(&snapshot).send, Some(result) if result.attempt == held.attempt && matches!(result.outcome,ui::SendOutcome::Unconfirmed(_)));
                            settled && draft.attempt == held.attempt.saturating_add(1) && draft.revision == held.revision && draft.ids == held.ids && draft.target == held.target && draft.text == held.text
                        } else { draft.attempt == 1 };
                        let correct_target = match &draft.target {
                            ui::DraftTarget::Existing => view.selected.as_deref() == Some(draft.ids.session_id.as_str()),
                            ui::DraftTarget::New { .. } => view.selected.is_none(),
                        };
                        if !allowed { continue; }
                        view.pending_draft = Some(draft.clone());
                        if !correct_target || workspace.revision() != Some(draft.revision) {
                            set_send(&snapshot,&draft,ui::SendOutcome::Unconfirmed("Not sent: the original Session or connection changed.".into()));
                            continue;
                        }
                        set_send(&snapshot,&draft,ui::SendOutcome::Pending);
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            let target = match &draft.target {
                                ui::DraftTarget::New { directory } => DraftTarget::New { directory: directory.clone() },
                                ui::DraftTarget::Existing => DraftTarget::Existing,
                            };
                            let outcome = workspace.send(&Draft { revision:draft.revision, session_id:draft.ids.session_id.clone(), message_id:draft.ids.message_id.clone(), target, text:draft.text.clone() }).await;
                            Job::Send { draft, outcome }
                        });
                    }
                }
            }
            notice = notices.recv() => {
                let Some(notice) = notice else { break; };
                match notice {
                    Notice::State(state) => {
                        view.cancel_refresh(&mut pending_reads);
                        view.model_request = view.model_request.wrapping_add(1);
                        cursor = None;
                        pending_reads = Reads::default();
                        mark_connection(&snapshot,state);
                    }
                    Notice::Ready { ready, .. } if workspace.revision() == Some(ready.revision) => {
                        view.selected = None;
                        update(&snapshot, |state| {
                            state.connection.mode = Some(ui_mode(ready.mode));
                            state.connection.phase = ui::ConnectionPhase::Ready { revision: ready.revision, version: ready.version, pid: ready.pid };
                            state.chat = ui::Chat::default();
                        });
                        pending_reads = Reads::ALL;
                    }
                    Notice::Event { revision, event } if workspace.revision() == Some(revision) => pending_reads.union(invalidation(event,view.selected.as_deref())),
                    _ => {}
                }
            }
            completion = jobs.join_next(), if !jobs.is_empty() => {
                match completion {
                    Some(Ok(Job::Refresh(id))) if id == read_id => { view.refresh = None; view.active_reads = Reads::default(); }
                    Some(Ok(Job::Models { token,revision,source,outcome })) if token == view.model_request && workspace.revision() == Some(revision) => {
                        update(&snapshot, |state| state.models = to_read(outcome,|models| ui_models(source,models)));
                    }
                    Some(Ok(Job::Opened { revision,outcome })) if workspace.revision() == Some(revision) => {
                        match outcome {
                            Ok(directory) => {
                                let path = directory.value.directory;
                                let name = std::path::Path::new(&path).file_name().and_then(std::ffi::OsStr::to_str).unwrap_or(&path).to_owned();
                                update(&snapshot, |state| state.opened_directory = Some(ui::AtRevision { revision,value:ui::Directory { path,name } }));
                                pending_reads.union(Reads { directories:true,page:true,..Reads::default() });
                            }
                            Err(error) => update(&snapshot, |state| state.notice = Some(error.to_string())),
                        }
                    }
                    Some(Ok(Job::Opened { outcome:Err(error),.. })) => update(&snapshot, |state| state.notice = Some(error.to_string())),
                    Some(Ok(Job::Switched { revision,session_id,outcome })) => {
                        if let Err(error) = outcome { update(&snapshot, |state| state.notice = Some(error.to_string())); }
                        if workspace.revision() == Some(revision) && view.selected.as_deref() == Some(session_id.as_str()) {
                            pending_reads.union(Reads { rail:true,chat:true,..Reads::default() });
                            view.model_request = view.model_request.wrapping_add(1);
                            start_models(&mut jobs,&workspace,&snapshot,view.model_request,revision,ui::ModelSource::Session(session_id));
                        }
                    }
                    Some(Ok(Job::Mutation { revision,outcome })) => {
                        if let Err(error) = outcome { update(&snapshot, |state| state.notice = Some(error.to_string())); }
                        if workspace.revision() == Some(revision) { pending_reads.union(Reads { rail:true,chat:true,..Reads::default() }); }
                    }
                    Some(Ok(Job::Send { draft,outcome })) if view.pending_draft.as_ref() == Some(&draft) => {
                        match outcome {
                            Ok(admission) if workspace.revision() == Some(admission.revision) => {
                                set_send(&snapshot,&draft,ui::SendOutcome::Confirmed);
                                if view.selected.is_none() && matches!(draft.target,ui::DraftTarget::New { .. }) { view.selected = Some(admission.value); }
                                view.pending_draft = None;
                                pending_reads.union(Reads { rail:true,chat:true,..Reads::default() });
                            }
                            result => {
                                let error = result.err().unwrap_or(WorkspaceError::NotConfirmed(workspace::CHANGED));
                                set_send(&snapshot,&draft,ui::SendOutcome::Unconfirmed(error.to_string()));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        let Some(revision) = workspace.revision() else {
            continue;
        };
        if view.refresh.is_none()
            && (pending_reads.rail
                || pending_reads.chat
                || pending_reads.page
                || pending_reads.directories)
        {
            read_id = read_id.wrapping_add(1);
            let request = Refresh {
                revision,
                reads: std::mem::take(&mut pending_reads),
                selected: view.selected.clone(),
                search: view.search.clone(),
                cursor: cursor.take(),
                page: lock(&snapshot).page,
            };
            view.active_reads = request.reads;
            let id = read_id;
            let (workspace, snapshot) = (workspace.clone(), snapshot.clone());
            view.refresh = Some(jobs.spawn(async move {
                refresh(workspace, snapshot, request).await;
                Job::Refresh(id)
            }));
        }
    }
    workspace.disconnect();
    jobs.shutdown().await;
    if let Ok(lifecycle) = Arc::try_unwrap(lifecycle) {
        if let Err(error) = lifecycle.shutdown().await {
            update(&snapshot, |state| state.notice = Some(error.to_string()));
        }
    }
}

async fn begin_connection(jobs: &mut JoinSet<Job>, (selection, lifecycle): NativeCommand) {
    let mut connection = Box::pin(async move {
        match selection {
            Some(selection) => {
                let _ = lifecycle.connect(selection).await;
            }
            None => {
                let _ = lifecycle.disconnect().await;
            }
        }
        Job::Connection
    });
    if poll_fn(|context| Poll::Ready(connection.as_mut().poll(context)))
        .await
        .is_pending()
    {
        jobs.spawn(connection);
    }
}

fn set_send(snapshot: &Snapshot, draft: &ui::Draft, outcome: ui::SendOutcome) {
    update(snapshot, |state| {
        state.send = Some(ui::SendResult {
            revision: draft.revision,
            attempt: draft.attempt,
            ids: draft.ids.clone(),
            outcome,
        })
    });
}

fn start_models(
    jobs: &mut JoinSet<Job>,
    workspace: &Workspace,
    snapshot: &Snapshot,
    token: u64,
    revision: u64,
    source: ui::ModelSource,
) {
    update(snapshot, |state| state.models = ui::Read::Loading);
    let workspace = workspace.clone();
    jobs.spawn(async move {
        let request = match &source {
            ui::ModelSource::Session(id) => Source::Session(id.clone()),
            ui::ModelSource::Directory(directory) => Source::Directory(directory.clone()),
        };
        let outcome = workspace.models_at_revision(revision, request).await;
        Job::Models {
            token,
            revision,
            source,
            outcome,
        }
    });
}

fn ui_models(source: ui::ModelSource, models: workspace::Models) -> ui::ModelCatalog {
    let identity = |model: workspace::ModelIdentity| ui::ModelIdentity {
        id: model.id,
        provider_id: model.provider_id,
    };
    ui::ModelCatalog {
        source,
        running: models.running,
        current: models.current.map(identity),
        default: models.default.map(|model| identity(model.identity)),
        items: models
            .items
            .into_iter()
            .map(|model| ui::ModelItem {
                identity: identity(model.identity),
                name: model.name,
                enabled: model.enabled,
                variants: model.variants,
                profiles: model
                    .profiles
                    .into_iter()
                    .map(|profile| ui::ModelProfile {
                        name: profile.name,
                        variants: profile.variants,
                    })
                    .collect(),
            })
            .collect(),
    }
}

fn clear_chat(state: &mut ui::State) {
    let directories = std::mem::take(&mut state.chat.directories);
    state.chat = ui::Chat {
        directories,
        ..ui::Chat::default()
    };
}

fn native_selection(
    selection: ui::Selection,
) -> Result<connection::Selection, preferences::PreferenceError> {
    Ok(match selection {
        ui::Selection::Own => connection::Selection::Own,
        ui::Selection::Shared { endpoint } => connection::Selection::Shared(
            endpoint
                .as_deref()
                .map(connection::SharedOrigin::parse)
                .transpose()?
                .flatten(),
        ),
    })
}

fn ui_mode(mode: preferences::Mode) -> ui::Mode {
    match mode {
        preferences::Mode::Own => ui::Mode::Own,
        preferences::Mode::Shared => ui::Mode::Shared,
    }
}

fn ui_settings(value: &Preferences) -> ui::Settings {
    ui::Settings {
        mode: value.mode.map_or(ui::Mode::Shared, ui_mode),
        shared_endpoint: value
            .shared_endpoint
            .as_ref()
            .map(|endpoint| endpoint.url().as_str().to_owned()),
    }
}

fn mark_connection(snapshot: &Snapshot, connection: connection::State) {
    let (mode, phase) = match connection {
        connection::State::Idle => (None, ui::ConnectionPhase::Idle),
        connection::State::Connecting { mode } => {
            (Some(ui_mode(mode)), ui::ConnectionPhase::Connecting)
        }
        connection::State::Reconnecting { mode } => {
            (Some(ui_mode(mode)), ui::ConnectionPhase::Reconnecting)
        }
        connection::State::Disconnecting { mode } => {
            (Some(ui_mode(mode)), ui::ConnectionPhase::Disconnecting)
        }
        connection::State::Failed { mode, error } => (
            Some(ui_mode(mode)),
            ui::ConnectionPhase::Failed(error.to_string()),
        ),
    };
    update(snapshot, |state| {
        state.connection.generation = state.connection.generation.saturating_add(1);
        state.connection.mode = mode;
        state.connection.phase = phase;
        state.sessions = ui::Read::Unavailable;
        state.chat = ui::Chat::default();
        state.workspace = ui::Read::Unavailable;
        state.models = ui::Read::Unavailable;
        state.opened_directory = None;
    });
}

fn invalidation(event: connection::Event, selected: Option<&str>) -> Reads {
    let connection::Event::Native(event) = event else {
        return Reads::ALL;
    };
    let Ok(value) = serde_json::from_str::<Value>(&event) else {
        return Reads::ALL;
    };
    let event = value
        .get("event")
        .filter(|event| event.is_object())
        .unwrap_or(&value);
    let kind = event
        .get("type")
        .or_else(|| event.get("typeName"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let payload = event
        .get("properties")
        .or_else(|| event.get("data"))
        .or_else(|| event.get("payload"))
        .unwrap_or(event);
    let session = payload
        .get("sessionID")
        .or_else(|| payload.get("session_id"))
        .or_else(|| {
            payload
                .get("info")
                .and_then(|info| info.get("sessionID").or_else(|| info.get("id")))
        })
        .and_then(Value::as_str);
    let session = session.or_else(|| {
        value.get("durable").and_then(|durable| {
            durable
                .get("aggregateID")
                .or_else(|| durable.get("aggregate_id"))
                .and_then(Value::as_str)
        })
    });
    if kind.is_empty() {
        return Reads::ALL;
    }
    let rail = kind.starts_with("session.") || kind.starts_with("session_");
    let chat = selected.is_some() && (selected == session || (rail && session.is_none()));
    let directories = kind.starts_with("project.") || kind.starts_with("location.");
    Reads {
        rail,
        chat,
        page: chat || directories,
        directories,
    }
}

struct Refresh {
    revision: u64,
    reads: Reads,
    selected: Option<String>,
    search: String,
    cursor: Option<(u64, String)>,
    page: ui::Page,
}

async fn refresh(workspace: Workspace, snapshot: Snapshot, request: Refresh) {
    let append = request.cursor.is_some();
    let previous = if append {
        match &lock(&snapshot).sessions {
            ui::Read::Ready(page) if page.revision == request.revision => page.value.items.clone(),
            _ => Vec::new(),
        }
    } else {
        Vec::new()
    };
    let rail = async {
        if !request.reads.rail {
            return;
        }
        if !append {
            update(&snapshot, |state| state.sessions = ui::Read::Loading);
        }
        let sessions = workspace
            .sessions(PageInput {
                search: request.search.clone(),
                cursor: request.cursor.clone(),
            })
            .await;
        publish(&workspace, &snapshot, request.revision, |state| {
            state.sessions = to_read(sessions, |page| {
                let mut items = previous;
                for item in page.items {
                    if let Some(existing) = items.iter_mut().find(|existing| existing.id == item.id)
                    {
                        *existing = session_row(item);
                    } else {
                        items.push(session_row(item));
                    }
                }
                ui::SessionPage {
                    items,
                    next: page.next,
                }
            });
        });
    };
    let chat = async {
        let Some(id) = request.selected.as_deref().filter(|_| request.reads.chat) else {
            return;
        };
        update(&snapshot, |state| {
            state.chat.transcript = ui::Read::Loading;
            state.chat.requests = ui::Read::Loading;
            state.chat.files = ui::Read::Loading;
        });
        let (session, transcript, pending, files, running) = tokio::join!(
            workspace.session(id),
            workspace.transcript(id),
            workspace.pending(id),
            workspace.file_changes(id),
            async {
                let lease = workspace.lease(Some(request.revision), false)?;
                workspace.running_at(&lease, id).await
            }
        );
        publish(&workspace, &snapshot, request.revision, |state| {
            if let Ok(session) = session {
                let mut row = session_row(session.value);
                row.running = running.unwrap_or(false);
                row.waiting = pending.as_ref().is_ok_and(|pending| {
                    !pending.value.data.permissions.is_empty()
                        || !pending.value.data.forms.is_empty()
                        || pending.value.data.questions.is_some()
                        || pending.value.data.reviews.is_some()
                        || pending.value.data.guardrails.is_some()
                });
                state.chat.session = Some(row);
            } else if let Err(error) = session {
                state.notice = Some(error.to_string());
            }
            state.chat.transcript = to_read(transcript, |messages| {
                messages
                    .data
                    .into_iter()
                    .map(|message| ui::Message {
                        id: message.id,
                        author: message.author,
                        text: message.text,
                        from_user: message.from_user,
                    })
                    .collect()
            });
            state.chat.requests = to_read(pending, |pending| pending.data.into_rows());
            state.chat.files = to_read(files, |files| {
                files.data.into_iter().map(|change| row(change.path, json!({"additions":change.additions,"deletions":change.deletions,"patch":change.patch}),None)).collect()
            });
        });
    };
    let directories = async {
        if !request.reads.directories {
            return;
        }
        update(&snapshot, |state| {
            state.chat.directories = ui::Read::Loading
        });
        let result = workspace.repositories().await;
        publish(&workspace, &snapshot, request.revision, |state| {
            state.chat.directories = to_read(result, |repositories| {
                repositories
                    .into_iter()
                    .filter(|entry| entry.available)
                    .map(|entry| ui::Directory {
                        name: entry.name.unwrap_or_else(|| entry.directory.clone()),
                        path: entry.directory,
                    })
                    .collect()
            })
        });
    };
    let page = async {
        if !request.reads.page || matches!(request.page, ui::Page::Chat | ui::Page::Settings) {
            return;
        }
        update(&snapshot, |state| state.workspace = ui::Read::Loading);
        let result = workspace_rows(&workspace, request.page, request.selected.as_deref()).await;
        publish(&workspace, &snapshot, request.revision, |state| {
            if state.page == request.page {
                state.workspace = to_read(result, |rows| rows);
            }
        });
    };
    tokio::join!(rail, chat, directories, page);
}

fn publish(
    workspace: &Workspace,
    snapshot: &Snapshot,
    revision: u64,
    action: impl FnOnce(&mut ui::State),
) {
    if workspace.revision() == Some(revision) {
        update(snapshot, |state| {
            if state.connection.revision() == Some(revision) {
                action(state);
            }
        });
    }
}

fn to_read<T, U>(
    result: Result<workspace::AtRevision<T>, WorkspaceError>,
    map: impl FnOnce(T) -> U,
) -> ui::Read<ui::AtRevision<U>> {
    match result {
        Ok(result) => ui::Read::Ready(ui::AtRevision {
            revision: result.revision,
            value: map(result.value),
        }),
        Err(error) => ui::Read::Failed(error.to_string()),
    }
}

fn session_row(item: SessionItem) -> ui::SessionRow {
    ui::SessionRow {
        id: item.id,
        title: item.title,
        directory: (!item.directory.is_empty()).then_some(item.directory),
        pinned: item.pinned.is_some(),
        running: false,
        waiting: false,
    }
}

fn row(title: String, details: Value, session_id: Option<String>) -> ui::DisplayRow {
    ui::DisplayRow {
        title,
        details: display(details),
        session_id,
    }
}

async fn workspace_rows(
    workspace: &Workspace,
    page: ui::Page,
    selected: Option<&str>,
) -> Result<workspace::AtRevision<Vec<ui::DisplayRow>>, WorkspaceError> {
    match page {
        ui::Page::Projects => {
            let result = workspace.projects(PageInput::default()).await?;
            let mut rows = vec![row(
                "Project coordination".into(),
                result.value.settings,
                None,
            )];
            rows.extend(result.value.groups.into_iter().map(|group| {
                row(
                    group["name"].as_str().unwrap_or("Project").into(),
                    group,
                    None,
                )
            }));
            rows.extend(result.value.repositories.into_iter().map(|entry| row(entry.name.unwrap_or_else(|| entry.directory.clone()),json!({"directory":entry.directory,"available":entry.available,"sessions":entry.sessions}),None)));
            Ok(workspace::AtRevision {
                revision: result.revision,
                value: rows,
            })
        }
        ui::Page::Team => {
            let id = selected.ok_or(WorkspaceError::Read(
                "Select a Session to see its direct subagents and shells.",
            ))?;
            let result = workspace.activity(id).await?;
            let activity = result.value.data;
            let mut rows = vec![row(
                "Activity".into(),
                json!({"total":activity.total,"active":activity.active_total,"unattributedShells":activity.unattributed_shell_count,"moreChildren":activity.subagent_next.is_some()}),
                None,
            )];
            rows.extend(activity.children.into_iter().map(|child| {
                row(
                    child.title,
                    json!({"status":child.status}),
                    Some(child.session_id),
                )
            }));
            rows.extend(activity.shells.into_iter().map(|shell| {
                row(
                    shell.id,
                    json!({"status":shell.status,"directory":shell.directory,"pid":shell.pid}),
                    Some(shell.owner_session_id),
                )
            }));
            Ok(workspace::AtRevision {
                revision: result.revision,
                value: rows,
            })
        }
        ui::Page::Usage => {
            let result = workspace.usage().await?;
            let mut rows = vec![
                row("Usage summary".into(), result.value.summary, None),
                row(
                    "Model total".into(),
                    json!({"total":result.value.total,"rows":result.value.row_count,"moreModels":result.value.has_more_models}),
                    None,
                ),
            ];
            rows.extend(result.value.rows.into_iter().map(|model| {
                row(
                    model["label"].as_str().unwrap_or("Model").into(),
                    model,
                    None,
                )
            }));
            Ok(workspace::AtRevision {
                revision: result.revision,
                value: rows,
            })
        }
        ui::Page::Workspaces => {
            let result = workspace
                .models(selected.map_or(Source::Directory(None), |id| Source::Session(id.into())))
                .await?;
            let mut rows = vec![row(
                "Location".into(),
                json!({"directory":result.value.directory,"running":result.value.running,"current":result.value.current,"default":result.value.default.as_ref().map(|model| &model.identity)}),
                None,
            )];
            rows.extend(result.value.items.into_iter().map(|model| row(model.name,json!({"model":model.identity,"status":model.status,"enabled":model.enabled,"context":model.context_limit,"output":model.output_limit,"variants":model.variants,"profiles":model.profiles.into_iter().map(|profile| profile.name).collect::<Vec<_>>()}),None)));
            Ok(workspace::AtRevision {
                revision: result.revision,
                value: rows,
            })
        }
        _ => Err(WorkspaceError::Read("This page has no workspace reads.")),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SessionChange {
    Rename(String),
    Fork(Option<String>),
    Archive,
    Unarchive,
    Delete,
    Move(String),
    Daybreak(Option<Daybreak>),
    Background,
    CancelSubagent(String),
    KillShell(String),
    ResolveSkillConflict { winner: String, loser: String },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Daybreak {
    Blue,
    Red,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProjectChange {
    Create {
        name: String,
        master_session_id: String,
        members: Vec<String>,
    },
    CreateInDirectory {
        name: String,
        directory: String,
        master_title: Option<String>,
        members: Vec<String>,
    },
    Update {
        id: String,
        name: Option<String>,
        master_session_id: Option<String>,
        members: Option<Vec<String>>,
        settings: ProjectSettings,
    },
    Delete {
        id: String,
    },
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProjectSettings {
    pub concurrency: Option<Concurrency>,
    pub delegated_decisions: Option<DelegatedDecisions>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Concurrency {
    Unlimited,
    Limit(u64),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DelegatedDecisions {
    pub categories: Vec<DecisionCategory>,
    pub actions: Option<Vec<String>>,
    pub resources: Option<Vec<String>>,
    pub expires_at: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DecisionCategory {
    Permission,
    Question,
    Review,
}

pub enum IntegrationChange {
    ConnectKey {
        integration: String,
        key: String,
        label: Option<String>,
    },
    StartOAuth {
        integration: String,
        method: String,
        label: Option<String>,
        inputs: BTreeMap<String, String>,
    },
    OAuthStatus {
        integration: String,
        attempt: String,
    },
    CompleteOAuth {
        integration: String,
        attempt: String,
        code: Option<String>,
    },
    CancelOAuth {
        integration: String,
        attempt: String,
    },
    StartCommand {
        integration: String,
        method: String,
        label: Option<String>,
    },
    CommandStatus {
        integration: String,
        attempt: String,
    },
    CancelCommand {
        integration: String,
        attempt: String,
    },
    AddWellKnown(String),
    ActivateCredential(String),
    RenameCredential {
        id: String,
        label: String,
    },
    RemoveCredential(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct IntegrationsSnapshot {
    pub source: Source,
    pub items: Vec<Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum IntegrationResult {
    Applied,
    Attempt {
        id: String,
        kind: AttemptKind,
        data: Value,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AttemptKind {
    OAuth,
    Command,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum McpChange {
    Connect(String),
    Disconnect(String),
    Remove(String),
    Add {
        name: String,
        configuration: McpConfiguration,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum McpConfiguration {
    Local {
        command: Vec<String>,
        directory: Option<String>,
        disabled: Option<bool>,
    },
    Remote {
        url: String,
        disabled: Option<bool>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct McpSnapshot {
    pub source: Source,
    pub servers: Vec<Value>,
    pub resources: Option<Vec<Value>>,
    pub templates: Option<Vec<Value>>,
    pub resources_notice: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VcsMode {
    Git,
    Branch,
}

#[derive(Clone, Debug, PartialEq)]
pub struct VcsDiffSnapshot {
    pub source: Source,
    pub branches: Value,
    pub status: Vec<Value>,
    pub diffs: Vec<Value>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SystemChange {
    BrowserStart,
    BrowserForget,
    IsolatedBrowserStart { url: String },
    IsolatedBrowserStop,
    RemoteSet(bool),
    PluginActivate,
    PluginDeactivate,
    PluginAdd,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SystemSnapshot {
    pub sections: BTreeMap<&'static str, Value>,
    pub notices: Vec<&'static str>,
}

pub struct BrowserPairing {
    pub secret: String,
    pub expires_at: u64,
}

pub struct SystemResult {
    pub snapshot: SystemSnapshot,
    pub pairing: Option<BrowserPairing>,
}

impl Workspace {
    pub async fn manage_session(
        &self,
        revision: Revision,
        id: &str,
        change: SessionChange,
    ) -> Result<AtRevision<Option<SessionItem>>, WorkspaceError> {
        validate_session(id)?;
        let lease = self.lease(Some(revision), true)?;
        let params = json!({"sessionID":id});
        let (operation, input) = match change {
            SessionChange::Rename(title) => (
                "session.rename",
                json!({"params":params,"payload":{"title":nonempty(&title)?}}),
            ),
            SessionChange::Fork(boundary) => (
                "session.fork",
                json!({"params":params,"payload":boundary.map_or_else(|| json!({}), |id| json!({"messageID":id}))}),
            ),
            SessionChange::Archive => ("session.archive", session_params(id)),
            SessionChange::Unarchive => ("session.unarchive", session_params(id)),
            SessionChange::Delete => ("session.remove", session_params(id)),
            SessionChange::Move(directory) => {
                directory_on_disk(&directory).map_err(|_| {
                    WorkspaceError::NotSent("Choose an existing absolute directory.")
                })?;
                (
                    "session.move",
                    json!({"params":params,"payload":{"directory":directory}}),
                )
            }
            SessionChange::Daybreak(daybreak) => (
                "session.daybreak.set",
                json!({"params":params,"payload":{"daybreak": daybreak.map(|daybreak| match daybreak { Daybreak::Blue => "daybreak_blue", Daybreak::Red => "daybreak_red" })}}),
            ),
            SessionChange::Background => ("session.background", session_params(id)),
            SessionChange::CancelSubagent(child) => {
                validate_session(&child)?;
                (
                    "session.subagent.cancel",
                    json!({"params":{"parentID":id,"childID":child}}),
                )
            }
            SessionChange::ResolveSkillConflict { winner, loser } => (
                "session.resolveSkillConflict",
                json!({"params":params,"payload":{"winner":nonempty(&winner)?,"loser":nonempty(&loser)?}}),
            ),
            SessionChange::KillShell(shell) => {
                let record = self.session_at(&lease, id).await.map_err(not_sent)?;
                if record.standalone || record.item.directory.is_empty() {
                    return Err(WorkspaceError::NotSent(
                        "This Session has no repository shell location.",
                    ));
                }
                let (scope, query) =
                    location_request(&record.item.directory, record.workspace_id.as_deref());
                let input = json!({"params":{"id":shell},"query":query});
                let result = self
                    .read(&lease, "shell.get", scope.clone(), input.clone())
                    .await
                    .map_err(not_sent)?;
                check_location(
                    &result,
                    &record.item.directory,
                    record.workspace_id.as_deref(),
                )
                .map_err(not_sent)?;
                let item = field(&result, "data").map_err(not_sent)?;
                if text(item, "id").map_err(not_sent)? != shell || shell_owner(item) != Some(id) {
                    return Err(WorkspaceError::NotSent(
                        "The shell is not owned by this Session.",
                    ));
                }
                self.mutate(&lease, "shell.remove", scope, input).await?;
                return Ok(lease.at(None));
            }
        };
        let result = self
            .mutate(&lease, operation, session_scope(id), input)
            .await?;
        if operation == "session.fork" {
            let fork = session_record(field(&result, "data").map_err(not_confirmed)?)
                .map_err(not_confirmed)?
                .item;
            if fork.id == id {
                return Err(WorkspaceError::NotConfirmed(
                    "The backend returned the source Session rather than a fork.",
                ));
            }
            Ok(lease.at(Some(fork)))
        } else {
            Ok(lease.at(None))
        }
    }

    pub async fn change_project(
        &self,
        revision: Revision,
        change: ProjectChange,
    ) -> Result<AtRevision<workspace::Projects>, WorkspaceError> {
        let lease = self.lease(Some(revision), true)?;
        match change {
            ProjectChange::Create {
                name,
                master_session_id,
                members,
            } => {
                let name = nonempty(&name)?;
                validate_members(&master_session_id, &members)?;
                self.mutate(&lease,"coordination.create",machine(),json!({"payload":{"name":name,"masterSessionID":master_session_id,"memberSessionIDs":members}})).await?;
            }
            ProjectChange::CreateInDirectory {
                name,
                directory,
                master_title,
                members,
            } => {
                let name = nonempty(&name)?;
                let title = master_title
                    .as_deref()
                    .map(str::trim)
                    .filter(|title| !title.is_empty())
                    .unwrap_or(name);
                directory_on_disk(&directory).map_err(|_| {
                    WorkspaceError::NotSent("Choose an existing absolute directory.")
                })?;
                let master = new_session_id()?;
                validate_members(&master, &members)?;
                register(self, &lease, &directory).await?;
                self.create_bound(&lease, &master, Some(&directory), Some(title))
                    .await?;
                if self.mutate(&lease,"coordination.create",machine(),json!({"payload":{"name":name,"masterSessionID":master,"memberSessionIDs":members}})).await.is_err() {
                    return Err(WorkspaceError::ProjectMaster(master));
                }
            }
            ProjectChange::Update {
                id,
                name,
                master_session_id,
                members,
                settings,
            } => {
                if let Some(master) = master_session_id.as_deref() {
                    validate_members(master, members.as_deref().unwrap_or_default())?;
                }
                if let Some(members) = &members {
                    for member in members {
                        validate_session(member)?;
                    }
                }
                let result = self
                    .read(
                        &lease,
                        "coordination.get",
                        machine(),
                        json!({"params":{"groupID":id}}),
                    )
                    .await
                    .map_err(not_sent)?;
                let current = field(&result, "data").map_err(not_sent)?;
                if text(current, "id").map_err(not_sent)? != id {
                    return Err(WorkspaceError::NotSent(
                        "The backend returned a different Project.",
                    ));
                }
                let mut payload = json!({"revision":field(current,"revision").map_err(not_sent)?});
                if let Some(name) = name.as_deref() {
                    payload["name"] = json!(nonempty(name)?);
                }
                if let Some(id) = master_session_id {
                    payload["masterSessionID"] = json!(id);
                }
                if let Some(members) = members {
                    payload["memberSessionIDs"] = json!(members);
                }
                if settings != ProjectSettings::default() {
                    let mut current_settings =
                        field(current, "settings").map_err(not_sent)?.clone();
                    if let Some(concurrency) = settings.concurrency {
                        current_settings["concurrency"] = match concurrency {
                            Concurrency::Unlimited => Value::Null,
                            Concurrency::Limit(limit) => json!(limit),
                        };
                    }
                    if let Some(policy) = settings.delegated_decisions {
                        let categories = policy
                            .categories
                            .iter()
                            .map(|category| match category {
                                DecisionCategory::Permission => "permission",
                                DecisionCategory::Question => "question",
                                DecisionCategory::Review => "review",
                            })
                            .collect::<Vec<_>>();
                        let mut delegated = json!({"categories":categories});
                        if let Some(actions) = policy.actions {
                            delegated["actions"] = json!(actions);
                        }
                        if let Some(resources) = policy.resources {
                            delegated["resources"] = json!(resources);
                        }
                        if let Some(expires) = policy.expires_at {
                            delegated["expiresAt"] = json!(expires);
                        }
                        current_settings["delegatedDecisions"] = delegated;
                    }
                    payload["settings"] = current_settings;
                }
                self.mutate(
                    &lease,
                    "coordination.update",
                    machine(),
                    json!({"params":{"groupID":id},"payload":payload}),
                )
                .await?;
            }
            ProjectChange::Delete { id } => {
                self.mutate(
                    &lease,
                    "coordination.delete",
                    machine(),
                    json!({"params":{"groupID":id}}),
                )
                .await?;
            }
        }
        self.projects_at(&lease,json!({"limit":50})).await.map_err(|_| WorkspaceError::Read("The Project change was confirmed, but the Projects view could not be refreshed."))
    }

    pub async fn integrations(
        &self,
        source: Source,
    ) -> Result<AtRevision<IntegrationsSnapshot>, WorkspaceError> {
        let lease = self.lease(None, false)?;
        let (directory, workspace) = self.source_at(&lease, &source).await?;
        let (scope, query) = location_request(&directory, workspace.as_deref());
        let response = self
            .read(&lease, "integration.list", scope, json!({"query":query}))
            .await?;
        check_location(&response, &directory, workspace.as_deref())?;
        let items = array(field(&response,"data")?)?.iter().map(|item| {
            let methods = array(field(item,"methods")?)?.iter().map(|method| sanitize(&pick(method,&["type","id","label","prompts","names","remote"]))).collect::<Vec<_>>();
            let connections = array(field(item,"connections")?)?.iter().map(|connection| pick(connection,&["type","id","label","active","kind","status","name"])).collect::<Vec<_>>();
            Ok(json!({"id":text(item,"id")?,"name":text(item,"name")?,"methods":methods,"connections":connections}))
        }).collect::<Result<_,WorkspaceError>>()?;
        Ok(lease.at(IntegrationsSnapshot { source, items }))
    }

    pub async fn manage_integration(
        &self,
        revision: Revision,
        source: Source,
        change: IntegrationChange,
    ) -> Result<AtRevision<IntegrationResult>, WorkspaceError> {
        let lease = self.lease(Some(revision), true)?;
        let (directory, workspace) = self.source_at(&lease, &source).await.map_err(not_sent)?;
        let (scope, query) = location_request(&directory, workspace.as_deref());
        let optional = |mut payload: Value, key: &str, optional: Option<String>| {
            if let Some(value) = optional {
                payload[key] = json!(value);
            }
            payload
        };
        let (operation, mut input, attempt, reading) = match change {
            IntegrationChange::ConnectKey {
                integration,
                key,
                label,
            } => (
                "integration.connect.key",
                json!({"params":{"integrationID":integration},"payload":optional(json!({"key":key}),"label",label)}),
                None,
                false,
            ),
            IntegrationChange::StartOAuth {
                integration,
                method,
                label,
                inputs,
            } => (
                "integration.oauth.connect",
                json!({"params":{"integrationID":integration},"payload":optional(json!({"methodID":method,"inputs":inputs}),"label",label)}),
                Some((AttemptKind::OAuth, None)),
                false,
            ),
            IntegrationChange::OAuthStatus {
                integration,
                attempt,
            } => (
                "integration.oauth.status",
                json!({"params":{"integrationID":integration,"attemptID":attempt}}),
                Some((AttemptKind::OAuth, Some(attempt))),
                true,
            ),
            IntegrationChange::CompleteOAuth {
                integration,
                attempt,
                code,
            } => (
                "integration.oauth.complete",
                json!({"params":{"integrationID":integration,"attemptID":attempt},"payload":optional(json!({}),"code",code)}),
                None,
                false,
            ),
            IntegrationChange::CancelOAuth {
                integration,
                attempt,
            } => (
                "integration.oauth.cancel",
                json!({"params":{"integrationID":integration,"attemptID":attempt}}),
                None,
                false,
            ),
            IntegrationChange::StartCommand {
                integration,
                method,
                label,
            } => (
                "integration.command.connect",
                json!({"params":{"integrationID":integration},"payload":optional(json!({"methodID":method}),"label",label)}),
                Some((AttemptKind::Command, None)),
                false,
            ),
            IntegrationChange::CommandStatus {
                integration,
                attempt,
            } => (
                "integration.command.status",
                json!({"params":{"integrationID":integration,"attemptID":attempt}}),
                Some((AttemptKind::Command, Some(attempt))),
                true,
            ),
            IntegrationChange::CancelCommand {
                integration,
                attempt,
            } => (
                "integration.command.cancel",
                json!({"params":{"integrationID":integration,"attemptID":attempt}}),
                None,
                false,
            ),
            IntegrationChange::AddWellKnown(url) => (
                "integration.wellknown.add",
                json!({"payload":{"url":https_url(&url).map_err(|_|WorkspaceError::NotSent("Use an HTTPS URL without credentials."))?.as_str()}}),
                None,
                false,
            ),
            IntegrationChange::ActivateCredential(id) => (
                "credential.activate",
                json!({"params":{"credentialID":id}}),
                None,
                false,
            ),
            IntegrationChange::RenameCredential { id, label } => (
                "credential.update",
                json!({"params":{"credentialID":id},"payload":{"label":nonempty(&label)?}}),
                None,
                false,
            ),
            IntegrationChange::RemoveCredential(id) => (
                "credential.remove",
                json!({"params":{"credentialID":id}}),
                None,
                false,
            ),
        };
        input["query"] = query;
        let result = if reading {
            self.read(&lease, operation, scope, input).await?
        } else {
            self.mutate(&lease, operation, scope, input).await?
        };
        if result.get("location").is_some() {
            check_location(&result, &directory, workspace.as_deref())
                .map_err(|error| if reading { error } else { not_confirmed(error) })?;
        }
        let value = if let Some((kind, attempt)) = attempt {
            let raw = field(&result, "data")
                .map_err(|error| if reading { error } else { not_confirmed(error) })?;
            let id = match attempt {
                Some(id) => id,
                None => text(raw, "attemptID").map_err(not_confirmed)?.into(),
            };
            let mut data = pick(
                raw,
                &[
                    "time",
                    "status",
                    "instructions",
                    "mode",
                    "manualCode",
                    "message",
                ],
            );
            if let Some(url) = raw
                .get("url")
                .and_then(Value::as_str)
                .and_then(credential_free_url)
            {
                data["url"] = json!(url);
            }
            IntegrationResult::Attempt { id, kind, data }
        } else {
            IntegrationResult::Applied
        };
        Ok(lease.at(value))
    }

    pub async fn mcp_servers(
        &self,
        source: Source,
    ) -> Result<AtRevision<McpSnapshot>, WorkspaceError> {
        let lease = self.lease(None, false)?;
        let (directory, workspace) = self.source_at(&lease, &source).await?;
        let (scope, query) = location_request(&directory, workspace.as_deref());
        let (servers, resources) = tokio::join!(
            self.read(&lease, "mcp.list", scope.clone(), json!({"query":query})),
            self.read(
                &lease,
                "mcp.resource.catalog",
                scope,
                json!({"query":query})
            )
        );
        self.lease(Some(lease.revision), false)?;
        let servers = servers?;
        check_location(&servers, &directory, workspace.as_deref())?;
        let servers = array(field(&servers,"data")?)?.iter().map(|server| {
            let status = field(server,"status")?;
            Ok(json!({"name":text(server,"name")?,"status":text(status,"status")?,"error":status.get("error")}))
        }).collect::<Result<_,WorkspaceError>>()?;
        let catalog = resources.and_then(|resources| {
            check_location(&resources, &directory, workspace.as_deref())?;
            let data = field(&resources, "data")?;
            Ok((
                array(field(data, "resources")?)?
                    .iter()
                    .map(|item| pick(item, &["server", "name", "uri", "description", "mimeType"]))
                    .collect(),
                array(field(data, "templates")?)?
                    .iter()
                    .map(|item| {
                        pick(
                            item,
                            &["server", "name", "uriTemplate", "description", "mimeType"],
                        )
                    })
                    .collect(),
            ))
        });
        let (resources, templates, resources_notice) = match catalog {
            Ok((resources, templates)) => (Some(resources), Some(templates), None),
            Err(_) => (None, None, Some("MCP resources are unavailable.")),
        };
        Ok(lease.at(McpSnapshot {
            source,
            servers,
            resources,
            templates,
            resources_notice,
        }))
    }

    pub async fn manage_mcp(
        &self,
        revision: Revision,
        source: Source,
        change: McpChange,
    ) -> Result<(), WorkspaceError> {
        let lease = self.lease(Some(revision), true)?;
        let (directory, workspace) = self.source_at(&lease, &source).await.map_err(not_sent)?;
        let (scope, query) = location_request(&directory, workspace.as_deref());
        let (operation, name, configuration) = match change {
            McpChange::Connect(name) => ("mcp.connect", name, None),
            McpChange::Disconnect(name) => ("mcp.disconnect", name, None),
            McpChange::Remove(name) => ("mcp.remove", name, None),
            McpChange::Add {
                name,
                configuration,
            } => {
                let (mut config, disabled) = match configuration {
                    McpConfiguration::Local {
                        command,
                        directory,
                        disabled,
                    } => {
                        if command.is_empty()
                            || command[0].trim().is_empty()
                            || command.iter().any(|arg| arg.contains('\0'))
                        {
                            return Err(WorkspaceError::NotSent("Enter a local MCP command."));
                        }
                        let mut config = json!({"type":"local","command":command});
                        if let Some(directory) = directory {
                            workspace::validate_directory(&directory)?;
                            config["cwd"] = json!(directory);
                        }
                        (config, disabled)
                    }
                    McpConfiguration::Remote { url, disabled } => (
                        json!({"type":"remote","url":https_url(&url).map_err(|_|WorkspaceError::NotSent("Use an HTTPS URL without credentials."))?.as_str()}),
                        disabled,
                    ),
                };
                if let Some(disabled) = disabled {
                    config["disabled"] = json!(disabled);
                }
                ("mcp.add", name, Some(config))
            }
        };
        let mut input = json!({"params":{"server":nonempty(&name)?},"query":query});
        if let Some(configuration) = configuration {
            input["payload"] = json!({"config":configuration});
        }
        self.mutate(&lease, operation, scope, input).await.map(drop)
    }

    pub async fn vcs_diff(
        &self,
        source: Source,
        mode: VcsMode,
    ) -> Result<AtRevision<VcsDiffSnapshot>, WorkspaceError> {
        let lease = self.lease(None, false)?;
        let (directory, workspace) = self.source_at(&lease, &source).await?;
        let (scope, query) = location_request(&directory, workspace.as_deref());
        let mut diff = query.clone();
        diff["mode"] = json!(match mode {
            VcsMode::Git => "working",
            VcsMode::Branch => "branch",
        });
        let (branch, status, diff) = tokio::try_join!(
            self.read(&lease, "vcs.branch", scope.clone(), json!({"query":query})),
            self.read(&lease, "vcs.status", scope.clone(), json!({"query":query})),
            self.read(&lease, "vcs.diff", scope, json!({"query":diff})),
        )?;
        for response in [&branch, &status, &diff] {
            check_location(response, &directory, workspace.as_deref())?;
        }
        let snapshot = VcsDiffSnapshot {
            source,
            branches: pick(field(&branch, "data")?, &["current", "default"]),
            status: array(field(&status, "data")?)?
                .iter()
                .map(|value| pick(value, &["file", "additions", "deletions", "status"]))
                .collect(),
            diffs: array(field(&diff, "data")?)?
                .iter()
                .map(|value| {
                    pick(
                        value,
                        &["file", "additions", "deletions", "status", "patch"],
                    )
                })
                .collect(),
        };
        Ok(lease.at(snapshot))
    }

    pub async fn system_snapshot(
        &self,
        source: Source,
    ) -> Result<AtRevision<SystemSnapshot>, WorkspaceError> {
        let lease = self.lease(None, false)?;
        let snapshot = self.system_at(&lease, &source).await?;
        Ok(lease.at(snapshot))
    }

    async fn system_at(
        &self,
        lease: &workspace::Lease,
        source: &Source,
    ) -> Result<SystemSnapshot, WorkspaceError> {
        let mut snapshot = SystemSnapshot {
            sections: BTreeMap::new(),
            notices: Vec::new(),
        };
        let (remote, dots, server) = tokio::join!(
            self.read(lease, "remote.get", machine(), json!({})),
            self.read(lease, "dots.get", machine(), json!({})),
            self.read(lease, "server.get", machine(), json!({}))
        );
        snapshot.section(
            "Remote",
            remote.and_then(|value| Ok(pick(field(&value, "data")?, &["state"]))),
        );
        snapshot.section("Dots",dots.and_then(|value| {
            let data = field(&value,"data")?;
            Ok(json!({"access":pick(field(data,"access")?,&["enabled","revision"]),"configuration":pick(field(data,"configuration")?,&["ready"]),"connection":pick(field(data,"connection")?,&["state"])}))
        }));
        snapshot.section(
            "Server URLs",
            server.and_then(|value| {
                Ok(json!(
                    array(field(&value, "urls")?)?
                        .iter()
                        .filter_map(|url| url.as_str().and_then(server_url))
                        .collect::<Vec<_>>()
                ))
            }),
        );
        match self.source_at(lease, source).await {
            Ok((directory, workspace)) => {
                let (scope, query) = location_request(&directory, workspace.as_deref());
                let (skills, plugins) = tokio::join!(
                    self.read(lease, "skill.list", scope.clone(), json!({"query":query})),
                    self.read(lease, "plugin.list", scope, json!({"query":query}))
                );
                let list = |value: Result<Value, WorkspaceError>,
                            keys: &[&str]|
                 -> Result<Value, WorkspaceError> {
                    let value = value?;
                    check_location(&value, &directory, workspace.as_deref())?;
                    Ok(Value::Array(
                        array(field(&value, "data")?)?
                            .iter()
                            .map(|item| pick(item, keys))
                            .collect(),
                    ))
                };
                snapshot.section(
                    "Skills",
                    list(
                        skills,
                        &["id", "name", "description", "slash", "autoinvoke"],
                    ),
                );
                snapshot.section("Plugins", list(plugins, &["id"]));
            }
            Err(_) => snapshot.notices.extend(["Skills", "Plugins"]),
        }
        if let Source::Session(id) = source {
            validate_session(id)?;
            let call = |name| self.read(lease, name, session_scope(id), session_params(id));
            let (skills, browser, tabs, isolated, isolated_tabs) = tokio::join!(
                call("session.skills"),
                call("browser.status"),
                call("browser.tabs"),
                call("isolatedBrowser.status"),
                call("isolatedBrowser.tabs")
            );
            snapshot.section(
                "Session skills",
                skills.and_then(|value| Ok(sanitize(field(&value, "data")?))),
            );
            snapshot.section(
                "Paired browser",
                browser.and_then(|value| {
                    Ok(pick(
                        field(&value, "data")?,
                        &["state", "paired", "profileGranted", "generation"],
                    ))
                }),
            );
            snapshot.section(
                "Paired browser tabs",
                tabs.and_then(|value| tab_list(&value, id)),
            );
            snapshot.section(
                "Isolated browser",
                isolated.and_then(|value| {
                    Ok(pick(
                        field(&value, "data")?,
                        &["mode", "state", "instanceID"],
                    ))
                }),
            );
            snapshot.section(
                "Isolated browser tabs",
                isolated_tabs.and_then(|value| tab_list(&value, id)),
            );
        }
        self.lease(Some(lease.revision), false)?;
        snapshot.sections.insert(
            "Connection",
            json!({"status":"ready","revision":lease.revision}),
        );
        Ok(snapshot)
    }

    pub async fn manage_system(
        &self,
        revision: Revision,
        source: Source,
        change: SystemChange,
    ) -> Result<AtRevision<SystemResult>, WorkspaceError> {
        let lease = self.lease(Some(revision), true)?;
        let mut pairing = None;
        match change {
            SystemChange::PluginActivate
            | SystemChange::PluginDeactivate
            | SystemChange::PluginAdd => {
                return Err(WorkspaceError::NotSent(
                    "Manage plugins through backend configuration; native Protocol only supports discovery.",
                ));
            }
            SystemChange::RemoteSet(enabled) => {
                self.mutate(
                    &lease,
                    "remote.set",
                    machine(),
                    json!({"payload":{"enabled":enabled}}),
                )
                .await?;
            }
            operation => {
                let Source::Session(id) = &source else {
                    return Err(WorkspaceError::NotSent(
                        "Select a Session before changing browser state.",
                    ));
                };
                validate_session(id)?;
                let mut input = session_params(id);
                let name = match operation {
                    SystemChange::BrowserStart => "browser.start",
                    SystemChange::BrowserForget => "browser.forget",
                    SystemChange::IsolatedBrowserStart { url } => {
                        input["payload"] = json!({"url":credential_free_url(&url).ok_or(WorkspaceError::NotSent("Enter a valid HTTP(S) URL without credentials."))?});
                        "isolatedBrowser.start"
                    }
                    SystemChange::IsolatedBrowserStop => "isolatedBrowser.stop",
                    _ => return Err(WorkspaceError::NotSent("Invalid browser operation.")),
                };
                let response = self.mutate(&lease, name, session_scope(id), input).await?;
                if name == "browser.start" {
                    let data = field(&response, "data").map_err(not_confirmed)?;
                    pairing = Some(BrowserPairing {
                        secret: text(data, "secret").map_err(not_confirmed)?.into(),
                        expires_at: workspace::integer(data, "expiresAt").map_err(not_confirmed)?,
                    });
                }
            }
        }
        let snapshot = self.system_at(&lease, &source).await.map_err(|_| {
            WorkspaceError::Read(
                "The system change was confirmed, but status could not be refreshed.",
            )
        })?;
        Ok(lease.at(SystemResult { snapshot, pairing }))
    }
}

impl SystemSnapshot {
    fn section(&mut self, name: &'static str, result: Result<Value, WorkspaceError>) {
        match result {
            Ok(value) => {
                self.sections.insert(name, value);
            }
            Err(_) => self.notices.push(name),
        }
    }
}

fn validate_members(master: &str, members: &[String]) -> Result<(), WorkspaceError> {
    validate_session(master)?;
    for member in members {
        validate_session(member)?;
    }
    if members.iter().any(|member| member == master) {
        return Err(WorkspaceError::NotSent(
            "A Project Master cannot also be a member.",
        ));
    }
    Ok(())
}

fn nonempty(input: &str) -> Result<&str, WorkspaceError> {
    let input = input.trim();
    if input.is_empty() {
        Err(WorkspaceError::NotSent("Enter a nonempty name."))
    } else {
        Ok(input)
    }
}

fn new_session_id() -> Result<String, WorkspaceError> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| WorkspaceError::NotSent("Could not create a Session ID."))?;
    bytes[6] = bytes[6] & 15 | 64;
    bytes[8] = bytes[8] & 63 | 128;
    let id = format!("{:032x}", u128::from_be_bytes(bytes));
    Ok(format!(
        "ses_{}-{}-{}-{}-{}",
        &id[..8],
        &id[8..12],
        &id[12..16],
        &id[16..20],
        &id[20..]
    ))
}

fn credential_free_url(value: &str) -> Option<String> {
    let url = url::Url::parse(value).ok()?;
    let (_, authority) = value.split_once("://")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || authority.split(['/', '?', '#']).next()?.contains('@')
        || value.chars().any(char::is_control)
    {
        return None;
    }
    Some(url.to_string())
}

fn server_url(value: &str) -> Option<String> {
    let value = credential_free_url(value)?;
    let url = url::Url::parse(&value).ok()?;
    (url.path() == "/" && url.query().is_none() && url.fragment().is_none()).then_some(value)
}

fn tab_list(value: &Value, id: &str) -> Result<Value, WorkspaceError> {
    let tabs = array(field(value, "data")?)?
        .iter()
        .map(|tab| {
            if text(tab, "sessionID")? != id {
                return Err(INVALID_DATA);
            }
            Ok(pick(
                tab,
                &[
                    "id",
                    "title",
                    "status",
                    "generation",
                    "documentGeneration",
                    "observationRevision",
                    "mode",
                ],
            ))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Value::Array(tabs))
}
