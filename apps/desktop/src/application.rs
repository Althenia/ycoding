use crate::{
    backend::{Backend, NativeBackend},
    client::ClientFactory,
    companion,
    connection::{self, Lifecycle, Notice},
    folders::{directory_on_disk, https_url, register},
    interaction,
    pending::{PendingAnswer, display},
    preferences::{self, Preferences},
    resources::Bundle,
    runtime::{AbortHandle, CompioHandle, JoinSet, TaskHandle},
    session_tools,
    ui::{self, Application, Intent},
    workspace::{
        self, AtRevision, Draft, DraftTarget, INVALID_DATA, PageInput, Revision, SessionItem,
        Source, Workspace, WorkspaceError, array, check_location, field, location_request, machine,
        not_confirmed, not_sent, pick, sanitize, session_params, session_record, session_scope,
        text, validate_session,
    },
};
use futures_util::FutureExt as _;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    future::{Future, poll_fn},
    path::PathBuf,
    sync::{Arc, Mutex},
    task::Poll,
    time::{Duration, Instant},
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

#[derive(Clone, Default)]
struct Snapshot {
    state: Arc<Mutex<Arc<ui::State>>>,
    windows: Arc<Mutex<workspace::transcript_paging::Windows>>,
    wake: Arc<Mutex<Option<async_channel::Sender<()>>>>,
}

impl std::ops::Deref for Snapshot {
    type Target = Mutex<Arc<ui::State>>;

    fn deref(&self) -> &Self::Target {
        &self.state
    }
}

impl Snapshot {
    fn edit<'a>(&self, state: &'a mut Arc<ui::State>) -> &'a mut ui::State {
        if let Some(wake) = lock(&self.wake).as_ref() {
            let _ = wake.try_send(());
        }
        Arc::make_mut(state)
    }
}

type NativeCommand = (Option<connection::Selection>, Arc<Lifecycle>);

struct ControllerWorker {
    runtime: CompioHandle,
    controller: TaskHandle<()>,
    _guard: CompioHandle,
}

#[derive(Clone)]
struct MeetingWindow {
    commands: async_channel::Sender<Intent>,
    snapshot: Snapshot,
}

impl Application for MeetingWindow {
    fn submit(&self, intent: Intent) -> Result<(), &'static str> {
        self.commands
            .try_send(intent)
            .map_err(|_| "Meeting could not accept the action. Try again.")
    }

    fn snapshot(&self) -> Arc<ui::State> {
        lock(&self.snapshot).clone()
    }

    fn watch(&self, wake: async_channel::Sender<()>) -> bool {
        *lock(&self.snapshot.wake) = Some(wake);
        true
    }

    fn drain_attention(&self) -> (ui::Connection, Vec<Value>) {
        (self.snapshot().connection.clone(), Vec::new())
    }

    fn shutdown(&self) {
        self.commands.close();
    }
}

struct WindowInput {
    snapshot: Snapshot,
    commands: async_channel::Receiver<Intent>,
    safety: Arc<crate::live_control::Safety>,
}

pub struct DesktopApplication {
    meeting: Option<MeetingWindow>,
    commands: Mutex<Option<async_channel::Sender<Intent>>>,
    snapshot: Snapshot,
    #[cfg(target_os = "macos")]
    workspace: Workspace,
    safety: Arc<crate::live_control::Safety>,
    worker: Mutex<Option<ControllerWorker>>,
}

impl DesktopApplication {
    pub fn new(
        app_root: PathBuf,
        preferences_path: PathBuf,
        factory: Arc<dyn ClientFactory>,
    ) -> Result<Self, ApplicationError> {
        let backend = Arc::new(NativeBackend::new(Bundle::new(&app_root, APP_VERSION)));
        Self::start_with_bundle(backend, factory, preferences_path, None, Some(app_root))
    }

    pub fn start(
        backend: Arc<dyn Backend>,
        factory: Arc<dyn ClientFactory>,
        preferences_path: PathBuf,
        default_directory: Option<String>,
    ) -> Result<Self, ApplicationError> {
        Self::start_with_bundle(backend, factory, preferences_path, default_directory, None)
    }

    fn start_with_bundle(
        backend: Arc<dyn Backend>,
        factory: Arc<dyn ClientFactory>,
        preferences_path: PathBuf,
        default_directory: Option<String>,
        app_root: Option<PathBuf>,
    ) -> Result<Self, ApplicationError> {
        let workspace = Workspace::new(default_directory)?;
        let (commands, receiver) = async_channel::bounded(64);
        let snapshot = Snapshot::default();
        let (meeting_tx, meeting_rx) = async_channel::bounded(64);
        let meeting = MeetingWindow {
            commands: meeting_tx,
            snapshot: Snapshot::default(),
        };
        let runtime = CompioHandle::new("ycoding-desktop-controller")
            .map_err(|_| ApplicationError::Worker)?;
        let guard =
            CompioHandle::new("ycoding-desktop-safety").map_err(|_| ApplicationError::Worker)?;
        let (safety, woken) = crate::live_control::Safety::new();
        guard
            .spawn(serve_safety(workspace.clone(), safety.clone(), woken))
            .detach();
        #[cfg(target_os = "macos")]
        let voice_workspace = workspace.clone();
        let controller = runtime.spawn(run(
            workspace,
            backend,
            factory,
            preferences_path,
            app_root,
            WindowInput {
                snapshot: snapshot.clone(),
                commands: receiver,
                safety: safety.clone(),
            },
            WindowInput {
                snapshot: meeting.snapshot.clone(),
                commands: meeting_rx,
                safety: safety.clone(),
            },
        ));
        Ok(Self {
            meeting: Some(meeting),
            commands: Mutex::new(Some(commands)),
            snapshot,
            #[cfg(target_os = "macos")]
            workspace: voice_workspace,
            safety,
            worker: Mutex::new(Some(ControllerWorker {
                runtime,
                controller,
                _guard: guard,
            })),
        })
    }
}

impl Application for DesktopApplication {
    fn meeting_window(&self) -> Option<std::rc::Rc<dyn Application>> {
        Some(std::rc::Rc::new(self.meeting.clone()?))
    }

    fn submit(&self, intent: Intent) -> Result<(), &'static str> {
        let commands = lock(&self.commands);
        let commands = commands.as_ref().ok_or("Desktop is closing.")?;
        let rejected = "Desktop could not accept the action. Try again.";
        match &intent {
            Intent::Interaction(
                owner,
                command @ (interaction::Command::Stop(generation)
                | interaction::Command::Inhibit(generation)),
            ) => {
                if interaction::Owner::current(&lock(&self.snapshot)).as_ref() == Some(owner) {
                    if matches!(command, interaction::Command::Stop(_)) {
                        self.safety.stop(owner, generation);
                    } else {
                        self.safety.inhibit(owner, generation);
                    }
                }
                let _ = commands.try_send(intent);
            }
            Intent::SwitchModel {
                revision,
                session_id,
                choice,
            } => {
                let mut state = lock(&self.snapshot);
                if state.connection.revision() != Some(*revision)
                    || state.chat.selected_session.as_ref() != Some(session_id)
                    || state
                        .model_changes
                        .get(session_id)
                        .is_some_and(|change| change.failure.is_none())
                {
                    return Err(
                        "Check the selected Session and wait for the current model change.",
                    );
                }
                let entry = (
                    session_id.clone(),
                    ui::ModelChange {
                        revision: *revision,
                        choice: choice.clone(),
                        failure: None,
                    },
                );
                commands.try_send(intent).map_err(|_| rejected)?;
                self.snapshot
                    .edit(&mut state)
                    .model_changes
                    .insert(entry.0, entry.1);
            }
            Intent::Send(draft) => {
                let mut state = lock(&self.snapshot);
                let result = ui::SendResult {
                    revision: draft.revision,
                    attempt: draft.attempt,
                    ids: draft.ids.clone(),
                    outcome: ui::SendOutcome::Pending,
                };
                commands.try_send(intent).map_err(|_| rejected)?;
                self.snapshot.edit(&mut state).send = Some(result);
            }
            _ => commands.try_send(intent).map_err(|_| rejected)?,
        }
        Ok(())
    }

    fn snapshot(&self) -> Arc<ui::State> {
        lock(&self.snapshot).clone()
    }

    fn watch(&self, wake: async_channel::Sender<()>) -> bool {
        let mut slot = lock(&self.snapshot.wake);
        if slot.is_some() {
            return false;
        }
        *slot = Some(wake);
        true
    }

    fn drain_attention(&self) -> (ui::Connection, Vec<Value>) {
        let mut snapshot = lock(&self.snapshot);
        if snapshot.attention_events.is_empty() {
            return (snapshot.connection.clone(), Vec::new());
        }
        let state = Arc::make_mut(&mut snapshot);
        (
            state.connection.clone(),
            std::mem::take(&mut state.attention_events),
        )
    }

    #[cfg(target_os = "macos")]
    fn media_range(
        &self,
        source: &crate::artifact::MediaSource,
        offset: u64,
        length: u32,
        reply: Box<dyn FnOnce(Option<Vec<u8>>) + Send>,
    ) -> Option<crate::runtime::AbortHandle> {
        if !source.current(&self.snapshot()) {
            return None;
        }
        let request = source.request(offset, length)?;
        let source = source.clone();
        let workspace = self.workspace.clone();
        let snapshot = self.snapshot.clone();
        let task = lock(&self.worker).as_ref()?.runtime.spawn(async move {
            let result = workspace
                .artifact_read(source.revision, &request)
                .await
                .ok()
                .filter(|chunk| {
                    chunk.size == source.size
                        && chunk.revision == request.expected_revision
                        && chunk.data.len() == request.length as usize
                        && source.current(&lock(&snapshot))
                });
            reply(result.map(|chunk| chunk.data));
        });
        let abort = task.abort_handle();
        task.detach();
        Some(abort)
    }

    #[cfg(target_os = "macos")]
    fn start_voice(
        &self,
        scope: &crate::voice::Scope,
        selection: &crate::voice::Selection,
    ) -> Result<Box<dyn crate::voice::Conversation>, String> {
        const CHANGED: &str =
            "The active Session or connection changed. Reopen Voice to try again.";
        let snapshot = lock(&self.snapshot);
        if crate::voice::Scope::current(&snapshot).as_ref() != Some(scope) {
            return Err(CHANGED.into());
        }
        let lease = self
            .workspace
            .lease(Some(scope.revision), true)
            .map_err(|_| CHANGED)?;
        self.workspace
            .while_current(&lease, || {
                lease.client.start_voice(&scope.session, selection)
            })
            .map_err(|_| CHANGED)?
    }

    #[cfg(target_os = "macos")]
    fn preview_voice(
        &self,
        scope: &crate::voice::Scope,
        selection: &crate::voice::Selection,
    ) -> Result<ycoding_client::voice_device::Audition, String> {
        const CHANGED: &str =
            "The active Session or connection changed. Reopen Voice to try again.";
        let snapshot = lock(&self.snapshot);
        if crate::voice::Scope::current(&snapshot).as_ref() != Some(scope) {
            return Err(CHANGED.into());
        }
        let lease = self
            .workspace
            .lease(Some(scope.revision), true)
            .map_err(|_| CHANGED)?;
        self.workspace
            .while_current(&lease, || {
                lease.client.preview_voice(&scope.session, selection)
            })
            .map_err(|_| CHANGED)?
    }

    fn start_live_voice(
        &self,
        scope: &crate::voice::Scope,
        prefs: &crate::voice_audio::Prefs,
    ) -> Result<Box<dyn crate::live_control::Listening>, String> {
        let (settings, grant) = {
            let state = lock(&self.snapshot);
            if crate::voice::Scope::current(&state).as_ref() != Some(scope) {
                return Err("The active Session changed. Start listening again.".into());
            }
            let settings = state
                .interaction
                .as_ref()
                .and_then(|view| view.report.as_ref())
                .ok_or("Live control has not reported its speech settings yet. Reopen Live control and try again.")?
                .speech_for(prefs)?;
            (
                settings,
                state
                    .interaction
                    .as_ref()
                    .and_then(interaction::View::engaged)
                    .cloned(),
            )
        };
        #[cfg(target_os = "macos")]
        let cloud = match prefs.live_selection() {
            Some(selection) if settings.output != crate::voice::SpeechOutput::Silent => {
                const CHANGED: &str =
                    "The active Session or connection changed. Start listening again.";
                let lease = self
                    .workspace
                    .lease(Some(scope.revision), true)
                    .map_err(|_| CHANGED)?;
                Some(
                    self.workspace
                        .while_current(&lease, || {
                            lease.client.live_cloud(&scope.session, &selection)
                        })
                        .map_err(|_| CHANGED)?
                        .ok_or("This connection cannot speak Live control summaries with a cloud voice. Turn off cloud summaries in Voice & audio, or connect to the local runtime.")?,
                )
            }
            _ => None,
        };
        #[cfg(not(target_os = "macos"))]
        let cloud: Option<ycoding_client::voice_device::LiveCloud> = None;
        let commands = lock(&self.commands).clone().ok_or("Desktop is closing.")?;
        let rate = if prefs.source == crate::voice_audio::Source::Device {
            prefs.speed.hundredths()
        } else {
            100
        };
        let control = Arc::new(LiveSessionControl {
            grant: Mutex::new(grant),
            scope: scope.clone(),
            snapshot: self.snapshot.clone(),
            commands,
            safety: self.safety.clone(),
        });
        let voice = match cloud {
            Some(cloud) => crate::voice::LiveVoice::start_with_cloud(settings, cloud, control)?,
            None => crate::voice::LiveVoice::start_at_rate(settings, rate, control)?,
        };
        Ok(Box::new(voice))
    }

    fn shutdown(&self) {
        lock(&self.commands).take();
        if let Some(meeting) = &self.meeting {
            meeting.shutdown();
        }
        if let Some(worker) = lock(&self.worker).take() {
            let outcome = worker.runtime.block_on(worker.controller);
            worker.runtime.shutdown();
            if !matches!(outcome, Ok(Ok(()))) {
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

struct LiveSessionControl {
    grant: Mutex<Option<interaction::Generation>>,
    scope: crate::voice::Scope,
    snapshot: Snapshot,
    commands: async_channel::Sender<Intent>,
    safety: Arc<crate::live_control::Safety>,
}

impl LiveSessionControl {
    fn target(
        &self,
        pick: impl FnOnce(&interaction::View) -> Option<&interaction::Generation>,
    ) -> Option<(interaction::Owner, interaction::Generation)> {
        let state = lock(&self.snapshot).clone();
        if crate::voice::Scope::current(&state).as_ref() != Some(&self.scope) {
            return None;
        }
        let view = state.interaction.as_ref()?;
        let current = pick(view)?;
        let mut grant = lock(&self.grant);
        if grant.get_or_insert_with(|| current.clone()) != current {
            return None;
        }
        Some((view.owner.clone(), current.clone()))
    }
}

impl crate::voice::LiveControl for LiveSessionControl {
    fn inhibit(&self) {
        if let Some((owner, generation)) = self.target(interaction::View::controlled) {
            self.safety.inhibit(&owner, &generation);
        }
    }

    fn stop_control(&self) {
        if let Some((owner, generation)) = self.target(interaction::View::engaged) {
            self.safety.stop(&owner, &generation);
            let _ = self.commands.try_send(Intent::Interaction(
                owner,
                interaction::Command::Stop(generation),
            ));
        }
    }
}

async fn serve_safety(
    workspace: Workspace,
    safety: Arc<crate::live_control::Safety>,
    woken: async_channel::Receiver<()>,
) {
    while woken.recv().await.is_ok() {
        for crate::live_control::Urgent { owner, command } in safety.take() {
            let (workspace, safety) = (workspace.clone(), safety.clone());
            crate::runtime::spawn(async move {
                match command {
                    interaction::Command::Stop(generation) => {
                        let output = interaction::execute(
                            &workspace,
                            &owner,
                            interaction::Call::Mutation(interaction::Command::Stop(
                                generation.clone(),
                            )),
                        )
                        .await;
                        safety.settle(
                            &generation,
                            match output {
                                interaction::Output::Mutation(result) => result,
                                _ => Err(crate::live_control::STOP_UNCONFIRMED),
                            },
                        );
                    }
                    interaction::Command::Inhibit(generation) => {
                        interaction::execute(
                            &workspace,
                            &owner,
                            interaction::Call::Inhibit(generation.clone()),
                        )
                        .await;
                        safety.inhibited(&generation);
                    }
                    _ => {}
                }
            })
            .detach();
        }
    }
}

fn release(
    flow: &mut interaction::Flow,
    safety: &crate::live_control::Safety,
) -> Option<interaction::Call> {
    loop {
        let call = flow.next()?;
        let latched = match &call {
            interaction::Call::Mutation(
                interaction::Command::Steer { generation, .. }
                | interaction::Command::Pause(generation)
                | interaction::Command::Resume(generation)
                | interaction::Command::StopAction(generation)
                | interaction::Command::Inhibit(generation),
            )
            | interaction::Call::Inhibit(generation) => safety.stopped(generation),
            _ => false,
        };
        if !latched {
            return Some(call);
        }
        flow.finish(
            call,
            interaction::Output::Mutation(Err(crate::live_control::STOPPING)),
        );
    }
}

fn lock<T>(value: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    value
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
const UPDATE_RECHECK: Duration = Duration::from_secs(4 * 60 * 60);
const BUNDLE_RECHECK: Duration = Duration::from_secs(60);

fn watch_bundle(jobs: &mut JoinSet<Job>, app: Option<PathBuf>, delay: Duration) {
    let Some(app) = app else {
        return;
    };
    jobs.spawn(async move {
        crate::runtime::sleep(delay).await;
        Job::BundleChecked(crate::updates::replaced_bundle(&app).await)
    });
}

fn begin_update_install(
    snapshot: &Snapshot,
    jobs: &mut JoinSet<Job>,
    lifecycle: &Arc<Lifecycle>,
    installed: PathBuf,
    release: ui::DesktopUpdate,
) {
    let mut restart_service = false;
    update(snapshot, |state| {
        restart_service = state.work_idle();
        state.desktop_update.installing = true;
        state.desktop_update.error = None;
    });
    let lifecycle = lifecycle.clone();
    jobs.spawn(async move {
        let result = match lifecycle.disconnect().await {
            Ok(()) => crate::updates::install(&installed, APP_VERSION, &release, restart_service)
                .await
                .map(|()| installed)
                .map_err(|error| error.to_string()),
            Err(_) => {
                Err("The backend could not be disconnected. The update was not installed.".into())
            }
        };
        Job::UpdateInstalled(result)
    });
}

fn update(snapshot: &Snapshot, update: impl FnOnce(&mut ui::State)) {
    update(snapshot.edit(&mut lock(snapshot)));
}

struct OutboxEntry {
    held: bool,
    draft: ui::Draft,
    progress: workspace::DraftProgress,
    in_flight: Option<u64>,
    admitted: bool,
    attempts: u32,
    retry_at: Option<Instant>,
}

struct DotOutboxEntry {
    thread_id: String,
    client_message_id: String,
    text: String,
    seen_at_enqueue: usize,
    in_flight: Option<u64>,
    admitted: bool,
    attempts: u32,
    retry_at: Option<Instant>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum PriorityControl {
    Delete,
    Execution,
    Autonomy,
}

fn priority_control(change: &ui::SessionManage) -> Option<PriorityControl> {
    match change {
        ui::SessionManage::Delete => Some(PriorityControl::Delete),
        ui::SessionManage::Sandbox | ui::SessionManage::SetExecution { .. } => {
            Some(PriorityControl::Execution)
        }
        ui::SessionManage::SetApproval(_) | ui::SessionManage::ApplyAutonomy { .. } => {
            Some(PriorityControl::Autonomy)
        }
        _ => None,
    }
}

struct ManagedOutcome {
    fork: Option<SessionItem>,
    policy: Option<companion::SessionPolicy>,
}

struct ManagedJobOutcome {
    fork: Option<String>,
    policy: Option<companion::SessionPolicy>,
}

#[derive(Default)]
struct View {
    meshes: Arc<crate::mesh_artifact::Hub>,
    scenario_epoch: Arc<std::sync::atomic::AtomicU64>,
    selected: Option<String>,
    dot_thread: Option<String>,
    dot_thread_request: u64,
    search: String,
    refresh: Option<AbortHandle>,
    active_reads: Reads,
    usage_force_refresh: bool,
    outbox: Vec<OutboxEntry>,
    dot_outbox: Vec<DotOutboxEntry>,
    model_request: u64,
    composer_request: u64,
    file_request: u64,
    system_request: u64,
    voice_integrations_request: u64,
    meeting_capabilities_request: u64,
    project_board_request: u64,
    project_source: Option<(url::Url, String)>,
    backend_settings_request: u64,
    remote_read: Option<(u64, u64)>,
    remote_epoch: u64,
    remote_write: Option<RemoteWrite>,
    attachment_request: u64,
    pending_input_request: u64,
    pending_stops: HashSet<(Revision, String)>,
    child_answer_attempt: u64,
    attachment_job: Option<AbortHandle>,
    image_request: u64,
    image_job: Option<AbortHandle>,
    artifact_request: u64,
    artifact_job: Option<AbortHandle>,
    artifact_save_request: u64,
    artifact_save_job: Option<AbortHandle>,
    managing: bool,
    priority_managing: HashSet<(Revision, String, PriorityControl)>,
    session_tool: Option<ActiveTool>,
    inspector: Option<ActiveInspector>,
    editor_watch: Option<AbortHandle>,
    editor_generation: u64,
    interaction: Option<interaction::Flow>,
    interaction_sequence: u64,
    companion_reads: [Option<(u64, AbortHandle)>; 8],
    accounting_due: [Option<Instant>; 3],
    accounting_attempts: [u32; 3],
    companion_sequence: u64,
    companion_activity_dirty: bool,
    live_overlay: Arc<Mutex<crate::live_overlay::TranscriptOverlay>>,
    live_sessions_revision: Option<Revision>,
    live_sessions: Vec<String>,
}

impl View {
    fn begin_stop(
        &mut self,
        current_revision: Option<u64>,
        revision: u64,
        session_id: &str,
    ) -> bool {
        current_revision == Some(revision)
            && self.selected.as_deref() == Some(session_id)
            && self.pending_stops.insert((revision, session_id.into()))
    }

    fn start_stop(
        &mut self,
        workspace: &Workspace,
        jobs: &mut JoinSet<Job>,
        revision: Revision,
        session_id: String,
    ) -> bool {
        if self.begin_stop(workspace.revision(), revision, &session_id) {
            let workspace = workspace.clone();
            jobs.spawn(async move {
                let outcome = workspace.stop_at_revision(revision, &session_id).await;
                Job::Stop {
                    revision,
                    session_id,
                    outcome,
                }
            });
            true
        } else {
            false
        }
    }

    fn finish_stop(
        &mut self,
        current_revision: Option<u64>,
        revision: u64,
        session_id: String,
    ) -> bool {
        let selected = self.selected.as_deref() == Some(session_id.as_str());
        self.pending_stops.remove(&(revision, session_id))
            && current_revision == Some(revision)
            && selected
    }
}

struct ActiveInspector {
    request: crate::inspector::Request,
    commands: async_channel::Sender<(u64, crate::inspector::Command)>,
}

struct ActiveTool {
    request: session_tools::Request,
    job: AbortHandle,
    cancellation: crate::client::Cancellation,
    closed: bool,
}

#[derive(Default, Clone, Copy)]
struct Reads {
    transcript: bool,
    rail: bool,
    chat: bool,
    cost: bool,
    page: bool,
    project_home: bool,
    directories: bool,
    transcript_history: bool,
}

impl Reads {
    const ALL: Self = Self {
        transcript: true,
        rail: true,
        chat: true,
        cost: true,
        page: true,
        project_home: true,
        directories: true,
        transcript_history: true,
    };

    fn union(&mut self, other: Self) {
        self.transcript |= other.transcript;
        self.rail |= other.rail;
        self.chat |= other.chat;
        self.cost |= other.cost;
        self.page |= other.page;
        self.project_home |= other.project_home;
        self.directories |= other.directories;
        self.transcript_history |= other.transcript_history;
    }
}

#[derive(Clone, Copy)]
struct RemoteWrite {
    revision: u64,
    token: u64,
    enabled: bool,
}

enum Job {
    Meeting(Box<crate::meeting::Reply>),
    VoiceIntegrations {
        token: u64,
        revision: u64,
        outcome: Result<AtRevision<(ui::ModelSource, Vec<Value>)>, WorkspaceError>,
    },
    MeetingCapabilities {
        token: u64,
        revision: u64,
        outcome: Result<crate::meeting::Capabilities, WorkspaceError>,
    },
    Companion(u64, companion::Request, companion::Output),
    Inspector(u64),
    Interaction(u64, interaction::Output),
    SessionTool {
        token: u64,
        outcome: Result<session_tools::Output, WorkspaceError>,
    },
    Attachment {
        token: u64,
        revision: u64,
        session_id: String,
        path: PathBuf,
        outcome: Result<crate::client::AttachmentAsset, WorkspaceError>,
    },
    Image {
        token: u64,
        revision: u64,
        key: (String, String, String),
        declared: (String, u64),
        outcome: Result<crate::client::AttachmentAsset, WorkspaceError>,
    },
    Refresh(u64, Option<String>),
    UsageClear(u64, Result<(), WorkspaceError>),
    MoreTeam {
        revision: u64,
        master_id: String,
        cursor: String,
        outcome: Result<ui::Team, WorkspaceError>,
    },
    TeamControlled {
        command: crate::team_control::Command,
        outcome: crate::team_control::Outcome,
    },
    MoreTranscript {
        revision: u64,
        generation: u64,
        session_id: String,
        cursor: String,
        outcome: Result<AtRevision<workspace::SessionData<workspace::Transcript>>, WorkspaceError>,
    },
    Stop {
        revision: u64,
        session_id: String,
        outcome: Result<(), WorkspaceError>,
    },
    Mutation {
        revision: u64,
        outcome: Result<(), WorkspaceError>,
    },
    Scenario {
        revision: u64,
        epoch: u64,
        session: String,
        outcome: Result<(), WorkspaceError>,
    },
    Mesh {
        revision: u64,
        session: String,
    },
    ChildAnswer(ui::ChildAnswerResult),
    ReviewAnswer(ui::ChildAnswerResult),
    PendingInput {
        token: u64,
        revision: u64,
        session_id: String,
        outcome: Result<(), WorkspaceError>,
    },
    DotThreadsLoaded {
        revision: u64,
        outcome: Result<AtRevision<Vec<crate::dot_thread::DotThreadSummary>>, WorkspaceError>,
    },
    DotThreadLoaded {
        token: u64,
        revision: u64,
        thread_id: String,
        read: Result<AtRevision<crate::dot_thread::DotThreadReadResult>, WorkspaceError>,
        requests: Result<AtRevision<Vec<ui::DotPendingRequest>>, WorkspaceError>,
    },
    DotThreadSent {
        revision: u64,
        thread_id: String,
        client_message_id: String,
        outcome: Result<AtRevision<crate::dot_thread::DotSendResult>, WorkspaceError>,
    },
    DotThreadInterrupted {
        token: u64,
        revision: u64,
        thread_id: String,
        outcome: Result<AtRevision<String>, WorkspaceError>,
    },
    DotThreadResponded {
        token: u64,
        revision: u64,
        thread_id: String,
        request_id: String,
        outcome: Result<AtRevision<crate::dot_thread::DotRespondOutcome>, WorkspaceError>,
    },
    Send {
        message_id: String,
        revision: u64,
        draft: ui::Draft,
        progress: Box<workspace::DraftProgress>,
        outcome: Result<workspace::AtRevision<String>, WorkspaceError>,
    },
    Models {
        token: u64,
        revision: u64,
        source: ui::ModelSource,
        outcome: Result<AtRevision<workspace::Models>, WorkspaceError>,
    },
    Composer {
        token: u64,
        revision: u64,
        outcome: Result<AtRevision<crate::slash::ComposerCatalog>, WorkspaceError>,
    },
    Files {
        token: u64,
        revision: u64,
        source: ui::ModelSource,
        query: String,
        outcome: Result<AtRevision<Vec<crate::slash::FileEntry>>, WorkspaceError>,
    },
    Managed {
        revision: u64,
        session_id: String,
        change: ui::SessionManage,
        outcome: Result<ManagedJobOutcome, WorkspaceError>,
    },
    Pinned {
        revision: u64,
        title: String,
        pinned: bool,
        outcome: Result<(), WorkspaceError>,
    },
    Reacted {
        revision: u64,
        message_id: String,
        outcome: Result<(), WorkspaceError>,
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
    Sibling {
        revision: u64,
        session_id: String,
        forward: bool,
        outcome: Result<AtRevision<Vec<String>>, WorkspaceError>,
    },
    Remote {
        token: u64,
        epoch: u64,
        revision: u64,
        source: ui::ModelSource,
        outcome: Result<Value, WorkspaceError>,
    },
    UpdateChecked(Result<ui::DesktopUpdate, crate::updates::Error>),
    UpdateDue,
    BundleChecked(Option<String>),
    UpdateInstalled(Result<PathBuf, String>),
    BackendSettingsRead {
        token: u64,
        revision: u64,
        outcome: Result<ui::AtRevision<ui::BackendSettings>, WorkspaceError>,
    },
    BackendSettingsChanged {
        token: u64,
        revision: u64,
        outcome:
            Result<Result<ui::AtRevision<ui::BackendSettings>, WorkspaceError>, WorkspaceError>,
    },
    ServiceChanged {
        token: u64,
        revision: u64,
        service: ui::Service,
        outcome: Result<ServiceResult, WorkspaceError>,
    },
    RemoteChanged(RemoteWrite, Result<Value, WorkspaceError>),
    System {
        token: u64,
        revision: u64,
        kind: SystemJobKind,
        outcome: Result<ui::SystemView, WorkspaceError>,
    },
    ProjectBoard {
        token: u64,
        target: ui::ProjectBoardTarget,
        outcome: Result<ui::ProjectBoard, WorkspaceError>,
    },
    Project {
        revision: u64,
        outcome: Result<(), WorkspaceError>,
    },
    ArtifactOpen {
        token: u64,
        revision: u64,
        session_id: String,
        outcome: Result<crate::artifact::LoadedTarget, crate::artifact::ArtifactError>,
    },
    ArtifactList {
        token: u64,
        revision: u64,
        session_id: String,
        subpath: String,
        kind_filter: String,
        query: String,
        append: bool,
        outcome: Result<crate::artifact::ListResult, crate::artifact::ArtifactError>,
    },
    ArtifactRead {
        token: u64,
        revision: u64,
        session_id: String,
        entry: crate::artifact::ArtifactEntry,
        outcome: Result<crate::artifact::FilePreview, crate::artifact::ArtifactError>,
    },
    ArtifactSave {
        token: u64,
        revision: u64,
        session_id: String,
        name: String,
        destination: PathBuf,
        outcome: Result<u64, crate::artifact::ArtifactError>,
    },
    EditorWatch,
    Connection,
}

impl View {
    fn cancel_image(&mut self) {
        if let Some(job) = self.image_job.take() {
            job.abort();
        }
        self.image_request = self.image_request.wrapping_add(1);
    }

    fn cancel_artifact(&mut self) {
        if let Some(job) = self.artifact_job.take() {
            job.abort();
        }
        self.artifact_request = self.artifact_request.wrapping_add(1);
    }

    fn cancel_artifact_save(&mut self) {
        if let Some(job) = self.artifact_save_job.take() {
            job.abort();
        }
        self.artifact_save_request = self.artifact_save_request.wrapping_add(1);
    }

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
    app_root: Option<PathBuf>,
    main: WindowInput,
    meeting: WindowInput,
) {
    let snapshot = main.snapshot.clone();
    let (notice_tx, notices) = async_channel::unbounded();
    let (meeting_tx, meeting_notices) = async_channel::unbounded();
    let meeting_wake = meeting.snapshot.wake.clone();
    let binding = workspace.clone();
    let lifecycle = Arc::new(Lifecycle::buffered(
        backend,
        factory,
        move |notice, permit| {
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
            let permit = permit.map(Arc::new);
            if !matches!(notice, Notice::Event { .. })
                || lock(&meeting_wake)
                    .as_ref()
                    .is_some_and(|wake| !wake.is_closed())
            {
                let _ = meeting_tx.try_send((notice.clone(), permit.clone()));
            }
            let _ = notice_tx.try_send((notice, permit));
        },
    ));
    let mut secondary = workspace.clone();
    secondary.meeting_window = true;
    let auxiliary = crate::runtime::spawn(Box::pin(window_loop(
        secondary,
        preferences_path.clone(),
        None,
        meeting,
        lifecycle.clone(),
        meeting_notices,
    )));
    Box::pin(window_loop(
        workspace.clone(),
        preferences_path,
        app_root,
        main,
        lifecycle.clone(),
        notices,
    ))
    .await;
    workspace.disconnect();
    if auxiliary.await.is_err() {
        update(&snapshot, |state| {
            state.notice = Some("The Meeting controller stopped unexpectedly.".into())
        });
    }
    if let Ok(lifecycle) = Arc::try_unwrap(lifecycle)
        && let Err(error) = lifecycle.shutdown().await
    {
        update(&snapshot, |state| state.notice = Some(error.to_string()));
    }
}

type WindowNotice = (Notice, Option<Arc<maitake_sync::semaphore::OwnedPermit>>);

async fn window_loop(
    workspace: Workspace,
    preferences_path: PathBuf,
    app_root: Option<PathBuf>,
    input: WindowInput,
    lifecycle: Arc<Lifecycle>,
    notices: async_channel::Receiver<WindowNotice>,
) {
    let WindowInput {
        snapshot,
        commands,
        safety,
    } = input;
    let mut visible = !workspace.meeting_window;
    #[cfg(all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    ))]
    let mut rollback_target = app_root.clone();
    let mut attempts = crate::meeting::Attempts::default();
    let mut jobs = JoinSet::new();
    // An installed, signed bundle looks for a newer release at launch and every
    // `UPDATE_RECHECK`, and applies it by itself once no Session has running or waiting work;
    // development and unsupported builds check only when asked.
    let automatic_updates =
        app_root.is_some() && crate::updates::supported() && !workspace.meeting_window;
    if automatic_updates {
        watch_bundle(&mut jobs, app_root.clone(), Duration::ZERO);
        let mut started = false;
        update(&snapshot, |state| started = state.desktop_update.start());
        if started {
            jobs.spawn(async { Job::UpdateChecked(crate::updates::check(APP_VERSION).await) });
        }
    }
    let mut view = View::default();
    let mut pending_reads = Reads::default();
    let mut read_id = 0u64;
    let mut cursor = None;
    let mut recent_models_path = None;
    let mut restoring = !workspace.meeting_window;
    let mut frame = std::pin::pin!(futures_util::future::Fuse::terminated());
    let mut frame_owner: Option<(u64, String)> = None;
    let mut preferences = if workspace.meeting_window {
        Preferences::default()
    } else {
        match Preferences::load(&preferences_path) {
            Ok(preferences) => {
                update(&snapshot, |state| {
                    state.settings = ui_settings(&preferences);
                    state.pinned_dot_threads = preferences.pinned_dot_threads.clone();
                    state.archived_dot_threads = preferences.archived_dot_threads.clone();
                });
                begin_connection(
                    &mut jobs,
                    (Some(preferences.selection()), lifecycle.clone()),
                )
                .await;
                preferences
            }
            Err(error) => {
                update(&snapshot, |state| {
                    state.preferences_error = Some(error.to_string())
                });
                Preferences::default()
            }
        }
    };
    loop {
        if automatic_updates {
            let release = {
                let state = lock(&snapshot);
                state.desktop_update.automatic(&state)
            };
            if let Some((release, installed)) = release.zip(app_root.clone()) {
                begin_update_install(&snapshot, &mut jobs, &lifecycle, installed, release);
            }
        }
        let retry_deadline = workspace.revision().and_then(|_| {
            next_outbox_retry(&view)
                .into_iter()
                .chain(view.accounting_due.iter().flatten().copied())
                .min()
        });
        enum LoopEvent {
            Intent(Box<Result<Intent, async_channel::RecvError>>),
            Notice(Result<WindowNotice, async_channel::RecvError>),
            Job(Box<Option<Result<Job, crate::runtime::TaskError>>>),
            Retry,
            StreamFrame,
        }
        let event = {
            let mut intent_fut = std::pin::pin!(commands.recv().fuse());
            let mut notice_fut = std::pin::pin!(notices.recv().fuse());
            let has_jobs = !jobs.is_empty();
            let mut job_fut = std::pin::pin!(
                async {
                    if has_jobs {
                        jobs.join_next().await
                    } else {
                        std::future::pending().await
                    }
                }
                .fuse()
            );
            let mut retry_fut = std::pin::pin!(
                async {
                    if let Some(deadline) = retry_deadline {
                        crate::runtime::sleep_until(deadline).await;
                    } else {
                        std::future::pending().await
                    }
                }
                .fuse()
            );
            futures_util::select_biased! {
                intent = intent_fut => LoopEvent::Intent(Box::new(intent)),
                _ = frame => LoopEvent::StreamFrame,
                notice = notice_fut => LoopEvent::Notice(notice),
                completion = job_fut => LoopEvent::Job(Box::new(completion)),
                _ = retry_fut => LoopEvent::Retry,
            }
        };
        match event {
            LoopEvent::Intent(intent) => {
                let Ok(intent) = *intent else {
                    break;
                };
                if workspace.meeting_window {
                    let state = lock(&snapshot);
                    if matches!(
                        intent,
                        Intent::Connect(_)
                            | Intent::RetryConnection
                            | Intent::Disconnect
                            | Intent::InstallDesktopUpdate(_)
                            | Intent::CheckForUpdates
                            | Intent::SelectSession { .. }
                            | Intent::OpenDotThread(_)
                            | Intent::OpenTeamChild { .. }
                            | Intent::TeamControl { .. }
                    ) || matches!(&intent, Intent::NewChat if !visible || !state.meeting.current(workspace.revision()) || !state.meeting.room.as_ref().is_some_and(crate::meeting::Room::terminal))
                        || matches!(&intent, Intent::Send(draft) if !visible || !meeting_draft_current(&state, workspace.revision(), draft))
                    {
                        drop(state);
                        update(&snapshot, |state| {
                            state.notice = Some("Use the main window for other Sessions and backend changes. Verify the Meeting connection before sending.".into())
                        });
                        continue;
                    }
                }
                if matches!(
                    &intent,
                    Intent::Connect(_) | Intent::RetryConnection | Intent::Disconnect
                ) {
                    let state = lock(&snapshot);
                    if state.desktop_update.installing || state.desktop_update.installed.is_some() {
                        continue;
                    }
                    restoring = false;
                }
                match intent {
                    Intent::MeetingWindow(open) => {
                        if !workspace.meeting_window {
                            continue;
                        }
                        visible = open;
                        if open {
                            pending_reads = Reads::ALL;
                        } else {
                            view.cancel_refresh(&mut pending_reads);
                            pending_reads = Reads::default();
                            update(&snapshot, |state| state.meeting.disconnected());
                        }
                    }
                    Intent::Meeting(request) => {
                        if workspace.meeting_window && visible {
                            start_meeting(
                                &workspace,
                                &snapshot,
                                &mut jobs,
                                &mut attempts,
                                *request,
                            );
                        }
                    }
                    Intent::LoadVoiceIntegrations(source) => {
                        let Some(revision) = workspace.revision() else {
                            update(&snapshot, |state| {
                                state.voice_integrations = ui::Read::Failed(
                                    "Connect to a runtime to list provider key profiles.".into(),
                                )
                            });
                            continue;
                        };
                        view.voice_integrations_request =
                            view.voice_integrations_request.wrapping_add(1);
                        let token = view.voice_integrations_request;
                        update(&snapshot, |state| {
                            state.voice_integrations = ui::Read::Loading
                        });
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            Job::VoiceIntegrations {
                                token,
                                revision,
                                outcome: read_voice_integrations(&workspace, source).await,
                            }
                        });
                    }
                    Intent::LoadMeetingCapabilities(directory) => {
                        let Some(revision) = workspace.revision() else {
                            update(&snapshot, |state| {
                                state.meeting.capabilities = None;
                                state.meeting.capabilities_revision = None;
                            });
                            continue;
                        };
                        view.meeting_capabilities_request =
                            view.meeting_capabilities_request.wrapping_add(1);
                        let token = view.meeting_capabilities_request;
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            Job::MeetingCapabilities {
                                token,
                                revision,
                                outcome: crate::meeting::load_capabilities(
                                    &workspace,
                                    directory.as_deref(),
                                )
                                .await,
                            }
                        });
                    }
                    Intent::ReadCompanion(request) => {
                        start_companion(&workspace, &snapshot, &mut view, &mut jobs, request);
                    }
                    Intent::CloseCompanion(owner) => {
                        if lock(&snapshot)
                            .companion
                            .as_ref()
                            .is_some_and(|data| data.owner == owner)
                        {
                            close_companion(&snapshot, &mut view);
                        }
                    }
                    Intent::Interaction(owner, command) => {
                        if workspace.revision() == Some(owner.revision)
                            && interaction::Owner::current(&lock(&snapshot)).as_ref()
                                == Some(&owner)
                            && let Some(flow) = &mut view.interaction
                            && flow.view.owner == owner
                        {
                            flow.command(command);
                        }
                    }
                    Intent::Inspect(request) => {
                        if !request.current(&lock(&snapshot))
                            || workspace.revision() != request.revision
                        {
                            continue;
                        }
                        if let Some(active) = view.inspector.take() {
                            active.request.cancel.cancel();
                        }
                        let token = request.token;
                        let (commands, receiver) = async_channel::bounded(16);
                        update(&snapshot, |state| {
                            state.inspector = Some((token, crate::inspector::Content::Pending))
                        });
                        let (workspace, snapshot, task) =
                            (workspace.clone(), snapshot.clone(), request.clone());
                        jobs.spawn(async move {
                            crate::inspector::run(&workspace, &task, receiver, |content| {
                                let mut state = lock(&snapshot);
                                if task.current(&state)
                                    && state.inspector.as_ref().is_some_and(|(id, prior)| {
                                        *id == token && *prior != content
                                    })
                                {
                                    snapshot.edit(&mut state).inspector = Some((token, content));
                                }
                            })
                            .await;
                            Job::Inspector(token)
                        });
                        view.inspector = Some(ActiveInspector { request, commands });
                    }
                    Intent::TerminalCommand(token, epoch, command) => {
                        if let Some(active) = &view.inspector
                            && active.request.token == token
                            && workspace.revision() == active.request.revision
                            && active.request.current(&lock(&snapshot))
                            && active.commands.try_send((epoch, command)).is_err()
                        {
                            update(&snapshot, |state| {
                                state.notice = Some("Terminal input was not accepted. Check the inspector before typing again.".into())
                            });
                        }
                    }
                    Intent::WatchEditor(owner) => {
                        let owner = owner.filter(|owner| {
                            owner.matches(&lock(&snapshot))
                                && workspace.revision() == Some(owner.revision)
                        });
                        if lock(&snapshot)
                            .editor_context
                            .as_ref()
                            .map(|report| &report.owner)
                            == owner.as_ref()
                        {
                            continue;
                        }
                        if let Some(previous) = view.editor_watch.take() {
                            previous.abort();
                        }
                        view.editor_generation = view.editor_generation.wrapping_add(1);
                        let generation = view.editor_generation;
                        update(&snapshot, |state| {
                            state.editor_context = owner
                                .clone()
                                .map(|owner| crate::editor_context::Report::new(owner, generation))
                        });
                        if let Some(owner) = owner {
                            let state = snapshot.clone();
                            let backend = workspace.clone();
                            let job = jobs.spawn(async move {
                                let publish_selection = |content| {
                                    if let crate::inspector::Content::Editor { status, selection } = content {
                                        publish(&backend, &state, owner.revision, |state| {
                                            if owner.matches(state)
                                                && let Some(report) = &mut state.editor_context
                                                && report.generation == generation
                                            {
                                                report.update(status, selection);
                                            }
                                        });
                                    }
                                };
                                if crate::inspector::editor(&owner.directory, &publish_selection).await.is_err() {
                                    publish_selection(crate::inspector::Content::Editor { status: "IDE context could not be read. The draft remains available.", selection: None });
                                }
                                Job::EditorWatch
                            });
                            view.editor_watch = Some(job);
                        }
                    }
                    Intent::ToggleEditor(owner) => {
                        update(&snapshot, |state| {
                            if owner.matches(state)
                                && let Some(report) = &mut state.editor_context
                                && report.owner == owner
                            {
                                report.toggle();
                            }
                        });
                    }
                    Intent::SessionTool(request) => {
                        let token = request.token;
                        let allowed = {
                            let state = lock(&snapshot);
                            request.current(&state)
                                && workspace.revision() == Some(request.revision)
                                && match &request.owner {
                                    session_tools::Owner::Session(owner) => {
                                        view.selected.as_ref() == Some(&owner.id)
                                    }
                                    session_tools::Owner::NewChat(_) => view.selected.is_none(),
                                }
                                && (!request.action.durable()
                                    || !view.outbox.iter().any(|entry| entry.in_flight.is_some())
                                        && !view.managing
                                        && !state.chat.pending_input_busy)
                        };
                        if !allowed || view.session_tool.is_some() {
                            let outcome = Err(WorkspaceError::NotSent(
                                "The Session changed or another action is pending. Refresh before trying again.",
                            ));
                            update(&snapshot, |state| {
                                state.session_tool =
                                    Some(session_tools::Progress::Settled { token, outcome })
                            });
                            continue;
                        }
                        update(&snapshot, |state| {
                            state.session_tool = Some(session_tools::Progress::Working(token))
                        });
                        let workspace = workspace.clone();
                        let task_request = request.clone();
                        let cancellation = crate::client::Cancellation::default();
                        let task_cancel = cancellation.clone();
                        let job = jobs.spawn(async move {
                            let outcome = workspace.session_tool(&task_request, &task_cancel).await;
                            Job::SessionTool { token, outcome }
                        });
                        view.session_tool = Some(ActiveTool {
                            request,
                            job,
                            cancellation,
                            closed: false,
                        });
                    }
                    Intent::CloseSessionTool(token) => {
                        if let Some(tool) = view
                            .session_tool
                            .as_mut()
                            .filter(|tool| tool.request.token == token)
                        {
                            tool.closed = true;
                            tool.cancellation.cancel();
                            if !tool.request.action.durable() {
                                tool.job.abort();
                                view.session_tool = None;
                            }
                        }
                        update(&snapshot, |state| {
                            if matches!(&state.session_tool, Some(session_tools::Progress::Working(id) | session_tools::Progress::Settled { token: id, .. }) if *id == token)
                            {
                                state.session_tool = None;
                            }
                        });
                    }
                    Intent::ExportAttachment {
                        revision,
                        session_id,
                        message_id,
                        digest,
                        path,
                    } => {
                        let valid = workspace.revision() == Some(revision)
                            && view.selected.as_deref() == Some(session_id.as_str())
                            && std::path::Path::new(&path).is_absolute()
                            && matches!(&lock(&snapshot).chat.transcript, ui::Read::Ready(messages) if messages.revision == revision && messages.value.iter().any(|message| message.id == message_id && message.from_user && message.parts.iter().any(|part| matches!(part, ui::MessagePart::Attachment { digest: value, .. } if value == &digest))));
                        if !valid {
                            continue;
                        }
                        if let Some(job) = view.attachment_job.take() {
                            job.abort();
                        }
                        view.attachment_request = view.attachment_request.wrapping_add(1);
                        let token = view.attachment_request;
                        update(&snapshot, |state| {
                            state.notice = Some("Saving attachment…".into());
                            state.attachment = Some(ui::AttachmentExport {
                                message_id,
                                digest: digest.clone(),
                                pending: true,
                                notice: "Saving attachment…".into(),
                            });
                        });
                        let workspace = workspace.clone();
                        view.attachment_job = Some(jobs.spawn(async move {
                            let outcome = workspace
                                .attachment_at_revision(revision, &session_id, &digest)
                                .await;
                            Job::Attachment {
                                token,
                                revision,
                                session_id,
                                path: PathBuf::from(path),
                                outcome,
                            }
                        }));
                    }
                    Intent::PreviewImage {
                        revision,
                        session_id,
                        message_id,
                        digest,
                    } => {
                        if workspace.revision() != Some(revision)
                            || view.selected.as_ref() != Some(&session_id)
                            || view.image_job.is_some()
                        {
                            continue;
                        }
                        let declared = {
                            let mut state = lock(&snapshot);
                            let chat = &state.chat;
                            if chat.selected_session.as_ref() != Some(&session_id)
                                || chat
                                    .image_preview(revision, &message_id, &digest)
                                    .is_some_and(|preview| {
                                        !matches!(preview.status, ui::ImageStatus::Failed(_))
                                    })
                            {
                                continue;
                            }
                            let chat = &mut snapshot.edit(&mut state).chat;
                            let ui::Read::Ready(messages) = &chat.transcript else {
                                continue;
                            };
                            if messages.revision != revision {
                                continue;
                            }
                            let targets = ui::image_targets(&messages.value);
                            let Some(target) = targets.iter().find(|target| {
                                target.message == message_id && target.digest == digest
                            }) else {
                                continue;
                            };
                            chat.image_previews.retain(|preview| {
                                preview.revision == revision
                                    && preview.session_id == session_id
                                    && (preview.message_id != message_id
                                        || preview.digest != digest)
                                    && targets.iter().any(|target| {
                                        target.message == preview.message_id
                                            && target.digest == preview.digest
                                    })
                            });
                            chat.image_previews.push(ui::ImagePreview {
                                revision,
                                session_id: session_id.clone(),
                                message_id: message_id.clone(),
                                digest: digest.clone(),
                                status: ui::ImageStatus::Loading,
                            });
                            (target.mime.to_owned(), target.bytes)
                        };
                        view.image_request = view.image_request.wrapping_add(1);
                        let token = view.image_request;
                        let workspace = workspace.clone();
                        view.image_job = Some(jobs.spawn(async move {
                            let outcome = workspace
                                .attachment_at_revision(revision, &session_id, &digest)
                                .await;
                            Job::Image {
                                token,
                                revision,
                                key: (session_id, message_id, digest),
                                declared,
                                outcome,
                            }
                        }));
                    }
                    Intent::Artifact(command) => {
                        handle_artifact_command(
                            &workspace, &snapshot, &mut view, &mut jobs, command,
                        );
                    }
                    Intent::CancelAttachment => {
                        if let Some(job) = view.attachment_job.take() {
                            job.abort();
                        }
                        view.attachment_request = view.attachment_request.wrapping_add(1);
                        update(&snapshot, |state| {
                            state.attachment = None;
                            state.notice = Some("Attachment save cancelled.".into());
                        });
                    }
                    Intent::Connect(selection) => {
                        let native = match native_selection(selection) {
                            Ok(selection) => selection,
                            Err(error) => {
                                update(&snapshot, |state| state.notice = Some(error.to_string()));
                                continue;
                            }
                        };
                        match Preferences::save(&preferences_path, &native) {
                            Ok(value) => {
                                preferences = value;
                                update(&snapshot, |state| state.preferences_error = None);
                            }
                            Err(error) => {
                                preferences.mode = Some(native.mode());
                                if let connection::Selection::Shared(origin) = &native {
                                    preferences.shared_endpoint = origin.clone();
                                }
                                update(&snapshot, |state| {
                                    state.preferences_error = Some(error.to_string())
                                });
                            }
                        }
                        update(&snapshot, |state| {
                            state.settings = ui_settings(&preferences)
                        });
                        workspace.disconnect();
                        begin_connection(&mut jobs, (Some(native), lifecycle.clone())).await;
                    }
                    Intent::RetryConnection => {
                        workspace.disconnect();
                        begin_connection(
                            &mut jobs,
                            (Some(preferences.selection()), lifecycle.clone()),
                        )
                        .await;
                    }
                    Intent::Disconnect => {
                        workspace.disconnect();
                        begin_connection(&mut jobs, (None, lifecycle.clone())).await;
                    }
                    Intent::Show(page) => {
                        view.cancel_refresh(&mut pending_reads);
                        update(&snapshot, |state| {
                            if state.page == ui::Page::Projects || page == ui::Page::Projects {
                                state.project_home.invalidate();
                            }
                            state.page = page;
                            state.project_panel = false;
                            state.project_board = None;
                            state.workspace = ui::Read::Unavailable;
                            state.usage_clear_confirm = None;
                        });
                        pending_reads.page = true;
                        pending_reads.cost |= page == ui::Page::Chat;
                        pending_reads.transcript_history |= page == ui::Page::Chat;
                        pending_reads.rail |=
                            matches!(page, ui::Page::Sessions | ui::Page::DotThreads);
                    }
                    Intent::Usage(control) => {
                        use crate::usage::Control;
                        match &control {
                            Control::AskClear(target) | Control::ConfirmClear(target) => {
                                let Some(revision) = workspace.revision() else {
                                    continue;
                                };
                                let mut admitted = None;
                                update(&snapshot, |state| {
                                    admitted = usage_clear_admission(
                                        state,
                                        revision,
                                        target,
                                        matches!(control, Control::ConfirmClear(_)),
                                    );
                                });
                                if let Some(clear) = admitted {
                                    let work = workspace.clone();
                                    let session = view.selected.clone();
                                    jobs.spawn(async move {
                                        Job::UsageClear(
                                            revision,
                                            crate::usage::clear_guidance(
                                                &work,
                                                revision,
                                                session.as_deref(),
                                                &clear,
                                            )
                                            .await,
                                        )
                                    });
                                }
                                continue;
                            }
                            Control::CancelClear => {
                                update(&snapshot, |state| state.usage_clear_confirm = None);
                                continue;
                            }
                            _ => {}
                        }
                        let active = {
                            let state = lock(&snapshot);
                            state.page == ui::Page::Usage
                                && match &control {
                                    crate::usage::Control::SelectIncident(target) => {
                                        matches!(&state.usage, ui::Read::Ready(report)
                                        if state.connection.revision() == Some(report.revision)
                                            && report.value.rows.iter().any(|row| row.incident.as_ref() == Some(target)))
                                    }
                                    crate::usage::Control::ReadAccounting(target) => {
                                        matches!(&state.usage, ui::Read::Ready(report)
                                        if state.connection.revision() == Some(report.revision)
                                            && report.value.rows.iter().any(|row| row.accounting.as_ref() == Some(target)))
                                    }
                                    _ => true,
                                }
                        };
                        if !active {
                            continue;
                        }
                        let force = control == crate::usage::Control::Refresh;
                        let mut changed = false;
                        update(&snapshot, |state| {
                            let next = match &state.usage {
                                ui::Read::Ready(report) => report.value.next,
                                _ => None,
                            };
                            let previous = state.usage_query.clone();
                            state.usage_error = state
                                .usage_query
                                .change(control, next)
                                .err()
                                .map(str::to_owned);
                            changed = state.usage_query != previous;
                            if changed || force {
                                state.usage_clear_confirm = None;
                            }
                            if changed {
                                state.usage = ui::Read::Unavailable;
                            }
                        });
                        if force || changed {
                            view.cancel_refresh(&mut pending_reads);
                            view.usage_force_refresh = force;
                            pending_reads.page = true;
                        }
                    }
                    Intent::FindSessions(search) => {
                        view.cancel_refresh(&mut pending_reads);
                        view.search = search;
                        cursor = None;
                        pending_reads.rail = true;
                    }
                    Intent::MoreSessions {
                        revision,
                        cursor: next,
                    } => {
                        let visible = lock(&snapshot);
                        let allowed = matches!(&visible.sessions, ui::Read::Ready(page) if page.revision == revision && page.value.next.as_deref() == Some(next.as_str()));
                        drop(visible);
                        if workspace.revision() != Some(revision) || !allowed {
                            continue;
                        }
                        cursor = Some((revision, next));
                        pending_reads.rail = true;
                    }
                    Intent::MoreTranscript {
                        revision,
                        session_id,
                        cursor,
                    } => {
                        if workspace.revision() != Some(revision) {
                            continue;
                        }
                        let mut state = lock(&snapshot);
                        let Some(generation) = claim_transcript_page(
                            snapshot.edit(&mut state),
                            revision,
                            &session_id,
                            &cursor,
                        ) else {
                            continue;
                        };
                        drop(state);
                        if view.active_reads.transcript || view.active_reads.chat {
                            view.cancel_refresh(&mut pending_reads);
                        }
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            let outcome =
                                workspace.transcript_page(&session_id, Some(&cursor)).await;
                            Job::MoreTranscript {
                                revision,
                                generation,
                                session_id,
                                cursor,
                                outcome,
                            }
                        });
                    }
                    Intent::MoreTeam {
                        revision,
                        master_id,
                        cursor,
                    } => {
                        if workspace.revision() != Some(revision) {
                            continue;
                        }
                        let mut state = lock(&snapshot);
                        let allowed =
                            crate::team::current(&state).is_some_and(|(team, current)| {
                                current == revision
                                    && team.session_id == master_id
                                    && team.next.as_deref() == Some(&cursor)
                                    && team.paging != ui::Read::Loading
                            });
                        if !allowed {
                            continue;
                        }
                        if let ui::Read::Ready(team) = &mut snapshot.edit(&mut state).team {
                            team.value.paging = ui::Read::Loading;
                        }
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            let outcome =
                                read_team(&workspace, revision, &master_id, Some(&cursor)).await;
                            Job::MoreTeam {
                                revision,
                                master_id,
                                cursor,
                                outcome,
                            }
                        });
                    }
                    Intent::TeamControl {
                        revision,
                        master_id,
                        target,
                    } => {
                        if workspace.revision() != Some(revision) {
                            continue;
                        }
                        let mut requested = None;
                        update(&snapshot, |state| {
                            if state.page != ui::Page::Team {
                                return;
                            }
                            if let Some(team) = crate::view::visible(&state.team, Some(revision))
                                .filter(|team| team.session_id == master_id)
                            {
                                requested = state.team_controls.request(team, revision, target);
                            }
                        });
                        let Some(command) = requested else {
                            continue;
                        };
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            let (revision, master_id, change) = match &command {
                                crate::team_control::Command::CancelSubagent {
                                    revision,
                                    master_id,
                                    child_id,
                                    ..
                                } => (
                                    *revision,
                                    master_id.clone(),
                                    SessionChange::CancelSubagent(child_id.clone()),
                                ),
                                crate::team_control::Command::KillShell {
                                    revision,
                                    master_id,
                                    shell_id,
                                    directory,
                                    ..
                                } => (
                                    *revision,
                                    master_id.clone(),
                                    SessionChange::KillShell {
                                        shell: shell_id.clone(),
                                        directory: directory.clone(),
                                        workspace: None,
                                    },
                                ),
                            };
                            let result =
                                workspace.manage_session(revision, &master_id, change).await;
                            let outcome = crate::team_control::Outcome::from_result(
                                result.as_ref().map(|_| ()),
                            );
                            Job::TeamControlled { command, outcome }
                        });
                    }
                    Intent::OpenTeamChild {
                        revision,
                        master_id,
                        child_id,
                    } => {
                        let state = lock(&snapshot);
                        let allowed =
                            crate::team::current(&state).is_some_and(|(team, current)| {
                                current == revision
                                    && team.session_id == master_id
                                    && team
                                        .children
                                        .iter()
                                        .any(|child| child.session_id == child_id)
                            });
                        drop(state);
                        if workspace.revision() == Some(revision) && allowed {
                            open_session(&mut view, &snapshot, &mut pending_reads, child_id);
                        }
                    }
                    Intent::SelectSession {
                        revision,
                        session_id,
                    } => {
                        if workspace.revision() != Some(revision)
                            || workspace::validate_session(&session_id).is_err()
                        {
                            continue;
                        }
                        open_session(&mut view, &snapshot, &mut pending_reads, session_id);
                    }
                    Intent::OpenProjectConversation(target) => {
                        if workspace.revision() != Some(target.revision)
                            || !target.matches(&lock(&snapshot))
                        {
                            continue;
                        }
                        let session = target.master_session_id;
                        if view.selected.as_deref() == Some(&session)
                            && lock(&snapshot).chat.selected_session.as_deref() == Some(&session)
                        {
                            view.cancel_refresh(&mut pending_reads);
                            view.dot_thread = None;
                            update(&snapshot, |state| {
                                state.page = ui::Page::Chat;
                                state.dot_thread = None;
                                state.project_panel = false;
                                state.project_home.conversation = Some(target.group_id);
                                state.project_home.invalidate();
                            });
                            pending_reads.chat = true;
                            pending_reads.transcript_history = true;
                        } else {
                            open_session_with_project(
                                &mut view,
                                &snapshot,
                                &mut pending_reads,
                                session,
                                Some(target.group_id),
                            );
                        }
                    }
                    Intent::OpenSibling {
                        revision,
                        session_id,
                        parent_id,
                        forward,
                    } => {
                        if workspace.revision() != Some(revision)
                            || view.selected.as_deref() != Some(session_id.as_str())
                        {
                            continue;
                        }
                        let parent = parent_id.unwrap_or_else(|| session_id.clone());
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            Job::Sibling {
                                revision,
                                session_id,
                                forward,
                                outcome: workspace.subagent_ids(&parent).await,
                            }
                        });
                    }
                    Intent::CheckForUpdates => {
                        let switching = lock(&snapshot).page != ui::Page::Settings;
                        if switching {
                            view.cancel_refresh(&mut pending_reads);
                        }
                        let mut started = false;
                        update(&snapshot, |state| {
                            state.page = ui::Page::Settings;
                            started = state.desktop_update.start();
                        });
                        if started {
                            jobs.spawn(async {
                                Job::UpdateChecked(crate::updates::check(APP_VERSION).await)
                            });
                        }
                    }
                    Intent::InstallDesktopUpdate(version) => {
                        let state = lock(&snapshot);
                        let updates = &state.desktop_update;
                        if state.page != ui::Page::Settings
                            || updates.checking
                            || updates.installing
                            || updates.installed.is_some()
                            || updates.install_blocker(&state.connection.phase).is_some()
                        {
                            continue;
                        }
                        let Some(release) = updates
                            .latest
                            .as_ref()
                            .filter(|release| release.available && release.version == version)
                            .cloned()
                        else {
                            continue;
                        };
                        let Some(installed) = app_root.clone() else {
                            continue;
                        };
                        drop(state);
                        begin_update_install(&snapshot, &mut jobs, &lifecycle, installed, release);
                    }
                    Intent::ReadBackendSettings { revision, source } => {
                        if workspace.revision() != Some(revision) {
                            continue;
                        }
                        let state = lock(&snapshot);
                        if state.page != ui::Page::Settings || state.backend_settings_busy {
                            continue;
                        }
                        drop(state);
                        view.backend_settings_request =
                            view.backend_settings_request.wrapping_add(1);
                        let token = view.backend_settings_request;
                        update(&snapshot, |state| {
                            state.backend_settings = ui::Read::Loading;
                            state.backend_settings_notice = None;
                        });
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            Job::BackendSettingsRead {
                                token,
                                revision,
                                outcome: crate::settings::backend(&workspace, revision, source)
                                    .await,
                            }
                        });
                    }
                    Intent::ChangeBackendSettings {
                        revision,
                        source,
                        change,
                    } => {
                        if workspace.revision() != Some(revision) {
                            continue;
                        }
                        let state = lock(&snapshot);
                        if state.page != ui::Page::Settings
                            || state.backend_settings_busy
                            || state.backend_settings_review
                            || !crate::view::visible(&state.backend_settings, Some(revision))
                                .is_some_and(|settings| {
                                    settings.source == source
                                        && crate::settings::allows_backend_change(settings, &change)
                                })
                        {
                            continue;
                        }
                        drop(state);
                        view.backend_settings_request =
                            view.backend_settings_request.wrapping_add(1);
                        let token = view.backend_settings_request;
                        update(&snapshot, |state| {
                            state.backend_settings_busy = true;
                            state.backend_settings_notice = None;
                        });
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            let outcome = match crate::settings::apply_backend_change(
                                &workspace, revision, &source, change,
                            )
                            .await
                            {
                                Ok(()) => {
                                    Ok(crate::settings::backend(&workspace, revision, source).await)
                                }
                                Err(error) => Err(error),
                            };
                            Job::BackendSettingsChanged {
                                token,
                                revision,
                                outcome,
                            }
                        });
                    }
                    Intent::ReadSystem { revision, source } => {
                        if workspace.revision() != Some(revision)
                            || lock(&snapshot).system_busy
                            || view.remote_write.is_some()
                        {
                            continue;
                        }
                        view.system_request = view.system_request.wrapping_add(1);
                        let token = view.system_request;
                        update(&snapshot, begin_system_read);
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            let outcome = workspace
                                .system_snapshot(native_source(source.clone()))
                                .await
                                .map(|result| system_view(source, result.value, None));
                            Job::System {
                                token,
                                revision,
                                kind: SystemJobKind::Read,
                                outcome,
                            }
                        });
                    }
                    Intent::ChangeService {
                        revision,
                        source,
                        change,
                    } => {
                        if workspace.revision() != Some(revision) || view.remote_write.is_some() {
                            continue;
                        }
                        let state = lock(&snapshot);
                        let Some(system) = crate::view::visible(&state.system, Some(revision))
                        else {
                            continue;
                        };
                        if state.system_busy
                            || state.service_review_required
                            || system.source != source
                            || !crate::management::service_allows(
                                system,
                                state.service_attempt.as_ref(),
                                &change,
                            )
                        {
                            continue;
                        }
                        if matches!(change, ui::ServiceChange::DismissAttempt(_)) {
                            drop(state);
                            update(&snapshot, |state| state.service_attempt = None);
                            continue;
                        }
                        let active = state.service_attempt.clone();
                        drop(state);
                        view.system_request = view.system_request.wrapping_add(1);
                        let token = view.system_request;
                        update(&snapshot, |state| {
                            state.system_busy = true;
                            state.service_notice = None;
                        });
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            let service = change.service();
                            let outcome =
                                change_service(&workspace, revision, source, change, active).await;
                            Job::ServiceChanged {
                                token,
                                revision,
                                service,
                                outcome,
                            }
                        });
                    }
                    Intent::ReadService {
                        revision,
                        source,
                        service,
                        refresh,
                    } => {
                        if workspace.revision() != Some(revision)
                            || lock(&snapshot).system_busy
                            || view.remote_write.is_some()
                        {
                            continue;
                        }
                        view.system_request = view.system_request.wrapping_add(1);
                        let token = view.system_request;
                        update(&snapshot, |state| {
                            begin_service_read(
                                &mut view, state, revision, &source, service, refresh,
                            );
                        });
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            let outcome = read_service(&workspace, revision, source, service).await;
                            Job::System {
                                token,
                                revision,
                                kind: SystemJobKind::Read,
                                outcome,
                            }
                        });
                    }
                    Intent::RefreshRemote {
                        revision,
                        source,
                        discard_pairing,
                    } => {
                        if workspace.revision() != Some(revision) || view.remote_write.is_some() {
                            continue;
                        }
                        let state = lock(&snapshot);
                        if state.system_busy {
                            continue;
                        }
                        let current = crate::view::visible(&state.system, Some(revision))
                            .is_some_and(|system| system.source == source);
                        drop(state);
                        if discard_pairing && current {
                            update(&snapshot, |state| {
                                discard_pairing_receipt(state, revision, &source)
                            });
                        }
                        if view.remote_read.is_some() {
                            continue;
                        }
                        if !current {
                            view.system_request = view.system_request.wrapping_add(1);
                            update(&snapshot, |state| state.system = ui::Read::Loading);
                        }
                        let token = view.system_request;
                        let epoch = view.remote_epoch;
                        view.remote_read = Some((token, epoch));
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            let outcome = workspace.remote_status(revision).await;
                            Job::Remote {
                                token,
                                epoch,
                                revision,
                                source,
                                outcome,
                            }
                        });
                    }
                    Intent::ManageSystem {
                        revision,
                        source,
                        change,
                    } => {
                        if let ui::SystemChange::RemoteSet(enabled) = change {
                            request_remote_change(
                                &workspace, &mut view, &snapshot, &mut jobs, revision, &source,
                                enabled,
                            );
                            continue;
                        }
                        if lock(&snapshot).system_busy
                            || view.remote_write.is_some()
                            || workspace.revision() != Some(revision)
                        {
                            continue;
                        }
                        if matches!(change, ui::SystemChange::BrowserStart)
                            && !matches!(&source, ui::ModelSource::Session(id) if view.selected.as_ref() == Some(id))
                        {
                            continue;
                        }
                        if let ui::SystemChange::DotsAccess(access) = &change
                            && !crate::view::visible(&lock(&snapshot).system, Some(revision))
                                .filter(|system| system.source == source)
                                .is_some_and(|system| {
                                    crate::management::dots_access_actions(system).contains(access)
                                })
                        {
                            continue;
                        }
                        if matches!(change, ui::SystemChange::DotsComputer(_))
                            && !crate::view::visible(&lock(&snapshot).system, Some(revision))
                                .filter(|system| system.source == source)
                                .is_some_and(|system| {
                                    crate::management::dots_computer_allows(system, &change)
                                })
                        {
                            continue;
                        }
                        if let ui::SystemChange::IsolatedBrowserControl(control) = change {
                            let state = lock(&snapshot);
                            if !matches!(&source, ui::ModelSource::Session(id)
                                if view.selected.as_ref() == Some(id))
                                || !crate::view::visible(&state.system, Some(revision))
                                    .filter(|system| system.source == source)
                                    .is_some_and(|system| {
                                        crate::management::isolated_browser_allows(system, control)
                                    })
                            {
                                continue;
                            }
                        }
                        view.system_request = view.system_request.wrapping_add(1);
                        let token = view.system_request;
                        update(&snapshot, |state| state.system_busy = true);
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            let native = match change {
                                ui::SystemChange::BrowserStart => SystemChange::BrowserStart,
                                ui::SystemChange::BrowserForget => SystemChange::BrowserForget,
                                ui::SystemChange::IsolatedBrowserStart { url } => {
                                    SystemChange::IsolatedBrowserStart { url }
                                }
                                ui::SystemChange::IsolatedBrowserStop => {
                                    SystemChange::IsolatedBrowserStop
                                }
                                ui::SystemChange::IsolatedBrowserControl(control) => {
                                    SystemChange::IsolatedBrowserControl(control)
                                }
                                ui::SystemChange::DotsAccess(change) => {
                                    SystemChange::DotsAccess(change)
                                }
                                ui::SystemChange::DotsComputer(receipt) => {
                                    SystemChange::DotsComputer(receipt)
                                }
                                ui::SystemChange::RemoteSet(enabled) => {
                                    SystemChange::RemoteSet(enabled)
                                }
                            };
                            let kind = if matches!(
                                &native,
                                SystemChange::DotsComputer(_) | SystemChange::DotsAccess(_)
                            ) {
                                SystemJobKind::Dots
                            } else {
                                SystemJobKind::Change
                            };
                            let outcome = workspace
                                .manage_system(revision, native_source(source.clone()), native)
                                .await
                                .map(|result| {
                                    system_view(source, result.value.snapshot, result.value.pairing)
                                });
                            Job::System {
                                token,
                                revision,
                                kind,
                                outcome,
                            }
                        });
                    }
                    Intent::ProjectPanel(open) => {
                        update(&snapshot, |state| {
                            if state.page == ui::Page::Chat {
                                state.project_panel = open;
                                pending_reads.page |= open;
                            }
                        });
                    }
                    Intent::SelectProject(group_id) => {
                        update(&snapshot, |state| {
                            let refresh_catalog = state.page != ui::Page::Projects
                                || state.project_home.catalog_error.is_some()
                                || view.active_reads.page;
                            if crate::project_home::Home::select(state, group_id) {
                                pending_reads.page |= refresh_catalog;
                                pending_reads.project_home = true;
                            }
                        });
                    }
                    Intent::RefreshProjectHome => {
                        update(&snapshot, |state| {
                            if state.page == ui::Page::Projects {
                                state.project_home.invalidate();
                                pending_reads.page = true;
                            }
                        });
                    }
                    Intent::ToggleProjectBoard(ref target)
                    | Intent::RetryProjectBoard(ref target) => {
                        if workspace.revision() != Some(target.revision) {
                            continue;
                        }
                        let retry = matches!(intent, Intent::RetryProjectBoard(_));
                        let mut load = false;
                        update(&snapshot, |state| {
                            if !target.matches(state) {
                                return;
                            }
                            let existing = state
                                .project_board
                                .as_ref()
                                .filter(|board| board.target == *target);
                            if retry
                                && !existing
                                    .is_some_and(|board| matches!(board.read, ui::Read::Failed(_)))
                            {
                                return;
                            }
                            if !retry && existing.is_some() {
                                state.project_board = None;
                                return;
                            }
                            state.project_board = Some(ui::ProjectBoardRead {
                                target: target.clone(),
                                read: ui::Read::Loading,
                            });
                            load = true;
                        });
                        if load {
                            view.project_board_request = view.project_board_request.wrapping_add(1);
                            let token = view.project_board_request;
                            let target = target.clone();
                            let workspace = workspace.clone();
                            jobs.spawn(async move {
                                let outcome = workspace.project_board(&target).await;
                                Job::ProjectBoard {
                                    token,
                                    target,
                                    outcome,
                                }
                            });
                        }
                    }
                    intent @ (Intent::ChangeMember { .. }
                    | Intent::CreateProject { .. }
                    | Intent::DeleteProject { .. }) => {
                        let (revision, native) = match intent {
                            Intent::CreateProject {
                                revision,
                                name,
                                directory,
                            } => (
                                revision,
                                ProjectChange::CreateInDirectory {
                                    name,
                                    directory,
                                    master_title: None,
                                    members: Vec::new(),
                                },
                            ),
                            Intent::DeleteProject {
                                revision, project, ..
                            } => (revision, ProjectChange::Delete { id: project }),
                            Intent::ChangeMember { revision, change } => (
                                revision,
                                match change {
                                    ui::MemberChange::Attach {
                                        project,
                                        session_id,
                                    } => ProjectChange::Attach {
                                        id: project,
                                        session_id,
                                    },
                                    ui::MemberChange::Detach {
                                        project,
                                        session_id,
                                    } => ProjectChange::Detach {
                                        id: project,
                                        session_id,
                                    },
                                    ui::MemberChange::New {
                                        project,
                                        project_revision,
                                        directory,
                                        title,
                                    } => ProjectChange::NewMember {
                                        id: project,
                                        revision: project_revision,
                                        directory,
                                        title,
                                    },
                                    ui::MemberChange::Delete {
                                        project,
                                        project_revision,
                                        session_id,
                                    } => ProjectChange::DeleteMember {
                                        id: project,
                                        revision: project_revision,
                                        session_id,
                                    },
                                },
                            ),
                            _ => continue,
                        };
                        if lock(&snapshot).project_busy || workspace.revision() != Some(revision) {
                            continue;
                        }
                        update(&snapshot, |state| state.project_busy = true);
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            Job::Project {
                                revision,
                                outcome: workspace.change_project(revision, native).await.map(drop),
                            }
                        });
                    }
                    Intent::OpenDotThread(thread_id) => {
                        let Some(revision) = workspace.revision() else {
                            continue;
                        };
                        if !crate::dot_thread::valid_thread_id(&thread_id) {
                            continue;
                        }
                        if let Some(job) = view.attachment_job.take() {
                            job.abort();
                        }
                        view.attachment_request = view.attachment_request.wrapping_add(1);
                        view.cancel_image();
                        view.cancel_artifact();
                        view.cancel_artifact_save();
                        view.cancel_refresh(&mut pending_reads);
                        view.model_request = view.model_request.wrapping_add(1);
                        if let Some(previous) = view.selected.take() {
                            lock(&view.live_overlay).clear_session(&previous);
                        }
                        view.dot_thread = Some(thread_id.clone());
                        update(&snapshot, |state| {
                            clear_chat(state);
                            clear_session_action(state);
                            state.page = ui::Page::Chat;
                            state.models = ui::Read::Unavailable;
                            let summary = crate::view::visible(&state.dot_threads, Some(revision))
                                .and_then(|items| {
                                    items
                                        .iter()
                                        .find(|item| item.thread_id == thread_id)
                                        .cloned()
                                });
                            state.dot_thread = Some(ui::DotThreadView {
                                revision,
                                thread_id: thread_id.clone(),
                                thread: summary,
                                loading: true,
                                ..ui::DotThreadView::default()
                            });
                        });
                        sync_dot_outbox(&view, &snapshot);
                        spawn_dot_thread_load(
                            &workspace, &snapshot, &mut view, &mut jobs, revision, thread_id,
                        );
                    }
                    Intent::RefreshDotThread => {
                        let Some(revision) = workspace.revision() else {
                            continue;
                        };
                        let Some(thread_id) = view.dot_thread.clone() else {
                            continue;
                        };
                        update(&snapshot, |state| {
                            if let Some(dot) = &mut state.dot_thread
                                && dot.revision == revision
                                && dot.thread_id == thread_id
                            {
                                dot.loading = true;
                                dot.error = None;
                            }
                        });
                        spawn_dot_thread_load(
                            &workspace, &snapshot, &mut view, &mut jobs, revision, thread_id,
                        );
                    }
                    Intent::RefreshDotThreads => {
                        let Some(revision) = workspace.revision() else {
                            continue;
                        };
                        let directory = active_dot_directory(&lock(&snapshot));
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            let outcome =
                                workspace.dot_threads(revision, directory.as_deref()).await;
                            Job::DotThreadsLoaded { revision, outcome }
                        });
                    }
                    Intent::SearchDotThreads(search) => {
                        update(&snapshot, |state| state.dot_threads_search = search);
                    }
                    Intent::PinDotThread { thread_id, pinned } => {
                        if !preferences.set_dot_thread_pinned(&thread_id, pinned) {
                            continue;
                        }
                        match Preferences::save_dot_threads(
                            &preferences_path,
                            &preferences.pinned_dot_threads,
                            &preferences.archived_dot_threads,
                        ) {
                            Ok(saved) => {
                                preferences = saved;
                                update(&snapshot, |state| {
                                    state.preferences_error = None;
                                    state.pinned_dot_threads =
                                        preferences.pinned_dot_threads.clone();
                                    state.archived_dot_threads =
                                        preferences.archived_dot_threads.clone();
                                });
                            }
                            Err(error) => {
                                update(&snapshot, |state| {
                                    state.preferences_error = Some(error.to_string());
                                    state.pinned_dot_threads =
                                        preferences.pinned_dot_threads.clone();
                                    state.archived_dot_threads =
                                        preferences.archived_dot_threads.clone();
                                });
                            }
                        }
                    }
                    Intent::ArchiveDotThread {
                        thread_id,
                        archived,
                    } => {
                        if !preferences.set_dot_thread_archived(&thread_id, archived) {
                            continue;
                        }
                        match Preferences::save_dot_threads(
                            &preferences_path,
                            &preferences.pinned_dot_threads,
                            &preferences.archived_dot_threads,
                        ) {
                            Ok(saved) => {
                                preferences = saved;
                                update(&snapshot, |state| {
                                    state.preferences_error = None;
                                    state.pinned_dot_threads =
                                        preferences.pinned_dot_threads.clone();
                                    state.archived_dot_threads =
                                        preferences.archived_dot_threads.clone();
                                });
                            }
                            Err(error) => {
                                update(&snapshot, |state| {
                                    state.preferences_error = Some(error.to_string());
                                    state.pinned_dot_threads =
                                        preferences.pinned_dot_threads.clone();
                                    state.archived_dot_threads =
                                        preferences.archived_dot_threads.clone();
                                });
                            }
                        }
                    }
                    Intent::SendDotThreadMessage { thread_id, text } => {
                        if !crate::dot_thread::valid_thread_id(&thread_id) || text.trim().is_empty()
                        {
                            continue;
                        }
                        let client_message_id = new_id("msg_").unwrap_or_else(|_| {
                            format!("msg_dot_{}", view.dot_outbox.len().saturating_add(1))
                        });
                        let seen_at_enqueue = lock(&snapshot)
                            .dot_thread
                            .as_ref()
                            .filter(|dot| dot.thread_id == thread_id)
                            .map_or(0, |dot| count_dot_user_messages(&dot.turns, &text));
                        view.dot_outbox.push(DotOutboxEntry {
                            thread_id: thread_id.clone(),
                            client_message_id,
                            text,
                            seen_at_enqueue,
                            in_flight: None,
                            admitted: false,
                            attempts: 0,
                            retry_at: None,
                        });
                        update(&snapshot, |state| {
                            if let Some(dot) = &mut state.dot_thread
                                && dot.thread_id == thread_id
                            {
                                dot.send_attempt = dot.send_attempt.saturating_add(1);
                                dot.send_outcome = Some(ui::DotSendOutcome::Pending);
                                dot.error = None;
                            }
                        });
                        sync_dot_outbox(&view, &snapshot);
                    }
                    Intent::InterruptDotThread { thread_id, turn_id } => {
                        let Some(revision) = workspace.revision() else {
                            continue;
                        };
                        if view.dot_thread.as_deref() != Some(thread_id.as_str()) {
                            continue;
                        }
                        let mut allowed = false;
                        let mut directory = None;
                        update(&snapshot, |state| {
                            directory = active_dot_directory(state);
                            if let Some(dot) = &mut state.dot_thread
                                && dot.revision == revision
                                && dot.thread_id == thread_id
                                && !dot.interrupting
                            {
                                dot.interrupting = true;
                                dot.error = None;
                                dot.notice = None;
                                allowed = true;
                            }
                        });
                        if !allowed {
                            continue;
                        }
                        let token = view.dot_thread_request;
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            let outcome = workspace
                                .dot_thread_interrupt(
                                    revision,
                                    &thread_id,
                                    &turn_id,
                                    directory.as_deref(),
                                )
                                .await;
                            Job::DotThreadInterrupted {
                                token,
                                revision,
                                thread_id,
                                outcome,
                            }
                        });
                    }
                    Intent::RespondDotThreadRequest {
                        thread_id,
                        request_id,
                        decision,
                        answers,
                    } => {
                        let Some(revision) = workspace.revision() else {
                            continue;
                        };
                        if view.dot_thread.as_deref() != Some(thread_id.as_str()) {
                            continue;
                        }
                        let mut allowed = false;
                        let mut directory = None;
                        update(&snapshot, |state| {
                            directory = active_dot_directory(state);
                            if let Some(dot) = &mut state.dot_thread
                                && dot.revision == revision
                                && dot.thread_id == thread_id
                                && dot.responding_request_id.is_none()
                                && dot
                                    .requests
                                    .iter()
                                    .any(|request| request.request_id == request_id)
                            {
                                dot.responding_request_id = Some(request_id.clone());
                                dot.error = None;
                                dot.notice = None;
                                allowed = true;
                            }
                        });
                        if !allowed {
                            continue;
                        }
                        let token = view.dot_thread_request;
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            let outcome = workspace
                                .dot_thread_respond(
                                    revision,
                                    &thread_id,
                                    &request_id,
                                    decision.as_deref(),
                                    answers.as_ref(),
                                    directory.as_deref(),
                                )
                                .await;
                            Job::DotThreadResponded {
                                token,
                                revision,
                                thread_id,
                                request_id,
                                outcome,
                            }
                        });
                    }
                    Intent::NewChat => {
                        if let Some(job) = view.attachment_job.take() {
                            job.abort();
                        }
                        view.attachment_request = view.attachment_request.wrapping_add(1);
                        view.cancel_image();
                        view.cancel_artifact();
                        view.cancel_artifact_save();
                        view.cancel_refresh(&mut pending_reads);
                        view.model_request = view.model_request.wrapping_add(1);
                        if let Some(previous) = view.selected.take() {
                            lock(&view.live_overlay).clear_session(&previous);
                        }
                        view.dot_thread = None;
                        view.dot_thread_request = view.dot_thread_request.wrapping_add(1);
                        update(&snapshot, |state| {
                            if workspace.meeting_window {
                                let meeting = &mut state.meeting;
                                *meeting = crate::meeting::View {
                                    epoch: meeting.epoch.wrapping_add(1),
                                    directory: std::mem::take(&mut meeting.directory),
                                    capabilities: meeting.capabilities.take(),
                                    connection: meeting.connection,
                                    ..Default::default()
                                };
                            }
                            clear_chat(state);
                            clear_session_action(state);
                            state.dot_thread = None;
                            state.page = ui::Page::Chat;
                            state.models = ui::Read::Unavailable;
                        });
                        sync_chat_outbox(&view, &snapshot);
                        pending_reads.chat = true;
                        pending_reads.directories = true;
                    }
                    Intent::Refresh => {
                        view.usage_force_refresh |= lock(&snapshot).page == ui::Page::Usage;
                        invalidate_project_home(&snapshot);
                        pending_reads = Reads::ALL;
                        if let Some(revision) = workspace.revision()
                            && let Some(thread_id) = view.dot_thread.clone()
                        {
                            spawn_dot_thread_load(
                                &workspace, &snapshot, &mut view, &mut jobs, revision, thread_id,
                            );
                        }
                    }
                    Intent::Stop {
                        revision,
                        session_id,
                    } => {
                        if view.start_stop(&workspace, &mut jobs, revision, session_id) {
                            update(&snapshot, |state| {
                                state.session_action.note = None;
                                state.notice = Some("Interrupting Session…".into());
                            });
                        }
                    }
                    Intent::ChangePendingInput {
                        revision,
                        session_id,
                        message_id,
                        action,
                    } => {
                        if workspace.revision() != Some(revision)
                            || view.selected.as_deref() != Some(session_id.as_str())
                            || lock(&snapshot).chat.pending_input_busy
                        {
                            continue;
                        }
                        let listed = matches!(&lock(&snapshot).chat.pending_inputs, ui::Read::Ready(items) if items.revision == revision && items.value.iter().any(|item| item.id == message_id));
                        if !listed {
                            continue;
                        }
                        view.pending_input_request = view.pending_input_request.wrapping_add(1);
                        let token = view.pending_input_request;
                        update(&snapshot, |state| state.chat.pending_input_busy = true);
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            let outcome = workspace
                                .change_pending_input(revision, &session_id, &message_id, action)
                                .await;
                            Job::PendingInput {
                                token,
                                revision,
                                session_id,
                                outcome,
                            }
                        });
                    }
                    Intent::Pin {
                        revision,
                        session_id,
                        pinned,
                    } => {
                        let title = {
                            let state = lock(&snapshot);
                            let listed = match &state.sessions {
                                ui::Read::Ready(page) => page
                                    .value
                                    .items
                                    .iter()
                                    .find(|row| row.id == session_id)
                                    .map(|row| row.title.clone()),
                                _ => None,
                            };
                            listed
                                .or_else(|| {
                                    state
                                        .chat
                                        .session
                                        .as_ref()
                                        .filter(|row| row.id == session_id)
                                        .map(|row| row.title.clone())
                                })
                                .unwrap_or_else(|| session_id.clone())
                        };
                        update(&snapshot, |state| state.pin_note = None);
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            Job::Pinned {
                                revision,
                                title,
                                pinned,
                                outcome: workspace.pin(revision, &session_id, pinned).await,
                            }
                        });
                    }
                    Intent::React {
                        revision,
                        session_id,
                        message_id,
                        reaction,
                    } => {
                        update(&snapshot, |state| state.reaction_note = None);
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            Job::Reacted {
                                revision,
                                outcome: workspace
                                    .react(revision, &session_id, &message_id, reaction)
                                    .await,
                                message_id,
                            }
                        });
                    }
                    Intent::LoadScenarios {
                        connection,
                        epoch,
                        session,
                    } => {
                        let fence = crate::scenario_sync::Fence::new(&view.scenario_epoch, epoch);
                        if !fence.holds()
                            || view.selected.as_deref() != Some(session.as_str())
                            || workspace.revision() != Some(connection)
                        {
                            continue;
                        }
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            let outcome = workspace
                                .load_scenarios(connection, &session, None, &fence)
                                .await;
                            Job::Scenario {
                                revision: connection,
                                epoch,
                                session,
                                outcome,
                            }
                        });
                    }
                    Intent::LoadMeshes {
                        connection,
                        session,
                        artifacts,
                    } => {
                        let hub = view.meshes.clone();
                        if workspace.revision() != Some(connection) {
                            hub.reset();
                            update(&snapshot, clear_meshes);
                            continue;
                        }
                        let artifacts = if view.selected.as_deref() == Some(session.as_str()) {
                            artifacts
                        } else {
                            Default::default()
                        };
                        let tickets = hub.wanted(connection, &session, &artifacts);
                        update(&snapshot, |state| {
                            state.meshes = hub.snapshot(connection, &session);
                            state.meshes_session = session.clone();
                            state.meshes_connection = connection;
                        });
                        for ticket in tickets {
                            let source = WorkspaceMeshes {
                                workspace: workspace.clone(),
                                revision: connection,
                            };
                            let hub = hub.clone();
                            let session = session.clone();
                            jobs.spawn(async move {
                                hub.complete(&source, &ticket).await;
                                Job::Mesh {
                                    revision: connection,
                                    session,
                                }
                            });
                        }
                    }
                    Intent::Scenario(change) => {
                        let fence =
                            crate::scenario_sync::Fence::new(&view.scenario_epoch, change.epoch);
                        if !fence.holds()
                            || view.selected.as_deref() != Some(change.session.as_str())
                            || workspace.revision() != Some(change.connection)
                        {
                            update(&snapshot, |state| {
                                state.notice = Some(
                                    "The scenario was not saved because the Session or connection changed."
                                        .into(),
                                )
                            });
                            continue;
                        }
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            let outcome = workspace.apply_scenario(&change, &fence).await.map(drop);
                            Job::Scenario {
                                revision: change.connection,
                                epoch: change.epoch,
                                session: change.session,
                                outcome,
                            }
                        });
                    }
                    Intent::Answer(answer) => {
                        let review = matches!(answer.decision, ui::Decision::Review(_));
                        view.child_answer_attempt = view.child_answer_attempt.wrapping_add(1);
                        let attempt = view.child_answer_attempt;
                        let current = view.selected.as_ref() == Some(&answer.selected_session_id)
                            && workspace.revision() == Some(answer.revision);
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            let outcome = if current {
                                workspace
                                    .answer(PendingAnswer {
                                        revision: answer.revision,
                                        selected_session_id: answer.selected_session_id.clone(),
                                        owner_session_id: answer.owner_session_id.clone(),
                                        request_id: answer.request_id.clone(),
                                        decision: answer.decision,
                                    })
                                    .await
                            } else {
                                Err(WorkspaceError::NotSent(
                                    "The selected Session or connection changed.",
                                ))
                            };
                            let result = ui::ChildAnswerResult {
                                attempt,
                                revision: answer.revision,
                                selected_session_id: answer.selected_session_id,
                                owner_session_id: answer.owner_session_id,
                                request_id: answer.request_id,
                                outcome,
                            };
                            if review {
                                Job::ReviewAnswer(result)
                            } else {
                                Job::ChildAnswer(result)
                            }
                        });
                    }
                    Intent::RecoverGuardrail {
                        revision,
                        owner_session_id,
                        request_id,
                        action,
                    } => {
                        if view.selected.as_deref() != Some(owner_session_id.as_str()) {
                            continue;
                        }
                        let workspace = workspace.clone();
                        let choice = match action {
                            ui::GuardrailRecovery::Cancel => {
                                crate::pending::GuardrailRecovery::Cancel
                            }
                            ui::GuardrailRecovery::Retry => {
                                crate::pending::GuardrailRecovery::Retry
                            }
                        };
                        jobs.spawn(async move {
                            Job::Mutation {
                                revision,
                                outcome: workspace
                                    .recover_guardrail(
                                        revision,
                                        &owner_session_id,
                                        &request_id,
                                        choice,
                                    )
                                    .await,
                            }
                        });
                    }
                    Intent::ReadComposer { revision, source } => {
                        if workspace.revision() != Some(revision) {
                            continue;
                        }
                        view.composer_request = view.composer_request.wrapping_add(1);
                        let token = view.composer_request;
                        update(&snapshot, |state| {
                            state.composer_source = Some(source.clone());
                            state.composer_generation = token;
                            state.composer = ui::Read::Loading;
                        });
                        let partial = snapshot.clone();
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            Job::Composer {
                                token,
                                revision,
                                outcome: workspace
                                    .discover_composer(revision, native_source(source), |catalog| {
                                        let mut state = lock(&partial);
                                        if state.composer_generation == token
                                            && state.connection.revision() == Some(revision)
                                        {
                                            partial.edit(&mut state).composer =
                                                ui::Read::Ready(ui::AtRevision {
                                                    revision,
                                                    value: catalog.clone(),
                                                });
                                        }
                                    })
                                    .await,
                            }
                        });
                    }
                    Intent::FindFiles {
                        revision,
                        source,
                        query,
                    } => {
                        if workspace.revision() != Some(revision) {
                            continue;
                        }
                        view.file_request = view.file_request.wrapping_add(1);
                        let token = view.file_request;
                        update(&snapshot, |state| {
                            state.composer_files = Some(ui::FileSearch {
                                revision,
                                source: source.clone(),
                                query: query.clone(),
                                read: ui::Read::Loading,
                            })
                        });
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            let outcome = workspace
                                .find_files(revision, native_source(source.clone()), &query)
                                .await;
                            Job::Files {
                                token,
                                revision,
                                source,
                                query,
                                outcome,
                            }
                        });
                    }
                    Intent::ManageSession {
                        revision,
                        session_id,
                        change,
                    } => {
                        if workspace.revision() != Some(revision)
                            || view.selected.as_deref() != Some(session_id.as_str())
                        {
                            continue;
                        }
                        let priority = priority_control(&change);
                        if let Some(kind) = priority {
                            if !view
                                .priority_managing
                                .insert((revision, session_id.clone(), kind))
                            {
                                continue;
                            }
                            update(&snapshot, |state| {
                                state.session_action.note = None;
                                state.session_action.started =
                                    state.session_action.started.wrapping_add(1);
                                state.notice = Some(
                                    match kind {
                                        PriorityControl::Delete => "Deleting Session…",
                                        PriorityControl::Execution => "Updating execution mode…",
                                        PriorityControl::Autonomy => "Updating Session autonomy…",
                                    }
                                    .into(),
                                );
                            });
                        } else {
                            let uncertain = lock(&snapshot).session_action.uncertain.as_deref()
                                == Some(session_id.as_str());
                            if view.managing
                                || uncertain
                                || view
                                    .session_tool
                                    .as_ref()
                                    .is_some_and(|tool| tool.request.action.durable())
                            {
                                continue;
                            }
                            view.managing = true;
                            update(&snapshot, |state| {
                                state.session_action.busy = true;
                                state.session_action.note = None;
                                state.session_action.started =
                                    state.session_action.started.wrapping_add(1);
                            });
                        }
                        let workspace = workspace.clone();
                        let selected = snapshot.clone();
                        jobs.spawn(async move {
                            let native = match change.clone() {
                                ui::SessionManage::Archive => SessionChange::Archive,
                                ui::SessionManage::Unarchive => SessionChange::Unarchive,
                                ui::SessionManage::Background => SessionChange::Background,
                                ui::SessionManage::Defer => SessionChange::Defer,
                                ui::SessionManage::SetDeferral { expected } => {
                                    SessionChange::SetDeferral { expected }
                                }
                                ui::SessionManage::Sandbox => SessionChange::Sandbox,
                                ui::SessionManage::SetExecution {
                                    expected,
                                    execution,
                                } => SessionChange::SetExecution {
                                    expected,
                                    execution,
                                },
                                ui::SessionManage::SetApproval(mode) => {
                                    SessionChange::SetApproval(mode)
                                }
                                ui::SessionManage::StopGoal { text, status } => {
                                    SessionChange::StopGoal { text, status }
                                }
                                ui::SessionManage::SetGoal {
                                    text,
                                    previous,
                                    policy_revision,
                                } => SessionChange::SetGoal {
                                    text,
                                    previous,
                                    policy_revision,
                                },
                                ui::SessionManage::SaveAutonomyDefault {
                                    category,
                                    mode,
                                    previous,
                                } => SessionChange::SaveAutonomyDefault {
                                    category,
                                    mode,
                                    previous,
                                },
                                ui::SessionManage::ApplyAutonomy { previous, modes } => {
                                    SessionChange::ApplyAutonomy { previous, modes }
                                }
                                ui::SessionManage::Delete => SessionChange::Delete,
                                ui::SessionManage::Compact => SessionChange::Compact,
                                ui::SessionManage::RedoAt(id) => SessionChange::Redo(id),
                                ui::SessionManage::Redo => SessionChange::Redo(String::new()),
                                ui::SessionManage::Fork => SessionChange::Fork(None),
                                ui::SessionManage::Rename(title) => SessionChange::Rename(title),
                                ui::SessionManage::Move(directory) => {
                                    SessionChange::Move(directory)
                                }
                                ui::SessionManage::Daybreak(daybreak) => SessionChange::Daybreak(
                                    daybreak.map(|daybreak| match daybreak {
                                        ui::Daybreak::Blue => Daybreak::Blue,
                                        ui::Daybreak::Red => Daybreak::Red,
                                    }),
                                ),
                            };
                            let outcome = workspace
                                .manage_selected_outcome(revision, &session_id, native, || {
                                    let state = lock(&selected);
                                    state.page == ui::Page::Chat
                                        && state.chat.selected_session.as_ref() == Some(&session_id)
                                        && state
                                            .chat
                                            .session
                                            .as_ref()
                                            .is_some_and(|row| row.id == session_id)
                                })
                                .await
                                .map(|result| ManagedJobOutcome {
                                    fork: result.value.fork.map(|fork| fork.id),
                                    policy: result.value.policy,
                                });
                            Job::Managed {
                                revision,
                                session_id,
                                change,
                                outcome,
                            }
                        });
                    }
                    Intent::ReadModels { revision, source } => {
                        if workspace.revision() != Some(revision) {
                            continue;
                        }
                        view.model_request = view.model_request.wrapping_add(1);
                        start_models(
                            &mut jobs,
                            &workspace,
                            &snapshot,
                            view.model_request,
                            revision,
                            source,
                        );
                    }
                    Intent::SwitchModel {
                        revision,
                        session_id,
                        choice,
                    } => {
                        let workspace = workspace.clone();
                        let choice = native_model(choice);
                        jobs.spawn(async move {
                            let outcome =
                                workspace.switch_model(revision, &session_id, choice).await;
                            Job::Switched {
                                revision,
                                session_id,
                                outcome,
                            }
                        });
                    }
                    Intent::OpenDirectory {
                        revision,
                        directory,
                    } => {
                        let workspace = workspace.clone();
                        jobs.spawn(async move {
                            let outcome = async {
                                directory_on_disk(&directory).map_err(|_| {
                                    WorkspaceError::NotSent(
                                        "Choose an existing absolute directory.",
                                    )
                                })?;
                                let lease = workspace.lease(Some(revision), true)?;
                                register(&workspace, &lease, &directory).await
                            }
                            .await;
                            Job::Opened { revision, outcome }
                        });
                    }
                    Intent::RetrySend(id) => {
                        let current = lock(&snapshot).retry_send.as_ref() == Some(&id);
                        if current
                            && let Some(entry) = view
                                .outbox
                                .iter_mut()
                                .find(|e| e.draft.ids.message_id == id && e.held)
                        {
                            entry.held = false;
                            sync_chat_outbox(&view, &snapshot);
                        }
                    }
                    Intent::Send(mut draft) => {
                        if draft.text.trim().is_empty()
                            || view
                                .outbox
                                .iter()
                                .any(|entry| entry.draft.ids.message_id == draft.ids.message_id)
                        {
                            continue;
                        }
                        if matches!(draft.target, ui::DraftTarget::New { .. })
                            && view.selected.is_none()
                            && let Some(existing_new_session) = view
                                .outbox
                                .iter()
                                .find(|entry| {
                                    matches!(entry.draft.target, ui::DraftTarget::New { .. })
                                })
                                .map(|entry| entry.draft.ids.session_id.clone())
                        {
                            draft.ids.session_id = existing_new_session;
                            draft.target = ui::DraftTarget::Existing;
                        }
                        let mut progress = workspace::DraftProgress::default();
                        {
                            let state = lock(&snapshot);
                            let source = match &draft.target {
                                ui::DraftTarget::Existing => {
                                    ui::ModelSource::Session(draft.ids.session_id.clone())
                                }
                                ui::DraftTarget::New { directory, .. } => {
                                    ui::ModelSource::Directory(directory.clone())
                                }
                            };
                            if let Some(catalog) = crate::view::scoped_catalog(&state, &source, "")
                                && !catalog.commands_loading
                                && catalog.command_error.is_none()
                            {
                                let expanded =
                                    crate::paste::Expanded::new(&draft.text, &draft.pastes);
                                if crate::slash::command_candidate(&expanded.text) {
                                    let names: Vec<_> = catalog
                                        .commands
                                        .iter()
                                        .map(|row| row.name.as_str())
                                        .collect();
                                    if let crate::slash::SlashAction::Backend { name, .. } =
                                        crate::slash::composer_slash(&expanded.text, &names)
                                    {
                                        progress.listed_command = Some((
                                            catalog.directory.clone(),
                                            catalog.workspace.clone(),
                                            name,
                                        ));
                                    }
                                }
                            }
                            progress.editor = state
                                .editor_context
                                .as_ref()
                                .filter(|report| report.owner.matches(&state))
                                .and_then(|report| report.capture(&draft));
                        }
                        progress.desktop = Some(workspace::DesktopDraft {
                            revert: draft.revert.clone(),
                            restored: draft.restored.clone(),
                            images: draft.images.clone(),
                            pastes: draft.pastes.clone(),
                        });
                        set_send(&snapshot, &draft, ui::SendOutcome::Pending);
                        view.outbox.push(OutboxEntry {
                            held: false,
                            draft,
                            progress,
                            in_flight: None,
                            admitted: false,
                            attempts: 0,
                            retry_at: None,
                        });
                        sync_chat_outbox(&view, &snapshot);
                    }
                }
            }
            LoopEvent::Notice(notice) => {
                let Ok((notice, _permit)) = notice else {
                    break;
                };
                match notice {
                    Notice::State(state) => {
                        if let connection::State::Failed { error, .. } = state
                            && std::mem::take(&mut restoring)
                            && connection::recover_saved_local(&preferences.selection(), error)
                        {
                            preferences.shared_endpoint = None;
                            update(&snapshot, |state| {
                                state.settings = ui_settings(&preferences)
                            });
                            begin_connection(
                                &mut jobs,
                                (Some(preferences.selection()), lifecycle.clone()),
                            )
                            .await;
                            continue;
                        }
                        lock(&view.live_overlay).clear_all();
                        view.live_sessions_revision = None;
                        view.live_sessions.clear();
                        if let Some(job) = view.editor_watch.take() {
                            job.abort();
                        }
                        update(&snapshot, |state| state.editor_context = None);
                        if let Some(active) = view.inspector.take() {
                            active.request.cancel.cancel();
                        }
                        if let Some(tool) = view.session_tool.take() {
                            tool.job.abort();
                        }
                        view.cancel_artifact();
                        view.cancel_artifact_save();
                        view.cancel_refresh(&mut pending_reads);
                        view.model_request = view.model_request.wrapping_add(1);
                        view.remote_read = None;
                        view.remote_write = None;
                        view.remote_epoch = view.remote_epoch.wrapping_add(1);
                        if !matches!(state, connection::State::Reconnecting { .. }) {
                            view.dot_thread = None;
                        }
                        for entry in &mut view.outbox {
                            if entry.in_flight != workspace.revision() {
                                entry.in_flight = None;
                            }
                            entry.retry_at = None;
                        }
                        for entry in &mut view.dot_outbox {
                            if entry.in_flight != workspace.revision() {
                                entry.in_flight = None;
                            }
                            entry.retry_at = None;
                        }
                        cursor = None;
                        pending_reads = Reads::default();
                        view.meshes.reset();
                        update(&snapshot, |state| {
                            clear_meshes(state);
                            state.attention_events.clear();
                            state.session_tool = None;
                            state.inspector = None;
                        });
                        recent_models_path = None;
                        if workspace.meeting_window {
                            if matches!(state, connection::State::Reconnecting { .. }) {
                                update(&snapshot, |current| current.meeting.disconnected());
                            } else {
                                attempts = Default::default();
                                view.selected = None;
                                view.scenario_epoch
                                    .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                                view.outbox.clear();
                                update(&snapshot, |current| current.meeting = Default::default());
                            }
                        }
                        mark_connection(&snapshot, state);
                        sync_chat_outbox(&view, &snapshot);
                        sync_dot_outbox(&view, &snapshot);
                    }
                    Notice::Ready { ready, .. } if workspace.revision() == Some(ready.revision) => {
                        #[cfg(all(
                            target_os = "macos",
                            target_arch = "aarch64",
                            not(feature = "local-bundle")
                        ))]
                        if ready.mode == preferences::Mode::Own
                            && ready.version == APP_VERSION
                            && let Some(installed) = rollback_target.take()
                        {
                            jobs.spawn(async move {
                                crate::updates::cleanup_verified_rollback(&installed, APP_VERSION)
                                    .await;
                                Job::Connection
                            });
                        }
                        restoring = false;
                        let source =
                            workspace
                                .lease(Some(ready.revision), false)
                                .ok()
                                .and_then(|lease| {
                                    lease
                                        .client
                                        .project_source()
                                        .map(|(origin, epoch)| (origin.clone(), epoch.to_owned()))
                                });
                        if source.is_none() || view.project_source != source {
                            update(&snapshot, |state| {
                                state.project_home.clear_source();
                                state.projects = ui::Read::Unavailable;
                                state.project_board = None;
                            });
                        }
                        view.project_source = source;
                        lock(&view.live_overlay).clear_all();
                        for entry in &mut view.outbox {
                            if entry.in_flight != Some(ready.revision) {
                                entry.in_flight = None;
                            }
                            entry.retry_at = None;
                        }
                        for entry in &mut view.dot_outbox {
                            if entry.in_flight != Some(ready.revision) {
                                entry.in_flight = None;
                            }
                            entry.retry_at = None;
                        }
                        connection_ready(
                            &mut view,
                            &snapshot,
                            ready.revision,
                            ready.version,
                            ready.pid,
                            ui_mode(ready.mode),
                            workspace
                                .lease(Some(ready.revision), false)
                                .ok()
                                .as_ref()
                                .and_then(|lease| lease.client.snapshot_source()),
                        );
                        sync_chat_outbox(&view, &snapshot);
                        sync_dot_outbox(&view, &snapshot);
                        if let Some(thread_id) = view.dot_thread.clone() {
                            spawn_dot_thread_load(
                                &workspace,
                                &snapshot,
                                &mut view,
                                &mut jobs,
                                ready.revision,
                                thread_id,
                            );
                        }
                        if !workspace.meeting_window {
                            let path = preferences::recent_models_path(
                                &preferences_path,
                                &preferences.selection(),
                            );
                            if let Ok(value) = preferences::load_recent_models(&path) {
                                recent_models_path = Some(path);
                                update(&snapshot, |state| {
                                    state.recent_models = Some(ui::AtRevision {
                                        revision: ready.revision,
                                        value,
                                    })
                                });
                            }
                        }
                        if visible {
                            pending_reads = Reads::ALL;
                        }
                    }
                    Notice::Event { revision, event } if workspace.revision() == Some(revision) => {
                        if !visible {
                            continue;
                        }
                        match &event {
                            connection::Event::IndexResync => {
                                invalidate_project_home(&snapshot);
                                let (page, panel) = {
                                    let state = lock(&snapshot);
                                    (state.page, state.project_panel)
                                };
                                pending_reads.union(Reads {
                                    rail: true,
                                    directories: true,
                                    page: panel
                                        || matches!(
                                            page,
                                            ui::Page::Usage | ui::Page::Projects | ui::Page::Team
                                        ),
                                    ..Reads::default()
                                });
                                if lock(&snapshot).companion.is_some() {
                                    view.companion_activity_dirty = true;
                                }
                            }
                            connection::Event::SessionEnded(session_id) => {
                                lock(&view.live_overlay).clear_session(session_id);
                                if view.selected.as_ref() == Some(session_id) {
                                    update(&snapshot, |state| {
                                        state.notice =
                                            Some("The Session event track ended.".into());
                                    });
                                }
                            }
                            connection::Event::SessionResync(session_id) => {
                                lock(&view.live_overlay).clear_session(session_id);
                                let selected_matches =
                                    view.selected.as_deref() == Some(session_id.as_str());
                                let companion_matches = lock(&snapshot)
                                    .companion
                                    .as_ref()
                                    .is_some_and(|data| data.owner.session == *session_id);
                                if selected_matches {
                                    reload_scenarios(&workspace, &mut jobs, &view);
                                }
                                if selected_matches || companion_matches {
                                    let page = lock(&snapshot).page;
                                    pending_reads.union(Reads {
                                        chat: true,
                                        transcript_history: true,
                                        page: page == ui::Page::Team,
                                        ..Reads::default()
                                    });
                                    if let Some(flow) = &mut view.interaction
                                        && flow.view.owner.revision == revision
                                        && flow.view.owner.session.id == *session_id
                                    {
                                        flow.changed(None);
                                    }
                                    if companion_matches {
                                        view.companion_activity_dirty = true;
                                        let refresh_policy = {
                                            let mut state = lock(&snapshot);
                                            let data = snapshot.edit(&mut state).companion.as_mut();
                                            data.and_then(|data| {
                                                data.observe_autonomy(None)
                                                    .then(|| data.owner.clone())
                                            })
                                        };
                                        if let Some(owner) = refresh_policy {
                                            start_companion(
                                                &workspace,
                                                &snapshot,
                                                &mut view,
                                                &mut jobs,
                                                companion::Request {
                                                    owner,
                                                    query: companion::Query::Context,
                                                },
                                            );
                                        }
                                    }
                                }
                            }
                            connection::Event::Native(_) | connection::Event::Resync => {
                                let value = match &event {
                                    connection::Event::Native(raw) => {
                                        serde_json::from_str::<Value>(raw).ok()
                                    }
                                    connection::Event::Resync => {
                                        lock(&view.live_overlay).clear_all();
                                        reload_scenarios(&workspace, &mut jobs, &view);
                                        None
                                    }
                                    connection::Event::IndexResync
                                    | connection::Event::SessionResync(_)
                                    | connection::Event::SessionEnded(_) => unreachable!(),
                                };
                                if let Some(ref event_value) = value {
                                    if crate::live_overlay::is_fragment(event_value) {
                                        let changed = lock(&view.live_overlay)
                                            .observe_event(event_value, view.selected.as_deref());
                                        if changed && let Some(id) = &view.selected {
                                            if frame_owner.is_none() {
                                                frame.set(
                                                    crate::runtime::sleep(ui::STREAM_FRAME).fuse(),
                                                );
                                                frame_owner = Some((revision, id.clone()));
                                            }
                                            invalidate_head(&snapshot, revision, id, None);
                                        }
                                        continue;
                                    }
                                    let durable = event_value
                                        .get("durable")
                                        .or_else(|| event_value["event"].get("durable"));
                                    if let Some(id) = view.selected.as_deref()
                                        && let Some(position) = durable
                                        && position
                                            .get("aggregateID")
                                            .or_else(|| position.get("aggregate_id"))
                                            .and_then(Value::as_str)
                                            == Some(id)
                                        && let Some(seq) = position["seq"].as_u64()
                                    {
                                        invalidate_head(&snapshot, revision, id, Some(seq));
                                    }
                                    if frame_owner.as_ref().is_some_and(|(_, id)| {
                                        crate::live_overlay::settles_fragment(event_value, id)
                                    }) && let Some((owner, id)) = frame_owner.take()
                                    {
                                        frame.set(futures_util::future::Fuse::terminated());
                                        publish_stream(&workspace, &snapshot, &view, owner, &id);
                                    }
                                    lock(&view.live_overlay)
                                        .observe_event(event_value, view.selected.as_deref());
                                    if workspace.scenarios.observe(event_value)
                                        && let Some(id) = view.selected.clone()
                                    {
                                        let blocks = workspace.scenarios.session(&id);
                                        let epoch = view
                                            .scenario_epoch
                                            .load(std::sync::atomic::Ordering::Acquire);
                                        update(&snapshot, |state| {
                                            if state.scenarios_session == id
                                                && state.scenarios_epoch == epoch
                                            {
                                                state.scenarios = blocks;
                                            }
                                        });
                                    }
                                }
                                if let Some(flow) = &mut view.interaction
                                    && flow.view.owner.revision == revision
                                    && let Some(generation) =
                                        flow.view.owner.changed(value.as_ref())
                                {
                                    if let (Some(generation), Some(action)) = (
                                        generation.as_ref(),
                                        value
                                            .as_ref()
                                            .and_then(|v| v["data"]["pillAction"].as_str()),
                                    ) {
                                        flow.pill_event(generation, action);
                                    } else {
                                        flow.changed(generation.as_ref());
                                    }
                                }
                                let mut reads =
                                    invalidation(value.as_ref(), view.selected.as_deref());
                                let page = lock(&snapshot).page;
                                match page {
                                    ui::Page::Usage => {
                                        reads.page = crate::usage::invalidated(value.as_ref());
                                    }
                                    ui::Page::Projects => {
                                        let state = lock(&snapshot);
                                        reads.page = crate::project_home::invalidated(
                                            &state,
                                            value.as_ref(),
                                        );
                                        drop(state);
                                        if reads.page {
                                            invalidate_project_home(&snapshot);
                                        }
                                    }
                                    _ => {}
                                }
                                pending_reads.union(reads);
                                if lock(&snapshot)
                                    .companion
                                    .as_ref()
                                    .is_some_and(|data| accounting_event(value.as_ref(), data))
                                {
                                    let due = Instant::now() + retry_delay(1);
                                    for deadline in &mut view.accounting_due {
                                        *deadline =
                                            Some(deadline.map_or(due, |prior| prior.min(due)));
                                    }
                                    view.accounting_attempts = [0; 3];
                                }
                                if lock(&snapshot).companion.as_ref().is_some_and(|data| {
                                    companion_activity_event(value.as_ref(), data)
                                }) {
                                    view.companion_activity_dirty = true;
                                }
                                let refresh_policy = if value.as_ref().is_none_or(|value| {
                                    let event = value.get("event").unwrap_or(value);
                                    matches!(
                                        event
                                            .get("type")
                                            .or_else(|| event.get("typeName"))
                                            .and_then(Value::as_str),
                                        Some(
                                            "session.autonomy.updated"
                                                | "session.autonomy.updated.1"
                                        )
                                    )
                                }) {
                                    let mut state = lock(&snapshot);
                                    let data = snapshot.edit(&mut state).companion.as_mut();
                                    data.and_then(|data| {
                                        data.observe_autonomy(value.as_ref())
                                            .then(|| data.owner.clone())
                                    })
                                } else {
                                    None
                                };
                                if let Some(owner) = refresh_policy {
                                    start_companion(
                                        &workspace,
                                        &snapshot,
                                        &mut view,
                                        &mut jobs,
                                        companion::Request {
                                            owner,
                                            query: companion::Query::Context,
                                        },
                                    );
                                }
                                if let Some(value) = &value
                                    && let Some(selected) = view.selected.as_deref()
                                    && let Some(change) =
                                        crate::pending::from_live_event(value, selected)
                                {
                                    update(&snapshot, |state| {
                                        if state.chat.selected_session.as_deref() != Some(selected)
                                        {
                                            return;
                                        }
                                        if let ui::Read::Ready(requests) = &mut state.chat.requests
                                            && requests.revision == revision
                                        {
                                            match change {
                                                crate::pending::LiveRequestEvent::Upsert(item) => {
                                                    if let Some(existing) =
                                                        requests.value.iter_mut().find(|row| {
                                                            row.id == item.id
                                                                && row.owner_session_id
                                                                    == item.owner_session_id
                                                        })
                                                    {
                                                        *existing = item;
                                                    } else {
                                                        requests.value.push(item);
                                                    }
                                                    requests.value.sort_by_key(|row| {
                                                        row.created.unwrap_or(u64::MAX)
                                                    });
                                                    crate::view::prune_suppressed_requests(
                                                        &mut requests.value,
                                                    );
                                                }
                                                crate::pending::LiveRequestEvent::Remove {
                                                    owner_session_id,
                                                    id,
                                                } => {
                                                    requests.value.retain(|row| {
                                                        !(row.id == id
                                                            && owner_session_id
                                                                .as_deref()
                                                                .is_none_or(|owner| {
                                                                    owner == row.owner_session_id
                                                                }))
                                                    });
                                                }
                                            }
                                            if let Some(session) = &mut state.chat.session {
                                                session.waiting = !requests.value.is_empty();
                                            }
                                        }
                                    });
                                }
                                if let Some(value) = value
                                    && !workspace.meeting_window
                                    && crate::attention::is_attention(&value)
                                {
                                    update(&snapshot, |state| {
                                        state.attention_events.push(value);
                                    });
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            LoopEvent::Job(completion) => match *completion {
                Some(Ok(Job::Meeting(reply))) => {
                    if workspace.revision() != Some(reply.revision) {
                        continue;
                    }
                    let settled = {
                        let mut state = lock(&snapshot);
                        let meeting = &mut snapshot.edit(&mut state).meeting;
                        attempts.finish(&reply);
                        meeting.settle(*reply)
                    };
                    let Some(settled) = settled else {
                        continue;
                    };
                    if visible && let Some(join) = settled.join {
                        start_meeting(&workspace, &snapshot, &mut jobs, &mut attempts, join);
                    }
                    if let Some(target) = settled.session {
                        if Some(&target) != view.selected.as_ref() {
                            open_session(&mut view, &snapshot, &mut pending_reads, target);
                        }
                    } else if let Some(previous) = view.selected.take() {
                        view.cancel_refresh(&mut pending_reads);
                        lock(&view.live_overlay).clear_session(&previous);
                        update(&snapshot, |state| {
                            clear_chat(state);
                            clear_session_action(state);
                        });
                    }
                }
                Some(Ok(Job::Companion(token, request, data))) => {
                    finish_companion(&workspace, &snapshot, &mut view, token, request, data);
                }
                Some(Ok(Job::Interaction(token, output))) => {
                    if let Some(flow) = &mut view.interaction
                        && flow
                            .flight
                            .as_ref()
                            .is_some_and(|(current, _, _)| *current == token)
                        && let Some((_, call, _)) = flow.flight.take()
                    {
                        flow.finish(call, output);
                    }
                }
                Some(Ok(Job::Inspector(token)))
                    if view
                        .inspector
                        .as_ref()
                        .is_some_and(|active| active.request.token == token) =>
                {
                    view.inspector = None;
                }
                Some(Ok(Job::SessionTool { token, outcome }))
                    if view
                        .session_tool
                        .as_ref()
                        .is_some_and(|tool| tool.request.token == token) =>
                {
                    if let Some(tool) = view.session_tool.take() {
                        let current_revision = workspace.revision() == Some(tool.request.revision);
                        if current_revision && tool.request.action.durable() {
                            pending_reads.union(Reads {
                                rail: true,
                                chat: true,
                                ..Reads::default()
                            });
                        }
                        update(&snapshot, |state| {
                            if current_revision && !tool.closed && tool.request.current(state) {
                                state.session_tool =
                                    Some(session_tools::Progress::Settled { token, outcome });
                            } else if current_revision
                                && tool.request.action.durable()
                                && let Err(error) = outcome
                            {
                                state.notice = Some(error.to_string());
                            }
                        });
                    }
                }
                Some(Ok(Job::Attachment {
                    token,
                    revision,
                    session_id,
                    path,
                    outcome,
                })) => finish_attachment(
                    &workspace,
                    &snapshot,
                    &mut view,
                    (token, revision, &session_id, &path),
                    outcome,
                ),
                Some(Ok(Job::Image {
                    token,
                    revision,
                    key,
                    declared,
                    outcome,
                })) => finish_image(
                    &workspace,
                    &snapshot,
                    &mut view,
                    (token, revision),
                    key,
                    declared,
                    outcome,
                ),
                Some(Ok(Job::ArtifactOpen {
                    token,
                    revision,
                    session_id,
                    outcome,
                })) => finish_artifact_open(
                    &workspace,
                    &snapshot,
                    &mut view,
                    (token, revision),
                    &session_id,
                    outcome,
                ),
                Some(Ok(Job::ArtifactList {
                    token,
                    revision,
                    session_id,
                    subpath,
                    kind_filter,
                    query,
                    append,
                    outcome,
                })) => finish_artifact_list(
                    &workspace,
                    &snapshot,
                    &mut view,
                    (token, revision),
                    &session_id,
                    subpath,
                    kind_filter,
                    query,
                    append,
                    outcome,
                ),
                Some(Ok(Job::ArtifactRead {
                    token,
                    revision,
                    session_id,
                    entry,
                    outcome,
                })) => finish_artifact_read(
                    &workspace,
                    &snapshot,
                    &mut view,
                    (token, revision),
                    &session_id,
                    entry,
                    outcome,
                ),
                Some(Ok(Job::ArtifactSave {
                    token,
                    revision,
                    session_id,
                    name,
                    destination,
                    outcome,
                })) => finish_artifact_save(
                    &workspace,
                    &snapshot,
                    &mut view,
                    (token, revision),
                    &session_id,
                    name,
                    &destination,
                    outcome,
                ),
                Some(Ok(Job::UsageClear(revision, outcome)))
                    if workspace.revision() == Some(revision) =>
                {
                    let retry = outcome.is_err();
                    update(&snapshot, |state| {
                        state.usage_clear_pending = false;
                        if let ui::Read::Ready(report) = &mut state.usage {
                            report.value.guidance_clear = None;
                        }
                        state.usage_error = outcome.err().map(|error| error.to_string());
                    });
                    if !retry && lock(&snapshot).page == ui::Page::Usage {
                        pending_reads.page = true;
                    }
                }
                Some(Ok(Job::Refresh(id, removed))) if id == read_id => {
                    view.refresh = None;
                    view.active_reads = Reads::default();
                    reconcile_outbox(&mut view, &snapshot);
                    if let Some(removed) = retire_removed_selection(&mut view, removed) {
                        lock(&view.live_overlay).clear_session(&removed);
                        view.scenario_epoch
                            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                        pending_reads.page = true;
                    }
                }
                Some(Ok(Job::Models {
                    token,
                    revision,
                    source,
                    outcome,
                })) if token == view.model_request && workspace.revision() == Some(revision) => {
                    update(&snapshot, |state| {
                        state.models = to_read(outcome, |models| ui_models(source, models))
                    });
                }
                Some(Ok(Job::Opened { revision, outcome }))
                    if workspace.revision() == Some(revision) =>
                {
                    match outcome {
                        Ok(directory) => {
                            let path = directory.value.directory;
                            let name = std::path::Path::new(&path)
                                .file_name()
                                .and_then(std::ffi::OsStr::to_str)
                                .unwrap_or(&path)
                                .to_owned();
                            update(&snapshot, |state| {
                                state.opened_directory = Some(ui::AtRevision {
                                    revision,
                                    value: ui::Directory { path, name },
                                })
                            });
                            pending_reads.union(Reads {
                                directories: true,
                                page: true,
                                ..Reads::default()
                            });
                        }
                        Err(error) => {
                            update(&snapshot, |state| state.notice = Some(error.to_string()))
                        }
                    }
                }
                Some(Ok(Job::Opened {
                    outcome: Err(error),
                    ..
                })) => update(&snapshot, |state| state.notice = Some(error.to_string())),
                Some(Ok(Job::Switched {
                    revision,
                    session_id,
                    outcome,
                })) => {
                    update(&snapshot, |state| {
                        if let Some(change) =
                            state.model_changes.get_mut(&session_id).filter(|change| {
                                change.revision == revision && change.failure.is_none()
                            })
                        {
                            if state.connection.revision() != Some(revision) {
                                change.failure = Some(WorkspaceError::NotConfirmed(
                                    "The connection changed during model selection.",
                                ));
                            } else if let Err(error) = outcome {
                                change.failure = Some(error);
                            } else {
                                if let ui::Read::Ready(models) = &mut state.models
                                    && models.revision == revision
                                    && models.value.source
                                        == ui::ModelSource::Session(session_id.clone())
                                {
                                    models.value.current = Some(change.choice.clone());
                                }
                                state.model_changes.remove(&session_id);
                            }
                        }
                    });
                    if workspace.revision() == Some(revision)
                        && view.selected.as_deref() == Some(session_id.as_str())
                    {
                        pending_reads.union(Reads {
                            rail: true,
                            chat: true,
                            ..Reads::default()
                        });
                        view.model_request = view.model_request.wrapping_add(1);
                        start_models(
                            &mut jobs,
                            &workspace,
                            &snapshot,
                            view.model_request,
                            revision,
                            ui::ModelSource::Session(session_id),
                        );
                    }
                }
                Some(Ok(Job::Sibling {
                    revision,
                    session_id,
                    forward,
                    outcome,
                })) => {
                    if workspace.revision() != Some(revision)
                        || view.selected.as_deref() != Some(session_id.as_str())
                    {
                        continue;
                    }
                    match outcome.map(|ids| {
                        crate::commands::sibling(&ids.value, &session_id, forward)
                            .map(str::to_owned)
                    }) {
                        Ok(Some(target)) => {
                            open_session(&mut view, &snapshot, &mut pending_reads, target)
                        }
                        Ok(None) => update(&snapshot, |state| {
                            state.notice = Some(crate::commands::NO_SIBLINGS.into())
                        }),
                        Err(error) => {
                            update(&snapshot, |state| state.notice = Some(error.to_string()))
                        }
                    }
                }
                Some(Ok(Job::Remote {
                    token,
                    epoch,
                    revision,
                    source,
                    outcome,
                })) => {
                    if view.remote_read != Some((token, epoch)) {
                        continue;
                    }
                    view.remote_read = None;
                    if view.system_request != token
                        || view.remote_epoch != epoch
                        || workspace.revision() != Some(revision)
                    {
                        continue;
                    }
                    update(&snapshot, |state| {
                        if !crate::view::visible(&state.system, Some(revision))
                            .is_some_and(|system| system.source == source)
                        {
                            state.system = ui::Read::Ready(ui::AtRevision {
                                revision,
                                value: ui::SystemView {
                                    source,
                                    sections: BTreeMap::new(),
                                    notices: Vec::new(),
                                    pairing: None,
                                    dots_attachment: None,
                                    dots_consent_binding: None,
                                },
                            });
                        }
                        if let ui::Read::Ready(current) = &mut state.system {
                            let system = &mut current.value;
                            system.notices.retain(|name| name != "Remote");
                            match outcome {
                                Ok(status) => {
                                    system.sections.insert("Remote".into(), display(status));
                                }
                                Err(_) => {
                                    system.sections.remove("Remote");
                                    system.notices.push("Remote".into());
                                }
                            }
                        }
                    });
                }
                Some(Ok(Job::UpdateChecked(outcome))) => {
                    update(&snapshot, |state| {
                        state
                            .desktop_update
                            .finish(outcome.map_err(|error| error.to_string()));
                    });
                    if automatic_updates {
                        jobs.spawn(async {
                            crate::runtime::sleep(UPDATE_RECHECK).await;
                            Job::UpdateDue
                        });
                    }
                }
                Some(Ok(Job::BundleChecked(replaced))) => match (replaced, app_root.clone()) {
                    (Some(_), Some(app)) => {
                        update(&snapshot, |state| state.desktop_update.bundle_replaced(app))
                    }
                    (_, app) => watch_bundle(&mut jobs, app, BUNDLE_RECHECK),
                },
                Some(Ok(Job::UpdateDue)) => {
                    let mut started = false;
                    update(&snapshot, |state| started = state.desktop_update.start());
                    if started {
                        jobs.spawn(async {
                            Job::UpdateChecked(crate::updates::check(APP_VERSION).await)
                        });
                    }
                }
                Some(Ok(Job::UpdateInstalled(outcome))) => {
                    update(&snapshot, |state| {
                        state.desktop_update.finish_install(outcome);
                    });
                }
                Some(Ok(Job::BackendSettingsRead {
                    token,
                    revision,
                    outcome,
                })) => {
                    if token != view.backend_settings_request
                        || workspace.revision() != Some(revision)
                    {
                        continue;
                    }
                    update(&snapshot, |state| {
                        state.backend_settings_review = outcome.is_err();
                        state.backend_settings = match outcome {
                            Ok(settings) => ui::Read::Ready(settings),
                            Err(error) => ui::Read::Failed(error.to_string()),
                        };
                    });
                }
                Some(Ok(Job::BackendSettingsChanged {
                    token,
                    revision,
                    outcome,
                })) => {
                    if token != view.backend_settings_request
                        || workspace.revision() != Some(revision)
                    {
                        continue;
                    }
                    update(&snapshot, |state| {
                        state.backend_settings_busy = false;
                        match outcome {
                            Ok(Ok(settings)) => {
                                state.backend_settings = ui::Read::Ready(settings);
                                state.backend_settings_notice =
                                    Some("Settings change confirmed.".into());
                            }
                            Ok(Err(_)) => {
                                state.backend_settings_review = true;
                                state.backend_settings_notice = Some(
                                    "Settings change confirmed. Refresh to read the new settings."
                                        .into(),
                                );
                            }
                            Err(error) => {
                                state.backend_settings_review =
                                    matches!(error, WorkspaceError::NotConfirmed(_));
                                state.backend_settings_notice = Some(error.to_string());
                            }
                        }
                    });
                }
                Some(Ok(Job::ServiceChanged {
                    token,
                    revision,
                    service,
                    outcome,
                })) => {
                    if workspace.revision() != Some(revision) {
                        continue;
                    }
                    invalidate_provider_models(&mut view, &snapshot, service, &outcome);
                    if token != view.system_request {
                        continue;
                    }
                    update(&snapshot, |state| {
                        state.system_busy = false;
                        match outcome {
                            Ok(ServiceResult::Attempt(attempt)) => {
                                state.service_attempt = Some(attempt)
                            }
                            Ok(ServiceResult::Applied(snapshot)) => {
                                state.service_attempt = None;
                                match snapshot {
                                    Ok(value) => {
                                        state.system =
                                            ui::Read::Ready(ui::AtRevision { revision, value });
                                        state.service_notice = Some("Change confirmed.".into());
                                    }
                                    Err(_) => {
                                        state.service_review_required = true;
                                        state.service_notice = Some("Change confirmed. Refresh to read the updated inventory.".into());
                                    }
                                }
                            }
                            Err(error) => {
                                state.service_review_required =
                                    matches!(error, WorkspaceError::NotConfirmed(_));
                                state.service_notice = Some(error.to_string());
                            }
                        }
                    });
                }
                Some(Ok(Job::RemoteChanged(write, outcome))) => {
                    if let Some(enabled) =
                        settle_remote_change(&workspace, &mut view, &snapshot, write, outcome)
                    {
                        begin_remote_change(
                            &workspace,
                            &mut view,
                            &mut jobs,
                            write.revision,
                            enabled,
                        );
                    }
                }
                Some(Ok(Job::VoiceIntegrations {
                    token,
                    revision,
                    outcome,
                })) => {
                    let current = token == view.voice_integrations_request
                        && workspace.revision() == Some(revision);
                    update(&snapshot, |state| {
                        settle_voice_integrations(state, current, revision, outcome)
                    });
                }
                Some(Ok(Job::MeetingCapabilities {
                    token,
                    revision,
                    outcome,
                })) => {
                    let current = token == view.meeting_capabilities_request
                        && workspace.revision() == Some(revision);
                    if current {
                        update(&snapshot, |state| match outcome {
                            Ok(caps) => {
                                state.meeting.capabilities = Some(caps);
                                state.meeting.capabilities_revision = Some(revision);
                            }
                            Err(_) => {
                                state.meeting.capabilities = None;
                                state.meeting.capabilities_revision = None;
                            }
                        });
                    }
                }
                Some(Ok(Job::System {
                    token,
                    revision,
                    kind,
                    outcome,
                })) => {
                    let current =
                        token == view.system_request && workspace.revision() == Some(revision);
                    update(&snapshot, |state| {
                        settle_system(state, revision, kind, current, outcome)
                    });
                }
                Some(Ok(Job::ProjectBoard {
                    token,
                    target,
                    outcome,
                })) if token == view.project_board_request => {
                    publish(&workspace, &snapshot, target.revision, |state| {
                        if target.matches(state)
                            && let Some(board) = &mut state.project_board
                            && board.target == target
                            && matches!(board.read, ui::Read::Loading)
                        {
                            board.read = match outcome {
                                Ok(board) => ui::Read::Ready(board),
                                Err(error) => ui::Read::Failed(error.to_string()),
                            };
                        }
                    });
                }
                Some(Ok(Job::Project { revision, outcome })) => {
                    update(&snapshot, |state| {
                        state.project_busy = false;
                        if let Err(error) = &outcome {
                            state.notice = Some(error.to_string());
                        }
                    });
                    if workspace.revision() == Some(revision) {
                        pending_reads.union(Reads {
                            rail: true,
                            page: true,
                            ..Reads::default()
                        });
                    }
                }
                Some(Ok(Job::Composer {
                    token,
                    revision,
                    outcome,
                })) if token == view.composer_request && workspace.revision() == Some(revision) => {
                    update(&snapshot, |state| {
                        state.composer = to_read(outcome, |catalog| catalog)
                    });
                }
                Some(Ok(Job::Files {
                    token,
                    revision,
                    source,
                    query,
                    outcome,
                })) if token == view.file_request && workspace.revision() == Some(revision) => {
                    let read = match outcome {
                        Ok(found) => ui::Read::Ready(found.value),
                        Err(error) => ui::Read::Failed(error.to_string()),
                    };
                    update(&snapshot, |state| {
                        state.composer_files = Some(ui::FileSearch {
                            revision,
                            source,
                            query,
                            read,
                        })
                    });
                }
                Some(Ok(Job::Managed {
                    revision,
                    session_id,
                    change,
                    outcome,
                })) => {
                    let priority = priority_control(&change);
                    if let Some(kind) = priority {
                        view.priority_managing
                            .remove(&(revision, session_id.clone(), kind));
                    } else {
                        view.managing = false;
                    }
                    let owner = view.selected.as_deref() == Some(session_id.as_str());
                    let confirmed =
                        outcome.is_ok() && owner && workspace.revision() == Some(revision);
                    let (fork, policy) = match &outcome {
                        Ok(result) if confirmed => (result.fork.clone(), result.policy.clone()),
                        _ => (None, None),
                    };
                    update(&snapshot, |state| {
                        if priority.is_none() {
                            state.session_action.busy = false;
                        }
                        if confirmed {
                            state.session_action.note = None;
                            state.session_action.completed = state.session_action.started;
                            state.session_action.accepted_goal = match &change {
                                ui::SessionManage::SetGoal { text, .. } => {
                                    Some((session_id.clone(), text.clone()))
                                }
                                _ => None,
                            };
                            if let Some(updated_policy) = policy.clone()
                                && let Some(companion) = state.companion.as_mut()
                                && companion.owner.session == session_id
                                && companion.owner.revision == revision
                                && let ui::Read::Ready(context) = &mut companion.context
                            {
                                context.policy = Ok(updated_policy);
                            }
                            if change == ui::SessionManage::Compact {
                                state.notice = Some(COMPACTION_REQUESTED.into());
                            }
                            if change.changes_policy() {
                                state.notice = Some(match &change {
                                    ui::SessionManage::StopGoal { .. } => {
                                        "Session goal stopped.".into()
                                    }
                                    ui::SessionManage::SetGoal { .. } => {
                                        "Session goal accepted.".into()
                                    }
                                    ui::SessionManage::Sandbox
                                    | ui::SessionManage::SetExecution { .. } => {
                                        match policy.as_ref() {
                                            Some(updated) => format!(
                                                "Execution mode set to {}.",
                                                updated.execution.label()
                                            ),
                                            None => "Execution mode updated.".into(),
                                        }
                                    }
                                    ui::SessionManage::ApplyAutonomy { .. }
                                    | ui::SessionManage::SetApproval(_) => {
                                        "Session autonomy updated.".into()
                                    }
                                    ui::SessionManage::SaveAutonomyDefault { .. } => {
                                        "Autonomy default updated.".into()
                                    }
                                    _ => "Review deferral updated.".into(),
                                });
                            }
                        } else if let Some(kind) = priority {
                            let detail = outcome.err().map_or_else(
                                || SESSION_ACTION_UNCONFIRMED.to_owned(),
                                |error| error.to_string(),
                            );
                            let message = match kind {
                                PriorityControl::Delete => format!("Delete failed: {detail}"),
                                PriorityControl::Execution => {
                                    format!("Execution mode update failed: {detail}")
                                }
                                PriorityControl::Autonomy => {
                                    format!("Autonomy update failed: {detail}")
                                }
                            };
                            if owner {
                                state.session_action.note = Some(message.clone());
                                state.notice = Some(message);
                            } else if workspace.revision() == Some(revision) {
                                state.notice = Some(message);
                            }
                        } else if owner {
                            if !matches!(
                                (&change, &outcome),
                                (
                                    ui::SessionManage::SetGoal { .. },
                                    Err(WorkspaceError::NotSent(_))
                                )
                            ) {
                                state.session_action.uncertain = Some(session_id.clone());
                            }
                            state.session_action.note = Some(outcome.err().map_or_else(
                                || SESSION_ACTION_UNCONFIRMED.to_owned(),
                                |error| error.to_string(),
                            ));
                        }
                    });
                    if owner && workspace.revision() == Some(revision) && change.changes_policy() {
                        let owner = lock(&snapshot).companion.as_ref().and_then(|data| {
                            matches!(&data.context, ui::Read::Ready(_)).then(|| data.owner.clone())
                        });
                        if let Some(owner) = owner {
                            start_companion(
                                &workspace,
                                &snapshot,
                                &mut view,
                                &mut jobs,
                                companion::Request {
                                    owner,
                                    query: companion::Query::Context,
                                },
                            );
                        }
                    }
                    if confirmed && change == ui::SessionManage::Delete {
                        view.cancel_refresh(&mut pending_reads);
                        if let Some(previous) = view.selected.take() {
                            lock(&view.live_overlay).clear_session(&previous);
                        }
                        update(&snapshot, |state| {
                            clear_chat(state);
                            clear_session_action(state);
                            state.notice = Some("Session deleted.".into());
                            state.page = ui::Page::Sessions;
                            state.workspace = ui::Read::Unavailable;
                        });
                        pending_reads.page = true;
                    }
                    if let Some(fork) = fork {
                        open_session(&mut view, &snapshot, &mut pending_reads, fork);
                    }
                    if workspace.revision() == Some(revision) {
                        pending_reads.union(Reads {
                            rail: true,
                            chat: true,
                            ..Reads::default()
                        });
                    }
                }
                Some(Ok(Job::Pinned {
                    revision,
                    title,
                    pinned,
                    outcome,
                })) => {
                    if workspace.revision() == Some(revision) {
                        let note = crate::view::pin_outcome(
                            &title,
                            pinned,
                            outcome.map_err(|error| error.to_string()),
                        );
                        update(&snapshot, |state| state.pin_note = Some(note));
                        pending_reads.union(Reads {
                            rail: true,
                            chat: true,
                            ..Reads::default()
                        });
                    }
                }
                Some(Ok(Job::Reacted {
                    revision,
                    message_id,
                    outcome,
                })) => {
                    if workspace.revision() == Some(revision) {
                        if let Err(error) = outcome {
                            update(&snapshot, |state| {
                                state.reaction_note = Some(ui::ReactionNote {
                                    message_id,
                                    text: error.to_string(),
                                })
                            });
                        }
                        pending_reads.union(Reads {
                            chat: true,
                            ..Reads::default()
                        });
                    }
                }
                Some(Ok(Job::TeamControlled { command, outcome })) => {
                    let revision = match &command {
                        crate::team_control::Command::CancelSubagent { revision, .. }
                        | crate::team_control::Command::KillShell { revision, .. } => *revision,
                    };
                    publish(&workspace, &snapshot, revision, |state| {
                        state.team_controls.settle(&command, outcome);
                    });
                    if workspace.revision() == Some(revision) {
                        pending_reads.page = true;
                    }
                }
                Some(Ok(Job::MoreTeam {
                    revision,
                    master_id,
                    cursor,
                    outcome,
                })) => {
                    publish(&workspace, &snapshot, revision, |state| {
                        if !crate::team::current(state).is_some_and(|(team, current)| {
                            current == revision
                                && team.session_id == master_id
                                && team.next.as_deref() == Some(&cursor)
                                && team.paging == ui::Read::Loading
                        }) {
                            return;
                        }
                        if let ui::Read::Ready(team) = &mut state.team {
                            match outcome {
                                Ok(page) => crate::team::append(&mut team.value, page),
                                Err(error) => {
                                    team.value.paging = ui::Read::Failed(error.to_string())
                                }
                            }
                            state.team_controls.observe(&team.value, revision);
                        }
                    });
                }
                Some(Ok(Job::MoreTranscript {
                    revision,
                    generation,
                    session_id,
                    cursor,
                    outcome,
                })) => {
                    publish(&workspace, &snapshot, revision, |state| {
                        settle_transcript_page(
                            state,
                            revision,
                            generation,
                            &session_id,
                            &cursor,
                            outcome,
                        );
                        if let Some(history) = resident_head(state, &session_id) {
                            lock(&snapshot.windows).remember(&history.page);
                        }
                        if state.chat.selected_session.as_deref() == Some(session_id.as_str())
                            && let ui::Read::Ready(messages) = &mut state.chat.transcript
                            && messages.revision == revision
                        {
                            lock(&view.live_overlay)
                                .apply_to_messages(&session_id, &mut messages.value);
                        }
                    });
                }
                Some(Ok(Job::Stop {
                    revision,
                    session_id,
                    outcome,
                })) => {
                    if view.finish_stop(workspace.revision(), revision, session_id) {
                        update(&snapshot, |state| {
                            state.session_action.note = None;
                            state.notice = Some(match &outcome {
                                Ok(()) => "Session interrupted.".into(),
                                Err(error) => format!("Interrupt failed: {error}"),
                            });
                        });
                        pending_reads.union(Reads {
                            rail: true,
                            chat: true,
                            ..Reads::default()
                        });
                    }
                }
                Some(Ok(Job::Mutation { revision, outcome })) => {
                    if let Err(error) = outcome {
                        update(&snapshot, |state| state.notice = Some(error.to_string()));
                    }
                    if workspace.revision() == Some(revision) {
                        pending_reads.union(Reads {
                            rail: true,
                            chat: true,
                            ..Reads::default()
                        });
                    }
                }
                Some(Ok(Job::Scenario {
                    revision,
                    epoch,
                    session,
                    outcome,
                })) => {
                    let fence = crate::scenario_sync::Fence::new(&view.scenario_epoch, epoch);
                    if workspace.revision() == Some(revision)
                        && fence.holds()
                        && view.selected.as_deref() == Some(session.as_str())
                    {
                        let blocks = workspace.scenarios.session(&session);
                        update(&snapshot, |state| {
                            if let Err(error) = &outcome {
                                state.notice = Some(error.to_string());
                            }
                            state.scenarios = blocks;
                            state.scenarios_session = session;
                            state.scenarios_epoch = epoch;
                        });
                    }
                }
                Some(Ok(Job::Mesh { revision, session })) => {
                    if workspace.revision() == Some(revision)
                        && view.selected.as_deref() == Some(session.as_str())
                    {
                        let meshes = view.meshes.snapshot(revision, &session);
                        update(&snapshot, |state| {
                            state.meshes = meshes;
                            state.meshes_session = session;
                            state.meshes_connection = revision;
                        });
                    }
                }
                Some(Ok(Job::ChildAnswer(result)))
                    if workspace.revision() == Some(result.revision) =>
                {
                    if view.selected.as_deref() == Some(result.selected_session_id.as_str()) {
                        update(&snapshot, |state| {
                            state.chat.child_answer_result = Some(result)
                        });
                    }
                    pending_reads.union(Reads {
                        rail: true,
                        chat: true,
                        ..Reads::default()
                    });
                }
                Some(Ok(Job::ReviewAnswer(result))) => {
                    let current = workspace.revision() == Some(result.revision);
                    update(&snapshot, |state| state.review_answer_result = Some(result));
                    if current {
                        pending_reads.union(Reads {
                            rail: true,
                            chat: true,
                            ..Reads::default()
                        });
                    }
                }
                Some(Ok(Job::PendingInput {
                    token,
                    revision,
                    session_id,
                    outcome,
                })) => {
                    if token == view.pending_input_request
                        && workspace.revision() == Some(revision)
                        && view.selected.as_deref() == Some(session_id.as_str())
                    {
                        update(&snapshot, |state| {
                            state.chat.pending_input_busy = false;
                            if let Err(error) = outcome {
                                state.notice = Some(error.to_string());
                            }
                        });
                        pending_reads.chat = true;
                    }
                }
                Some(Ok(Job::DotThreadsLoaded { revision, outcome })) => {
                    if workspace.revision() == Some(revision) {
                        publish(&workspace, &snapshot, revision, |state| match outcome {
                            Ok(threads) if threads.revision == revision => {
                                if let Some(active) = &mut state.dot_thread
                                    && active.revision == revision
                                    && let Some(updated) = threads
                                        .value
                                        .iter()
                                        .find(|item| item.thread_id == active.thread_id)
                                {
                                    active.thread = Some(updated.clone());
                                }
                                state.dot_threads = ui::Read::Ready(ui::AtRevision {
                                    revision: threads.revision,
                                    value: threads.value,
                                });
                            }
                            _ => {
                                state.dot_threads = ui::Read::Unavailable;
                            }
                        });
                    }
                }
                Some(Ok(Job::DotThreadLoaded {
                    token,
                    revision,
                    thread_id,
                    read,
                    requests,
                })) => {
                    if token == view.dot_thread_request
                        && workspace.revision() == Some(revision)
                        && view.dot_thread.as_deref() == Some(thread_id.as_str())
                    {
                        let mut loaded_turns = false;
                        publish(&workspace, &snapshot, revision, |state| {
                            if let Some(dot) = &mut state.dot_thread
                                && dot.revision == revision
                                && dot.thread_id == thread_id
                            {
                                dot.loading = false;
                                match read {
                                    Ok(data) if data.revision == revision => {
                                        dot.thread = Some(data.value.thread);
                                        dot.turns = data.value.turns;
                                        dot.error = None;
                                        loaded_turns = true;
                                    }
                                    Ok(_) => {
                                        dot.error = Some(workspace::CHANGED.to_owned());
                                    }
                                    Err(error) => {
                                        dot.error = Some(error.to_string());
                                    }
                                }
                                match requests {
                                    Ok(data) if data.revision == revision => {
                                        dot.requests = data.value;
                                    }
                                    Ok(_) => {}
                                    Err(error) => {
                                        if dot.notice.is_none() && dot.error.is_none() {
                                            dot.notice = Some(format!(
                                                "Pending requests unavailable: {error}"
                                            ));
                                        }
                                    }
                                }
                            }
                        });
                        if loaded_turns {
                            reconcile_dot_outbox(&mut view, &snapshot, &thread_id);
                        }
                    }
                }
                Some(Ok(Job::DotThreadSent {
                    revision,
                    thread_id,
                    client_message_id,
                    outcome,
                })) => {
                    if let Some(entry) = view.dot_outbox.iter_mut().find(|entry| {
                        entry.thread_id == thread_id
                            && entry.client_message_id == client_message_id
                            && entry.in_flight == Some(revision)
                    }) {
                        entry.in_flight = None;
                        let mut refresh = false;
                        match outcome {
                            Ok(result)
                                if result.revision == revision
                                    && result.value.admission != "unknown" =>
                            {
                                entry.admitted = true;
                                entry.retry_at = None;
                                refresh = true;
                                let admission = result.value.admission;
                                let turn_id = result.value.turn_id;
                                publish(&workspace, &snapshot, revision, |state| {
                                    if let Some(dot) = &mut state.dot_thread
                                        && dot.revision == revision
                                        && dot.thread_id == thread_id
                                    {
                                        dot.send_outcome = Some(ui::DotSendOutcome::Confirmed {
                                            admission,
                                            turn_id,
                                        });
                                        dot.error = None;
                                    }
                                });
                            }
                            Ok(result) if result.revision == revision => {
                                entry.retry_at = workspace
                                    .revision()
                                    .map(|_| Instant::now() + retry_delay(entry.attempts));
                                refresh = true;
                            }
                            _ => {
                                entry.retry_at = workspace
                                    .revision()
                                    .map(|_| Instant::now() + retry_delay(entry.attempts));
                            }
                        }
                        sync_dot_outbox(&view, &snapshot);
                        if refresh
                            && workspace.revision() == Some(revision)
                            && view.dot_thread.as_deref() == Some(thread_id.as_str())
                        {
                            spawn_dot_thread_load(
                                &workspace, &snapshot, &mut view, &mut jobs, revision, thread_id,
                            );
                        }
                    }
                }
                Some(Ok(Job::DotThreadInterrupted {
                    token,
                    revision,
                    thread_id,
                    outcome,
                })) => {
                    if token == view.dot_thread_request
                        && workspace.revision() == Some(revision)
                        && view.dot_thread.as_deref() == Some(thread_id.as_str())
                    {
                        let mut refresh = false;
                        publish(&workspace, &snapshot, revision, |state| {
                            if let Some(dot) = &mut state.dot_thread
                                && dot.revision == revision
                                && dot.thread_id == thread_id
                            {
                                dot.interrupting = false;
                                match outcome {
                                    Ok(result) if result.revision == revision => {
                                        if result.value == "interrupted" {
                                            dot.notice = Some("Turn interrupted.".to_owned());
                                            refresh = true;
                                        } else {
                                            dot.notice = Some(
                                                    "Interrupt outcome was unknown. Refresh the thread to verify its state."
                                                        .to_owned(),
                                                );
                                        }
                                    }
                                    Ok(_) => {
                                        dot.error = Some(workspace::CHANGED.to_owned());
                                    }
                                    Err(error) => {
                                        dot.error = Some(error.to_string());
                                    }
                                }
                            }
                        });
                        if refresh {
                            spawn_dot_thread_load(
                                &workspace, &snapshot, &mut view, &mut jobs, revision, thread_id,
                            );
                        }
                    }
                }
                Some(Ok(Job::DotThreadResponded {
                    token,
                    revision,
                    thread_id,
                    request_id,
                    outcome,
                })) => {
                    if token == view.dot_thread_request
                        && workspace.revision() == Some(revision)
                        && view.dot_thread.as_deref() == Some(thread_id.as_str())
                    {
                        let mut refresh = false;
                        publish(&workspace, &snapshot, revision, |state| {
                            if let Some(dot) = &mut state.dot_thread
                                && dot.revision == revision
                                && dot.thread_id == thread_id
                                && dot.responding_request_id.as_deref() == Some(request_id.as_str())
                            {
                                dot.responding_request_id = None;
                                match outcome {
                                    Ok(result) if result.revision == revision => match result.value
                                    {
                                        crate::dot_thread::DotRespondOutcome::Sent => {
                                            dot.notice = Some("Response sent.".to_owned());
                                            refresh = true;
                                        }
                                        crate::dot_thread::DotRespondOutcome::Unknown => {
                                            dot.notice = Some(
                                                    "Response outcome was unknown. Refreshing pending requests."
                                                        .to_owned(),
                                                );
                                            refresh = true;
                                        }
                                        crate::dot_thread::DotRespondOutcome::Stale => {
                                            dot.notice = Some(
                                                    "This request was already answered or is no longer pending. Refreshing pending requests."
                                                        .to_owned(),
                                                );
                                            refresh = true;
                                        }
                                    },
                                    Ok(_) => {
                                        dot.error = Some(workspace::CHANGED.to_owned());
                                    }
                                    Err(error) => {
                                        dot.error = Some(error.to_string());
                                    }
                                }
                            }
                        });
                        if refresh {
                            spawn_dot_thread_load(
                                &workspace, &snapshot, &mut view, &mut jobs, revision, thread_id,
                            );
                        }
                    }
                }
                Some(Ok(Job::Send {
                    message_id,
                    revision,
                    draft,
                    progress,
                    outcome,
                })) => {
                    if let Some(entry) = view.outbox.iter_mut().find(|entry| {
                        entry.draft.ids.message_id == message_id
                            && entry.in_flight == Some(revision)
                    }) {
                        entry.in_flight = None;
                        entry.progress = *progress;
                        if let Some(editor) = &entry.progress.editor {
                            update(&snapshot, |state| {
                                if let Some(report) = &mut state.editor_context {
                                    report.confirm(editor);
                                }
                            });
                        }
                        match outcome {
                            Ok(admission) if workspace.revision() == Some(admission.revision) => {
                                entry.admitted = true;
                                entry.retry_at = None;
                                set_send(&snapshot, &draft, ui::SendOutcome::Confirmed);
                                if view.selected.is_none()
                                    && matches!(draft.target, ui::DraftTarget::New { .. })
                                {
                                    view.selected = Some(admission.value);
                                    let epoch = view
                                        .scenario_epoch
                                        .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
                                        + 1;
                                    update(&snapshot, |state| {
                                        state.chat.selected_session = view.selected.clone();
                                        state.scenarios.clear();
                                        state.scenarios_session.clear();
                                        state.scenarios_epoch = epoch;
                                    });
                                }
                                pending_reads.union(Reads {
                                    rail: true,
                                    chat: true,
                                    ..Reads::default()
                                });
                            }
                            Err(error @ WorkspaceError::NotSent(_))
                                if !workspace.meeting_window =>
                            {
                                entry.held = true;
                                set_send(
                                    &snapshot,
                                    &draft,
                                    ui::SendOutcome::Unconfirmed(error.to_string()),
                                );
                            }
                            Err(error @ WorkspaceError::NotConfirmed(_)) => {
                                set_send(
                                    &snapshot,
                                    &draft,
                                    ui::SendOutcome::Unconfirmed(error.to_string()),
                                );
                                entry.retry_at = workspace
                                    .revision()
                                    .map(|_| Instant::now() + retry_delay(entry.attempts));
                                if workspace.revision().is_some() {
                                    pending_reads.chat = true;
                                }
                            }
                            _ => {
                                entry.retry_at = workspace
                                    .revision()
                                    .map(|_| Instant::now() + retry_delay(entry.attempts));
                            }
                        }
                        sync_chat_outbox(&view, &snapshot);
                    }
                }
                _ => {}
            },
            LoopEvent::StreamFrame => {
                if let Some((revision, id)) = frame_owner.take() {
                    publish_stream(&workspace, &snapshot, &view, revision, &id);
                }
            }
            LoopEvent::Retry => {}
        }
        if frame_owner.as_ref().is_some_and(|(revision, id)| {
            workspace.revision() != Some(*revision) || view.selected.as_ref() != Some(id)
        }) {
            frame_owner = None;
            frame.set(futures_util::future::Fuse::terminated());
        }
        pump_outbox(&workspace, &snapshot, &mut view, &mut jobs);
        pump_dot_outbox(&workspace, &snapshot, &mut view, &mut jobs);
        if view
            .inspector
            .as_ref()
            .is_some_and(|active| !active.request.current(&lock(&snapshot)))
            && let Some(active) = view.inspector.take()
        {
            active.request.cancel.cancel();
            update(&snapshot, |state| state.inspector = None);
        }
        if lock(&snapshot)
            .editor_context
            .as_ref()
            .is_some_and(|report| workspace.revision() != Some(report.owner.revision))
        {
            if let Some(job) = view.editor_watch.take() {
                job.abort();
            }
            update(&snapshot, |state| state.editor_context = None);
        }
        sync_interaction(&workspace, &snapshot, &mut view, &mut jobs, &safety);
        let lost_companion = {
            let state = lock(&snapshot);
            state.companion.as_ref().is_some_and(|data| {
                let same_session = state.page == ui::Page::Chat
                    && state
                        .chat
                        .session
                        .as_ref()
                        .is_some_and(|session| session.id == data.owner.session);
                let preserving = matches!(
                    state.connection.phase,
                    ui::ConnectionPhase::Reconnecting | ui::ConnectionPhase::Ready { .. }
                );
                !(same_session && preserving)
            })
        };
        if lost_companion {
            close_companion(&snapshot, &mut view);
        }
        for account in companion::Account::ALL {
            let index = account as usize;
            if view.accounting_due[index].is_some_and(|due| due <= Instant::now()) {
                let query = companion::Query::Accounting(account);
                if view.companion_reads[query.slot()].is_some() {
                    view.accounting_due[index] = Some(Instant::now() + retry_delay(1));
                    continue;
                }
                view.accounting_due[index] = None;
                let owner = lock(&snapshot)
                    .companion
                    .as_ref()
                    .map(|data| data.owner.clone());
                if let Some(owner) = owner {
                    start_companion(
                        &workspace,
                        &snapshot,
                        &mut view,
                        &mut jobs,
                        companion::Request { owner, query },
                    );
                }
            }
        }
        if view.companion_activity_dirty && view.companion_reads[0].is_none() {
            view.companion_activity_dirty = false;
            let owner = lock(&snapshot)
                .companion
                .as_ref()
                .map(|data| data.owner.clone());
            if let Some(owner) = owner {
                start_companion(
                    &workspace,
                    &snapshot,
                    &mut view,
                    &mut jobs,
                    companion::Request {
                        owner,
                        query: companion::Query::Activity,
                    },
                );
            }
        }
        if !visible {
            if let Some(revision) = workspace.revision()
                && view.live_sessions_revision.take().is_some()
            {
                workspace.set_live_sessions(revision, vec![]);
            }
            continue;
        }
        sync_live_sessions(&workspace, &snapshot, &mut view);
        let Some(revision) = workspace.revision() else {
            continue;
        };
        let mut reads = pending_reads;
        if (reads.chat || reads.transcript)
            && lock(&snapshot)
                .chat
                .transcript_pages
                .as_ref()
                .is_some_and(|history| history.loading && history.revision == revision)
        {
            reads.transcript = false;
            reads.chat = false;
        }
        if view.selected.as_deref().is_some_and(|id| {
            workspace
                .lease(Some(revision), false)
                .is_ok_and(|lease| lease.client.session_coverage(id).is_none())
        }) {
            reads.chat = false;
            reads.cost = false;
            reads.transcript = false;
            reads.transcript_history = false;
        }
        if view.refresh.is_none()
            && (reads.transcript
                || reads.rail
                || reads.chat
                || reads.cost
                || reads.page
                || reads.project_home
                || reads.directories
                || reads.transcript_history)
        {
            pending_reads.transcript &= !reads.transcript;
            pending_reads.chat &= !reads.chat;
            pending_reads.cost &= !reads.cost;
            pending_reads.transcript_history &= !reads.transcript_history;
            pending_reads.rail = false;
            pending_reads.page = false;
            pending_reads.project_home = false;
            pending_reads.directories = false;
            read_id = read_id.wrapping_add(1);
            let request = Refresh {
                revision,
                reads,
                selected: view.selected.clone(),
                search: view.search.clone(),
                cursor: cursor.take(),
                page: lock(&snapshot).page,
            };
            let usage_force_refresh = request.page == ui::Page::Usage
                && request.reads.page
                && std::mem::take(&mut view.usage_force_refresh);
            view.active_reads = request.reads;
            let id = read_id;
            let (workspace, snapshot) = (workspace.clone(), snapshot.clone());
            let recent_models_path = recent_models_path.clone();
            let live_overlay = view.live_overlay.clone();
            view.refresh = Some(jobs.spawn(async move {
                let removed = refresh_with_overlay(
                    workspace,
                    snapshot,
                    request,
                    usage_force_refresh,
                    recent_models_path.as_deref(),
                    live_overlay,
                )
                .await;
                Job::Refresh(id, removed)
            }));
        }
    }
    jobs.shutdown().await;
}

fn retire_removed_selection(view: &mut View, removed: Option<String>) -> Option<String> {
    let removed = removed?;
    (view.selected.as_deref() == Some(removed.as_str())).then(|| view.selected.take())?
}

fn desired_live_sessions(view: &View, state: &ui::State) -> Vec<String> {
    let mut sessions = BTreeSet::new();
    if let Some(selected) = &view.selected {
        sessions.insert(selected.clone());
    }
    if let Some(companion) = &state.companion {
        sessions.insert(companion.owner.session.clone());
        if let ui::Read::Ready(shell) = &companion.shell
            && !shell.owner.is_empty()
        {
            sessions.insert(shell.owner.clone());
        }
    }
    if let ui::Read::Ready(requests) = &state.chat.requests
        && state.connection.revision() == Some(requests.revision)
    {
        for request in &requests.value {
            if matches!(
                request.kind,
                ui::RequestKind::ChildQuestion { .. }
                    | ui::RequestKind::Review(ui::ReviewKind::SubagentQuestion)
            ) && !request.owner_session_id.is_empty()
            {
                sessions.insert(request.owner_session_id.clone());
            }
        }
    }
    sessions.into_iter().collect()
}

fn sync_live_sessions(workspace: &Workspace, snapshot: &Snapshot, view: &mut View) {
    let Some(revision) = workspace.revision() else {
        view.live_sessions_revision = None;
        view.live_sessions.clear();
        return;
    };
    let desired = {
        let state = lock(snapshot);
        desired_live_sessions(view, &state)
    };
    if view.live_sessions_revision == Some(revision) && view.live_sessions == desired {
        return;
    }
    view.live_sessions_revision = Some(revision);
    view.live_sessions = desired.clone();
    workspace.set_live_sessions(revision, desired);
}

fn close_companion(snapshot: &Snapshot, view: &mut View) {
    view.accounting_due = [None; 3];
    view.accounting_attempts = [0; 3];
    view.companion_activity_dirty = false;
    for slot in &mut view.companion_reads {
        if let Some((_, job)) = slot.take() {
            job.abort();
        }
    }
    update(snapshot, |state| state.companion = None);
}

fn finish_companion(
    workspace: &Workspace,
    snapshot: &Snapshot,
    view: &mut View,
    token: u64,
    request: companion::Request,
    output: companion::Output,
) {
    let slot = &mut view.companion_reads[request.query.slot()];
    if !slot
        .as_ref()
        .is_some_and(|(expected, _)| *expected == token)
    {
        return;
    }
    *slot = None;
    publish(workspace, snapshot, request.owner.revision, |state| {
        if companion::Owner::current(state).as_ref() == Some(&request.owner)
            && state.chat.selected_session.as_ref() == Some(&request.owner.session)
            && let Some(snapshot) = &mut state.companion
            && snapshot.owner == request.owner
        {
            if let companion::Output::Accounting(account, result, spend) = &output {
                let index = *account as usize;
                if matches!(result, Err(WorkspaceError::Preparing(_)))
                    && view.accounting_attempts[index] < 6
                {
                    view.accounting_attempts[index] += 1;
                    view.accounting_due[index].get_or_insert_with(|| {
                        Instant::now() + retry_delay(view.accounting_attempts[index])
                    });
                } else {
                    view.accounting_attempts[index] = 0;
                }
                if let Some(value) = spend {
                    state.chat.cost = ui::Read::Ready(ui::AtRevision {
                        revision: request.owner.revision,
                        value: value.clone(),
                    });
                }
            }
            snapshot.finish(output);
        }
    });
}

fn accounting_event(value: Option<&Value>, data: &companion::Snapshot) -> bool {
    let Some(value) = value else {
        return true;
    };
    let event = value.get("event").unwrap_or(value);
    let kind = event
        .get("type")
        .or_else(|| event.get("typeName"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !crate::usage::invalidated(Some(value))
        && !kind.starts_with("session.step.")
        && !kind.starts_with("session.provider.request.recorded")
        && event["kind"] != "INDEX_NOTICE_TASK"
    {
        return false;
    }
    let id = event["session_id"]
        .as_str()
        .or_else(|| event["data"]["sessionID"].as_str())
        .or_else(|| event["properties"]["sessionID"].as_str())
        .or_else(|| value["durable"]["aggregateID"].as_str());
    id.is_none_or(|id| {
        id == data.owner.session || data.cost_children.iter().any(|child| child == id)
    }) || event["root_session_id"] == data.owner.session
        || event["parent_id"] == data.owner.session
}

fn companion_activity_event(value: Option<&Value>, data: &companion::Snapshot) -> bool {
    let Some(value) = value else {
        return true;
    };
    let event = value.get("event").unwrap_or(value);
    let owns = |id: &str| {
        id == data.owner.session
            || matches!(&data.activity,ui::Read::Ready(activity) if activity.children.iter().any(|child| child.session_id == id))
    };
    if let Some(index_kind) = event.get("kind").and_then(Value::as_str) {
        if !matches!(
            index_kind,
            "INDEX_NOTICE_TASK" | "INDEX_NOTICE_SHELL_CHANGED"
        ) {
            return false;
        }
        if unscoped_shell(event, index_kind) {
            return true;
        }
        return [
            event.get("session_id"),
            event.get("parent_id"),
            event.get("root_session_id"),
        ]
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .any(owns);
    }
    let kind = event
        .get("type")
        .or_else(|| event.get("typeName"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !matches!(
        kind,
        "session.task.updated"
            | "session.task.updated.1"
            | "session.shell.started"
            | "session.shell.started.1"
            | "session.shell.ended"
            | "session.shell.ended.1"
    ) {
        return false;
    }
    let props = event
        .get("data")
        .or_else(|| event.get("properties"))
        .or_else(|| event.get("payload"))
        .unwrap_or(event);
    [
        props.get("sessionID"),
        props.get("parentID"),
        value.get("durable").and_then(|value| {
            value
                .get("aggregateID")
                .or_else(|| value.get("aggregate_id"))
        }),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .any(owns)
}

fn start_meeting(
    workspace: &Workspace,
    snapshot: &Snapshot,
    jobs: &mut JoinSet<Job>,
    attempts: &mut crate::meeting::Attempts,
    request: crate::meeting::Request,
) {
    if workspace.revision() != Some(request.revision) {
        return;
    }
    let (prior, id) = {
        let mut state = lock(snapshot);
        if state.connection.revision() != Some(request.revision) {
            return;
        }
        if matches!(request.command, crate::meeting::Command::Speak(_))
            && !state.meeting.speech_ready(
                Some(request.revision),
                state.chat.selected_session.as_deref(),
            )
        {
            return;
        }
        let model = &mut snapshot.edit(&mut state).meeting;
        if !model.begin(&request) {
            return;
        }
        let id = match attempts.identify(&request) {
            Ok(id) => id,
            Err(error) => {
                model.notice = Some(error.to_string());
                model.busy = false;
                return;
            }
        };
        (model.room.clone(), id)
    };
    let workspace = workspace.clone();
    jobs.spawn(async move {
        Job::Meeting(Box::new(
            crate::meeting::execute(&workspace, request, prior, id).await,
        ))
    });
}

fn start_companion(
    workspace: &Workspace,
    snapshot: &Snapshot,
    view: &mut View,
    jobs: &mut JoinSet<Job>,
    request: companion::Request,
) {
    if workspace.revision() != Some(request.owner.revision)
        || view.selected.as_ref() != Some(&request.owner.session)
    {
        return;
    }
    let (prior, children) = {
        let mut state = lock(snapshot);
        if companion::Owner::current(&state).as_ref() != Some(&request.owner) {
            return;
        }
        let previous = state
            .companion
            .as_ref()
            .filter(|data| data.owner.session == request.owner.session)
            .cloned()
            .map(|mut data| {
                data.rebind_owner(request.owner.clone());
                data
            })
            .unwrap_or_else(|| companion::Snapshot::new(request.owner.clone()));
        let mut loading = previous.clone();
        if !loading.begin(&request.query) {
            return;
        }
        let mut children = Vec::new();
        if request.query == companion::Query::Accounting(companion::Account::Children) {
            children = previous.loaded_children(&state);
            if loading.cost_children != children {
                loading.accounting[companion::Account::Children as usize] = Default::default();
                loading.cost_children.clone_from(&children);
            }
        }
        snapshot.edit(&mut state).companion = Some(loading);
        (previous, children)
    };
    if request.query == companion::Query::Context {
        view.accounting_due = [None; 3];
        view.accounting_attempts = [0; 3];
        for account in companion::Account::ALL {
            start_companion(
                workspace,
                snapshot,
                view,
                jobs,
                companion::Request {
                    owner: request.owner.clone(),
                    query: companion::Query::Accounting(account),
                },
            );
        }
    }
    let slot = &mut view.companion_reads[request.query.slot()];
    if let Some((_, job)) = slot.take() {
        job.abort();
    }
    view.companion_sequence = view.companion_sequence.wrapping_add(1);
    let token = view.companion_sequence;
    let workspace = workspace.clone();
    *slot = Some((
        token,
        jobs.spawn(async move {
            let output = companion::read(&workspace, &request, &prior, children).await;
            Job::Companion(token, request, output)
        }),
    ));
}

fn sync_interaction(
    workspace: &Workspace,
    snapshot: &Snapshot,
    view: &mut View,
    jobs: &mut JoinSet<Job>,
    safety: &crate::live_control::Safety,
) {
    let owner = interaction::Owner::current(&lock(snapshot))
        .filter(|owner| workspace.revision() == Some(owner.revision));
    if view.interaction.as_ref().map(|flow| &flow.view.owner) != owner.as_ref() {
        if let Some(flow) = view.interaction.take() {
            flow.cancel();
        }
        view.interaction = owner.map(|owner| {
            let local = owner.local(workspace);
            interaction::Flow::new(owner, local)
        });
    }
    if let Some(flow) = &mut view.interaction
        && let Some(call) = release(flow, safety)
    {
        view.interaction_sequence = view.interaction_sequence.wrapping_add(1);
        let token = view.interaction_sequence;
        let (workspace, owner, work) = (workspace.clone(), flow.view.owner.clone(), call.clone());
        let job = match &call {
            interaction::Call::Mutation(interaction::Command::Stop(generation)) => {
                let settled = safety.settled(&owner, generation);
                jobs.spawn(async move {
                    Job::Interaction(
                        token,
                        interaction::Output::Mutation(
                            settled
                                .await
                                .unwrap_or(Err(crate::live_control::STOP_UNCONFIRMED)),
                        ),
                    )
                })
            }
            _ => jobs.spawn(async move {
                Job::Interaction(token, interaction::execute(&workspace, &owner, work).await)
            }),
        };
        flow.flight = Some((token, call, job));
    }
    let next = view.interaction.as_ref().map(|flow| &flow.view);
    let mut state = lock(snapshot);
    if state.interaction.as_ref() != next {
        snapshot.edit(&mut state).interaction = next.cloned();
    }
}

fn connection_ready(
    view: &mut View,
    snapshot: &Snapshot,
    revision: u64,
    version: String,
    pid: u32,
    mode: ui::Mode,
    source: Option<(&url::Url, &str)>,
) {
    if let Some(job) = view.attachment_job.take() {
        job.abort();
    }
    view.attachment_request = view.attachment_request.wrapping_add(1);
    view.cancel_image();
    view.cancel_artifact();
    view.cancel_artifact_save();
    view.model_request = view.model_request.wrapping_add(1);
    view.dot_thread_request = view.dot_thread_request.wrapping_add(1);
    update(snapshot, |state| {
        let reconnecting = matches!(state.connection.phase, ui::ConnectionPhase::Reconnecting);
        let same_session = view.selected.as_deref().is_some_and(|id| {
            state.chat.selected_session.as_deref() == Some(id)
                && state
                    .chat
                    .transcript_pages
                    .as_ref()
                    .is_none_or(|history| history.page.matches_source(id, source))
        });
        if !same_session {
            state.companion = None;
        }
        state.connection.mode = Some(mode);
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision,
            version,
            pid,
        };
        state.connection.cause = None;
        if !same_session && !reconnecting {
            state.dot_threads = ui::Read::Unavailable;
        }
        if let Some(dot) = &mut state.dot_thread
            && view.dot_thread.as_deref() == Some(dot.thread_id.as_str())
        {
            dot.revision = revision;
            dot.loading = true;
            dot.error = None;
        } else {
            state.dot_thread = None;
        }
        let previous = std::mem::take(&mut state.chat);
        if same_session {
            state.chat = ui::Chat {
                selected_session: view.selected.clone(),
                session: previous.session,
                transcript: previous.transcript,
                context: previous.context,
                context_transcript: previous.context_transcript,
                cost: previous.cost,
                transcript_pages: previous.transcript_pages,
                transcript_history: previous.transcript_history,
                captured_origins: previous.captured_origins,
                files: previous.files,
                pending_inputs: previous.pending_inputs,
                directories: previous.directories,
                outbox: previous.outbox,
                ..Default::default()
            };
        } else {
            state.chat = ui::Chat {
                selected_session: view.selected.clone(),
                outbox: previous.outbox,
                ..Default::default()
            };
        }
        state.attachment = None;
    });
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

fn open_session(view: &mut View, snapshot: &Snapshot, pending: &mut Reads, session_id: String) {
    open_session_with_project(view, snapshot, pending, session_id, None);
}

fn reload_scenarios(workspace: &Workspace, jobs: &mut JoinSet<Job>, view: &View) {
    let (Some(connection), Some(session)) = (workspace.revision(), view.selected.clone()) else {
        return;
    };
    let epoch = view
        .scenario_epoch
        .load(std::sync::atomic::Ordering::Acquire);
    let fence = crate::scenario_sync::Fence::new(&view.scenario_epoch, epoch);
    let workspace = workspace.clone();
    jobs.spawn(async move {
        let outcome = workspace
            .load_scenarios(connection, &session, None, &fence)
            .await;
        Job::Scenario {
            revision: connection,
            epoch,
            session,
            outcome,
        }
    });
}

fn clear_meshes(state: &mut ui::State) {
    state.meshes.clear();
    state.meshes_session.clear();
    state.meshes_connection = 0;
}

struct WorkspaceMeshes {
    workspace: Workspace,
    revision: u64,
}

impl crate::mesh_artifact::Source for WorkspaceMeshes {
    async fn resolve(
        &self,
        request: &crate::artifact::ResolveRequest,
    ) -> Result<crate::artifact::ResolvedArtifact, crate::artifact::ArtifactError> {
        self.workspace
            .artifact_resolve(self.revision, request)
            .await
    }

    async fn read(
        &self,
        request: &crate::artifact::ReadRequest,
    ) -> Result<crate::artifact::ReadResult, crate::artifact::ArtifactError> {
        self.workspace.artifact_read(self.revision, request).await
    }
}

fn open_session_with_project(
    view: &mut View,
    snapshot: &Snapshot,
    pending: &mut Reads,
    session_id: String,
    project: Option<String>,
) {
    view.pending_input_request = view.pending_input_request.wrapping_add(1);
    if let Some(job) = view.attachment_job.take() {
        job.abort();
    }
    view.attachment_request = view.attachment_request.wrapping_add(1);
    view.cancel_image();
    view.cancel_artifact();
    view.cancel_artifact_save();
    view.cancel_refresh(pending);
    view.model_request = view.model_request.wrapping_add(1);
    if view.selected.as_deref() != Some(session_id.as_str())
        && let Some(previous) = view.selected.as_deref()
    {
        lock(&view.live_overlay).clear_session(previous);
    }
    view.selected = Some(session_id);
    let epoch = view
        .scenario_epoch
        .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
        + 1;
    view.dot_thread = None;
    view.dot_thread_request = view.dot_thread_request.wrapping_add(1);
    update(snapshot, |state| {
        clear_chat(state);
        state.scenarios.clear();
        state.scenarios_session.clear();
        state.scenarios_epoch = epoch;
        state.project_home.conversation = project;
        state.dot_thread = None;
        state.chat.selected_session = view.selected.clone();
        state.attachment = None;
        clear_session_action(state);
        state.page = ui::Page::Chat;
        state.models = ui::Read::Unavailable;
    });
    sync_chat_outbox(view, snapshot);
    pending.chat = true;
    pending.transcript_history = true;
}

fn active_dot_directory(state: &ui::State) -> Option<String> {
    state
        .chat
        .session
        .as_ref()
        .and_then(|session| session.directory.clone())
        .or_else(|| {
            state
                .opened_directory
                .as_ref()
                .map(|dir| dir.value.path.clone())
        })
}

fn spawn_dot_thread_load(
    workspace: &Workspace,
    snapshot: &Snapshot,
    view: &mut View,
    jobs: &mut JoinSet<Job>,
    revision: u64,
    thread_id: String,
) {
    view.dot_thread_request = view.dot_thread_request.wrapping_add(1);
    let token = view.dot_thread_request;
    let directory = active_dot_directory(&lock(snapshot));
    let workspace = workspace.clone();
    jobs.spawn(async move {
        let (read, requests) = futures_util::join!(
            workspace.dot_thread_read(revision, &thread_id, directory.as_deref()),
            workspace.dot_thread_requests(revision, &thread_id, directory.as_deref()),
        );
        Job::DotThreadLoaded {
            token,
            revision,
            thread_id,
            read,
            requests,
        }
    });
}

fn save_attachment(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)
}

fn preview_declaration(
    state: &ui::State,
    revision: u64,
    message_id: &str,
    digest: &str,
) -> Option<(String, u64)> {
    let ui::Read::Ready(messages) = &state.chat.transcript else {
        return None;
    };
    if messages.revision != revision {
        return None;
    }
    ui::image_targets(&messages.value)
        .into_iter()
        .find(|target| target.message == message_id && target.digest == digest)
        .map(|target| (target.mime.to_owned(), target.bytes))
}

fn non_empty_string(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn format_artifact_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024. * 1024.))
    } else {
        format!("{:.2} GiB", bytes as f64 / (1024. * 1024. * 1024.))
    }
}

#[allow(clippy::too_many_arguments)]
async fn load_artifact_preview(
    workspace: &Workspace,
    revision: u64,
    session_id: &str,
    artifact_id: &str,
    resolved_path: &str,
    resource: Option<&str>,
    name: &str,
    kind: &str,
    mime: &str,
    declared_size: u64,
    expected_revision: Option<&str>,
) -> Result<crate::artifact::FilePreview, crate::artifact::ArtifactError> {
    use crate::artifact::{
        ArtifactError, ArtifactErrorKind, FileBody, FilePreview, MAX_PREVIEW_TEXT_BYTES,
        READ_CHUNK_BYTES, ReadRequest, is_text_mime,
    };

    let rel_path = resource.unwrap_or(name).to_owned();
    let mut pinned_revision = expected_revision
        .filter(|rev| !rev.is_empty())
        .map(ToOwned::to_owned);

    let text_mode = is_text_mime(mime) || kind == "report";
    let image_mode = !text_mode && crate::artifact::previewable_image(mime, declared_size);

    if !text_mode && !image_mode {
        let probe = workspace
            .artifact_read(
                revision,
                &ReadRequest {
                    session_id: session_id.to_owned(),
                    path: resolved_path.to_owned(),
                    resource: resource.map(ToOwned::to_owned),
                    offset: 0,
                    length: 0,
                    artifact_id: Some(artifact_id.to_owned()),
                    expected_revision: pinned_revision.clone(),
                },
            )
            .await?;
        let actual_revision = probe
            .revision
            .clone()
            .or(pinned_revision)
            .unwrap_or_default();
        let actual_mime = probe.mime.unwrap_or_else(|| mime.to_owned());
        return Ok(FilePreview {
            rel_path,
            name: name.to_owned(),
            kind: kind.to_owned(),
            mime: actual_mime.clone(),
            size: probe.size,
            revision: actual_revision,
            body: FileBody::Metadata {
                note: format!(
                    "{name} ({actual_mime}, {}) is verified by the runtime.",
                    format_artifact_size(probe.size)
                ),
            },
        });
    }

    let max_bytes: usize = if text_mode {
        MAX_PREVIEW_TEXT_BYTES
    } else {
        usize::try_from(declared_size.min(ui::IMAGE_PREVIEW_MAX_BYTES))
            .unwrap_or(MAX_PREVIEW_TEXT_BYTES)
    };
    let mut bytes = Vec::new();
    let mut offset: u64 = 0;
    let mut total_size;
    let mut actual_mime = mime.to_owned();

    loop {
        let remaining = max_bytes.saturating_sub(bytes.len());
        let length = if remaining == 0 {
            0
        } else {
            u32::try_from(remaining.min(READ_CHUNK_BYTES as usize)).unwrap_or(READ_CHUNK_BYTES)
        };
        let chunk = workspace
            .artifact_read(
                revision,
                &ReadRequest {
                    session_id: session_id.to_owned(),
                    path: resolved_path.to_owned(),
                    resource: resource.map(ToOwned::to_owned),
                    offset,
                    length,
                    artifact_id: Some(artifact_id.to_owned()),
                    expected_revision: pinned_revision.clone(),
                },
            )
            .await?;
        if let Some(chunk_revision) = chunk.revision.as_deref() {
            if let Some(expected) = pinned_revision.as_deref() {
                if expected != chunk_revision {
                    return Err(ArtifactError::new(
                        ArtifactErrorKind::Changed,
                        "Artifact revision changed. Refresh the preview.",
                    ));
                }
            } else {
                pinned_revision = Some(chunk_revision.to_owned());
            }
        }
        if let Some(chunk_mime) = chunk.mime {
            actual_mime = chunk_mime;
        }
        total_size = chunk.size;
        let received = chunk.data.len();
        bytes.extend_from_slice(&chunk.data);
        offset = offset.saturating_add(received as u64);
        if received == 0 || offset >= total_size || bytes.len() >= max_bytes {
            break;
        }
    }

    let final_revision = pinned_revision.unwrap_or_default();
    let body = if text_mode {
        FileBody::Text {
            text: String::from_utf8_lossy(&bytes).into_owned(),
            truncated: total_size > bytes.len() as u64,
        }
    } else if total_size <= ui::IMAGE_PREVIEW_MAX_BYTES
        && bytes.len() as u64 == total_size
        && crate::artifact::bounded_raster(&actual_mime, &bytes)
    {
        FileBody::Image {
            mime: actual_mime.clone(),
            bytes,
        }
    } else {
        FileBody::Metadata {
            note: format!(
                "{name} ({actual_mime}, {}) cannot be rendered inline safely.",
                format_artifact_size(total_size)
            ),
        }
    };

    Ok(FilePreview {
        rel_path,
        name: name.to_owned(),
        kind: kind.to_owned(),
        mime: actual_mime,
        size: total_size,
        revision: final_revision,
        body,
    })
}

#[allow(clippy::too_many_arguments)]
fn spawn_artifact_list(
    workspace: &Workspace,
    snapshot: &Snapshot,
    view: &mut View,
    jobs: &mut JoinSet<Job>,
    revision: u64,
    session_id: String,
    artifact_id: String,
    resolved_path: String,
    subpath: String,
    kind_filter: String,
    query: String,
    cursor: Option<String>,
    append: bool,
) {
    view.cancel_artifact();
    let token = view.artifact_request;
    update(snapshot, |state| {
        if let Some(artifact) = state.chat.artifact.as_mut()
            && artifact.revision == revision
            && artifact.session_id == session_id
            && let crate::artifact::ViewerContent::Folder {
                loading_more,
                selected,
                ..
            } = &mut artifact.content
        {
            *loading_more = true;
            if !append {
                *selected = None;
            }
        }
    });
    let workspace = workspace.clone();
    view.artifact_job = Some(jobs.spawn(async move {
        let outcome = workspace
            .artifact_list(
                revision,
                &crate::artifact::ListRequest {
                    session_id: session_id.clone(),
                    artifact_id: Some(artifact_id.clone()),
                    path: Some(resolved_path),
                    subpath: non_empty_string(&subpath),
                    filter: non_empty_string(&query),
                    kind: non_empty_string(&kind_filter),
                    cursor,
                    limit: Some(crate::artifact::PAGE_SIZE),
                },
            )
            .await
            .and_then(|page| {
                if page.artifact_id != artifact_id || page.subpath != subpath {
                    return Err(crate::artifact::ArtifactError::new(
                        crate::artifact::ArtifactErrorKind::Changed,
                        "Directory changed. Refresh the preview.",
                    ));
                }
                Ok(page)
            });
        Job::ArtifactList {
            token,
            revision,
            session_id,
            subpath,
            kind_filter,
            query,
            append,
            outcome,
        }
    }));
}

fn handle_artifact_command(
    workspace: &Workspace,
    snapshot: &Snapshot,
    view: &mut View,
    jobs: &mut JoinSet<Job>,
    command: crate::artifact::Command,
) {
    use crate::artifact::{
        ArtifactEntry, Command, ListRequest, LoadedTarget, PAGE_SIZE, ResolveRequest, SaveState,
        SelectedFileState, ViewerContent, ViewerState, parent_subpath,
    };

    match command {
        Command::Close => {
            view.cancel_artifact();
            view.cancel_artifact_save();
            update(snapshot, |state| {
                state.chat.artifact = None;
            });
        }
        Command::StepBack => {
            enum BackAction {
                Close,
                ClearSelected,
                Parent {
                    revision: u64,
                    session_id: String,
                    artifact_id: String,
                    resolved_path: String,
                    parent: String,
                    kind_filter: String,
                    query: String,
                },
            }
            let action = {
                let state = lock(snapshot);
                match state.chat.artifact.as_ref() {
                    Some(artifact) => match &artifact.content {
                        ViewerContent::Folder {
                            selected: Some(_), ..
                        } => BackAction::ClearSelected,
                        ViewerContent::Folder {
                            subpath,
                            kind_filter,
                            query,
                            ..
                        } => match (parent_subpath(subpath), artifact.resolved.as_ref()) {
                            (Some(parent), Some(resolved)) => BackAction::Parent {
                                revision: artifact.revision,
                                session_id: artifact.session_id.clone(),
                                artifact_id: resolved.artifact_id.clone(),
                                resolved_path: resolved.resolved_path.clone(),
                                parent,
                                kind_filter: kind_filter.clone(),
                                query: query.clone(),
                            },
                            _ => BackAction::Close,
                        },
                        _ => BackAction::Close,
                    },
                    None => BackAction::Close,
                }
            };
            match action {
                BackAction::Close => {
                    view.cancel_artifact();
                    view.cancel_artifact_save();
                    update(snapshot, |state| {
                        state.chat.artifact = None;
                    });
                }
                BackAction::ClearSelected => {
                    view.cancel_artifact();
                    update(snapshot, |state| {
                        if let Some(artifact) = state.chat.artifact.as_mut()
                            && let ViewerContent::Folder { selected, .. } = &mut artifact.content
                        {
                            *selected = None;
                            artifact.save = None;
                        }
                    });
                }
                BackAction::Parent {
                    revision,
                    session_id,
                    artifact_id,
                    resolved_path,
                    parent,
                    kind_filter,
                    query,
                } => {
                    if workspace.revision() == Some(revision)
                        && view.selected.as_deref() == Some(session_id.as_str())
                    {
                        spawn_artifact_list(
                            workspace,
                            snapshot,
                            view,
                            jobs,
                            revision,
                            session_id,
                            artifact_id,
                            resolved_path,
                            parent,
                            kind_filter,
                            query,
                            None,
                            false,
                        );
                    }
                }
            }
        }
        Command::Open {
            revision,
            session_id,
            path,
        } => {
            if workspace.revision() != Some(revision)
                || view.selected.as_deref() != Some(session_id.as_str())
            {
                return;
            }
            view.cancel_artifact();
            let token = view.artifact_request;
            update(snapshot, |state| {
                state.chat.artifact = Some(ViewerState::loading(
                    revision,
                    session_id.clone(),
                    path.clone(),
                ));
            });
            let workspace = workspace.clone();
            view.artifact_job = Some(jobs.spawn(async move {
                let outcome = async {
                    let resolved = workspace
                        .artifact_resolve(
                            revision,
                            &ResolveRequest {
                                session_id: session_id.clone(),
                                path: Some(path.clone()),
                                artifact_id: None,
                                subpath: None,
                            },
                        )
                        .await?;
                    if let Some(error) = resolved.status_error() {
                        return Err(error);
                    }
                    if resolved.kind == "directory" {
                        let list = workspace
                            .artifact_list(
                                revision,
                                &ListRequest {
                                    session_id: session_id.clone(),
                                    artifact_id: Some(resolved.artifact_id.clone()),
                                    path: Some(resolved.resolved_path.clone()),
                                    subpath: None,
                                    filter: None,
                                    kind: None,
                                    cursor: None,
                                    limit: Some(PAGE_SIZE),
                                },
                            )
                            .await?;
                        if list.artifact_id != resolved.artifact_id || !list.subpath.is_empty() {
                            return Err(crate::artifact::ArtifactError::new(
                                crate::artifact::ArtifactErrorKind::Changed,
                                "Directory changed. Refresh the preview.",
                            ));
                        }
                        Ok(LoadedTarget::Folder { resolved, list })
                    } else {
                        let preview = load_artifact_preview(
                            &workspace,
                            revision,
                            &session_id,
                            &resolved.artifact_id,
                            &resolved.resolved_path,
                            None,
                            &resolved.display_name,
                            &resolved.kind,
                            &resolved.mime,
                            resolved.size,
                            Some(&resolved.revision),
                        )
                        .await?;
                        Ok(LoadedTarget::File { resolved, preview })
                    }
                }
                .await;
                Job::ArtifactOpen {
                    token,
                    revision,
                    session_id,
                    outcome,
                }
            }));
        }
        Command::Browse {
            revision,
            session_id,
            subpath,
            kind_filter,
            query,
        } => {
            if workspace.revision() != Some(revision)
                || view.selected.as_deref() != Some(session_id.as_str())
            {
                return;
            }
            let target = {
                let state = lock(snapshot);
                state
                    .chat
                    .artifact
                    .as_ref()
                    .filter(|artifact| {
                        artifact.revision == revision && artifact.session_id == session_id
                    })
                    .and_then(|artifact| artifact.resolved.as_ref())
                    .map(|resolved| (resolved.artifact_id.clone(), resolved.resolved_path.clone()))
            };
            let Some((artifact_id, resolved_path)) = target else {
                return;
            };
            spawn_artifact_list(
                workspace,
                snapshot,
                view,
                jobs,
                revision,
                session_id,
                artifact_id,
                resolved_path,
                subpath,
                kind_filter,
                query,
                None,
                false,
            );
        }
        Command::LoadMore {
            revision,
            session_id,
        } => {
            if workspace.revision() != Some(revision)
                || view.selected.as_deref() != Some(session_id.as_str())
            {
                return;
            }
            let next = {
                let state = lock(snapshot);
                state
                    .chat
                    .artifact
                    .as_ref()
                    .filter(|artifact| {
                        artifact.revision == revision && artifact.session_id == session_id
                    })
                    .and_then(|artifact| {
                        let resolved = artifact.resolved.as_ref()?;
                        let ViewerContent::Folder {
                            subpath,
                            kind_filter,
                            query,
                            next_cursor: Some(cursor),
                            ..
                        } = &artifact.content
                        else {
                            return None;
                        };
                        Some((
                            resolved.artifact_id.clone(),
                            resolved.resolved_path.clone(),
                            subpath.clone(),
                            kind_filter.clone(),
                            query.clone(),
                            cursor.clone(),
                        ))
                    })
            };
            let Some((artifact_id, resolved_path, subpath, kind_filter, query, cursor)) = next
            else {
                return;
            };
            spawn_artifact_list(
                workspace,
                snapshot,
                view,
                jobs,
                revision,
                session_id,
                artifact_id,
                resolved_path,
                subpath,
                kind_filter,
                query,
                Some(cursor),
                true,
            );
        }
        Command::SelectEntry {
            revision,
            session_id,
            entry,
        } => {
            if workspace.revision() != Some(revision)
                || view.selected.as_deref() != Some(session_id.as_str())
            {
                return;
            }
            let target = {
                let state = lock(snapshot);
                state
                    .chat
                    .artifact
                    .as_ref()
                    .filter(|artifact| {
                        artifact.revision == revision && artifact.session_id == session_id
                    })
                    .and_then(|artifact| artifact.resolved.as_ref())
                    .map(|resolved| (resolved.artifact_id.clone(), resolved.resolved_path.clone()))
            };
            let Some((artifact_id, resolved_path)) = target else {
                return;
            };
            if entry.kind == "directory" {
                spawn_artifact_list(
                    workspace,
                    snapshot,
                    view,
                    jobs,
                    revision,
                    session_id,
                    artifact_id,
                    resolved_path,
                    entry.path,
                    String::new(),
                    String::new(),
                    None,
                    false,
                );
                return;
            }
            view.cancel_artifact();
            let token = view.artifact_request;
            let entry_for_state = entry.clone();
            update(snapshot, |state| {
                if let Some(artifact) = state.chat.artifact.as_mut()
                    && artifact.revision == revision
                    && artifact.session_id == session_id
                    && let ViewerContent::Folder { selected, .. } = &mut artifact.content
                {
                    *selected = Some(SelectedFileState::Loading {
                        entry: entry_for_state,
                    });
                    artifact.save = None;
                }
            });
            let workspace = workspace.clone();
            view.artifact_job = Some(jobs.spawn(async move {
                let outcome = load_artifact_preview(
                    &workspace,
                    revision,
                    &session_id,
                    &artifact_id,
                    &resolved_path,
                    Some(&entry.path),
                    &entry.name,
                    &entry.kind,
                    &entry.mime,
                    entry.size,
                    Some(&entry.revision),
                )
                .await;
                Job::ArtifactRead {
                    token,
                    revision,
                    session_id,
                    entry,
                    outcome,
                }
            }));
        }
        Command::OpenReport {
            revision,
            session_id,
            report_entry,
        } => {
            if workspace.revision() != Some(revision)
                || view.selected.as_deref() != Some(session_id.as_str())
            {
                return;
            }
            let target = {
                let state = lock(snapshot);
                state
                    .chat
                    .artifact
                    .as_ref()
                    .filter(|artifact| {
                        artifact.revision == revision && artifact.session_id == session_id
                    })
                    .and_then(|artifact| {
                        let resolved = artifact.resolved.as_ref()?;
                        let matching_entry = match &artifact.content {
                            ViewerContent::Folder { entries, .. } => entries
                                .iter()
                                .find(|entry| entry.path == report_entry)
                                .cloned(),
                            _ => None,
                        };
                        Some((
                            resolved.artifact_id.clone(),
                            resolved.resolved_path.clone(),
                            matching_entry,
                        ))
                    })
            };
            let Some((artifact_id, resolved_path, matching_entry)) = target else {
                return;
            };
            let entry = matching_entry.unwrap_or_else(|| {
                let name = std::path::Path::new(&report_entry)
                    .file_name()
                    .and_then(|value| value.to_str())
                    .unwrap_or(&report_entry)
                    .to_owned();
                ArtifactEntry {
                    path: report_entry.clone(),
                    name,
                    kind: "report".into(),
                    mime: "text/html".into(),
                    size: 0,
                    modified_ms: 0,
                    revision: String::new(),
                    thumbnail: None,
                }
            });
            view.cancel_artifact();
            let token = view.artifact_request;
            let entry_for_state = entry.clone();
            update(snapshot, |state| {
                if let Some(artifact) = state.chat.artifact.as_mut()
                    && artifact.revision == revision
                    && artifact.session_id == session_id
                    && let ViewerContent::Folder { selected, .. } = &mut artifact.content
                {
                    *selected = Some(SelectedFileState::Loading {
                        entry: entry_for_state,
                    });
                    artifact.save = None;
                }
            });
            let workspace = workspace.clone();
            view.artifact_job = Some(jobs.spawn(async move {
                let expected = if entry.revision.is_empty() {
                    None
                } else {
                    Some(entry.revision.as_str())
                };
                let outcome = load_artifact_preview(
                    &workspace,
                    revision,
                    &session_id,
                    &artifact_id,
                    &resolved_path,
                    Some(&entry.path),
                    &entry.name,
                    &entry.kind,
                    &entry.mime,
                    entry.size,
                    expected,
                )
                .await;
                Job::ArtifactRead {
                    token,
                    revision,
                    session_id,
                    entry,
                    outcome,
                }
            }));
        }
        Command::Play(_) | Command::PromptSaveOriginal { .. } => {}
        Command::SaveOriginal {
            revision,
            session_id,
            target,
            destination,
        } => {
            let destination_path = PathBuf::from(&destination);
            let valid = workspace.revision() == Some(revision)
                && view.selected.as_deref() == Some(session_id.as_str())
                && destination_path.is_absolute()
                && lock(snapshot)
                    .chat
                    .artifact
                    .as_ref()
                    .is_some_and(|artifact| {
                        artifact.revision == revision
                            && artifact.session_id == session_id
                            && artifact.active_save_target().as_ref() == Some(&target)
                    });
            if !valid {
                return;
            }
            view.cancel_artifact_save();
            let token = view.artifact_save_request;
            let safe_name = crate::view::safe_text(&target.name);
            update(snapshot, |state| {
                state.notice = Some(format!("Saving {safe_name}…"));
                if let Some(artifact) = state.chat.artifact.as_mut()
                    && artifact.revision == revision
                    && artifact.session_id == session_id
                {
                    artifact.save = Some(SaveState::Saving {
                        name: safe_name.clone(),
                    });
                }
            });
            let workspace = workspace.clone();
            let name = target.name.clone();
            view.artifact_save_job = Some(jobs.spawn(async move {
                let outcome = save_artifact_original(
                    &workspace,
                    revision,
                    &session_id,
                    &target,
                    destination_path.clone(),
                )
                .await;
                Job::ArtifactSave {
                    token,
                    revision,
                    session_id,
                    name,
                    destination: destination_path,
                    outcome,
                }
            }));
        }
    }
}

struct TempSaveGuard {
    path: Option<PathBuf>,
}

impl TempSaveGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempSaveGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn map_save_io_error(error: &std::io::Error) -> crate::artifact::ArtifactError {
    use crate::artifact::{ArtifactError, ArtifactErrorKind};
    if error.kind() == std::io::ErrorKind::AlreadyExists {
        ArtifactError::new(
            ArtifactErrorKind::Error,
            "That file already exists. Choose a new name and retry.",
        )
    } else {
        ArtifactError::new(
            ArtifactErrorKind::Error,
            "Could not save the artifact. Choose a new name and retry.",
        )
    }
}

async fn save_artifact_original(
    workspace: &Workspace,
    revision: u64,
    session_id: &str,
    target: &crate::artifact::SaveTarget,
    destination: PathBuf,
) -> Result<u64, crate::artifact::ArtifactError> {
    use crate::artifact::{
        ArtifactError, ArtifactErrorKind, MAX_ARTIFACT_READ_BYTES, ReadRequest, SAVE_CHUNK_BYTES,
    };
    use std::{
        io::Write,
        os::unix::fs::OpenOptionsExt,
        sync::atomic::{AtomicU64, Ordering},
    };

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

    let destination_check = destination.clone();
    let (mut file, tmp_path) = crate::runtime::spawn_blocking(move || {
        if destination_check.symlink_metadata().is_ok() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "destination already exists",
            ));
        }
        let parent = destination_check
            .parent()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "no parent"))?;
        for _ in 0..8 {
            let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let candidate = parent.join(format!(
                ".ycoding-artifact-save-{}-{seq}.tmp",
                std::process::id()
            ));
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&candidate)
            {
                Ok(file) => return Ok((file, candidate)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "could not allocate temporary save file",
        ))
    })
    .await
    .map_err(|_| ArtifactError::new(ArtifactErrorKind::Error, "Save task stopped unexpectedly."))?
    .map_err(|error| map_save_io_error(&error))?;

    let mut guard = TempSaveGuard::new(tmp_path.clone());
    let chunk_size = SAVE_CHUNK_BYTES.min(MAX_ARTIFACT_READ_BYTES);
    let mut offset: u64 = 0;
    let mut pinned_revision = target.expected_revision.clone();
    let mut expected_size: Option<u64> = None;

    loop {
        let chunk = workspace
            .artifact_read(
                revision,
                &ReadRequest {
                    session_id: session_id.to_owned(),
                    path: target.resolved_path.clone(),
                    resource: target.resource.clone(),
                    offset,
                    length: chunk_size,
                    artifact_id: Some(target.artifact_id.clone()),
                    expected_revision: pinned_revision.clone(),
                },
            )
            .await?;

        if let Some(chunk_revision) = chunk.revision.as_deref() {
            if let Some(expected) = pinned_revision.as_deref() {
                if expected != chunk_revision {
                    return Err(ArtifactError::new(
                        ArtifactErrorKind::Changed,
                        "Artifact revision changed while saving. Refresh and retry.",
                    ));
                }
            } else {
                pinned_revision = Some(chunk_revision.to_owned());
            }
        }
        match expected_size {
            None => expected_size = Some(chunk.size),
            Some(total) if total != chunk.size => {
                return Err(ArtifactError::new(
                    ArtifactErrorKind::Changed,
                    "Artifact size changed while saving. Refresh and retry.",
                ));
            }
            Some(_) => {}
        }
        let total_size = chunk.size;
        let received = chunk.data.len() as u64;
        let next_offset = offset.checked_add(received).ok_or_else(|| {
            ArtifactError::new(ArtifactErrorKind::Changed, "Artifact offset overflow.")
        })?;
        if next_offset > total_size {
            return Err(ArtifactError::new(
                ArtifactErrorKind::Changed,
                "Artifact exceeded its declared size while saving.",
            ));
        }
        if !chunk.data.is_empty() {
            let data = chunk.data;
            file = crate::runtime::spawn_blocking(move || {
                file.write_all(&data)?;
                Ok::<std::fs::File, std::io::Error>(file)
            })
            .await
            .map_err(|_| {
                ArtifactError::new(ArtifactErrorKind::Error, "Save task stopped unexpectedly.")
            })?
            .map_err(|error| map_save_io_error(&error))?;
        } else if offset < total_size {
            return Err(ArtifactError::new(
                ArtifactErrorKind::Error,
                "Artifact ended unexpectedly before all bytes were saved.",
            ));
        }
        offset = next_offset;
        if offset >= total_size {
            break;
        }
    }

    let commit_tmp = tmp_path.clone();
    let commit_dest = destination;
    crate::runtime::spawn_blocking(move || {
        file.sync_all()?;
        drop(file);
        std::fs::hard_link(&commit_tmp, &commit_dest)?;
        let _ = std::fs::remove_file(&commit_tmp);
        Ok::<(), std::io::Error>(())
    })
    .await
    .map_err(|_| ArtifactError::new(ArtifactErrorKind::Error, "Save task stopped unexpectedly."))?
    .map_err(|error| map_save_io_error(&error))?;

    guard.disarm();
    Ok(offset)
}

#[allow(clippy::too_many_arguments)]
fn finish_artifact_save(
    workspace: &Workspace,
    snapshot: &Snapshot,
    view: &mut View,
    (token, revision): (u64, u64),
    session_id: &str,
    name: String,
    destination: &std::path::Path,
    outcome: Result<u64, crate::artifact::ArtifactError>,
) {
    if token != view.artifact_save_request {
        return;
    }
    view.artifact_save_job = None;
    if workspace.revision() != Some(revision) || view.selected.as_deref() != Some(session_id) {
        return;
    }
    let safe_name = crate::view::safe_text(&name);
    let path_display = crate::view::safe_text(&destination.to_string_lossy());
    let (notice, save_state) = match outcome {
        Ok(_) => (
            format!("Saved {safe_name}."),
            crate::artifact::SaveState::Saved {
                name: safe_name,
                path: path_display,
            },
        ),
        Err(error) => (
            error.message.clone(),
            crate::artifact::SaveState::Failed {
                name: safe_name,
                error,
            },
        ),
    };
    update(snapshot, |state| {
        state.notice = Some(notice);
        if let Some(artifact) = state.chat.artifact.as_mut()
            && artifact.revision == revision
            && artifact.session_id == session_id
        {
            artifact.save = Some(save_state);
        }
    });
}

fn finish_artifact_open(
    workspace: &Workspace,
    snapshot: &Snapshot,
    view: &mut View,
    (token, revision): (u64, u64),
    session_id: &str,
    outcome: Result<crate::artifact::LoadedTarget, crate::artifact::ArtifactError>,
) {
    if token != view.artifact_request {
        return;
    }
    view.artifact_job = None;
    if workspace.revision() != Some(revision) || view.selected.as_deref() != Some(session_id) {
        return;
    }
    update(snapshot, |state| {
        let Some(artifact) = state.chat.artifact.as_mut() else {
            return;
        };
        if artifact.revision != revision || artifact.session_id != session_id {
            return;
        }
        match outcome {
            Ok(crate::artifact::LoadedTarget::Folder { resolved, list }) => {
                let report_entry = list.report_entry.or_else(|| resolved.report_entry.clone());
                artifact.title = crate::view::safe_text(&resolved.display_name);
                artifact.resolved = Some(resolved);
                artifact.save = None;
                artifact.content = crate::artifact::ViewerContent::Folder {
                    subpath: list.subpath,
                    entries: list.items,
                    total_count: list.total_count,
                    directory_revision: list.revision,
                    next_cursor: list.next_cursor,
                    report_entry,
                    kind_filter: String::new(),
                    query: String::new(),
                    loading_more: false,
                    selected: None,
                };
            }
            Ok(crate::artifact::LoadedTarget::File { resolved, preview }) => {
                artifact.title = crate::view::safe_text(&resolved.display_name);
                artifact.resolved = Some(resolved);
                artifact.save = None;
                artifact.content = crate::artifact::ViewerContent::File(preview);
            }
            Err(error) => {
                artifact.save = None;
                artifact.content = crate::artifact::ViewerContent::Error(error);
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn finish_artifact_list(
    workspace: &Workspace,
    snapshot: &Snapshot,
    view: &mut View,
    (token, revision): (u64, u64),
    session_id: &str,
    subpath: String,
    kind_filter: String,
    query: String,
    append: bool,
    outcome: Result<crate::artifact::ListResult, crate::artifact::ArtifactError>,
) {
    if token != view.artifact_request {
        return;
    }
    view.artifact_job = None;
    if workspace.revision() != Some(revision) || view.selected.as_deref() != Some(session_id) {
        return;
    }
    update(snapshot, |state| {
        let Some(artifact) = state.chat.artifact.as_mut() else {
            return;
        };
        if artifact.revision != revision || artifact.session_id != session_id {
            return;
        }
        match outcome {
            Ok(list) => {
                let fallback_report = artifact
                    .resolved
                    .as_ref()
                    .and_then(|resolved| resolved.report_entry.clone());
                match &mut artifact.content {
                    crate::artifact::ViewerContent::Folder {
                        subpath: current_subpath,
                        directory_revision,
                        entries,
                        total_count,
                        next_cursor,
                        report_entry,
                        kind_filter: current_filter,
                        query: current_query,
                        loading_more,
                        selected,
                    } => {
                        if append
                            && (*directory_revision != list.revision
                                || *current_subpath != list.subpath
                                || *total_count != list.total_count
                                || entries.iter().any(|entry| {
                                    list.items.iter().any(|item| item.path == entry.path)
                                }))
                        {
                            artifact.content = crate::artifact::ViewerContent::Error(
                                crate::artifact::ArtifactError::new(
                                    crate::artifact::ArtifactErrorKind::Changed,
                                    "Directory changed. Refresh the preview.",
                                ),
                            );
                            artifact.save = None;
                            return;
                        }
                        *directory_revision = list.revision;
                        *current_subpath = list.subpath;
                        if append {
                            entries.extend(list.items);
                        } else {
                            *entries = list.items;
                            *selected = None;
                            artifact.save = None;
                        }
                        *total_count = list.total_count;
                        *next_cursor = list.next_cursor;
                        *report_entry = list.report_entry.or(fallback_report);
                        *current_filter = kind_filter;
                        *current_query = query;
                        *loading_more = false;
                    }
                    _ => {
                        artifact.content = crate::artifact::ViewerContent::Folder {
                            subpath: if list.subpath.is_empty() {
                                subpath
                            } else {
                                list.subpath
                            },
                            entries: list.items,
                            total_count: list.total_count,
                            directory_revision: list.revision,
                            next_cursor: list.next_cursor,
                            report_entry: list.report_entry.or(fallback_report),
                            kind_filter,
                            query,
                            loading_more: false,
                            selected: None,
                        };
                    }
                }
            }
            Err(error) => {
                artifact.content = crate::artifact::ViewerContent::Error(error);
            }
        }
    });
}

fn finish_artifact_read(
    workspace: &Workspace,
    snapshot: &Snapshot,
    view: &mut View,
    (token, revision): (u64, u64),
    session_id: &str,
    entry: crate::artifact::ArtifactEntry,
    outcome: Result<crate::artifact::FilePreview, crate::artifact::ArtifactError>,
) {
    if token != view.artifact_request {
        return;
    }
    view.artifact_job = None;
    if workspace.revision() != Some(revision) || view.selected.as_deref() != Some(session_id) {
        return;
    }
    update(snapshot, |state| {
        let Some(artifact) = state.chat.artifact.as_mut() else {
            return;
        };
        if artifact.revision != revision || artifact.session_id != session_id {
            return;
        }
        if let crate::artifact::ViewerContent::Folder { selected, .. } = &mut artifact.content {
            *selected = Some(match outcome {
                Ok(preview) => crate::artifact::SelectedFileState::Ready(preview),
                Err(error) => crate::artifact::SelectedFileState::Error { entry, error },
            });
        }
    });
}

fn finish_image(
    workspace: &Workspace,
    snapshot: &Snapshot,
    view: &mut View,
    (token, revision): (u64, u64),
    key: (String, String, String),
    declared: (String, u64),
    outcome: Result<crate::client::AttachmentAsset, WorkspaceError>,
) {
    if token != view.image_request
        || workspace.revision() != Some(revision)
        || view.selected.as_deref() != Some(key.0.as_str())
    {
        return;
    }
    view.image_job = None;
    let status = match outcome {
        Ok(asset)
            if asset.mime == declared.0
                && asset.bytes.len() as u64 == declared.1
                && ui::previewable_image(&asset.mime, asset.bytes.len() as u64)
                && ui::safe_static_raster(&asset.mime, &asset.bytes) =>
        {
            ui::ImageStatus::Ready {
                mime: asset.mime,
                bytes: asset.bytes.into(),
            }
        }
        Ok(_) => {
            ui::ImageStatus::Failed("The image did not match its recorded type and size.".into())
        }
        Err(error) => ui::ImageStatus::Failed(error.to_string()),
    };
    update(snapshot, |state| {
        if let Some(index) = state.chat.image_previews.iter().position(|preview| {
            preview.revision == revision
                && (&preview.session_id, &preview.message_id, &preview.digest)
                    == (&key.0, &key.1, &key.2)
                && matches!(preview.status, ui::ImageStatus::Loading)
        }) {
            if state.chat.selected_session.as_ref() == Some(&key.0)
                && preview_declaration(state, revision, &key.1, &key.2).as_ref() == Some(&declared)
            {
                state.chat.image_previews[index].status = status;
            } else {
                state.chat.image_previews.swap_remove(index);
            }
        }
    });
}

fn finish_attachment(
    workspace: &Workspace,
    snapshot: &Snapshot,
    view: &mut View,
    target: (u64, u64, &str, &std::path::Path),
    outcome: Result<crate::client::AttachmentAsset, WorkspaceError>,
) {
    let (token, revision, session_id, path) = target;
    if token != view.attachment_request
        || workspace.revision() != Some(revision)
        || view.selected.as_deref() != Some(session_id)
    {
        return;
    }
    view.attachment_job = None;
    let notice = match outcome {
        Ok(asset) => match save_attachment(path, &asset.bytes) {
            Ok(()) => "Attachment saved.".to_owned(),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                "That file already exists. Choose a new name and retry.".to_owned()
            }
            Err(_) => "Could not save the attachment. Choose a new name and retry.".to_owned(),
        },
        Err(error) => error.to_string(),
    };
    update(snapshot, |state| {
        state.notice = Some(notice.clone());
        if let Some(attachment) = &mut state.attachment {
            attachment.pending = false;
            attachment.notice = notice;
        }
    });
}

fn request_remote_change(
    workspace: &Workspace,
    view: &mut View,
    snapshot: &Snapshot,
    jobs: &mut JoinSet<Job>,
    revision: u64,
    source: &ui::ModelSource,
    enabled: bool,
) {
    let current = {
        let state = lock(snapshot);
        !state.system_busy
            && crate::view::visible(&state.system, Some(revision))
                .filter(|system| &system.source == source)
                .and_then(|system| crate::management::remote_action(system, state.remote_pending))
                == Some(ui::SystemChange::RemoteSet(enabled))
    };
    if workspace.revision() != Some(revision) || !current {
        return;
    }
    update(snapshot, |state| state.remote_pending = Some(enabled));
    if view.remote_write.is_none() {
        begin_remote_change(workspace, view, jobs, revision, enabled);
    }
}

fn begin_remote_change(
    workspace: &Workspace,
    view: &mut View,
    jobs: &mut JoinSet<Job>,
    revision: u64,
    enabled: bool,
) {
    view.remote_epoch = view.remote_epoch.wrapping_add(1);
    view.remote_read = None;
    let write = RemoteWrite {
        revision,
        token: view.remote_epoch,
        enabled,
    };
    view.remote_write = Some(write);
    let workspace = workspace.clone();
    jobs.spawn(async move {
        Job::RemoteChanged(write, workspace.set_remote_status(revision, enabled).await)
    });
}

fn settle_remote_change(
    workspace: &Workspace,
    view: &mut View,
    snapshot: &Snapshot,
    write: RemoteWrite,
    outcome: Result<Value, WorkspaceError>,
) -> Option<bool> {
    if !view
        .remote_write
        .is_some_and(|active| active.token == write.token)
        || workspace.revision() != Some(write.revision)
    {
        return None;
    }
    view.remote_write = None;
    let pending = lock(snapshot).remote_pending;
    if let Some(enabled) = pending.filter(|enabled| *enabled != write.enabled) {
        return Some(enabled);
    }
    update(snapshot, |state| {
        state.remote_pending = None;
        if let ui::Read::Ready(system) = &mut state.system
            && system.revision == write.revision
        {
            system.value.notices.retain(|name| name != "Remote");
            match outcome {
                Ok(status) => {
                    state.notice = match (write.enabled, status["state"].as_str()) {
                        (true, Some("off")) => Some("Remote access stayed off. Check the server status before trying again.".into()),
                        (false, Some("connecting" | "on")) => Some("Remote access is still active. Refresh status before trying again.".into()),
                        _ => None,
                    };
                    system
                        .value
                        .sections
                        .insert("Remote".into(), display(status));
                }
                Err(error) => {
                    state.notice = Some(error.to_string());
                    if !matches!(error, WorkspaceError::NotSent(_)) {
                        system.value.sections.remove("Remote");
                        system.value.notices.push("Remote".into());
                    }
                }
            }
        }
    });
    None
}

fn remote_data(value: Value) -> Result<Value, WorkspaceError> {
    let data = field(&value, "data")?;
    if !matches!(
        data["state"].as_str(),
        Some("off" | "connecting" | "on" | "error")
    ) {
        return Err(INVALID_DATA);
    }
    Ok(pick(data, &["state", "message"]))
}

enum ServiceResult {
    Applied(Result<ui::SystemView, WorkspaceError>),
    Attempt(ui::ServiceAttempt),
}

fn invalidate_provider_models(
    view: &mut View,
    snapshot: &Snapshot,
    service: ui::Service,
    outcome: &Result<ServiceResult, WorkspaceError>,
) {
    if service == ui::Service::Providers && matches!(outcome, Ok(ServiceResult::Applied(_))) {
        update(snapshot, |state| invalidate_model_catalog(view, state));
    }
}

fn invalidate_model_catalog(view: &mut View, state: &mut ui::State) {
    view.model_request = view.model_request.wrapping_add(1);
    state.model_catalog_epoch = state.model_catalog_epoch.wrapping_add(1);
    state.models = ui::Read::Unavailable;
}

async fn change_service(
    workspace: &Workspace,
    revision: u64,
    source: ui::ModelSource,
    change: ui::ServiceChange,
    active: Option<ui::ServiceAttempt>,
) -> Result<ServiceResult, WorkspaceError> {
    use ui::{AttemptAction, CredentialAction, McpAction, McpSetup, ServiceChange};
    let previous = active.as_ref().map(|attempt| attempt.details.clone());
    let service = change.service();
    let native = native_source(source.clone());
    let provider = match change {
        ServiceChange::Mcp { name, action } => {
            let change = match action {
                McpAction::Connect => McpChange::Connect(name),
                McpAction::Disconnect => McpChange::Disconnect(name),
                McpAction::Remove => McpChange::Remove(name),
            };
            workspace.manage_mcp(revision, native, change).await?;
            return Ok(ServiceResult::Applied(
                read_service(workspace, revision, source, service).await,
            ));
        }
        ServiceChange::McpAdd {
            name,
            configuration,
            disabled,
        } => {
            let disabled = Some(disabled);
            let configuration = match configuration {
                McpSetup::Local { command, directory } => McpConfiguration::Local {
                    command,
                    directory,
                    disabled,
                },
                McpSetup::Remote { url } => McpConfiguration::Remote { url, disabled },
            };
            workspace
                .manage_mcp(
                    revision,
                    native,
                    McpChange::Add {
                        name,
                        configuration,
                    },
                )
                .await?;
            return Ok(ServiceResult::Applied(
                read_service(workspace, revision, source, service).await,
            ));
        }
        ServiceChange::Key {
            integration,
            key,
            label,
        } => (
            None,
            IntegrationChange::ConnectKey {
                integration,
                key,
                label,
            },
        ),
        ServiceChange::Authorize {
            integration,
            method,
            oauth,
            label,
            inputs,
        } => {
            let owner = Some(integration.clone());
            (
                owner,
                if oauth {
                    IntegrationChange::StartOAuth {
                        integration,
                        method,
                        label,
                        inputs,
                    }
                } else {
                    IntegrationChange::StartCommand {
                        integration,
                        method,
                        label,
                    }
                },
            )
        }
        ServiceChange::Attempt { id, action, code } => {
            let active =
                active
                    .filter(|attempt| attempt.id == id)
                    .ok_or(WorkspaceError::NotSent(
                        "This authorization attempt is no longer active.",
                    ))?;
            let integration = active.integration;
            let owner = Some(integration.clone());
            let change = match (active.oauth, action) {
                (true, AttemptAction::Refresh) => IntegrationChange::OAuthStatus {
                    integration,
                    attempt: id,
                },
                (true, AttemptAction::Complete) => IntegrationChange::CompleteOAuth {
                    integration,
                    attempt: id,
                    code,
                },
                (true, AttemptAction::Cancel) => IntegrationChange::CancelOAuth {
                    integration,
                    attempt: id,
                },
                (false, AttemptAction::Refresh) => IntegrationChange::CommandStatus {
                    integration,
                    attempt: id,
                },
                (false, AttemptAction::Cancel) => IntegrationChange::CancelCommand {
                    integration,
                    attempt: id,
                },
                (false, AttemptAction::Complete) => {
                    return Err(WorkspaceError::NotSent(
                        "Refresh the command authorization to check completion.",
                    ));
                }
            };
            (owner, change)
        }
        ServiceChange::DismissAttempt(_) => {
            return Err(WorkspaceError::NotSent(
                "Only finished attempts can be dismissed.",
            ));
        }
        ServiceChange::WellKnown(url) => (None, IntegrationChange::AddWellKnown(url)),
        ServiceChange::Credential { id, action, label } => {
            let change = match action {
                CredentialAction::Activate => IntegrationChange::ActivateCredential(id),
                CredentialAction::Rename => IntegrationChange::RenameCredential {
                    id,
                    label: label.ok_or(WorkspaceError::NotSent("Enter a profile label."))?,
                },
                CredentialAction::Refresh => IntegrationChange::RefreshCredential(id),
                CredentialAction::Remove => IntegrationChange::RemoveCredential(id),
            };
            (None, change)
        }
    };
    let (owner, change) = provider;
    match workspace
        .manage_integration(revision, native, change)
        .await?
        .value
    {
        IntegrationResult::Attempt { id, kind, data } => {
            let integration = owner.ok_or(INVALID_DATA)?;
            if data["status"] == "complete" {
                return Ok(ServiceResult::Applied(
                    read_service(workspace, revision, source, service).await,
                ));
            }
            let mut details = match previous {
                Some(ui::DisplayValue::Fields(fields)) => fields,
                _ => BTreeMap::new(),
            };
            if let ui::DisplayValue::Fields(fields) = display(data) {
                details.extend(fields);
            }
            details
                .entry("status".into())
                .or_insert_with(|| ui::DisplayValue::Text("pending".into()));
            Ok(ServiceResult::Attempt(ui::ServiceAttempt {
                integration,
                id,
                oauth: kind == AttemptKind::OAuth,
                details: ui::DisplayValue::Fields(details),
            }))
        }
        IntegrationResult::Applied => Ok(ServiceResult::Applied(
            read_service(workspace, revision, source, service).await,
        )),
    }
}

async fn read_voice_integrations(
    workspace: &Workspace,
    source: ui::ModelSource,
) -> Result<AtRevision<(ui::ModelSource, Vec<Value>)>, WorkspaceError> {
    let read = workspace
        .integrations(native_source(source.clone()))
        .await?;
    Ok(AtRevision {
        revision: read.revision,
        value: (source, read.value.items),
    })
}

fn settle_voice_integrations(
    state: &mut ui::State,
    current: bool,
    revision: u64,
    outcome: Result<AtRevision<(ui::ModelSource, Vec<Value>)>, WorkspaceError>,
) {
    if !current {
        return;
    }
    state.voice_integrations = match outcome {
        Ok(read) if read.revision == revision => ui::Read::Ready(ui::AtRevision {
            revision: read.revision,
            value: read.value,
        }),
        Ok(_) => ui::Read::Failed(
            "The connection changed while provider key profiles were loading. Open Voice & audio again."
                .into(),
        ),
        Err(error) => ui::Read::Failed(error.to_string()),
    };
}

async fn read_service(
    workspace: &Workspace,
    revision: u64,
    source: ui::ModelSource,
    service: ui::Service,
) -> Result<ui::SystemView, WorkspaceError> {
    let mut view = ui::SystemView {
        source: source.clone(),
        sections: BTreeMap::new(),
        notices: Vec::new(),
        pairing: None,
        dots_attachment: None,
        dots_consent_binding: None,
    };
    match service {
        ui::Service::Providers => {
            let result = workspace.integrations(native_source(source)).await?;
            if result.revision != revision {
                return Err(WorkspaceError::Read(
                    "The connection changed. Refresh providers.",
                ));
            }
            view.sections.insert(
                "Providers".into(),
                if result.value.items.is_empty() {
                    ui::DisplayValue::Text("No providers reported.".into())
                } else {
                    display(json!(result.value.items))
                },
            );
        }
        ui::Service::Mcp => {
            let result = workspace.mcp_servers(native_source(source)).await?;
            if result.revision != revision {
                return Err(WorkspaceError::Read(
                    "The connection changed. Refresh MCP servers.",
                ));
            }
            let snapshot = result.value;
            view.sections.insert(
                "MCP servers".into(),
                if snapshot.servers.is_empty() {
                    ui::DisplayValue::Text("No servers reported.".into())
                } else {
                    display(json!(snapshot.servers))
                },
            );
            if let Some(resources) = snapshot.resources {
                view.sections.insert(
                    "MCP resources".into(),
                    if resources.is_empty() {
                        ui::DisplayValue::Text("No resources reported.".into())
                    } else {
                        display(json!(resources))
                    },
                );
            }
            if let Some(templates) = snapshot.templates.filter(|items| !items.is_empty()) {
                view.sections
                    .insert("MCP templates".into(), display(json!(templates)));
            }
            if snapshot.resources_notice.is_some() {
                view.notices.push("MCP resources".into());
            }
        }
    }
    Ok(view)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SystemJobKind {
    Read,
    Change,
    Dots,
}

const DOTS_REFRESH_REQUIRED: &str = "Refresh Dots status before trying again.";

fn begin_service_read(
    view: &mut View,
    state: &mut ui::State,
    revision: u64,
    source: &ui::ModelSource,
    service: ui::Service,
    refresh: bool,
) {
    if refresh && service == ui::Service::Providers {
        invalidate_model_catalog(view, state);
    }
    let previous = crate::view::visible(&state.system, Some(revision));
    if service != ui::Service::Providers || previous.is_none_or(|system| &system.source != source) {
        state.service_attempt = None;
    }
    state.service_review_required = false;
    state.service_notice = None;
    state.system = ui::Read::Loading;
}

fn begin_system_read(state: &mut ui::State) {
    if matches!(&state.system, ui::Read::Failed(message) if message == DOTS_REFRESH_REQUIRED) {
        state.notice = None;
    }
    state.system = ui::Read::Loading;
}

fn settle_system(
    state: &mut ui::State,
    revision: u64,
    kind: SystemJobKind,
    current: bool,
    outcome: Result<ui::SystemView, WorkspaceError>,
) {
    if kind != SystemJobKind::Read {
        state.system_busy = false;
    }
    if !current {
        return;
    }
    match outcome {
        Ok(value) => state.system = ui::Read::Ready(ui::AtRevision { revision, value }),
        Err(error @ WorkspaceError::NotSent(_)) if kind == SystemJobKind::Change => {
            state.notice = Some(error.to_string());
        }
        Err(error) if kind != SystemJobKind::Read => {
            state.notice = Some(error.to_string());
            state.system = ui::Read::Failed(if kind == SystemJobKind::Dots {
                DOTS_REFRESH_REQUIRED.into()
            } else {
                "Refresh system status before trying again.".into()
            });
        }
        Err(error) => state.system = ui::Read::Failed(error.to_string()),
    }
}

fn discard_pairing_receipt(state: &mut ui::State, revision: u64, source: &ui::ModelSource) {
    if state.connection.revision() == Some(revision)
        && let ui::Read::Ready(current) = &mut state.system
        && current.revision == revision
        && &current.value.source == source
    {
        current.value.pairing = None;
    }
}

fn dots_computer_receipt(status: &Value) -> Option<ui::DotsAttachment> {
    use ycoding_schema::{DomainDecode, dots::ComputerTarget};
    let access = &status["access"];
    if access["enabled"].as_bool() != Some(true) {
        return None;
    }
    let access_revision = workspace::integer(access, "revision").ok()?;
    if access_revision > 9_007_199_254_740_991 {
        return None;
    }
    let computer = &status["computer"];
    let attached = match computer["state"].as_str()? {
        "attached" => true,
        "detached" => false,
        _ => return None,
    };
    let target = match computer.get("target") {
        Some(target) => {
            let domain = ycoding_schema::parse_json(&target.to_string()).ok()?;
            ComputerTarget::decode(&domain).ok()?;
            Some(ui::DotsTarget(target.clone()))
        }
        None => None,
    };
    Some(ui::DotsAttachment {
        attached,
        access_revision,
        target,
    })
}

fn system_view(
    source: ui::ModelSource,
    snapshot: SystemSnapshot,
    pairing: Option<BrowserPairing>,
) -> ui::SystemView {
    ui::SystemView {
        source,
        sections: snapshot
            .sections
            .into_iter()
            .map(|(name, value)| (name.to_owned(), display(value)))
            .collect(),
        notices: snapshot.notices.into_iter().map(str::to_owned).collect(),
        dots_attachment: snapshot.dots_attachment,
        dots_consent_binding: snapshot.dots_consent_binding,
        pairing: pairing.map(|pairing| ui::Pairing {
            secret: pairing.secret,
            expires_at: pairing.expires_at,
        }),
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
    update(snapshot, |state| {
        if !matches!(&state.models,ui::Read::Ready(c) if c.revision==revision && c.value.source==source)
        {
            state.models = ui::Read::Loading;
        }
    });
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

pub(crate) fn native_model(choice: ui::ModelChoice) -> workspace::ModelChoice {
    workspace::ModelChoice {
        identity: workspace::ModelIdentity {
            id: choice.identity.id,
            provider_id: choice.identity.provider_id,
        },
        variant: choice.variant,
        profile: choice.profile,
    }
}

fn ui_model_choice(choice: workspace::ModelChoice) -> ui::ModelChoice {
    ui::ModelChoice {
        identity: ui::ModelIdentity {
            id: choice.identity.id,
            provider_id: choice.identity.provider_id,
        },
        profile: choice.profile,
        variant: choice.variant,
    }
}

fn ui_models(source: ui::ModelSource, models: workspace::Models) -> ui::ModelCatalog {
    let identity = |model: workspace::ModelIdentity| ui::ModelIdentity {
        id: model.id,
        provider_id: model.provider_id,
    };
    ui::ModelCatalog {
        source,
        running: models.running,
        current: models.current.map(ui_model_choice),
        default: models.default.map(ui_model_choice),
        items: models
            .items
            .into_iter()
            .map(|model| ui::ModelItem {
                identity: identity(model.identity),
                name: model.name,
                enabled: model.enabled,
                context_limit: model.context_limit,
                variants: model.variants,
                speed: model.speed,
                profiles: model
                    .profiles
                    .into_iter()
                    .map(|profile| ui::ModelProfile {
                        name: profile.name,
                        active: profile.active,
                        variants: profile.variants,
                    })
                    .collect(),
            })
            .collect(),
    }
}

const SESSION_ACTION_UNCONFIRMED: &str =
    "The Session action was not confirmed. Reopen the Session before retrying.";
const COMPACTION_REQUESTED: &str = "Compaction requested.";

fn clear_session_action(state: &mut ui::State) {
    state.session_action.uncertain = None;
    state.session_action.note = None;
}

fn native_source(source: ui::ModelSource) -> Source {
    match source {
        ui::ModelSource::Session(id) => Source::Session(id),
        ui::ModelSource::Directory(directory) => Source::Directory(directory),
    }
}

fn clear_chat(state: &mut ui::State) {
    state.project_panel = false;
    state.project_home.conversation = None;
    state.attachment = None;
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
    let cause = match connection {
        connection::State::Reconnecting { cause, .. } => Some(cause.to_string()),
        _ => None,
    };
    let (mode, phase) = match connection {
        connection::State::Idle => (None, ui::ConnectionPhase::Idle),
        connection::State::Connecting { mode } => {
            (Some(ui_mode(mode)), ui::ConnectionPhase::Connecting)
        }
        connection::State::Reconnecting { mode, .. } => {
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
        let reconnecting = matches!(phase, ui::ConnectionPhase::Reconnecting);
        state.connection.generation = state.connection.generation.saturating_add(1);
        state.connection.mode = mode;
        state.connection.phase = phase;
        state.connection.cause = cause;
        if !reconnecting {
            state.sessions = ui::Read::Unavailable;
            state.dot_threads = ui::Read::Unavailable;
            state.dot_thread = None;
            state.workspace = ui::Read::Unavailable;
            state.projects = ui::Read::Unavailable;
            state.project_home.clear_source();
            state.project_board = None;
            state.usage = ui::Read::Unavailable;
        } else {
            state.project_home.invalidate();
        }
        let previous = std::mem::take(&mut state.chat);
        if reconnecting {
            state.chat.selected_session = previous.selected_session;
            state.chat.session = previous.session.map(|mut session| {
                session.status_known = false;
                session.running = false;
                session.waiting = false;
                session
            });
            state.chat.transcript = previous.transcript;
            state.chat.context = previous.context;
            state.chat.context_transcript = previous.context_transcript;
            state.chat.cost = previous.cost;
            state.chat.files = previous.files;
            state.chat.pending_inputs = previous.pending_inputs;
            state.chat.transcript_pages = previous.transcript_pages;
            state.chat.transcript_history = previous.transcript_history;
            state.chat.captured_origins = previous.captured_origins;
            state.chat.directories = previous.directories;
        }
        state.chat.outbox = previous.outbox;
        state.attachment = None;
        state.backend_settings = ui::Read::Unavailable;
        state.backend_settings_busy = false;
        state.backend_settings_review = false;
        state.backend_settings_notice = None;
        state.system = ui::Read::Unavailable;
        state.system_busy = false;
        state.service_attempt = None;
        state.service_notice = None;
        state.service_review_required = false;
        state.remote_pending = None;
        state.usage_clear_confirm = None;
        state.usage_clear_pending = false;
        for change in state
            .model_changes
            .values_mut()
            .filter(|change| change.failure.is_none())
        {
            change.failure = Some(WorkspaceError::NotConfirmed(
                "The connection changed during model selection.",
            ));
        }
        state.models = ui::Read::Unavailable;
        state.recent_models = None;
        state.composer = ui::Read::Unavailable;
        state.composer_files = None;
        state.pin_note = None;
        state.opened_directory = None;
        clear_session_action(state);
    });
}

fn invalidate_head(snapshot: &Snapshot, revision: u64, id: &str, seq: Option<u64>) {
    let mut state = lock(snapshot);
    if state.connection.revision() == Some(revision)
        && let Some(history) = &state.chat.transcript_pages
        && history.page.session == id
        && history.page.head.is_some()
        && (seq.is_none() || seq > history.page.watermark)
        && let Some(history) = &mut snapshot.edit(&mut state).chat.transcript_pages
    {
        history.page.head = None;
    }
}

fn publish_stream(
    workspace: &Workspace,
    snapshot: &Snapshot,
    view: &View,
    revision: u64,
    id: &str,
) {
    if workspace.revision() != Some(revision) || view.selected.as_deref() != Some(id) {
        return;
    }
    let mut state = lock(snapshot);
    if state.connection.revision() != Some(revision)
        || state.chat.selected_session.as_deref() != Some(id)
        || !matches!(&state.chat.transcript, ui::Read::Ready(messages) if messages.revision == revision)
    {
        return;
    }
    let overlay = lock(&view.live_overlay);
    if overlay.has_live_messages(id)
        && let ui::Read::Ready(messages) = &mut snapshot.edit(&mut state).chat.transcript
    {
        overlay.apply_to_messages(id, &mut messages.value);
    }
}

fn invalidation(value: Option<&Value>, selected: Option<&str>) -> Reads {
    let Some(value) = value else {
        return Reads::ALL;
    };
    let event = value
        .get("event")
        .filter(|event| event.is_object())
        .unwrap_or(value);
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
        if let Some(index_kind) = event.get("kind").and_then(Value::as_str)
            && index_kind.starts_with("INDEX_NOTICE_")
        {
            return index_invalidation(event, index_kind, selected);
        }
        return Reads::ALL;
    }
    if matches!(
        kind,
        "session.interaction.changed" | "session.autonomy.updated" | "session.autonomy.updated.1"
    ) {
        return Reads::default();
    }
    if crate::live_overlay::is_fragment(value) {
        return Reads::default();
    }
    let rail = kind.starts_with("session.") || kind.starts_with("session_");
    let task_changed = matches!(kind, "session.task.updated" | "session.task.updated.1")
        && !matches!(
            payload["change"]["type"].as_str(),
            Some("progressed" | "backgrounded")
        );
    let family_request = (kind.starts_with("guardrail.")
        || kind.starts_with("permission.")
        || kind.starts_with("question.")
        || kind.starts_with("form.")
        || kind.starts_with("session.review."))
        && payload.get("rootSessionID").and_then(Value::as_str) == selected;
    let chat = selected.is_some()
        && (selected == session || (rail && session.is_none()) || task_changed || family_request);
    let directories = kind.starts_with("project.") || kind.starts_with("location.");
    Reads {
        transcript: false,
        rail,
        chat,
        cost: false,
        page: chat || directories,
        project_home: false,
        directories,
        transcript_history: selected.is_some()
            && selected == session
            && crate::client::transcript_event_kind(kind),
    }
}

fn unscoped_shell(event: &Value, index_kind: &str) -> bool {
    index_kind == "INDEX_NOTICE_SHELL_CHANGED"
        && ["session_id", "parent_id", "root_session_id"]
            .iter()
            .all(|field| event[*field].as_str().is_none())
}

fn index_invalidation(event: &Value, index_kind: &str, selected: Option<&str>) -> Reads {
    let session = event.get("session_id").and_then(Value::as_str);
    let parent = event.get("parent_id").and_then(Value::as_str);
    let root = event.get("root_session_id").and_then(Value::as_str);
    let event_type = event
        .get("event_type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match index_kind {
        "INDEX_NOTICE_SESSION_STATE" | "INDEX_NOTICE_SESSION_LIFECYCLE" => {
            let chat = selected.is_some() && (selected == session || session.is_none());
            Reads {
                transcript: false,
                rail: true,
                chat,
                cost: false,
                page: chat,
                project_home: false,
                directories: false,
                transcript_history: selected.is_some()
                    && selected == session
                    && !event_type.is_empty()
                    && crate::client::transcript_event_kind(event_type),
            }
        }
        "INDEX_NOTICE_ATTENTION" => {
            let chat = selected.is_some()
                && (selected == session || selected == root || session.is_none());
            Reads {
                transcript: false,
                rail: true,
                chat,
                cost: false,
                page: chat,
                project_home: false,
                directories: false,
                transcript_history: false,
            }
        }
        "INDEX_NOTICE_TASK" => {
            let detail = event.get("detail").and_then(Value::as_str);
            let task_changed = event
                .get("task_completed")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || !matches!(detail, Some("progressed" | "backgrounded"));
            let related = selected.is_some()
                && (selected == session || selected == parent || selected == root);
            Reads {
                transcript: false,
                rail: true,
                chat: related && task_changed,
                cost: false,
                page: related,
                project_home: false,
                directories: false,
                transcript_history: false,
            }
        }
        "INDEX_NOTICE_COORDINATION" => {
            let chat = selected.is_some() && (selected == session || selected == root);
            Reads {
                transcript: false,
                rail: true,
                chat,
                cost: false,
                page: true,
                project_home: false,
                directories: false,
                transcript_history: false,
            }
        }
        "INDEX_NOTICE_PROJECT_INVALIDATED" => Reads {
            transcript: false,
            rail: false,
            chat: false,
            cost: false,
            page: true,
            project_home: false,
            directories: true,
            transcript_history: false,
        },
        "INDEX_NOTICE_GLOBAL_FORM" => {
            let chat = selected.is_some() && (selected == session || session.is_none());
            Reads {
                transcript: false,
                rail: true,
                chat,
                cost: false,
                page: true,
                project_home: false,
                directories: false,
                transcript_history: false,
            }
        }
        "INDEX_NOTICE_SHELL_CHANGED" | "INDEX_NOTICE_PTY_CHANGED" => {
            let chat = selected.is_some() && (selected == session || selected == root);
            Reads {
                transcript: false,
                rail: false,
                chat,
                cost: false,
                page: chat || selected.is_some() && unscoped_shell(event, index_kind),
                project_home: false,
                directories: false,
                transcript_history: false,
            }
        }
        "INDEX_NOTICE_USAGE_UPDATED" => Reads {
            cost: selected.is_some() && (session.is_none() || selected == session),
            ..Reads::default()
        },
        "INDEX_NOTICE_QUOTA_PACE"
        | "INDEX_NOTICE_CHROME_INVALIDATED"
        | "INDEX_NOTICE_MCP_INVALIDATED" => Reads::default(),
        _ => Reads {
            rail: true,
            ..Reads::default()
        },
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

#[cfg(test)]
async fn refresh(workspace: Workspace, snapshot: Snapshot, request: Refresh) -> Option<String> {
    refresh_with_usage(workspace, snapshot, request, false, None).await
}

fn usage_clear_admission(
    state: &mut ui::State,
    revision: u64,
    target: &crate::usage::IncidentTarget,
    confirm: bool,
) -> Option<crate::usage::GuidanceClear> {
    if state.page != ui::Page::Usage
        || state.usage_query.view != crate::usage::View::Incidents
        || state.usage_clear_pending
    {
        return None;
    }
    let ui::Read::Ready(report) = &state.usage else {
        return None;
    };
    let clear = report
        .value
        .guidance_clear
        .as_ref()
        .filter(|clear| report.revision == revision && &clear.target == target)?;
    if !confirm {
        state.usage_clear_confirm = Some(clear.clone());
        return None;
    }
    let confirmation = state.usage_clear_confirm.take();
    if confirmation.as_ref() != Some(clear) {
        return None;
    }
    state.usage_clear_pending = true;
    state.usage_error = None;
    confirmation
}

#[cfg(test)]
async fn refresh_with_usage(
    workspace: Workspace,
    snapshot: Snapshot,
    request: Refresh,
    usage_force_refresh: bool,
    recent_models_path: Option<&std::path::Path>,
) -> Option<String> {
    refresh_with_overlay(
        workspace,
        snapshot,
        request,
        usage_force_refresh,
        recent_models_path,
        Arc::default(),
    )
    .await
}

async fn refresh_with_overlay(
    workspace: Workspace,
    snapshot: Snapshot,
    request: Refresh,
    usage_force_refresh: bool,
    recent_models_path: Option<&std::path::Path>,
    live_overlay: Arc<Mutex<crate::live_overlay::TranscriptOverlay>>,
) -> Option<String> {
    let removed = std::sync::Mutex::new(None::<String>);
    let session_coverage = request.selected.as_deref().and_then(|id| {
        let lease = workspace.lease(Some(request.revision), false).ok()?;
        Some((lease.client.session_coverage(id)?, lease.client))
    });
    let covered = |id: &str| {
        session_coverage
            .as_ref()
            .is_some_and(|(serial, client)| client.session_coverage(id) == Some(*serial))
    };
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
        let dot_directory = active_dot_directory(&lock(&snapshot));
        if !append {
            update(&snapshot, |state| {
                if !matches!(state.sessions, ui::Read::Ready(_)) {
                    state.sessions = ui::Read::Loading;
                }
            });
        }
        let dot_threads_future = async {
            if append {
                None
            } else {
                Some(
                    workspace
                        .dot_threads(request.revision, dot_directory.as_deref())
                        .await,
                )
            }
        };
        let (sessions, (running, waiting), dot_threads) = futures_util::join!(
            workspace.sessions(PageInput {
                search: request.search.clone(),
                cursor: request.cursor.clone(),
            }),
            workspace.directory_activity(request.revision),
            dot_threads_future,
        );
        publish(&workspace, &snapshot, request.revision, |state| {
            let known: HashMap<String, (bool, bool)> = match &state.sessions {
                ui::Read::Ready(page) => page
                    .value
                    .items
                    .iter()
                    .filter(|row| row.status_known)
                    .map(|row| (row.id.clone(), (row.running, row.waiting)))
                    .collect(),
                _ => HashMap::new(),
            };
            if let Some(dot_threads) = dot_threads {
                match dot_threads {
                    Ok(threads) if threads.revision == request.revision => {
                        if let Some(active) = &mut state.dot_thread
                            && active.revision == request.revision
                            && let Some(updated) = threads
                                .value
                                .iter()
                                .find(|item| item.thread_id == active.thread_id)
                        {
                            active.thread = Some(updated.clone());
                        }
                        state.dot_threads = ui::Read::Ready(ui::AtRevision {
                            revision: threads.revision,
                            value: threads.value,
                        });
                    }
                    _ => {
                        state.dot_threads = ui::Read::Unavailable;
                    }
                }
            }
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
                for row in &mut items {
                    let last = known.get(&row.id);
                    row.running = match &running {
                        Some(ids) => ids.contains(&row.id),
                        None => last.is_some_and(|known| known.0),
                    };
                    row.waiting = match &waiting {
                        Some(ids) => ids.contains(&row.id),
                        None => last.is_some_and(|known| known.1),
                    };
                    row.status_known = (running.is_some() && waiting.is_some()) || last.is_some();
                }
                ui::SessionPage {
                    items,
                    next: page.next,
                }
            });
        });
    };
    let conversation = Box::pin(async {
        let Some(id) = request
            .selected
            .as_deref()
            .filter(|id| (request.reads.chat || request.reads.transcript) && covered(id))
        else {
            return;
        };
        publish(&workspace, &snapshot, request.revision, |state| {
            if state.chat.selected_session.as_deref() != Some(id) {
                return;
            }
            let source = session_coverage
                .as_ref()
                .and_then(|(_, client)| client.snapshot_source());
            if state
                .chat
                .transcript_pages
                .as_ref()
                .is_some_and(|history| !history.page.matches_source(id, source))
            {
                state.chat.transcript_pages = None;
                state.chat.transcript = ui::Read::Unavailable;
                state.chat.transcript_history = None;
                state.chat.captured_origins = ui::Read::Unavailable;
                state.chat.context = ui::Read::Unavailable;
                state.chat.context_transcript = ui::Read::Unavailable;
                state.chat.transcript_refresh_error = None;
            }
            if !matches!(state.chat.transcript, ui::Read::Ready(_)) {
                state.chat.transcript = ui::Read::Loading;
            }
            if !matches!(state.chat.context, ui::Read::Ready(_)) {
                state.chat.context = ui::Read::Loading;
            }
            if !matches!(state.chat.context_transcript, ui::Read::Ready(_)) {
                state.chat.context_transcript = ui::Read::Loading;
            }
            if request.reads.chat {
                if !matches!(state.chat.requests, ui::Read::Ready(_)) {
                    state.chat.requests = ui::Read::Loading;
                }
                if !matches!(state.chat.pending_inputs, ui::Read::Ready(_)) {
                    state.chat.pending_inputs = ui::Read::Loading;
                }
                if !matches!(state.chat.files, ui::Read::Ready(_)) {
                    state.chat.files = ui::Read::Loading;
                }
                if !matches!(state.chat.revert, ui::Read::Ready(_)) {
                    state.chat.revert = ui::Read::Loading;
                }
            }
        });
        let transcript = async {
            let lease = workspace.lease(Some(request.revision), false)?;
            let (head, coverage) = lease
                .client
                .snapshot_source()
                .map(|(origin, epoch)| {
                    let state = lock(&snapshot);
                    let resident = resident_head(&state, id);
                    (
                        lease.client.snapshot_head_source().map(|_| {
                            resident
                                .and_then(|history| history.page.known_head(id, origin, epoch))
                                .unwrap_or_default()
                                .to_owned()
                        }),
                        resident
                            .and_then(|history| history.page.coverage())
                            .filter(|window| window.matches(origin, id, epoch))
                            .or_else(|| lock(&snapshot.windows).get(origin, id, epoch)),
                    )
                })
                .unwrap_or_default();
            let result = workspace
                .transcript_head(&lease, id, head.as_deref(), coverage.as_ref())
                .await?;
            if result.1.is_unchanged()
                && !resident_head(&lock(&snapshot), id)
                    .is_some_and(|history| history.page.accepts_head(&result.1))
            {
                return workspace
                    .transcript_head(&lease, id, None, coverage.as_ref())
                    .await;
            }
            Ok(result)
        }
        .await;
        let apply_header = |state: &mut ui::State, session: workspace::SessionRecord| {
            if state
                .model_changes
                .get(&session.item.id)
                .is_some_and(|change| {
                    matches!(change.failure, Some(WorkspaceError::NotConfirmed(_)))
                        && session.model_choice.as_ref()
                            == Some(&native_model(change.choice.clone()))
                })
            {
                state.model_changes.remove(&session.item.id);
            }
            state.chat.tool_session = Some(session_tools::Session::from(&session));
            if let ui::Read::Ready(catalog) = &mut state.models
                && catalog.revision == request.revision
                && matches!(&catalog.value.source, ui::ModelSource::Session(owner) if owner == &session.item.id)
            {
                catalog.value.current = session.model_choice.map(ui_model_choice);
            }
            state.chat.revert = ui::Read::Ready(ui::AtRevision {
                revision: request.revision,
                value: session.item.revert.clone(),
            });
            let mut row = session_row(session.item);
            if let Some(previous) = &state.chat.session {
                row.status_known = previous.status_known;
                row.running = previous.running;
                row.waiting = previous.waiting;
            }
            state.chat.session = Some(row);
        };
        let mut needs_header = false;
        let mut changed_recent = None;
        publish(&workspace, &snapshot, request.revision, |state| {
            if !covered(id)
                || state.chat.selected_session.as_deref() != Some(id)
                || state
                    .chat
                    .session
                    .as_ref()
                    .is_some_and(|session| session.id != id)
            {
                return;
            }
            if matches!(&transcript, Err(WorkspaceError::SessionRemoved)) {
                lock(&live_overlay).clear_session(id);
                clear_chat(state);
                clear_session_action(state);
                state.page = ui::Page::Sessions;
                state.notice = Some(WorkspaceError::SessionRemoved.to_string());
                if let Ok(mut slot) = removed.lock() {
                    *slot = Some(id.to_owned());
                }
                return;
            }
            let matched = transcript
                .as_ref()
                .is_ok_and(|(_, page)| page.is_unchanged());
            if matched
                && !transcript
                    .as_ref()
                    .is_ok_and(|(_, page)| revalidate_transcript(state, id, request.revision, page))
            {
                return;
            }
            let model = transcript
                .as_ref()
                .ok()
                .and_then(|(header, _)| header.item.model.clone());
            needs_header = request.reads.chat && transcript.is_err();
            if matched {
                if let Ok((header, _)) = transcript {
                    apply_header(state, header);
                }
                if let Some(history) = resident_head(state, id) {
                    lock(&snapshot.windows).remember(&history.page);
                }
                state.chat.transcript_refresh_error = None;
                if let ui::Read::Ready(context) = &mut state.chat.context
                    && let Some(report) = &mut context.value
                    && report.stale.is_none()
                    && model.is_some_and(|model| {
                        model.id != report.model || model.provider_id != report.provider
                    })
                {
                    report.stale = Some("The model changed after the last report.");
                }
                return;
            }
            let generation = state.connection.generation;
            let transcript = transcript.and_then(|(header, page)| {
                let resident = state.chat.transcript_pages.as_ref().filter(|history| {
                    history.revision == request.revision && history.generation == generation
                });
                let prepend = resident.map_or(0, |history| history.prepend);
                let page = workspace::transcript_paging::Page::refresh(
                    resident.map(|history| &history.page),
                    page,
                )?;
                Ok(AtRevision {
                    revision: request.revision,
                    value: (Workspace::project_transcript(page)?, prepend, header),
                })
            });
            if let Err(error) = &transcript
                && state
                    .chat
                    .transcript_pages
                    .as_ref()
                    .is_some_and(|history| history.page.session == id)
                && matches!(&state.chat.transcript, ui::Read::Ready(rows) if !rows.value.is_empty())
            {
                state.chat.transcript_refresh_error = Some(error.to_string());
                return;
            }
            state.chat.transcript_refresh_error = None;
            state.chat.transcript = to_read(transcript, |(mut transcript, prepend, header)| {
                apply_header(state, header);
                let recent = state.recent_models.get_or_insert_with(|| ui::AtRevision {
                    revision: request.revision,
                    value: Vec::new(),
                });
                if recent.revision != request.revision {
                    recent.revision = request.revision;
                    recent.value.clear();
                }
                let prior = recent.value.clone();
                crate::model_picker::record_usage(
                    &mut recent.value,
                    transcript
                        .model_usage
                        .into_iter()
                        .map(|(at, choice)| (at, ui_model_choice(choice))),
                );
                if recent.value != prior && recent_models_path.is_some() {
                    changed_recent = Some(recent.value.clone());
                }
                state.chat.context = match transcript.context {
                    Ok(report) => ui::Read::Ready(ui::AtRevision {
                        revision: request.revision,
                        value: report.map(|mut report| {
                            if report.stale.is_none()
                                && model.is_some_and(|model| {
                                    model.id != report.model || model.provider_id != report.provider
                                })
                            {
                                report.stale = Some("The model changed after the last report.");
                            }
                            report
                        }),
                    }),
                    Err(error) => ui::Read::Failed(error.to_string()),
                };
                state.chat.context_transcript = ui::Read::Ready(ui::AtRevision {
                    revision: request.revision,
                    value: transcript.context_transcript,
                });
                let mut messages: Vec<ui::Message> = transcript
                    .messages
                    .into_iter()
                    .map(ui_transcript_message)
                    .collect();
                let mut overlay = lock(&live_overlay);
                overlay.reconcile_snapshot(id, &transcript.page.messages);
                if overlay.has_live_messages(id) {
                    transcript.page.head = None;
                }
                overlay.apply_to_messages(id, &mut messages);
                lock(&snapshot.windows).remember(&transcript.page);
                state.chat.transcript_pages = Some(ui::TranscriptPages {
                    revision: request.revision,
                    generation,
                    page: transcript.page,
                    loading: false,
                    error: None,
                    prepend,
                });
                messages
            });
            if let ui::Read::Failed(error) = &state.chat.transcript {
                state.chat.context = ui::Read::Failed(error.clone());
                state.chat.context_transcript = ui::Read::Failed(error.clone());
            } else if let ui::Read::Ready(rows) = &state.chat.transcript {
                confirm_send_receipt(
                    &mut state.send,
                    id,
                    rows.value.iter().map(|message| message.id.as_str()),
                );
            }
        });
        if needs_header
            && covered(id)
            && let Ok(lease) = workspace.lease(Some(request.revision), false)
        {
            let session = workspace.session_at(&lease, id).await;
            publish(&workspace, &snapshot, request.revision, |state| {
                if !covered(id) || state.chat.selected_session.as_deref() != Some(id) {
                    return;
                }
                match session {
                    Ok(session) => apply_header(state, session),
                    Err(error) => {
                        state.chat.tool_session = None;
                        state.chat.revert = ui::Read::Failed(error.to_string());
                        state.notice = Some(error.to_string());
                    }
                }
            });
        }
        if let (Some(path), Some(recent)) = (recent_models_path, changed_recent) {
            let _ = preferences::save_recent_models(path, &recent);
        }
    });
    let chat = async {
        let Some(id) = request
            .selected
            .as_deref()
            .filter(|id| request.reads.chat && covered(id))
        else {
            return conversation.await;
        };
        let ((), pending, inputs, files, running) = futures_util::join!(
            conversation,
            workspace.pending(id),
            workspace.pending_inputs(id),
            workspace.file_changes(id),
            async {
                let lease = workspace.lease(Some(request.revision), false)?;
                workspace.running_at(&lease, id).await
            }
        );
        publish(&workspace, &snapshot, request.revision, |state| {
            if !covered(id) || state.chat.selected_session.as_deref() != Some(id) {
                return;
            }
            let requests = to_read(pending, |pending| {
                crate::view::filter_pending_requests(pending.data.into_rows())
            });
            if let Some(row) = &mut state.chat.session {
                row.status_known = running.is_ok();
                row.running = running.unwrap_or(false);
                row.waiting =
                    matches!(&requests, ui::Read::Ready(items) if !items.value.is_empty());
            }
            state.chat.requests = requests;
            state.chat.pending_inputs = to_read(inputs, |inputs| inputs.data);
            if let ui::Read::Ready(items) = &state.chat.pending_inputs {
                confirm_send_receipt(
                    &mut state.send,
                    id,
                    items.value.iter().map(|item| item.id.as_str()),
                );
            }
            state.chat.files = to_read(files, |files| files.data);
        });
    };
    let captured_origins = async {
        let Some(id) = request.selected.as_deref().filter(|id| {
            covered(id)
                && request.page == ui::Page::Chat
                && (request.reads.chat || request.reads.transcript_history)
        }) else {
            return;
        };
        let owner = companion::Owner {
            revision: request.revision,
            generation: lock(&snapshot).connection.generation,
            session: id.into(),
        };
        let directory = lock(&snapshot)
            .chat
            .session
            .as_ref()
            .filter(|session| session.id == id)
            .and_then(|session| session.directory.clone());
        let result = crate::runtime::timeout(
            std::time::Duration::from_secs(5),
            crate::captured_origin::read(&workspace, owner.clone(), directory.as_deref()),
        )
        .await;
        publish(&workspace, &snapshot, request.revision, |state| {
            if covered(id)
                && state.page == ui::Page::Chat
                && state.connection.generation == owner.generation
                && state.chat.selected_session.as_ref() == Some(&owner.session)
            {
                state.chat.captured_origins = match result {
                    Ok(Ok(data)) => ui::Read::Ready(Arc::new(data)),
                    Ok(Err(error)) => ui::Read::Failed(error.to_string()),
                    Err(_) => ui::Read::Failed("Captured changes read timed out.".into()),
                };
            }
        });
    };
    let cost = async {
        let Some(id) = request.selected.as_deref().filter(|id| {
            covered(id)
                && request.page == ui::Page::Chat
                && (request.reads.chat || request.reads.cost)
        }) else {
            return;
        };
        let managed = |state: &ui::State| {
            state.companion.as_ref().is_some_and(|data| {
                data.owner.session == id
                    && data.owner.revision == request.revision
                    && !matches!(data.context, ui::Read::Unavailable)
            })
        };
        if managed(&lock(&snapshot)) {
            return;
        }
        let result = crate::usage::read_session_spend(&workspace, request.revision, id).await;
        publish(&workspace, &snapshot, request.revision, |state| {
            if state.chat.selected_session.as_deref() != Some(id) || managed(state) {
                return;
            }
            match result {
                Ok(value) => {
                    state.chat.cost = ui::Read::Ready(ui::AtRevision {
                        revision: request.revision,
                        value,
                    });
                }
                Err(error) => {
                    if !matches!(
                        &state.chat.cost,
                        ui::Read::Ready(existing) if existing.revision == request.revision
                    ) {
                        state.chat.cost = ui::Read::Failed(error.to_string());
                    }
                }
            }
        });
    };
    let transcript_history = async {
        let Some(id) = request.selected.as_deref().filter(|id| {
            request.reads.transcript_history && request.page == ui::Page::Chat && covered(id)
        }) else {
            return;
        };
        let generation = lock(&snapshot).connection.generation;
        publish(&workspace, &snapshot, request.revision, |state| {
            if !state
                .chat
                .transcript_history
                .as_ref()
                .is_some_and(|history| {
                    history.session_id == id && matches!(history.notices, ui::Read::Ready(_))
                })
            {
                state.chat.transcript_history = Some(ui::TranscriptHistory {
                    session_id: id.into(),
                    revision: request.revision,
                    generation,
                    notices: ui::Read::Loading,
                });
            }
        });
        let result = workspace.transcript_history(request.revision, id).await;
        publish(&workspace, &snapshot, request.revision, |state| {
            if covered(id)
                && state.connection.generation == generation
                && state.page == ui::Page::Chat
                && let Some(history) = &mut state.chat.transcript_history
                && history.session_id == id
            {
                history.revision = request.revision;
                history.generation = generation;
                history.notices = match result {
                    Ok(notices) => ui::Read::Ready(notices),
                    Err(error) => ui::Read::Failed(error.to_string()),
                };
            }
        });
    };
    let directories = async {
        if !request.reads.directories {
            return;
        }
        update(&snapshot, |state| {
            if !matches!(state.chat.directories, ui::Read::Ready(_)) {
                state.chat.directories = ui::Read::Loading;
            }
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
        if request.reads.page && request.page == ui::Page::Chat && lock(&snapshot).project_panel {
            publish(&workspace, &snapshot, request.revision, |state| {
                if crate::view::visible(&state.projects, Some(request.revision)).is_none() {
                    state.projects = ui::Read::Loading;
                }
            });
            let result = async {
                let lease = workspace.lease(Some(request.revision), false)?;
                let groups = workspace.coordination_groups(&lease).await?;
                Ok(lease.at(groups))
            }
            .await;
            publish(&workspace, &snapshot, request.revision, |state| {
                if state.page == ui::Page::Chat && state.project_panel {
                    state.projects = to_read(result, |groups| {
                        groups
                            .iter()
                            .filter_map(crate::members::parse_group)
                            .collect()
                    });
                }
            });
            return;
        }
        if request.page == ui::Page::Projects {
            if request.reads.page
                && !refresh_project_catalog(&workspace, &snapshot, request.revision).await
            {
                return;
            }
            if request.reads.page || request.reads.project_home {
                refresh_project_home(&workspace, &snapshot, request.revision).await;
            }
            return;
        }
        if !request.reads.page
            || matches!(
                request.page,
                ui::Page::Chat | ui::Page::Sessions | ui::Page::DotThreads | ui::Page::Settings
            )
        {
            return;
        }
        if request.page == ui::Page::Team {
            let Some(master) = request.selected.as_deref() else {
                return;
            };
            publish(&workspace, &snapshot, request.revision, |state| {
                if state.page == ui::Page::Team
                    && !matches!(&state.team, ui::Read::Ready(team) if team.value.session_id == master)
                {
                    state.team = ui::Read::Loading;
                }
            });
            let result = read_team(&workspace, request.revision, master, None).await;
            publish(&workspace, &snapshot, request.revision, |state| {
                if state.page == ui::Page::Team {
                    if let Ok(team) = &result {
                        state.team_controls.observe(team, request.revision);
                    }
                    state.team = match result {
                        Ok(team) => ui::Read::Ready(ui::AtRevision {
                            revision: request.revision,
                            value: team,
                        }),
                        Err(error) => ui::Read::Failed(error.to_string()),
                    };
                }
            });
            return;
        }
        if request.page == ui::Page::Usage {
            let query = {
                let mut state = lock(&snapshot);
                if state.page != ui::Page::Usage
                    || state.connection.revision() != Some(request.revision)
                {
                    return;
                }
                if !matches!(state.usage, ui::Read::Ready(_) | ui::Read::Loading) {
                    snapshot.edit(&mut state).usage = ui::Read::Loading;
                }
                state.usage_query.clone()
            };
            let mut result = crate::usage::read(
                &workspace,
                request.revision,
                request.selected.as_deref(),
                &query,
                usage_force_refresh,
            )
            .await;
            publish(&workspace, &snapshot, request.revision, |state| {
                if state.page == ui::Page::Usage && state.usage_query == query {
                    match (&mut state.usage, &mut result) {
                        (ui::Read::Ready(prior), Ok(next))
                            if prior.revision == request.revision
                                && (next.value.preparing
                                    || next.value.freshness
                                        == crate::usage::Freshness::Unavailable)
                                && (!prior.value.preparing || next.value.rows.is_empty())
                                && (!prior.value.rows.is_empty()
                                    || prior.value.ledger.is_some()) =>
                        {
                            let updating = next.value.preparing
                                && !matches!(
                                    prior.value.freshness,
                                    crate::usage::Freshness::Stale
                                        | crate::usage::Freshness::Unavailable
                                        | crate::usage::Freshness::Loading
                                );
                            if !updating {
                                prior.value.retain_sample();
                                prior.value.freshness = crate::usage::Freshness::Stale;
                            }
                            prior.value.preparing = updating;
                            prior.value.status = next.value.status.take();
                            prior.value.guidance_clear = None;
                            state.usage_clear_confirm = None;
                        }
                        (ui::Read::Ready(prior), Err(error))
                            if prior.revision == request.revision =>
                        {
                            prior.value.retain_sample();
                            prior.value.freshness = crate::usage::Freshness::Stale;
                            prior.value.preparing = false;
                            prior.value.status =
                                Some(prior.value.refresh_failure(&error.to_string()));
                            prior.value.guidance_clear = None;
                            state.usage_clear_confirm = None;
                        }
                        _ => {
                            state.usage = match result {
                                Ok(report) => ui::Read::Ready(report),
                                Err(error) => ui::Read::Failed(error.to_string()),
                            }
                        }
                    }
                }
            });
            return;
        }
        update(&snapshot, |state| {
            if !matches!(state.workspace, ui::Read::Ready(_)) {
                state.workspace = ui::Read::Loading;
            }
        });
        let result = workspace_rows(&workspace, request.page, request.selected.as_deref()).await;
        publish(&workspace, &snapshot, request.revision, |state| {
            if state.page != request.page {
                return;
            }
            state.workspace = to_read(result, |read| read.rows);
        });
    };
    futures_util::join!(
        rail,
        chat,
        directories,
        page,
        transcript_history,
        captured_origins,
        cost
    );
    removed.into_inner().ok().flatten()
}

fn claim_transcript_page(
    state: &mut ui::State,
    revision: u64,
    session_id: &str,
    cursor: &str,
) -> Option<u64> {
    let generation = state.connection.generation;
    if state.connection.revision() != Some(revision)
        || state.chat.selected_session.as_deref() != Some(session_id)
        || !matches!(&state.chat.transcript, ui::Read::Ready(transcript) if transcript.revision == revision)
    {
        return None;
    }
    let history = state.chat.transcript_pages.as_mut()?;
    if history.revision != revision
        || history.generation != generation
        || history.page.before.as_deref() != Some(cursor)
        || history.loading
    {
        return None;
    }
    history.loading = true;
    history.error = None;
    Some(generation)
}

fn resident_head<'a>(state: &'a ui::State, id: &str) -> Option<&'a ui::TranscriptPages> {
    let history = state.chat.transcript_pages.as_ref()?;
    (state.chat.selected_session.as_deref() == Some(id)
        && history.page.session == id
        && !history.loading
        && matches!(&state.chat.transcript, ui::Read::Ready(rendered) if rendered.revision == history.revision))
    .then_some(history)
}

fn revalidate_transcript(
    state: &mut ui::State,
    id: &str,
    revision: u64,
    page: &workspace::transcript_paging::Page,
) -> bool {
    if resident_head(state, id).is_none_or(|history| !history.page.accepts_head(page)) {
        return false;
    }
    let Some(history) = &mut state.chat.transcript_pages else {
        return false;
    };
    if history.page.apply_head(page).is_err() {
        return false;
    }
    history.revision = revision;
    history.generation = state.connection.generation;
    if let ui::Read::Ready(rendered) = &mut state.chat.transcript {
        rendered.revision = revision;
    }
    if let ui::Read::Ready(context) = &mut state.chat.context {
        context.revision = revision;
    }
    if let ui::Read::Ready(context) = &mut state.chat.context_transcript {
        context.revision = revision;
    }
    true
}

fn settle_transcript_page(
    state: &mut ui::State,
    revision: u64,
    generation: u64,
    session_id: &str,
    cursor: &str,
    outcome: Result<AtRevision<workspace::SessionData<workspace::Transcript>>, WorkspaceError>,
) {
    let Some(history) = &mut state.chat.transcript_pages else {
        return;
    };
    if state.connection.generation != generation
        || state.chat.selected_session.as_deref() != Some(session_id)
        || history.revision != revision
        || history.generation != generation
        || history.page.before.as_deref() != Some(cursor)
        || !history.loading
    {
        return;
    }
    history.loading = false;
    let result = outcome.and_then(|response| {
        if response.revision != revision || response.value.session_id != session_id {
            return Err(INVALID_DATA);
        }
        history
            .page
            .older(response.value.data.page)
            .and_then(Workspace::project_transcript)
    });
    match result {
        Ok(transcript) => {
            history.page = transcript.page;
            history.prepend = history.prepend.wrapping_add(1);
            state.chat.transcript = ui::Read::Ready(ui::AtRevision {
                revision,
                value: transcript
                    .messages
                    .into_iter()
                    .map(ui_transcript_message)
                    .collect(),
            });
            state.chat.context_transcript = ui::Read::Ready(ui::AtRevision {
                revision,
                value: transcript.context_transcript,
            });
        }
        Err(error) => history.error = Some(error.to_string()),
    }
}

fn invalidate_project_home(snapshot: &Snapshot) {
    let mut state = lock(snapshot);
    if state.page == ui::Page::Projects {
        snapshot.edit(&mut state).project_home.invalidate();
    }
}

async fn refresh_project_catalog(
    workspace: &Workspace,
    snapshot: &Snapshot,
    revision: u64,
) -> bool {
    let mut request_generation = None;
    publish(workspace, snapshot, revision, |state| {
        if state.page == ui::Page::Projects {
            request_generation = Some((
                state.connection.generation,
                state.project_home.request_epoch(),
            ));
            if !matches!(state.projects, ui::Read::Ready(_)) {
                state.projects = ui::Read::Loading;
            }
        }
    });
    let Some((generation, epoch)) = request_generation else {
        return false;
    };
    let result = workspace_rows(workspace, ui::Page::Projects, None).await;
    let mut accepted = false;
    publish(workspace, snapshot, revision, |state| {
        if state.page != ui::Page::Projects
            || state.connection.generation != generation
            || state.project_home.request_epoch() != epoch
        {
            return;
        }
        match result {
            Ok(page) => {
                accepted = true;
                let groups = page.value.projects.unwrap_or_default();
                if state
                    .project_home
                    .selected
                    .as_ref()
                    .is_some_and(|id| !groups.iter().any(|group| &group.id == id))
                {
                    state.project_home.selected = None;
                }
                let group = crate::project_home::selected_group(state, &groups);
                if group.is_none_or(|group| state.project_home.display(group).is_none()) {
                    state.project_home.projection = None;
                }
                state.project_home.catalog_error = None;
                state.projects = ui::Read::Ready(ui::AtRevision {
                    revision,
                    value: groups,
                });
                if state
                    .project_board
                    .as_ref()
                    .is_some_and(|board| !board.target.matches(state))
                {
                    state.project_board = None;
                }
                state.workspace = ui::Read::Ready(ui::AtRevision {
                    revision,
                    value: page.value.rows,
                });
            }
            Err(error) => {
                if matches!(&error, WorkspaceError::ProjectFence(_)) {
                    state.project_home.projection = None;
                    state.project_board = None;
                    state.projects = ui::Read::Unavailable;
                }
                let error = error.to_string();
                state.project_home.catalog_error = Some(error.clone());
                if !matches!(state.projects, ui::Read::Ready(_)) {
                    state.projects = ui::Read::Failed(error);
                }
            }
        }
    });
    accepted
}

async fn refresh_project_home(workspace: &Workspace, snapshot: &Snapshot, revision: u64) {
    let mut bound = None;
    publish(workspace, snapshot, revision, |state| {
        if let Some(target) = crate::project_home::Target::current(state)
            && let Some(groups) = crate::view::visible(&state.projects, Some(revision))
            && let Some(group) = crate::project_home::selected_group(state, groups)
        {
            state.project_home.begin(target.clone(), group);
            bound = Some(target);
        }
    });
    let Some(target) = bound else {
        return;
    };
    let (brief, inbox) = futures_util::join!(
        workspace.project_continuity(&target),
        workspace.project_inbox(&target),
    );
    publish(workspace, snapshot, revision, |state| {
        if target.matches(state)
            && let Some(project) = &mut state.project_home.projection
            && project.target == target
        {
            if matches!(&brief, Err(WorkspaceError::ProjectFence(_)))
                || matches!(&inbox, Err(WorkspaceError::ProjectFence(_)))
            {
                let error = |result: Option<WorkspaceError>| {
                    result.map_or_else(
                        || "Project data requires revalidation.".into(),
                        |error| error.to_string(),
                    )
                };
                project.brief = Default::default();
                project.inbox = Default::default();
                project.brief.settle(Err(error(brief.err())));
                project.inbox.settle(Err(error(inbox.err())));
                project.refreshing = false;
                return;
            }
            project
                .brief
                .settle(brief.map_err(|error| error.to_string()));
            project
                .inbox
                .settle(inbox.map_err(|error| error.to_string()));
            project.refreshing = false;
        }
    });
}

fn publish(
    workspace: &Workspace,
    snapshot: &Snapshot,
    revision: u64,
    action: impl FnOnce(&mut ui::State),
) {
    if workspace.revision() == Some(revision) {
        let mut state = lock(snapshot);
        if state.connection.revision() == Some(revision) {
            action(snapshot.edit(&mut state));
        }
    }
}

pub(crate) fn ui_transcript_message(message: workspace::Message) -> ui::Message {
    let delivery = if message.from_user && message.consumed.is_some() {
        ui::DeliveryStatus::Read
    } else {
        ui::DeliveryStatus::Sent
    };
    ui::Message {
        id: message.id,
        created: message.created,
        streaming: message.streaming,
        author: message.author,
        text: message.text,
        from_user: message.from_user,
        delivery,
        parts: message.parts,
        rating: message.rating,
    }
}

fn retry_delay(attempts: u32) -> Duration {
    let shift = attempts.saturating_sub(1).min(5);
    Duration::from_millis(150u64.saturating_mul(1u64 << shift)).min(Duration::from_secs(5))
}

fn next_outbox_retry(view: &View) -> Option<Instant> {
    view.outbox
        .iter()
        .filter(|entry| !entry.admitted && entry.in_flight.is_none())
        .filter_map(|entry| entry.retry_at)
        .chain(
            view.dot_outbox
                .iter()
                .filter(|entry| !entry.admitted && entry.in_flight.is_none())
                .filter_map(|entry| entry.retry_at),
        )
        .min()
}

fn sync_chat_outbox(view: &View, snapshot: &Snapshot) {
    let target_session = view.selected.as_deref().or_else(|| {
        view.outbox
            .iter()
            .find(|entry| matches!(entry.draft.target, ui::DraftTarget::New { .. }))
            .map(|entry| entry.draft.ids.session_id.as_str())
    });
    let projected: Vec<ui::OutboxMessage> = target_session
        .map(|session_id| {
            view.outbox
                .iter()
                .filter(|entry| entry.draft.ids.session_id == session_id)
                .map(|entry| ui::OutboxMessage {
                    id: entry.draft.ids.message_id.clone(),
                    session_id: entry.draft.ids.session_id.clone(),
                    text: entry.draft.text.clone(),
                    status: if entry.admitted {
                        ui::DeliveryStatus::Sent
                    } else {
                        ui::DeliveryStatus::Sending
                    },
                })
                .collect()
        })
        .unwrap_or_default();
    let mut state = lock(snapshot);
    let retry = projected
        .iter()
        .find(|item| item.status == ui::DeliveryStatus::Sending)
        .and_then(|item| {
            view.outbox
                .iter()
                .find(|entry| entry.draft.ids.message_id == item.id && entry.held)
        })
        .map(|entry| entry.draft.ids.message_id.clone());
    if state.chat.outbox != projected || state.retry_send != retry {
        let state = snapshot.edit(&mut state);
        state.chat.outbox = projected;
        state.retry_send = retry;
    }
}

fn sync_dot_outbox(view: &View, snapshot: &Snapshot) {
    let mut state = lock(snapshot);
    let Some(thread_id) = state.dot_thread.as_ref().map(|dot| dot.thread_id.clone()) else {
        return;
    };
    let projected: Vec<ui::DotOutboxMessage> = view
        .dot_outbox
        .iter()
        .filter(|entry| entry.thread_id == thread_id)
        .map(|entry| ui::DotOutboxMessage {
            client_message_id: entry.client_message_id.clone(),
            text: entry.text.clone(),
            status: if entry.admitted {
                ui::DeliveryStatus::Sent
            } else {
                ui::DeliveryStatus::Sending
            },
        })
        .collect();
    let sending = view
        .dot_outbox
        .iter()
        .any(|entry| entry.thread_id == thread_id && !entry.admitted);
    let changed = state
        .dot_thread
        .as_ref()
        .is_some_and(|dot| dot.outbox != projected || dot.sending != sending);
    if changed && let Some(dot) = &mut snapshot.edit(&mut state).dot_thread {
        dot.outbox = projected;
        dot.sending = sending;
    }
}

fn update_receipt(
    snapshot: &Snapshot,
    session: &str,
    transcript: &HashSet<String>,
    pending: &HashSet<String>,
) {
    let mut state = lock(snapshot);
    if state.send.as_ref().is_some_and(|send| {
        send.ids.session_id == session
            && send.outcome != ui::SendOutcome::Confirmed
            && (transcript.contains(&send.ids.message_id) || pending.contains(&send.ids.message_id))
    }) && let Some(send) = &mut snapshot.edit(&mut state).send
    {
        send.outcome = ui::SendOutcome::Confirmed;
    }
}

fn confirm_send_receipt<'a>(
    send: &mut Option<ui::SendResult>,
    session: &str,
    mut ids: impl Iterator<Item = &'a str>,
) {
    if let Some(result) = send
        && result.ids.session_id == session
        && result.outcome != ui::SendOutcome::Confirmed
        && ids.any(|id| id == result.ids.message_id)
    {
        result.outcome = ui::SendOutcome::Confirmed;
    }
}

fn reconcile_outbox(view: &mut View, snapshot: &Snapshot) {
    let Some(session_id) = view.selected.as_deref() else {
        return;
    };
    let (transcript_ids, pending_ids): (HashSet<String>, HashSet<String>) = {
        let state = lock(snapshot);
        let revision = state.connection.revision();
        let transcript_ids = crate::view::visible(&state.chat.transcript, revision)
            .map(|messages| messages.iter().map(|m| m.id.clone()).collect())
            .unwrap_or_default();
        let pending_ids = crate::view::visible(&state.chat.pending_inputs, revision)
            .map(|items| items.iter().map(|item| item.id.clone()).collect())
            .unwrap_or_default();
        (transcript_ids, pending_ids)
    };
    if transcript_ids.is_empty() && pending_ids.is_empty() {
        return;
    }
    update_receipt(snapshot, session_id, &transcript_ids, &pending_ids);
    let mut changed = false;
    view.outbox.retain_mut(|entry| {
        if entry.draft.ids.session_id != session_id {
            return true;
        }
        if transcript_ids.contains(&entry.draft.ids.message_id) {
            changed = true;
            return false;
        }
        if !entry.admitted && pending_ids.contains(&entry.draft.ids.message_id) {
            entry.admitted = true;
            entry.in_flight = None;
            entry.retry_at = None;
            changed = true;
        }
        true
    });
    if changed {
        sync_chat_outbox(view, snapshot);
    }
}

fn count_dot_user_messages(turns: &[ui::DotTurn], text: &str) -> usize {
    turns
        .iter()
        .flat_map(|turn| turn.items.iter())
        .filter(|item| matches!(item, ui::DotTurnItem::UserMessage { text: value, .. } if value == text))
        .count()
}

fn reconcile_dot_outbox(view: &mut View, snapshot: &Snapshot, thread_id: &str) {
    let (item_ids, turns): (HashSet<String>, Vec<ui::DotTurn>) = {
        let state = lock(snapshot);
        let Some(dot) = state
            .dot_thread
            .as_ref()
            .filter(|dot| dot.thread_id == thread_id)
        else {
            return;
        };
        let ids = dot
            .turns
            .iter()
            .flat_map(|turn| turn.items.iter())
            .filter_map(|item| match item {
                ui::DotTurnItem::UserMessage { item_id, .. } => Some(item_id.clone()),
                _ => None,
            })
            .collect();
        (ids, dot.turns.clone())
    };
    let mut consumed_by_text: BTreeMap<String, usize> = BTreeMap::new();
    let mut changed = false;
    view.dot_outbox.retain(|entry| {
        if entry.thread_id != thread_id {
            return true;
        }
        if item_ids.contains(&entry.client_message_id) {
            changed = true;
            return false;
        }
        if entry.admitted {
            let total = count_dot_user_messages(&turns, &entry.text);
            let used = consumed_by_text.entry(entry.text.clone()).or_insert(0);
            if total > entry.seen_at_enqueue.saturating_add(*used) {
                *used += 1;
                changed = true;
                return false;
            }
        }
        true
    });
    if changed {
        sync_dot_outbox(view, snapshot);
    }
}

fn meeting_draft_current(state: &ui::State, revision: Option<u64>, draft: &ui::Draft) -> bool {
    revision == Some(draft.revision)
        && state.connection.revision() == revision
        && matches!(draft.target, ui::DraftTarget::Existing)
        && state
            .meeting
            .private_ready(revision, Some(&draft.ids.session_id))
        && state.chat.selected_session.as_deref() == Some(draft.ids.session_id.as_str())
}

fn pump_outbox(
    workspace: &Workspace,
    snapshot: &Snapshot,
    view: &mut View,
    jobs: &mut JoinSet<Job>,
) {
    reconcile_outbox(view, snapshot);
    let Some(revision) = workspace
        .revision()
        .filter(|rev| lock(snapshot).connection.revision() == Some(*rev))
    else {
        return;
    };
    if view
        .session_tool
        .as_ref()
        .is_some_and(|tool| tool.request.action.durable())
    {
        return;
    }
    let now = Instant::now();
    let mut seen_sessions = HashSet::new();
    for entry in &mut view.outbox {
        if entry.admitted {
            continue;
        }
        if workspace.meeting_window
            && !meeting_draft_current(&lock(snapshot), Some(revision), &entry.draft)
        {
            entry.retry_at = None;
            continue;
        }
        if !seen_sessions.insert(entry.draft.ids.session_id.clone()) {
            continue;
        }
        if entry.attempts > 0
            && entry.draft.revision != revision
            && view.selected.as_ref() == Some(&entry.draft.ids.session_id)
            && !matches!(&lock(snapshot).chat.transcript, ui::Read::Ready(t) if t.revision == revision)
        {
            continue;
        }
        if entry.held
            || lock(snapshot)
                .model_changes
                .contains_key(&entry.draft.ids.session_id)
        {
            entry.retry_at = None;
            continue;
        }
        if entry.in_flight.is_some() {
            continue;
        }
        if entry.retry_at.is_some_and(|deadline| deadline > now) {
            continue;
        }
        entry.in_flight = Some(revision);
        entry.retry_at = None;
        entry.attempts = entry.attempts.saturating_add(1);
        entry.draft.revision = revision;
        entry.draft.attempt = u64::from(entry.attempts);
        entry.progress.rebind_revision(revision);
        if entry.progress.desktop.is_none() {
            entry.progress.desktop = Some(workspace::DesktopDraft {
                revert: entry.draft.revert.clone(),
                restored: entry.draft.restored.clone(),
                images: entry.draft.images.clone(),
                pastes: entry.draft.pastes.clone(),
            });
        }
        let draft = entry.draft.clone();
        let message_id = draft.ids.message_id.clone();
        let mut progress = Box::new(std::mem::take(&mut entry.progress));
        let workspace = workspace.clone();
        jobs.spawn(async move {
            let (target, model, autonomy) = match &draft.target {
                ui::DraftTarget::New {
                    directory,
                    model,
                    autonomy,
                } => (
                    DraftTarget::New {
                        directory: directory.clone(),
                    },
                    model.clone().map(native_model),
                    *autonomy,
                ),
                ui::DraftTarget::Existing => (DraftTarget::Existing, None, None),
            };
            let outcome = workspace
                .send_staged(
                    &Draft {
                        revision: draft.revision,
                        session_id: draft.ids.session_id.clone(),
                        message_id: draft.ids.message_id.clone(),
                        target,
                        text: draft.text.clone(),
                        picks: draft.picks.clone(),
                    },
                    model.as_ref(),
                    autonomy,
                    &mut progress,
                )
                .await;
            Job::Send {
                message_id,
                revision,
                draft,
                progress,
                outcome,
            }
        });
    }
}

fn pump_dot_outbox(
    workspace: &Workspace,
    snapshot: &Snapshot,
    view: &mut View,
    jobs: &mut JoinSet<Job>,
) {
    let Some(revision) = workspace
        .revision()
        .filter(|rev| lock(snapshot).connection.revision() == Some(*rev))
    else {
        return;
    };
    let directory = active_dot_directory(&lock(snapshot));
    let now = Instant::now();
    let mut seen_threads = HashSet::new();
    for entry in &mut view.dot_outbox {
        if entry.admitted {
            continue;
        }
        if !seen_threads.insert(entry.thread_id.clone()) {
            continue;
        }
        if entry.in_flight.is_some() {
            continue;
        }
        if entry.retry_at.is_some_and(|deadline| deadline > now) {
            continue;
        }
        entry.in_flight = Some(revision);
        entry.retry_at = None;
        entry.attempts = entry.attempts.saturating_add(1);
        let thread_id = entry.thread_id.clone();
        let client_message_id = entry.client_message_id.clone();
        let text = entry.text.clone();
        let directory = directory.clone();
        let workspace = workspace.clone();
        jobs.spawn(async move {
            let outcome = workspace
                .dot_thread_send(
                    revision,
                    &thread_id,
                    &text,
                    &client_message_id,
                    directory.as_deref(),
                )
                .await;
            Job::DotThreadSent {
                revision,
                thread_id,
                client_message_id,
                outcome,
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

pub(crate) fn session_row(item: SessionItem) -> ui::SessionRow {
    let synthetic = item
        .id
        .strip_prefix("ses_compaction_")
        .is_some_and(|suffix| {
            suffix.len() == 24
                && suffix
                    .bytes()
                    .all(|ch| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch))
        });
    ui::SessionRow {
        ordinary: item.parent_id.is_none()
            && item.agent.as_deref() != Some("compaction")
            && item.origin.as_deref() != Some("dots-unattributed")
            && !synthetic,
        status_known: false,
        activity: item.active.unwrap_or(item.updated) as u64,
        archived: item.archived.is_some(),
        id: item.id,
        title: item.title,
        directory: (!item.directory.is_empty()).then_some(item.directory),
        parent_id: item.parent_id,
        origin: item.origin,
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

#[derive(Clone)]
struct PageRead {
    rows: Vec<ui::DisplayRow>,
    projects: Option<Vec<ui::ProjectGroup>>,
}

async fn workspace_rows(
    workspace: &Workspace,
    page: ui::Page,
    selected: Option<&str>,
) -> Result<workspace::AtRevision<PageRead>, WorkspaceError> {
    match page {
        ui::Page::Projects => {
            let result = workspace.projects(PageInput::default()).await?;
            let projects = result
                .value
                .groups
                .iter()
                .filter_map(crate::members::parse_group)
                .collect();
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
                value: PageRead {
                    rows,
                    projects: Some(projects),
                },
            })
        }
        _ => plain_rows(workspace, page, selected)
            .await
            .map(|result| workspace::AtRevision {
                revision: result.revision,
                value: PageRead {
                    rows: result.value,
                    projects: None,
                },
            }),
    }
}

async fn read_team(
    workspace: &Workspace,
    revision: u64,
    master: &str,
    cursor: Option<&str>,
) -> Result<ui::Team, WorkspaceError> {
    let lease = workspace.lease(Some(revision), false)?;
    let data = workspace.activity_at(&lease, master, cursor).await?;
    let mut team = ui::Team {
        session_id: master.into(),
        total: data.total,
        active: data.active_total,
        next: data.subagent_next,
        unattributed_shells: data.unattributed_shell_count,
        children: data.children.into_iter().map(ui::TeamChild::from).collect(),
        shells: data
            .shells
            .into_iter()
            .map(|shell| ui::TeamShell {
                id: shell.id,
                owner_session_id: shell.owner_session_id,
                status: shell.status,
                directory: shell.directory,
                pid: shell.pid,
            })
            .collect(),
        ..Default::default()
    };
    if !team.children.is_empty() {
        let ids = team
            .children
            .iter()
            .map(|child| child.session_id.as_str())
            .collect::<Vec<_>>();
        let result = workspace
            .read(
                &lease,
                "session.taskCosts",
                session_scope(master),
                json!({"params":{"sessionID":master},"query":{"sessionIDs":ids}}),
            )
            .await;
        match result.and_then(|result| crate::team::costs(field(&result, "data")?, &ids)) {
            Ok(costs) => {
                for child in &mut team.children {
                    child.tokens = costs.get(child.session_id.as_str()).copied();
                }
            }
            Err(error) => team.costs_error = Some(error.to_string()),
        }
    }
    Ok(team)
}

async fn plain_rows(
    workspace: &Workspace,
    page: ui::Page,
    _selected: Option<&str>,
) -> Result<workspace::AtRevision<Vec<ui::DisplayRow>>, WorkspaceError> {
    match page {
        ui::Page::Workspaces => {
            let result = workspace.all_repositories().await?;
            let rows = result.value.into_iter().map(|entry| {
                row(entry.name.unwrap_or_else(|| entry.directory.clone()), json!({"projectID":entry.project_id,"directory":entry.directory,"worktree":entry.worktree,"available":entry.available,"sessions":entry.sessions}), None)
            }).collect();
            Ok(workspace::AtRevision {
                revision: result.revision,
                value: rows,
            })
        }
        _ => Err(WorkspaceError::Read("This page has no workspace reads.")),
    }
}

pub(crate) fn session_autonomy_modes(value: &Value) -> Result<ui::AutonomyModes, WorkspaceError> {
    let [permissions, guardrails, answers] = ui::AutonomyModes::KEYS;
    ui::AutonomyModes::reported([
        workspace::text(value, permissions)?,
        workspace::text(value, guardrails)?,
        workspace::text(value, answers)?,
    ])
    .ok_or(workspace::INVALID_DATA)
}

pub(crate) async fn autonomy_defaults(
    workspace: &Workspace,
    lease: &workspace::Lease,
) -> Result<ui::AutonomyModes, WorkspaceError> {
    let response = workspace
        .read(lease, "autonomyDefaults.get", machine(), json!({}))
        .await?;
    session_autonomy_modes(field(&response, "data")?)
}

fn session_goal_fields(response: &Value) -> Result<Option<(&str, &str)>, WorkspaceError> {
    match field(response, "data")?.get("goal") {
        None | Some(Value::Null) => Ok(None),
        Some(goal) => Ok(Some((
            workspace::text(goal, "text")?,
            workspace::text(goal, "status")?,
        ))),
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
    Defer,
    SetDeferral {
        expected: bool,
    },
    Sandbox,
    SetExecution {
        expected: Option<ui::ExecutionMode>,
        execution: ui::ExecutionMode,
    },
    SetApproval(ui::Autonomy),
    StopGoal {
        text: String,
        status: String,
    },
    SaveAutonomyDefault {
        category: ui::AutonomyCategory,
        mode: ui::Autonomy,
        previous: ui::Autonomy,
    },
    ApplyAutonomy {
        previous: ui::AutonomyModes,
        modes: ui::AutonomyModes,
    },
    SetGoal {
        text: String,
        previous: Option<(String, String)>,
        policy_revision: Option<u64>,
    },
    Compact,
    Redo(String),
    CancelSubagent(String),
    KillShell {
        shell: String,
        directory: String,
        workspace: Option<String>,
    },
    ResolveSkillConflict {
        winner: String,
        loser: String,
    },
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
    Attach {
        id: String,
        session_id: String,
    },
    Detach {
        id: String,
        session_id: String,
    },
    NewMember {
        id: String,
        revision: u64,
        directory: String,
        title: Option<String>,
    },
    DeleteMember {
        id: String,
        revision: u64,
        session_id: String,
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
    RefreshCredential(String),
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
    IsolatedBrowserControl(ui::IsolatedBrowserControl),
    DotsAccess(ui::DotsAccess),
    DotsComputer(ui::DotsAttachment),
    RemoteSet(bool),
    PluginActivate,
    PluginDeactivate,
    PluginAdd,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SystemSnapshot {
    pub sections: BTreeMap<&'static str, Value>,
    pub notices: Vec<&'static str>,
    dots_attachment: Option<ui::DotsAttachment>,
    dots_consent_binding: Option<ui::DotsConsentBinding>,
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
        self.manage_selected(revision, id, change, || true).await
    }

    async fn manage_selected(
        &self,
        revision: Revision,
        id: &str,
        change: SessionChange,
        selected: impl FnOnce() -> bool,
    ) -> Result<AtRevision<Option<SessionItem>>, WorkspaceError> {
        self.manage_selected_outcome(revision, id, change, selected)
            .await
            .map(|result| AtRevision {
                revision: result.revision,
                value: result.value.fork,
            })
    }

    async fn manage_selected_outcome(
        &self,
        revision: Revision,
        id: &str,
        change: SessionChange,
        selected: impl FnOnce() -> bool,
    ) -> Result<AtRevision<ManagedOutcome>, WorkspaceError> {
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
            SessionChange::Defer | SessionChange::SetDeferral { .. } => {
                let response = self
                    .read(
                        &lease,
                        "session.autonomy.get",
                        session_scope(id),
                        session_params(id),
                    )
                    .await
                    .map_err(not_sent)?;
                let deferred = |response: &Value| {
                    workspace::boolean(field(field(response, "data")?, "effective")?, "deferred")
                };
                let current = deferred(&response).map_err(not_sent)?;
                if let SessionChange::SetDeferral { expected } = change
                    && current != expected
                {
                    return Err(WorkspaceError::NotSent(
                        "Review deferral changed. Refresh the Session before trying again.",
                    ));
                }
                let defer = !current;
                let response = self
                    .mutate(
                        &lease,
                        "session.autonomy.set",
                        session_scope(id),
                        json!({"params":params,"payload":{"defer":defer}}),
                    )
                    .await?;
                if deferred(&response).map_err(not_confirmed)? != defer {
                    return Err(WorkspaceError::NotConfirmed(
                        "The backend reported a different review deferral state. Refresh the Session.",
                    ));
                }
                let policy = field(&response, "data")
                    .ok()
                    .and_then(|data| companion::SessionPolicy::reported(data).ok());
                return Ok(lease.at(ManagedOutcome { fork: None, policy }));
            }
            SessionChange::Sandbox | SessionChange::SetExecution { .. } => {
                let execution_of = |response: &Value| {
                    let effective = field(field(response, "data")?, "effective")?;
                    match effective.get("execution") {
                        None | Some(Value::Null) => Ok(ui::ExecutionMode::Sandboxed),
                        Some(value) => value
                            .as_str()
                            .and_then(ui::ExecutionMode::parse)
                            .ok_or(INVALID_DATA),
                    }
                };
                let next = match change {
                    SessionChange::SetExecution {
                        expected: None,
                        execution,
                    } => execution,
                    SessionChange::Sandbox => {
                        let response = self
                            .read(
                                &lease,
                                "session.autonomy.get",
                                session_scope(id),
                                session_params(id),
                            )
                            .await
                            .map_err(not_sent)?;
                        execution_of(&response).map_err(not_sent)?.toggled()
                    }
                    SessionChange::SetExecution {
                        expected: Some(expected),
                        execution,
                    } => {
                        let response = self
                            .read(
                                &lease,
                                "session.autonomy.get",
                                session_scope(id),
                                session_params(id),
                            )
                            .await
                            .map_err(not_sent)?;
                        if execution_of(&response).map_err(not_sent)? != expected {
                            return Err(WorkspaceError::NotSent(
                                "Execution mode changed. Refresh the Session before trying again.",
                            ));
                        }
                        execution
                    }
                    _ => unreachable!(),
                };
                let response = self
                    .mutate(
                        &lease,
                        "session.autonomy.set",
                        session_scope(id),
                        json!({"params":params,"payload":{"execution":next.value()}}),
                    )
                    .await?;
                if execution_of(&response).map_err(not_confirmed)? != next {
                    return Err(WorkspaceError::NotConfirmed(
                        "The backend reported a different execution mode. Refresh the Session.",
                    ));
                }
                let policy = field(&response, "data")
                    .ok()
                    .and_then(|data| companion::SessionPolicy::reported(data).ok());
                return Ok(lease.at(ManagedOutcome { fork: None, policy }));
            }
            SessionChange::SetApproval(mode) => {
                let value = mode.value();
                let modes = ui::AutonomyModes([mode, mode, mode]);
                let response = self
                    .mutate(
                        &lease,
                        "session.autonomy.set",
                        session_scope(id),
                        json!({"params":params,"payload":{"permissions":value,"guardrails":value,"answers":value}}),
                    )
                    .await?;
                if session_autonomy_modes(field(&response, "data").map_err(not_confirmed)?)
                    .map_err(not_confirmed)?
                    != modes
                {
                    return Err(WorkspaceError::NotConfirmed(
                        "The backend did not confirm the requested Session autonomy. Refresh the Session.",
                    ));
                }
                let policy = field(&response, "data")
                    .ok()
                    .and_then(|data| companion::SessionPolicy::reported(data).ok());
                return Ok(lease.at(ManagedOutcome { fork: None, policy }));
            }
            SessionChange::StopGoal { text, status } => {
                let current = self
                    .read(
                        &lease,
                        "session.autonomy.get",
                        session_scope(id),
                        session_params(id),
                    )
                    .await
                    .map_err(not_sent)?;
                let goal = session_goal_fields(&current).map_err(not_sent)?;
                if status == "stopped" || goal != Some((text.as_str(), status.as_str())) {
                    return Err(WorkspaceError::NotSent(
                        "The Session goal changed. Refresh the Session before trying again.",
                    ));
                }
                let mut payload = json!({"goal":null});
                if let Some(revision) = current["data"]["revision"].as_u64() {
                    payload["expectedRevision"] = json!(revision);
                }
                let response = self
                    .mutate(
                        &lease,
                        "session.autonomy.set",
                        session_scope(id),
                        json!({"params":params,"payload":payload}),
                    )
                    .await?;
                if session_goal_fields(&response).map_err(not_confirmed)?
                    != Some((text.as_str(), "stopped"))
                {
                    return Err(WorkspaceError::NotConfirmed(
                        "The backend did not confirm the retained stopped goal. Refresh the Session.",
                    ));
                }
                let policy = field(&response, "data")
                    .ok()
                    .and_then(|data| companion::SessionPolicy::reported(data).ok());
                return Ok(lease.at(ManagedOutcome { fork: None, policy }));
            }
            SessionChange::SetGoal {
                text,
                previous,
                policy_revision,
            } => {
                let goal_text = nonempty(&text)?;
                let current = self
                    .read(
                        &lease,
                        "session.autonomy.get",
                        session_scope(id),
                        session_params(id),
                    )
                    .await
                    .map_err(not_sent)?;
                let policy =
                    companion::SessionPolicy::reported(&current["data"]).map_err(not_sent)?;
                if !selected() || policy.goal != previous || policy.revision != policy_revision {
                    return Err(WorkspaceError::NotSent(
                        "The Session goal changed. Refresh the Session before trying again.",
                    ));
                }
                if policy.duplicate_goal(goal_text) {
                    return Err(WorkspaceError::NotSent(
                        "This goal is already active or being prepared.",
                    ));
                }
                let generation = match &current["data"]["goalRequest"] {
                    Value::Null => 1,
                    request => workspace::integer(request, "generation")
                        .map_err(not_sent)?
                        .checked_add(1)
                        .filter(|next| (2..=9_007_199_254_740_991).contains(next))
                        .ok_or(WorkspaceError::NotSent("Invalid goal generation."))?,
                };
                let response = self
                    .mutate(
                        &lease,
                        "session.autonomy.set",
                        session_scope(id),
                        json!({"params":params,"payload":{"goal":goal_text, "generation":generation}}),
                    )
                    .await?;
                let receipt = &response["data"]["goalRequest"];
                if receipt["generation"].as_u64() != Some(generation)
                    || receipt["text"].as_str() != Some(goal_text)
                    || !matches!(
                        receipt["status"].as_str(),
                        Some("accepted" | "generating" | "active")
                    )
                {
                    return Err(WorkspaceError::NotConfirmed(
                        "The backend did not confirm this goal request. Refresh the Session.",
                    ));
                }
                let policy = field(&response, "data")
                    .ok()
                    .and_then(|data| companion::SessionPolicy::reported(data).ok());
                return Ok(lease.at(ManagedOutcome { fork: None, policy }));
            }
            SessionChange::SaveAutonomyDefault {
                category,
                mode,
                previous,
            } => {
                let current = autonomy_defaults(self, &lease).await.map_err(not_sent)?;
                if category.mode(current) != previous {
                    return Err(WorkspaceError::NotSent(
                        "The saved autonomy default changed. Refresh before trying again.",
                    ));
                }
                let response = self
                    .mutate(
                        &lease,
                        "autonomyDefaults.set",
                        machine(),
                        json!({"payload":{(category.key()):mode.value()}}),
                    )
                    .await?;
                let result =
                    session_autonomy_modes(field(&response, "data").map_err(not_confirmed)?)
                        .map_err(not_confirmed)?;
                if category.mode(result) != mode {
                    return Err(WorkspaceError::NotConfirmed(
                        "The backend did not confirm the requested autonomy default. Refresh before trying again.",
                    ));
                }
                return Ok(lease.at(ManagedOutcome {
                    fork: None,
                    policy: None,
                }));
            }
            SessionChange::ApplyAutonomy { previous, modes } => {
                let current = self
                    .read(
                        &lease,
                        "session.autonomy.get",
                        session_scope(id),
                        session_params(id),
                    )
                    .await
                    .map_err(not_sent)?;
                let effective = field(field(&current, "data").map_err(not_sent)?, "effective")
                    .map_err(not_sent)?;
                if session_autonomy_modes(effective).map_err(not_sent)? != previous {
                    return Err(WorkspaceError::NotSent(
                        "Session autonomy changed. Refresh the Session before trying again.",
                    ));
                }
                let [permissions, guardrails, answers] = modes.0.map(ui::Autonomy::value);
                let response = self.mutate(
                    &lease, "session.autonomy.set", session_scope(id),
                    json!({"params":params,"payload":{"permissions":permissions,"guardrails":guardrails,"answers":answers}}),
                ).await?;
                if session_autonomy_modes(field(&response, "data").map_err(not_confirmed)?)
                    .map_err(not_confirmed)?
                    != modes
                {
                    return Err(WorkspaceError::NotConfirmed(
                        "The backend did not confirm the requested Session autonomy. Refresh the Session.",
                    ));
                }
                let policy = field(&response, "data")
                    .ok()
                    .and_then(|data| companion::SessionPolicy::reported(data).ok());
                return Ok(lease.at(ManagedOutcome { fork: None, policy }));
            }
            SessionChange::Background => ("session.background", session_params(id)),
            SessionChange::Redo(expected) => {
                let response = self
                    .read(&lease, "session.get", session_scope(id), session_params(id))
                    .await
                    .map_err(not_sent)?;
                let session = session_record(field(&response, "data").map_err(not_sent)?)
                    .map_err(not_sent)?;
                if session.item.id != id {
                    return Err(WorkspaceError::NotSent(
                        "The backend returned a different Session.",
                    ));
                }
                let revert = session
                    .item
                    .revert
                    .ok_or(WorkspaceError::NotSent("No revert is staged."))?;
                if revert.is_empty() || revert != expected {
                    return Err(WorkspaceError::NotSent(
                        "The staged revert changed. Refresh the Session before retrying.",
                    ));
                }
                ("session.revert.clear", session_params(id))
            }
            SessionChange::Compact => {
                let compaction = new_id("cmp_")?;
                let result = self
                    .mutate(
                        &lease,
                        "session.compact",
                        session_scope(id),
                        json!({"params":params,"payload":{"id":compaction}}),
                    )
                    .await?;
                let data = field(&result, "data").map_err(not_confirmed)?;
                if text(data, "id").ok() != Some(compaction.as_str())
                    || text(data, "sessionID").ok() != Some(id)
                {
                    return Err(WorkspaceError::NotConfirmed(
                        "The backend reported a different compaction. Check the Session before retrying.",
                    ));
                }
                return Ok(lease.at(ManagedOutcome {
                    fork: None,
                    policy: None,
                }));
            }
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
            SessionChange::KillShell {
                shell,
                directory,
                workspace,
            } => {
                let (scope, query) = location_request(nonempty(&directory)?, workspace.as_deref());
                let input = json!({"params":{"id":nonempty(&shell)?},"query":query});
                self.mutate(&lease, "shell.remove", scope, input).await?;
                return Ok(lease.at(ManagedOutcome {
                    fork: None,
                    policy: None,
                }));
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
            Ok(lease.at(ManagedOutcome {
                fork: Some(fork),
                policy: None,
            }))
        } else {
            Ok(lease.at(ManagedOutcome {
                fork: None,
                policy: None,
            }))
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
                let master = new_id("ses_")?;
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
            ProjectChange::Attach { id, session_id } => {
                validate_session(&session_id)?;
                let result = self
                    .mutate(
                        &lease,
                        "coordination.attach",
                        machine(),
                        json!({"params":{"groupID":id},"payload":{"sessionID":session_id}}),
                    )
                    .await?;
                let data = field(&result, "data").map_err(not_confirmed)?;
                if text(data, "groupID").ok() != Some(id.as_str())
                    || text(data, "sessionID").ok() != Some(session_id.as_str())
                {
                    return Err(WorkspaceError::NotConfirmed(
                        "Member attachment was not confirmed. Refresh Projects before retrying.",
                    ));
                }
            }
            ProjectChange::Detach { id, session_id } => {
                validate_session(&session_id)?;
                let result = self
                    .mutate(
                        &lease,
                        "coordination.detach",
                        machine(),
                        json!({"params":{"groupID":id,"sessionID":session_id}}),
                    )
                    .await?;
                let data = field(&result, "data").map_err(not_confirmed)?;
                if text(data, "sessionID").ok() != Some(session_id.as_str())
                    || data.get("removed") != Some(&json!(true))
                {
                    return Err(WorkspaceError::NotConfirmed(
                        "Member removal was not confirmed. Refresh Projects before retrying.",
                    ));
                }
            }
            ProjectChange::NewMember {
                id,
                revision,
                directory,
                title,
            } => {
                self.project_members(&lease, &id, revision).await?;
                let title = title
                    .as_deref()
                    .map(str::trim)
                    .filter(|title| !title.is_empty());
                directory_on_disk(&directory).map_err(|_| {
                    WorkspaceError::NotSent("Choose an existing absolute directory.")
                })?;
                let session = new_id("ses_")?;
                register(self, &lease, &directory).await?;
                self.create_bound(&lease, &session, Some(&directory), title)
                    .await?;
                let attached = self
                    .mutate(
                        &lease,
                        "coordination.attach",
                        machine(),
                        json!({"params":{"groupID":id},"payload":{"sessionID":session}}),
                    )
                    .await
                    .ok()
                    .and_then(|result| {
                        let data = result.get("data")?;
                        (data.get("groupID")?.as_str()? == id
                            && data.get("sessionID")?.as_str()? == session)
                            .then_some(())
                    });
                if attached.is_none() {
                    return Err(WorkspaceError::ProjectMember(session));
                }
            }
            ProjectChange::DeleteMember {
                id,
                revision,
                session_id,
            } => {
                validate_session(&session_id)?;
                let members = self.project_members(&lease, &id, revision).await?;
                if !members.contains(&session_id) {
                    return Err(WorkspaceError::NotSent(
                        "Only a member Session can be deleted from its Project.",
                    ));
                }
                self.mutate(
                    &lease,
                    "session.remove",
                    session_scope(&session_id),
                    session_params(&session_id),
                )
                .await?;
            }
        }
        self.projects_at(&lease,json!({"limit":50})).await.map_err(|_| WorkspaceError::Read("The Project change was confirmed, but the Projects view could not be refreshed."))
    }

    async fn project_members(
        &self,
        lease: &workspace::Lease,
        id: &str,
        revision: u64,
    ) -> Result<Vec<String>, WorkspaceError> {
        let result = self
            .read(
                lease,
                "coordination.get",
                machine(),
                json!({"params":{"groupID":id}}),
            )
            .await
            .map_err(not_sent)?;
        let current = field(&result, "data").map_err(not_sent)?;
        if text(current, "id").map_err(not_sent)? != id
            || current.get("revision").and_then(Value::as_u64) != Some(revision)
        {
            return Err(WorkspaceError::NotSent(
                "The project changed. Refresh projects before retrying.",
            ));
        }
        array(field(current, "members").map_err(not_sent)?)
            .map_err(not_sent)?
            .iter()
            .map(|member| text(member, "sessionID").map(str::to_owned))
            .collect::<Result<Vec<_>, _>>()
            .map_err(not_sent)
    }

    pub async fn subagent_ids(
        &self,
        parent: &str,
    ) -> Result<AtRevision<Vec<String>>, WorkspaceError> {
        validate_session(parent)?;
        let lease = self.lease(None, false)?;
        let mut ids = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..=50 {
            let mut query = json!({"limit":10});
            if let Some(cursor) = &cursor {
                query["cursor"] = json!(cursor);
            }
            let response = self
                .read(
                    &lease,
                    "session.subagent.list",
                    session_scope(parent),
                    json!({"params":{"parentID":parent},"query":query}),
                )
                .await?;
            let page = field(&response, "data")?;
            for child in array(field(page, "data")?)? {
                let id = text(child, "sessionID")?;
                validate_session(id).map_err(|_| INVALID_DATA)?;
                ids.push(id.to_owned());
            }
            cursor = page
                .get("cursor")
                .and_then(|cursor| cursor.get("next"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            if cursor.is_none() {
                return Ok(lease.at(ids));
            }
        }
        Err(WorkspaceError::Read(crate::commands::SIBLINGS_INCOMPLETE))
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
            IntegrationChange::RefreshCredential(id) => (
                "credential.refresh",
                json!({"params":{"credentialID":id}}),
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
        if operation == "credential.refresh" && result["data"]["status"] == "failed" {
            return Err(WorkspaceError::Read(
                "The provider could not refresh this credential.",
            ));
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
        let (servers, resources) = futures_util::join!(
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
        let (branch, status, diff) = futures_util::try_join!(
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

    async fn set_dots_access(
        &self,
        lease: &workspace::Lease,
        change: ui::DotsAccess,
    ) -> Result<Value, WorkspaceError> {
        let (operation, payload, enabled, expected_revision) = match &change {
            ui::DotsAccess::Allow {
                expected_revision,
                expected_profile,
                expected_binding,
                ..
            } => (
                "dots.allow",
                json!({"expectedRevision":expected_revision,"expectedProfile":expected_profile,"expectedBinding":expected_binding.0}),
                true,
                *expected_revision,
            ),
            ui::DotsAccess::Revoke { expected_revision } => (
                "dots.set",
                json!({"enabled":false,"expectedRevision":expected_revision}),
                false,
                *expected_revision,
            ),
        };
        let response = self
            .mutate(lease, operation, machine(), json!({"payload":payload}))
            .await?;
        let data = field(&response, "data").map_err(not_confirmed)?;
        let access = field(data, "access").map_err(not_confirmed)?;
        let revision_delta = access["revision"]
            .as_u64()
            .and_then(|revision| revision.checked_sub(expected_revision));
        let idempotent = matches!(
            change,
            ui::DotsAccess::Allow {
                already_enabled: true,
                ..
            }
        ) && revision_delta == Some(0);
        let same_consent = match &change {
            ui::DotsAccess::Allow {
                expected_profile,
                expected_binding,
                ..
            } => {
                let configuration = &data["configuration"];
                configuration["ready"].as_bool() == Some(true)
                    && configuration["profile"].as_str() == Some(expected_profile.as_str())
                    && configuration["consentBinding"].as_str() == Some(expected_binding.0.as_str())
            }
            ui::DotsAccess::Revoke { .. } => true,
        };
        if access["enabled"].as_bool() != Some(enabled)
            || !same_consent
            || !(idempotent || revision_delta == Some(1))
        {
            return Err(WorkspaceError::NotConfirmed(
                "Dots access could not be confirmed. Refresh status.",
            ));
        }
        Ok(data.clone())
    }

    pub async fn system_snapshot(
        &self,
        source: Source,
    ) -> Result<AtRevision<SystemSnapshot>, WorkspaceError> {
        let lease = self.lease(None, false)?;
        let snapshot = self.system_at(&lease, &source, None).await?;
        Ok(lease.at(snapshot))
    }

    async fn set_remote_status(
        &self,
        revision: Revision,
        enabled: bool,
    ) -> Result<Value, WorkspaceError> {
        let lease = self.lease(Some(revision), true)?;
        let response = self
            .mutate(
                &lease,
                "remote.set",
                machine(),
                json!({"payload":{"enabled":enabled}}),
            )
            .await?;
        remote_data(response).map_err(not_confirmed)
    }

    async fn remote_status(&self, revision: Revision) -> Result<Value, WorkspaceError> {
        let lease = self.lease(Some(revision), false)?;
        remote_data(
            self.read(&lease, "remote.get", machine(), json!({}))
                .await?,
        )
    }

    async fn change_dots_computer(
        &self,
        lease: &workspace::Lease,
        receipt: ui::DotsAttachment,
    ) -> Result<(), WorkspaceError> {
        let current = self.read(lease, "dots.get", machine(), json!({})).await?;
        if dots_computer_receipt(&current["data"]).as_ref() != Some(&receipt) {
            return Err(WorkspaceError::NotSent(
                "The Dots computer changed. Refresh status before trying again.",
            ));
        }
        let mut payload = if receipt.attached {
            json!({})
        } else {
            json!({"replaceOthers":true})
        };
        if let Some(target) = receipt.target {
            payload["expectedTarget"] = target.0;
        }
        let operation = if receipt.attached {
            "dots.detach"
        } else {
            "dots.attach"
        };
        let expected = if receipt.attached {
            "detached"
        } else {
            "attached"
        };
        let changed = self
            .mutate(lease, operation, machine(), json!({"payload":payload}))
            .await?;
        if changed["data"]["computer"]["state"].as_str() != Some(expected) {
            return Err(WorkspaceError::NotConfirmed(
                "The Dots computer change could not be confirmed. Refresh status.",
            ));
        }
        Ok(())
    }

    async fn system_at(
        &self,
        lease: &workspace::Lease,
        source: &Source,
        changed_dots: Option<Value>,
    ) -> Result<SystemSnapshot, WorkspaceError> {
        let mut snapshot = SystemSnapshot {
            sections: BTreeMap::new(),
            notices: Vec::new(),
            dots_attachment: None,
            dots_consent_binding: None,
        };
        let (remote, dots, server) = futures_util::join!(
            self.read(lease, "remote.get", machine(), json!({})),
            async {
                if let Some(status) = changed_dots {
                    Ok(status)
                } else {
                    let response = self.read(lease, "dots.get", machine(), json!({})).await?;
                    Ok(field(&response, "data")?.clone())
                }
            },
            self.read(lease, "server.get", machine(), json!({}))
        );
        snapshot.section("Remote", remote.and_then(remote_data));
        let dots = dots.and_then(|data| {
            let configuration = field(&data, "configuration")?;
            let status = json!({
                "access": pick(field(&data, "access")?, &["enabled", "revision"]),
                "configuration": pick(configuration, &["ready", "profile", "message"]),
                "connection": pick(field(&data, "connection")?, &["state", "message"]),
            });
            snapshot.dots_attachment = dots_computer_receipt(&data);
            snapshot.dots_consent_binding = configuration["consentBinding"]
                .as_str()
                .filter(|value| !value.trim().is_empty())
                .map(|value| ui::DotsConsentBinding(value.to_owned()));
            let attachment = data.get("computer").map_or_else(
                || json!("Not provided by the runtime"),
                |computer| {
                    pick(
                        computer,
                        &["state", "name", "readiness", "usableForTasks", "message"],
                    )
                },
            );
            snapshot
                .sections
                .insert(crate::management::DOTS_COMPUTER_ATTACHMENT, attachment);
            Ok(status)
        });
        snapshot.section("Dots", dots);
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
                let (agents, skills, plugins) = futures_util::join!(
                    self.read(lease, "agent.list", scope.clone(), json!({"query":query})),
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
                    "Agents",
                    list(agents, &["name", "description", "mode", "hidden"]),
                );
                snapshot.section(
                    "Skills",
                    list(
                        skills,
                        &["id", "name", "description", "slash", "autoinvoke"],
                    ),
                );
                snapshot.section("Plugins", list(plugins, &["id"]));
            }
            Err(_) => snapshot.notices.extend(["Agents", "Skills", "Plugins"]),
        }
        if let Source::Session(id) = source {
            validate_session(id)?;
            let call = |name| self.read(lease, name, session_scope(id), session_params(id));
            let (skills, browser, tabs, isolated, isolated_tabs) = futures_util::join!(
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
                    let data = field(&value, "data")?;
                    let mut display = pick(data, &["mode", "state", "instanceID"]);
                    display["tabControlCurrent"] = json!(isolated_browser_tab_is_current(data, id));
                    Ok(display)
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
        let mut changed_dots = None;
        match change {
            SystemChange::PluginActivate
            | SystemChange::PluginDeactivate
            | SystemChange::PluginAdd => {
                return Err(WorkspaceError::NotSent(
                    "Manage plugins through backend configuration; native Protocol only supports discovery.",
                ));
            }
            SystemChange::DotsAccess(change) => {
                changed_dots = Some(self.set_dots_access(&lease, change).await?);
            }
            SystemChange::DotsComputer(receipt) => {
                self.change_dots_computer(&lease, receipt).await?;
            }
            SystemChange::RemoteSet(enabled) => {
                self.set_remote_status(revision, enabled).await?;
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
                    SystemChange::IsolatedBrowserControl(control) => {
                        const REFRESH: &str = "The isolated browser state could not be verified. Refresh status before retrying.";
                        let status = self
                            .read(
                                &lease,
                                "isolatedBrowser.status",
                                session_scope(id),
                                session_params(id),
                            )
                            .await
                            .map_err(|_| WorkspaceError::NotSent(REFRESH))?;
                        let data =
                            field(&status, "data").map_err(|_| WorkspaceError::NotSent(REFRESH))?;
                        if text(data, "mode").ok() != Some("isolated")
                            || text(data, "state").ok() != Some(control.expected_state())
                            || !isolated_browser_tab_is_current(data, id)
                        {
                            return Err(WorkspaceError::NotSent(
                                "The isolated browser state changed. Refresh status before retrying.",
                            ));
                        }
                        let action = match control {
                            ui::IsolatedBrowserControl::Pause => "pause",
                            ui::IsolatedBrowserControl::Resume => "resume",
                        };
                        input["payload"] = json!({"action": action});
                        "isolatedBrowser.control"
                    }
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
        let snapshot = self
            .system_at(&lease, &source, changed_dots)
            .await
            .map_err(|_| {
                WorkspaceError::Read(
                    "The system change was confirmed, but status could not be refreshed.",
                )
            })?;
        Ok(lease.at(SystemResult { snapshot, pairing }))
    }
}

fn isolated_browser_tab_is_current(data: &Value, session: &str) -> bool {
    let ready = text(data, "state").ok() == Some("ready");
    match data.get("tab") {
        None | Some(Value::Null) => !ready,
        Some(tab) => {
            text(tab, "sessionID").ok() == Some(session)
                && (!ready || text(tab, "status").is_ok_and(|status| status != "unavailable"))
        }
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

pub(crate) fn new_id(prefix: &str) -> Result<String, WorkspaceError> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| WorkspaceError::NotSent("Could not create an identifier."))?;
    bytes[6] = bytes[6] & 15 | 64;
    bytes[8] = bytes[8] & 63 | 128;
    let id = format!("{:032x}", u128::from_be_bytes(bytes));
    Ok(format!(
        "{prefix}{}-{}-{}-{}-{}",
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

#[cfg(test)]
mod workspace_page_tests {
    use super::*;
    use crate::preferences::Mode;

    #[compio::test]
    async fn command_publication_is_independent_of_unsettled_skills_and_failed_agents() {
        use workspace_support::{operation, success};
        let workspace = Workspace::default();
        let (tx, rx) = async_channel::bounded(1);
        let script = workspace_support::Script::new(move |request| {
            let rx = rx.clone();
            Box::pin(async move {
                let data = match operation(&request).diagnostic_name.as_str() {
                    "command.list" => json!([{"name":"dev:ready","template":"private"}]),
                    "agent.list" => return Err(crate::client::ClientError::Unavailable),
                    "skill.list" => {
                        rx.recv().await.unwrap();
                        json!([])
                    }
                    other => panic!("unexpected {other}"),
                };
                Ok(success(
                    request,
                    json!({"location":{"directory":"/work","project":{"id":"prj_1","directory":"/work"}},"data":data}),
                ))
            })
        });
        workspace.connect(1, script.clone()).unwrap();
        let mut seen = false;
        let read =
            workspace.discover_composer(1, Source::Directory(Some("/work".into())), |catalog| {
                if !seen && !catalog.commands_loading {
                    assert!(catalog.skills_loading);
                    assert_eq!(catalog.commands[0].name, "dev:ready");
                    assert!(!format!("{catalog:?}").contains("private"));
                    seen = true;
                    tx.try_send(()).unwrap();
                }
            });
        let settled = crate::runtime::timeout(Duration::from_secs(2), read)
            .await
            .unwrap()
            .unwrap();
        assert!(seen && settled.value.agent_error.is_some());
        assert!(!settled.value.skills_loading);
        assert_eq!(script.calls().len(), 3);
    }

    #[test]
    fn stream_performance_versioned_fragments_do_not_request_canonical_reads() {
        for kind in [
            "session.text.delta.1",
            "session.reasoning.delta.1",
            "session.tool.input.delta.1",
            "session.tool.progress.1",
        ] {
            let event = json!({"event":{"typeName":kind,"properties":{"sessionID":"ses_live"}}});
            let reads = invalidation(Some(&event), Some("ses_live"));
            assert!(
                !reads.chat
                    && !reads.page
                    && !reads.rail
                    && !reads.transcript
                    && !reads.transcript_history,
                "{kind}"
            );
        }
        let boundary = json!({"type":"session.step.ended.1","data":{"sessionID":"ses_live"}});
        assert!(invalidation(Some(&boundary), Some("ses_live")).chat);
    }

    #[test]
    fn meeting_private_admission_is_independent_of_controls_and_reconciles_without_rebinding() {
        let snapshot = Snapshot::default();
        let session = "ses_private";
        let draft = ui::Draft {
            revision: 5,
            attempt: 1,
            ids: ui::DraftIds {
                session_id: session.into(),
                message_id: "msg_private".into(),
            },
            target: ui::DraftTarget::Existing,
            text: "Check the failing test".into(),
            picks: vec![],
            images: Arc::default(),
            pastes: Arc::default(),
            restored: None,
            editor: None,
            revert: None,
        };
        let connected = |revision| ui::ConnectionPhase::Ready {
            revision,
            version: "fixture".into(),
            pid: 1,
        };
        update(&snapshot, |state| {
            state.connection.phase = connected(5);
            state.meeting.connection = Some(5);
            state.meeting.busy = true;
            state.meeting.room = Some(crate::meeting::Room {
                meeting_id: Some("meet_example".into()),
                session_id: Some(session.into()),
                phase: "listening".into(),
                ..Default::default()
            });
            state.chat.selected_session = Some(session.into());
        });
        assert!(
            meeting_draft_current(&lock(&snapshot), Some(5), &draft),
            "a pending mute must not drop private work"
        );
        update(&snapshot, |state| {
            state.meeting.disconnected();
            state.connection.phase = connected(6);
            state.meeting.connection = Some(6);
        });
        assert!(!meeting_draft_current(&lock(&snapshot), Some(6), &draft));
        let mut view = View {
            selected: Some(session.into()),
            outbox: vec![OutboxEntry {
                held: false,
                draft,
                progress: Default::default(),
                in_flight: None,
                admitted: false,
                attempts: 1,
                retry_at: None,
            }],
            ..Default::default()
        };
        for (id, admitted) in [("msg_other", false), ("msg_private", true)] {
            update(&snapshot, |state| {
                state.chat.pending_inputs = ui::Read::Ready(ui::AtRevision {
                    revision: 6,
                    value: vec![ui::PendingInput {
                        id: id.into(),
                        text: "Check the failing test".into(),
                        delivery: ui::PendingDelivery::Queue,
                    }],
                })
            });
            reconcile_outbox(&mut view, &snapshot);
            assert_eq!(view.outbox[0].admitted, admitted);
            assert_eq!(view.outbox[0].draft.revision, 5);
            assert_eq!(view.outbox[0].attempts, 1);
        }
    }

    #[test]
    fn stream_performance_rejected_publication_preserves_the_visible_snapshot() {
        let workspace = Workspace::default();
        let client =
            workspace_support::Script::new(|_| Box::pin(async { panic!("no read expected") }));
        workspace.connect(2, client).unwrap();
        let snapshot = Snapshot::default();
        let prior = lock(&snapshot).clone();
        publish(&workspace, &snapshot, 2, |_| panic!("not ready"));
        assert!(Arc::ptr_eq(&prior, &lock(&snapshot)));
    }

    #[test]
    fn stream_performance_controller_wakes_once_for_the_latest_snapshot() {
        let app = DesktopApplication {
            meeting: None,
            commands: Mutex::new(None),
            snapshot: Snapshot::default(),
            #[cfg(target_os = "macos")]
            workspace: Workspace::default(),
            safety: crate::live_control::Safety::new().0,
            worker: Mutex::new(None),
        };
        let (wake, changes) = async_channel::bounded(1);
        assert!(app.watch(wake));
        let initial = app.snapshot();
        assert!(changes.is_empty());
        for index in 0..64 {
            update(&app.snapshot, |state| {
                state.notice = Some(index.to_string())
            });
        }
        changes.try_recv().unwrap();
        assert!(changes.is_empty());
        assert!(initial.notice.is_none());
        assert_eq!(app.snapshot().notice.as_deref(), Some("63"));
        update(&app.snapshot, |state| state.notice = None);
        changes.try_recv().unwrap();
        assert!(app.snapshot().notice.is_none());
    }

    #[compio::test]
    async fn background_text_fragments_do_not_refresh_visible_session_or_rail() {
        let client = workspace_support::Script::new(|_| {
            Box::pin(async { Err(crate::client::ClientError::Unavailable) })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client.clone()).unwrap();
        let snapshot = Snapshot::default();
        connection_ready(
            &mut View::default(),
            &snapshot,
            2,
            "test".into(),
            1,
            ui::Mode::Shared,
            None,
        );
        for n in 0..32 {
            let event = json!({"type":"session.text.delta","data":{"sessionID":format!("ses_other_{n}"),"assistantMessageID":"msg_stream","ordinal":0,"delta":"a"}});
            refresh(
                workspace.clone(),
                snapshot.clone(),
                Refresh {
                    revision: 2,
                    reads: invalidation(Some(&event), Some("ses_visible")),
                    selected: Some("ses_visible".into()),
                    search: String::new(),
                    cursor: None,
                    page: ui::Page::Chat,
                },
            )
            .await;
        }
        assert_eq!(client.calls().len(), 0);
    }

    #[compio::test]
    async fn rail_keeps_the_last_known_session_status_when_activity_reads_fail() {
        let activity = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let reads = activity.clone();
        let client = workspace_support::Script::new(move |request| {
            let reads = reads.clone();
            Box::pin(async move {
                match workspace_support::operation(&request)
                    .diagnostic_name
                    .as_str()
                {
                    "session.list" => Ok(workspace_support::success(
                        request,
                        json!({"data":{"data":[{"id":"ses_local","projectID":"prj_1","scope":"bound","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},"time":{"created":1,"updated":10},"title":"Local Session","location":{"directory":"/work"}}],"cursor":{}}}),
                    )),
                    "session.outstanding"
                        if reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 =>
                    {
                        Ok(workspace_support::success(
                            request,
                            json!({"data":[],"running":["ses_local"],"failed":[],"lost":[]}),
                        ))
                    }
                    "decision.list" if reads.load(std::sync::atomic::Ordering::SeqCst) == 1 => {
                        Ok(workspace_support::success(request, json!({"data":[]})))
                    }
                    _ => Err(crate::client::ClientError::Unavailable),
                }
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client).unwrap();
        let snapshot = Snapshot::default();
        connection_ready(
            &mut View::default(),
            &snapshot,
            2,
            "test".into(),
            1,
            ui::Mode::Shared,
            None,
        );
        let rail = || Refresh {
            revision: 2,
            reads: Reads {
                rail: true,
                ..Reads::default()
            },
            selected: None,
            search: String::new(),
            cursor: None,
            page: ui::Page::Sessions,
        };
        let status = |snapshot: &Snapshot| match &lock(snapshot).sessions {
            ui::Read::Ready(page) => page
                .value
                .items
                .iter()
                .map(|row| (row.id.clone(), row.status_known, row.running))
                .collect::<Vec<_>>(),
            other => panic!("the rail is not ready: {other:?}"),
        };
        refresh(workspace.clone(), snapshot.clone(), rail()).await;
        assert_eq!(status(&snapshot), [("ses_local".to_owned(), true, true)]);
        refresh(workspace.clone(), snapshot.clone(), rail()).await;
        assert_eq!(activity.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(
            status(&snapshot),
            [("ses_local".to_owned(), true, true)],
            "a failed activity read replaced the last known status"
        );
    }

    #[test]
    fn reconnect_retains_only_read_only_session_content() {
        let mut state = ui::State::default();
        state.chat.session = Some(ui::SessionRow {
            id: "ses_selected".into(),
            title: "Selected Session".into(),
            directory: None,
            parent_id: None,
            origin: None,
            activity: 0,
            archived: false,
            pinned: false,
            ordinary: true,
            running: true,
            status_known: true,
            waiting: false,
        });
        state.chat.transcript = ui::Read::Ready(ui::AtRevision {
            revision: 1,
            value: vec![ui::Message {
                id: "msg_confirmed".into(),
                created: 1,
                streaming: false,
                author: "Agent".into(),
                text: "Confirmed text".into(),
                from_user: false,
                delivery: ui::DeliveryStatus::Sent,
                parts: Vec::new(),
                rating: None,
            }],
        });
        state.chat.requests = ui::Read::Ready(ui::AtRevision {
            revision: 1,
            value: Vec::new(),
        });
        let snapshot = Snapshot::default();
        *lock(&snapshot) = Arc::new(state);

        mark_connection(
            &snapshot,
            connection::State::Reconnecting {
                mode: Mode::Shared,
                cause: connection::LifecycleError::Stream,
            },
        );
        let state = lock(&snapshot).clone();
        assert_eq!(state.connection.revision(), None);
        assert_eq!(
            state.connection.cause.as_deref(),
            Some("The native event stream disconnected. Check the backend and try again.")
        );
        let session = state.chat.session.as_ref().unwrap();
        assert_eq!(session.id, "ses_selected");
        assert!(!session.status_known && !session.running);
        assert!(matches!(&state.chat.transcript, ui::Read::Ready(messages)
            if messages.revision == 1 && messages.value[0].text == "Confirmed text"));
        assert!(matches!(state.chat.requests, ui::Read::Unavailable));

        mark_connection(&snapshot, connection::State::Connecting { mode: Mode::Own });
        assert_eq!(lock(&snapshot).chat, ui::Chat::default());
        assert_eq!(lock(&snapshot).connection.cause, None);
    }

    #[test]
    fn reconnect_and_ready_on_same_session_preserve_read_only_state_while_clearing_requests() {
        let mut state = ui::State {
            page: ui::Page::Chat,
            ..ui::State::default()
        };
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 1,
            version: "test".into(),
            pid: 1,
        };
        state.connection.generation = 3;
        state.sessions = ui::Read::Ready(ui::AtRevision {
            revision: 1,
            value: ui::SessionPage {
                items: vec![ui::SessionRow {
                    id: "ses_selected".into(),
                    title: "Selected Session".into(),
                    directory: None,
                    parent_id: None,
                    origin: None,
                    activity: 10,
                    archived: false,
                    pinned: false,
                    ordinary: true,
                    running: true,
                    status_known: true,
                    waiting: false,
                }],
                next: None,
            },
        });
        state.dot_threads = ui::Read::Ready(ui::AtRevision {
            revision: 1,
            value: vec![ui::DotThreadSummary {
                thread_id: "thr_1".into(),
                kind: "task".into(),
                name: Some("Thread 1".into()),
                preview: None,
                status: Some("active".into()),
                updated_at: Some(10),
            }],
        });
        state.workspace = ui::Read::Ready(ui::AtRevision {
            revision: 1,
            value: vec![ui::DisplayRow {
                title: "Row".into(),
                details: ui::DisplayValue::Text("Detail".into()),
                session_id: Some("ses_selected".into()),
            }],
        });
        state.usage = ui::Read::Ready(ui::AtRevision {
            revision: 1,
            value: crate::usage::Report::default(),
        });
        state.chat.selected_session = Some("ses_selected".into());
        state.chat.session = Some(ui::SessionRow {
            id: "ses_selected".into(),
            title: "Selected Session".into(),
            directory: None,
            parent_id: None,
            origin: None,
            activity: 10,
            archived: false,
            pinned: false,
            ordinary: true,
            running: true,
            status_known: true,
            waiting: false,
        });
        state.chat.transcript = ui::Read::Ready(ui::AtRevision {
            revision: 1,
            value: vec![ui::Message {
                id: "msg_1".into(),
                created: 1,
                streaming: false,
                author: "Agent".into(),
                text: "Confirmed text".into(),
                from_user: false,
                delivery: ui::DeliveryStatus::Sent,
                parts: Vec::new(),
                rating: None,
            }],
        });
        state.chat.context = ui::Read::Ready(ui::AtRevision {
            revision: 1,
            value: Some(companion::ContextReport {
                used: 1200,
                estimated_window: false,
                limit: 8000,
                breakdown: vec![("System", 1200)],
                retained_messages: 1,
                model: "gpt-5".into(),
                provider: "openai".into(),
                variant: None,
                stale: None,
                history: Vec::new(),
            }),
        });
        state.chat.context_transcript = ui::Read::Ready(ui::AtRevision {
            revision: 1,
            value: companion::ContextTranscript {
                retained: vec![],
                cache: None,
            },
        });
        state.chat.files = ui::Read::Ready(ui::AtRevision {
            revision: 1,
            value: vec![],
        });
        state.chat.pending_inputs = ui::Read::Ready(ui::AtRevision {
            revision: 1,
            value: vec![ui::PendingInput {
                id: "msg_pending".into(),
                text: "Queued".into(),
                delivery: ui::PendingDelivery::Queue,
            }],
        });
        state.chat.pending_input_busy = true;
        state.chat.transcript_pages = Some(ui::TranscriptPages {
            revision: 1,
            generation: 3,
            page: workspace::transcript_paging::Page {
                session: "ses_selected".into(),
                epoch: "ep_1".into(),
                watermark: Some(1),
                messages: Arc::default(),
                head: None,
                origin: None,
                revert: None,
                before: Some("cur_1".into()),
            },
            loading: false,
            error: None,
            prepend: 0,
        });
        state.chat.transcript_history = Some(ui::TranscriptHistory {
            session_id: "ses_selected".into(),
            revision: 1,
            generation: 3,
            notices: ui::Read::Ready(vec![]),
        });
        let owner = companion::Owner::current(&state).unwrap();
        state.chat.captured_origins =
            ui::Read::Ready(Arc::new(crate::captured_origin::CapturedOrigins {
                owner: owner.clone(),
                groups: vec![],
                partial: false,
            }));
        state.chat.directories = ui::Read::Ready(ui::AtRevision {
            revision: 1,
            value: vec![ui::Directory {
                name: "repo".into(),
                path: "/work/repo".into(),
            }],
        });
        state.chat.requests = ui::Read::Ready(ui::AtRevision {
            revision: 1,
            value: vec![ui::PendingRequest {
                id: "req_1".into(),
                owner_session_id: "ses_selected".into(),
                created: None,
                title: "Allow".into(),
                details: ui::DisplayValue::Empty,
                kind: ui::RequestKind::Permission {
                    allow_always: false,
                },
            }],
        });
        state.attachment = Some(ui::AttachmentExport {
            message_id: "msg_1".into(),
            digest: "d1".into(),
            pending: true,
            notice: "Saving".into(),
        });
        state.companion = Some(companion::Snapshot::new(owner));
        let snapshot = Snapshot::default();
        *lock(&snapshot) = Arc::new(state);

        mark_connection(
            &snapshot,
            connection::State::Reconnecting {
                mode: Mode::Shared,
                cause: connection::LifecycleError::Stream,
            },
        );
        {
            let state = lock(&snapshot).clone();
            assert!(matches!(state.sessions, ui::Read::Ready(_)));
            assert!(matches!(state.dot_threads, ui::Read::Ready(_)));
            assert!(matches!(state.workspace, ui::Read::Ready(_)));
            assert!(matches!(state.usage, ui::Read::Ready(_)));
            assert!(matches!(state.chat.context, ui::Read::Ready(_)));
            assert!(matches!(state.chat.context_transcript, ui::Read::Ready(_)));
            assert!(matches!(state.chat.files, ui::Read::Ready(_)));
            assert!(matches!(state.chat.pending_inputs, ui::Read::Ready(_)));
            assert!(state.chat.transcript_pages.is_some());
            assert!(state.chat.transcript_history.is_some());
            assert!(matches!(state.chat.captured_origins, ui::Read::Ready(_)));
            assert!(matches!(state.chat.directories, ui::Read::Ready(_)));
            assert!(state.companion.is_some());
            assert!(matches!(state.chat.requests, ui::Read::Unavailable));
            assert!(!state.chat.pending_input_busy);
            assert!(state.attachment.is_none());
        }

        let mut view = View {
            selected: Some("ses_selected".into()),
            ..View::default()
        };
        connection_ready(
            &mut view,
            &snapshot,
            2,
            "test".into(),
            1,
            ui::Mode::Shared,
            None,
        );
        {
            let state = lock(&snapshot).clone();
            assert_eq!(state.connection.revision(), Some(2));
            assert_eq!(
                state.chat.session.as_ref().map(|s| s.title.as_str()),
                Some("Selected Session")
            );
            assert!(matches!(state.chat.transcript, ui::Read::Ready(_)));
            assert!(matches!(state.chat.context, ui::Read::Ready(_)));
            assert!(matches!(state.chat.context_transcript, ui::Read::Ready(_)));
            assert!(state.chat.transcript_pages.is_some());
            assert!(state.chat.transcript_history.is_some());
            assert!(matches!(state.chat.captured_origins, ui::Read::Ready(_)));
            assert!(matches!(state.chat.files, ui::Read::Ready(_)));
            assert!(matches!(state.chat.pending_inputs, ui::Read::Ready(_)));
            assert!(matches!(state.chat.directories, ui::Read::Ready(_)));
            assert!(matches!(state.sessions, ui::Read::Ready(_)));
            assert!(matches!(state.dot_threads, ui::Read::Ready(_)));
            assert!(state.companion.is_some());
            assert!(matches!(state.chat.requests, ui::Read::Unavailable));
            assert!(!state.chat.pending_input_busy);
            assert!(state.attachment.is_none());
            assert!(state.chat.child_answer_result.is_none());
        }
        update(&snapshot, |state| {
            state.chat.transcript_pages.as_mut().unwrap().page.origin =
                Some(url::Url::parse("https://old.invalid/").unwrap());
        });
        connection_ready(
            &mut view,
            &snapshot,
            3,
            "test".into(),
            1,
            ui::Mode::Shared,
            None,
        );
        let state = lock(&snapshot);
        assert_eq!(state.chat.selected_session, view.selected);
        assert!(state.chat.transcript_pages.is_none());
        assert!(matches!(state.chat.transcript, ui::Read::Unavailable));
        assert!(matches!(state.chat.captured_origins, ui::Read::Unavailable));
        assert!(state.companion.is_none());
    }

    #[compio::test]
    async fn background_refresh_does_not_overwrite_ready_reads_with_loading() {
        struct GatedClient {
            entered: Arc<maitake_sync::WaitQueue>,
            gate: Arc<maitake_sync::WaitQueue>,
        }
        impl crate::client::Client for GatedClient {
            fn read_attachment<'a>(
                &'a self,
                _: &'a str,
                _: &'a str,
                _: crate::client::Cancellation,
            ) -> crate::client::ClientFuture<
                'a,
                Result<crate::client::AttachmentAsset, crate::client::ClientError>,
            > {
                Box::pin(async { Err(crate::client::ClientError::Unavailable) })
            }

            fn request(
                &self,
                request: ycoding_protocol::v5::Request,
                _: crate::client::Cancellation,
            ) -> crate::client::ClientFuture<
                '_,
                Result<ycoding_protocol::v5::Result, crate::client::ClientError>,
            > {
                let entered = self.entered.clone();
                let gate = self.gate.clone();
                Box::pin(async move {
                    if workspace_support::operation(&request).diagnostic_name == "session.get" {
                        return Err(crate::client::ClientError::Unavailable);
                    }
                    entered.wake_all();
                    let _ = gate.wait().await;
                    Err(crate::client::ClientError::Unavailable)
                })
            }

            fn transcript_events<'a>(
                &'a self,
                _: &'a str,
                _: crate::client::Cancellation,
            ) -> crate::client::ClientFuture<'a, Result<Vec<Value>, crate::client::ClientError>>
            {
                let entered = self.entered.clone();
                let gate = self.gate.clone();
                Box::pin(async move {
                    entered.wake_all();
                    let _ = gate.wait().await;
                    Ok(Vec::new())
                })
            }

            fn next_event(
                &self,
                _: crate::client::Cancellation,
            ) -> crate::client::ClientFuture<
                '_,
                Result<Option<crate::client::ClientEvent>, crate::client::ClientError>,
            > {
                Box::pin(async { Ok(None) })
            }

            fn close(
                &self,
            ) -> crate::client::ClientFuture<'_, Result<(), crate::client::ClientError>>
            {
                Box::pin(async { Ok(()) })
            }
        }

        let gate = Arc::new(maitake_sync::WaitQueue::new());
        let entered = Arc::new(maitake_sync::WaitQueue::new());
        let client: Arc<dyn crate::client::Client> = Arc::new(GatedClient {
            entered: entered.clone(),
            gate: gate.clone(),
        });
        let workspace = Workspace::default();
        workspace.connect(2, client).unwrap();
        let mut state = ui::State {
            page: ui::Page::Chat,
            ..ui::State::default()
        };
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 2,
            version: "test".into(),
            pid: 1,
        };
        state.sessions = ui::Read::Ready(ui::AtRevision {
            revision: 1,
            value: ui::SessionPage::default(),
        });
        state.workspace = ui::Read::Ready(ui::AtRevision {
            revision: 1,
            value: vec![],
        });
        state.chat.selected_session = Some("ses_1".into());
        state.chat.requests = ui::Read::Ready(ui::AtRevision {
            revision: 1,
            value: vec![],
        });
        state.chat.pending_inputs = ui::Read::Ready(ui::AtRevision {
            revision: 1,
            value: vec![],
        });
        state.chat.files = ui::Read::Ready(ui::AtRevision {
            revision: 1,
            value: vec![],
        });
        state.chat.revert = ui::Read::Ready(ui::AtRevision {
            revision: 1,
            value: None,
        });
        state.chat.directories = ui::Read::Ready(ui::AtRevision {
            revision: 1,
            value: vec![],
        });
        state.chat.transcript_history = Some(ui::TranscriptHistory {
            session_id: "ses_1".into(),
            revision: 1,
            generation: 0,
            notices: ui::Read::Ready(vec![]),
        });
        let snapshot = Snapshot::default();
        *lock(&snapshot) = Arc::new(state);

        let task = crate::runtime::spawn(refresh(
            workspace.clone(),
            snapshot.clone(),
            Refresh {
                revision: 2,
                reads: Reads::ALL,
                selected: Some("ses_1".into()),
                search: String::new(),
                cursor: None,
                page: ui::Page::Chat,
            },
        ));
        let _ = entered.wait().await;
        crate::runtime::yield_now().await;
        {
            let mid = lock(&snapshot).clone();
            assert!(matches!(mid.sessions, ui::Read::Ready(_)));
            assert!(matches!(mid.chat.requests, ui::Read::Ready(_)));
            assert!(matches!(mid.chat.pending_inputs, ui::Read::Ready(_)));
            assert!(matches!(mid.chat.files, ui::Read::Ready(_)));
            assert!(matches!(mid.chat.revert, ui::Read::Ready(_)));
            assert!(matches!(mid.chat.directories, ui::Read::Ready(_)));
            assert!(matches!(
                mid.chat.transcript_history.as_ref().map(|h| &h.notices),
                Some(ui::Read::Ready(_))
            ));
        }
        gate.wake_all();
        let _ = task.await;
        assert!(matches!(
            &lock(&snapshot).chat.transcript_history,
            Some(history) if history.revision == 2 && matches!(history.notices, ui::Read::Ready(_))
        ));

        update(&snapshot, |state| {
            state.page = ui::Page::Workspaces;
            state.workspace = ui::Read::Ready(ui::AtRevision {
                revision: 1,
                value: vec![],
            });
        });
        let task = crate::runtime::spawn(refresh(
            workspace,
            snapshot.clone(),
            Refresh {
                revision: 2,
                reads: Reads {
                    page: true,
                    ..Reads::default()
                },
                selected: None,
                search: String::new(),
                cursor: None,
                page: ui::Page::Workspaces,
            },
        ));
        let _ = entered.wait().await;
        crate::runtime::yield_now().await;
        assert!(matches!(lock(&snapshot).workspace, ui::Read::Ready(_)));
        gate.wake_all();
        let _ = task.await;
    }

    #[test]
    fn transcript_log_refresh_is_selected_session_only_and_ignores_stream_fragments() {
        let event = |kind, id| json!({"type":kind,"data":{"sessionID":id}});
        for kind in [
            "session.cue.detected",
            "session.recall.recorded.1",
            "session.lifecycle.recorded.1",
            "session.harness.probed",
        ] {
            assert!(
                invalidation(Some(&event(kind, "ses_selected")), Some("ses_selected"))
                    .transcript_history
            );
            assert!(
                !invalidation(Some(&event(kind, "ses_other")), Some("ses_selected"))
                    .transcript_history
            );
            assert!(!invalidation(Some(&event(kind, "ses_selected")), None).transcript_history);
        }
        assert!(
            !invalidation(
                Some(&event("session.message.text.delta", "ses_selected")),
                Some("ses_selected")
            )
            .transcript_history
        );
    }

    #[test]
    fn attention_events_drain_once_in_order_at_the_connection_scope() {
        let snapshot = Snapshot::default();
        update(&snapshot, |state| {
            state.connection.generation = 7;
            state.connection.phase = ui::ConnectionPhase::Ready {
                revision: 9,
                version: "test".into(),
                pid: 1,
            };
            state.attention_events = (0..300)
                .map(|id| serde_json::json!({"type":"question.asked","id":id.to_string()}))
                .collect();
        });
        let app = DesktopApplication {
            meeting: None,
            commands: Mutex::new(None),
            snapshot,
            #[cfg(target_os = "macos")]
            workspace: Workspace::default(),
            safety: crate::live_control::Safety::new().0,
            worker: Mutex::new(None),
        };
        let (connection, events) = app.drain_attention();
        assert_eq!((connection.generation, connection.revision()), (7, Some(9)));
        assert_eq!(events.len(), 300);
        assert_eq!(events[0]["id"], "0");
        assert_eq!(events[299]["id"], "299");
        assert!(app.drain_attention().1.is_empty());
    }

    #[compio::test]
    async fn a_development_controller_never_checks_or_installs_an_update_on_its_own() {
        use crate::client::{
            Acquisition, Cancellation, Client, ClientError, ClientEvent, ClientFuture, Endpoint,
            Health, ManagedRegistration,
        };
        use std::path::Path;
        use std::sync::atomic::{AtomicBool, Ordering};
        struct Backend;
        impl crate::backend::Backend for Backend {
            fn version(&self) -> &str {
                APP_VERSION
            }
            fn prepare(
                &self,
            ) -> ClientFuture<
                '_,
                Result<crate::resources::VerifiedRuntime, crate::backend::BackendError>,
            > {
                panic!("unexpected backend prepare")
            }
            fn spawn(
                &self,
                _: &crate::resources::VerifiedRuntime,
            ) -> Result<crate::backend::Spawned, crate::backend::BackendError> {
                panic!("unexpected backend spawn")
            }
        }
        struct Transport {
            script: Arc<workspace_support::Script>,
            connected: AtomicBool,
        }
        impl Client for Transport {
            fn read_attachment<'a>(
                &'a self,
                _: &'a str,
                _: &'a str,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<crate::client::AttachmentAsset, ClientError>> {
                panic!("unexpected attachment")
            }
            fn request(
                &self,
                request: ycoding_protocol::v5::Request,
                cancel: Cancellation,
            ) -> ClientFuture<'_, Result<ycoding_protocol::v5::Result, ClientError>> {
                self.script.request(request, cancel)
            }
            fn next_event(
                &self,
                cancel: Cancellation,
            ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>> {
                if !self.connected.swap(true, Ordering::SeqCst) {
                    return Box::pin(async {
                        Ok(Some(ClientEvent::Connected {
                            source_epoch: "source".into(),
                            connection_epoch: "connection".into(),
                        }))
                    });
                }
                Box::pin(async move {
                    cancel.cancelled().await;
                    Err(ClientError::Cancelled)
                })
            }
            fn close(&self) -> ClientFuture<'_, Result<(), ClientError>> {
                Box::pin(async { Ok(()) })
            }
        }
        struct Factory(Arc<Transport>);
        impl ClientFactory for Factory {
            fn acquire<'a>(
                &'a self,
                _: &'a Endpoint,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<Acquisition, ClientError>> {
                Box::pin(async {
                    Ok(Acquisition {
                        health: Health {
                            version: APP_VERSION.into(),
                            pid: 42,
                            source_epoch: "source".into(),
                        },
                        client: self.0.clone(),
                    })
                })
            }
            fn discover_managed<'a>(
                &'a self,
                _: &'a crate::resources::VerifiedRuntime,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<ManagedRegistration, ClientError>> {
                panic!("unexpected discovery")
            }
            fn ensure_managed<'a>(
                &'a self,
                _: &'a crate::resources::VerifiedRuntime,
                _: &'a Path,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<(), ClientError>> {
                panic!("unexpected service start")
            }
        }
        let script =
            workspace_support::Script::new(|_| Box::pin(async { Err(ClientError::Unavailable) }));
        let app = DesktopApplication::start(
            Arc::new(Backend),
            Arc::new(Factory(Arc::new(Transport {
                script: script.clone(),
                connected: AtomicBool::new(false),
            }))),
            PathBuf::from("/dev/null/preferences"),
            None,
        )
        .unwrap();
        let unchecked = app.snapshot();
        assert!(!unchecked.desktop_update.checking && unchecked.desktop_update.latest.is_none());
        app.submit(Intent::Connect(ui::Selection::Shared {
            endpoint: Some("https://example.test".into()),
        }))
        .unwrap();
        let ready = crate::runtime::timeout(Duration::from_secs(5), async {
            loop {
                let state = app.snapshot();
                if state.connection.revision().is_some() {
                    break state;
                }
                crate::runtime::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(
            ready.desktop_update.notice().is_none(),
            "no launch check without a bundle"
        );
        app.submit(Intent::Show(ui::Page::Settings)).unwrap();
        app.submit(Intent::InstallDesktopUpdate("8.0.0".into()))
            .unwrap();
        crate::runtime::sleep(Duration::from_millis(50)).await;
        let after = app.snapshot();
        assert!(!after.desktop_update.installing && after.desktop_update.installed.is_none());
        assert!(
            after.connection.revision().is_some(),
            "an unchecked release never disconnects the backend"
        );
        app.shutdown();
    }

    #[compio::test]
    async fn review_answer_preserves_selected_session_at_controller_boundary() {
        use crate::client::{
            Acquisition, Cancellation, Client, ClientError, ClientEvent, ClientFuture, Endpoint,
            Health, ManagedRegistration,
        };
        use std::path::Path;
        use std::sync::atomic::{AtomicBool, Ordering};
        struct Backend;
        impl crate::backend::Backend for Backend {
            fn version(&self) -> &str {
                APP_VERSION
            }
            fn prepare(
                &self,
            ) -> ClientFuture<
                '_,
                Result<crate::resources::VerifiedRuntime, crate::backend::BackendError>,
            > {
                panic!("unexpected backend prepare")
            }
            fn spawn(
                &self,
                _: &crate::resources::VerifiedRuntime,
            ) -> Result<crate::backend::Spawned, crate::backend::BackendError> {
                panic!("unexpected backend spawn")
            }
        }
        struct Transport {
            script: Arc<workspace_support::Script>,
            connected: AtomicBool,
        }
        impl Client for Transport {
            fn read_attachment<'a>(
                &'a self,
                _: &'a str,
                _: &'a str,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<crate::client::AttachmentAsset, ClientError>> {
                panic!("unexpected attachment")
            }
            fn request(
                &self,
                request: ycoding_protocol::v5::Request,
                cancel: Cancellation,
            ) -> ClientFuture<'_, Result<ycoding_protocol::v5::Result, ClientError>> {
                self.script.request(request, cancel)
            }
            fn next_event(
                &self,
                cancel: Cancellation,
            ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>> {
                if !self.connected.swap(true, Ordering::SeqCst) {
                    return Box::pin(async {
                        Ok(Some(ClientEvent::Connected {
                            source_epoch: "source".into(),
                            connection_epoch: "connection".into(),
                        }))
                    });
                }
                Box::pin(async move {
                    cancel.cancelled().await;
                    Err(ClientError::Cancelled)
                })
            }
            fn close(&self) -> ClientFuture<'_, Result<(), ClientError>> {
                Box::pin(async { Ok(()) })
            }
        }
        struct Factory(Arc<Transport>);
        impl ClientFactory for Factory {
            fn acquire<'a>(
                &'a self,
                _: &'a Endpoint,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<Acquisition, ClientError>> {
                Box::pin(async {
                    Ok(Acquisition {
                        health: Health {
                            version: APP_VERSION.into(),
                            pid: 42,
                            source_epoch: "source".into(),
                        },
                        client: self.0.clone(),
                    })
                })
            }
            fn discover_managed<'a>(
                &'a self,
                _: &'a crate::resources::VerifiedRuntime,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<ManagedRegistration, ClientError>> {
                panic!("unexpected discovery")
            }
            fn ensure_managed<'a>(
                &'a self,
                _: &'a crate::resources::VerifiedRuntime,
                _: &'a Path,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<(), ClientError>> {
                panic!("unexpected service start")
            }
        }
        let script = workspace_support::Script::new(|request| {
            Box::pin(async move {
                match workspace_support::operation(&request)
                    .diagnostic_name
                    .as_str()
                {
                    "session.review.list" => Ok(workspace_support::success(
                        request,
                        json!({"data":[{"itemID":"rvw_same","kind":"recovery","reason":"restart","origin":{"requestID":"req_test"},"payload":{"type":"recovery","tools":[{"messageID":"msg_test","callID":"call_test","name":"edit"}]},"sessionID":"ses_child","rootSessionID":"ses_b","sessionTitle":"Child","created":1}]}),
                    )),
                    "session.review.decide" => {
                        assert_eq!(
                            request.scope.target,
                            Some(ycoding_protocol::v5::scope::Target::Session(
                                "ses_child".into()
                            ))
                        );
                        let input = workspace_support::request_data(&request);
                        assert_eq!(
                            workspace_support::get(
                                workspace_support::get(&input, "params"),
                                "itemID"
                            ),
                            &workspace_support::json_domain(json!("rvw_same"))
                        );
                        assert_eq!(
                            workspace_support::get(
                                workspace_support::get(
                                    workspace_support::get(&input, "payload"),
                                    "decision"
                                ),
                                "choice"
                            ),
                            &workspace_support::json_domain(json!("continue"))
                        );
                        Ok(workspace_support::success(request, json!({"data":{}})))
                    }
                    _ => Err(ClientError::Unavailable),
                }
            })
        });
        let app = DesktopApplication::start(
            Arc::new(Backend),
            Arc::new(Factory(Arc::new(Transport {
                script: script.clone(),
                connected: AtomicBool::new(false),
            }))),
            PathBuf::from("/dev/null/preferences"),
            None,
        )
        .unwrap();
        app.submit(Intent::Connect(ui::Selection::Shared {
            endpoint: Some("https://example.test".into()),
        }))
        .unwrap();
        let wait = |predicate: Box<dyn Fn(&ui::State) -> bool>| {
            let app = &app;
            async move {
                crate::runtime::timeout(Duration::from_secs(5), async {
                    loop {
                        let state = app.snapshot();
                        if predicate(&state) {
                            break state;
                        }
                        crate::runtime::yield_now().await;
                    }
                })
                .await
                .unwrap()
            }
        };
        let ready = wait(Box::new(|state| state.connection.revision().is_some())).await;
        let revision = ready.connection.revision().unwrap();
        app.submit(Intent::SelectSession {
            revision,
            session_id: "ses_a".into(),
        })
        .unwrap();
        let current = wait(Box::new(|state| {
            state.chat.selected_session.as_deref() == Some("ses_a")
        }))
        .await;
        let item = ui::PendingRequest {
            id: "rvw_same".into(),
            owner_session_id: "ses_child".into(),
            title: "Recovery".into(),
            details: ui::DisplayValue::Text("Recovery".into()),
            kind: ui::RequestKind::Review(ui::ReviewKind::Recovery),
            created: None,
        };
        let key = crate::view::RequestKey::new(revision, &item);
        let mut source = (*current).clone();
        source.chat.requests = ui::Read::Ready(ui::AtRevision {
            revision,
            value: vec![item.clone()],
        });
        let stale = crate::view::decide(
            &source,
            &key,
            ui::Decision::Review(ui::ReviewDecision::ContinueRecovery),
        )
        .unwrap();
        app.submit(Intent::SelectSession {
            revision,
            session_id: "ses_b".into(),
        })
        .unwrap();
        wait(Box::new(|state| {
            state.chat.selected_session.as_deref() == Some("ses_b")
        }))
        .await;
        app.submit(stale).unwrap();
        let result = wait(Box::new(|state| state.review_answer_result.is_some())).await;
        let receipt = result.review_answer_result.as_ref().unwrap();
        assert_eq!(receipt.selected_session_id, "ses_a");
        assert!(matches!(receipt.outcome, Err(WorkspaceError::NotSent(_))));
        assert!(
            !script
                .calls()
                .iter()
                .any(|call| workspace_support::operation(call).diagnostic_name
                    == "session.review.decide")
        );
        source.chat.selected_session = Some("ses_b".into());
        let valid = crate::view::decide(
            &source,
            &key,
            ui::Decision::Review(ui::ReviewDecision::ContinueRecovery),
        )
        .unwrap();
        app.submit(valid).unwrap();
        let result = wait(Box::new(move |state| {
            state
                .review_answer_result
                .as_ref()
                .is_some_and(|result| result.attempt > receipt.attempt)
        }))
        .await;
        let receipt = result.review_answer_result.as_ref().unwrap();
        assert_eq!(receipt.selected_session_id, "ses_b");
        assert_eq!(receipt.outcome, Ok(()));
        assert_eq!(
            script
                .calls()
                .iter()
                .filter(|call| workspace_support::operation(call).diagnostic_name
                    == "session.review.decide")
                .count(),
            1
        );
        app.shutdown();
        for call in script.calls() {
            assert!(matches!(
                workspace_support::operation(&call).diagnostic_name.as_str(),
                "session.list"
                    | "session.outstanding"
                    | "decision.list"
                    | "session.get"
                    | "session.snapshot"
                    | "session.permission.list"
                    | "session.form.list"
                    | "session.question.list"
                    | "session.guardrail.request.list"
                    | "session.review.list"
                    | "session.review.decide"
                    | "session.pending.list"
                    | "session.fileChange.list"
                    | "session.active"
                    | "project.inventory"
                    | "session.capturedChanges.list"
                    | "session.usage"
                    | "dots.threads"
            ));
        }
    }

    #[test]
    fn attachment_export_creates_private_file_without_overwrite() {
        use std::os::unix::fs::PermissionsExt;
        let dir =
            std::env::temp_dir().join(format!("ycoding-desktop-export-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let target = dir.join("asset");
        save_attachment(&target, &[0, 255, 128]).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), [0, 255, 128]);
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(save_attachment(&target, b"replacement").is_err());
        assert_eq!(std::fs::read(&target).unwrap(), [0, 255, 128]);
        std::fs::remove_file(target).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn attachment_export_discards_cancelled_or_stale_results() {
        let dir = std::env::temp_dir().join(format!(
            "ycoding-desktop-stale-export-{}",
            std::process::id()
        ));
        std::fs::create_dir(&dir).unwrap();
        let target = dir.join("asset");
        let snapshot = Snapshot::default();
        let workspace = Workspace::default();
        workspace
            .connect(
                1,
                workspace_support::Script::new(|_| panic!("unexpected request")),
            )
            .unwrap();
        let mut view = View {
            selected: Some("ses_new".into()),
            attachment_request: 1,
            ..View::default()
        };
        let asset = || crate::client::AttachmentAsset {
            mime: "application/octet-stream".into(),
            bytes: vec![1],
        };
        finish_attachment(
            &workspace,
            &snapshot,
            &mut view,
            (1, 1, "ses_old", &target),
            Ok(asset()),
        );
        assert!(!target.exists());
        view.selected = Some("ses_old".into());
        view.attachment_request = 2;
        finish_attachment(
            &workspace,
            &snapshot,
            &mut view,
            (1, 1, "ses_old", &target),
            Ok(asset()),
        );
        assert!(!target.exists());
        view.attachment_request = 1;
        finish_attachment(
            &workspace,
            &snapshot,
            &mut view,
            (1, 1, "ses_old", &target),
            Ok(asset()),
        );
        assert_eq!(std::fs::read(&target).unwrap(), [1]);
        std::fs::remove_file(target).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    fn preview_state(revision: u64, message: &str, from_user: bool) -> ui::State {
        let mut state = ui::State::default();
        state.chat.selected_session = Some("ses_a".into());
        state.chat.transcript = ui::Read::Ready(ui::AtRevision {
            revision,
            value: vec![ui::Message {
                id: message.into(),
                created: 1,
                streaming: false,
                author: "You".into(),
                text: String::new(),
                from_user,
                delivery: ui::DeliveryStatus::Read,
                parts: [
                    ("image/png", "a", 4),
                    ("text/plain", "b", 4),
                    ("image/svg+xml", "c", 4),
                    ("image/png", "d", 8 * 1024 * 1024 + 1),
                ]
                .into_iter()
                .map(|(mime, digest, bytes)| ui::MessagePart::Attachment {
                    name: "file".into(),
                    mime: mime.into(),
                    digest: digest.repeat(64),
                    bytes,
                })
                .collect(),
                rating: None,
            }],
        });
        state
    }

    #[test]
    fn image_preview_is_declared_only_for_a_bounded_image_of_a_user_message_at_the_current_revision()
     {
        let state = preview_state(2, "msg_user", true);
        assert_eq!(
            preview_declaration(&state, 2, "msg_user", &"a".repeat(64)),
            Some(("image/png".into(), 4))
        );
        for (revision, message, digest) in [
            (1, "msg_user", "a"),
            (2, "msg_other", "a"),
            (2, "msg_user", "b"),
            (2, "msg_user", "c"),
            (2, "msg_user", "d"),
            (2, "msg_user", "e"),
        ] {
            assert_eq!(
                preview_declaration(&state, revision, message, &digest.repeat(64)),
                None,
                "{revision} {message} {digest}"
            );
        }
        assert_eq!(
            preview_declaration(
                &preview_state(2, "msg_user", false),
                2,
                "msg_user",
                &"a".repeat(64)
            ),
            None
        );
    }

    #[test]
    fn image_preview_discards_stale_results_and_checks_the_read_against_its_record() {
        let snapshot = Snapshot::default();
        let workspace = Workspace::default();
        workspace
            .connect(
                1,
                workspace_support::Script::new(|_| panic!("unexpected request")),
            )
            .unwrap();
        let key = || ("ses_a".to_owned(), "msg_user".to_owned(), "a".repeat(64));
        let png = ui::test_png(8, 8, false);
        let declared = || ("image/png".to_owned(), png.len() as u64);
        let asset = |mime: &str, bytes: Vec<u8>| crate::client::AttachmentAsset {
            mime: mime.into(),
            bytes,
        };
        let status = || {
            lock(&snapshot)
                .chat
                .image_previews
                .first()
                .map(|preview| preview.status.clone())
        };
        let loading = || ui::ImagePreview {
            revision: 1,
            session_id: "ses_a".into(),
            message_id: "msg_user".into(),
            digest: "a".repeat(64),
            status: ui::ImageStatus::Loading,
        };
        update(&snapshot, |state| state.chat.image_previews.push(loading()));
        let mut view = View {
            selected: Some("ses_a".into()),
            image_request: 2,
            ..View::default()
        };
        let ok = || asset("image/png", png.clone());
        finish_image(
            &workspace,
            &snapshot,
            &mut view,
            (1, 1),
            key(),
            declared(),
            Ok(ok()),
        );
        finish_image(
            &workspace,
            &snapshot,
            &mut view,
            (2, 2),
            key(),
            declared(),
            Ok(ok()),
        );
        view.selected = Some("ses_b".into());
        finish_image(
            &workspace,
            &snapshot,
            &mut view,
            (2, 1),
            key(),
            declared(),
            Ok(ok()),
        );
        assert_eq!(status(), Some(ui::ImageStatus::Loading));
        view.selected = Some("ses_a".into());
        finish_image(
            &workspace,
            &snapshot,
            &mut view,
            (2, 1),
            key(),
            declared(),
            Ok(ok()),
        );
        assert!(
            !matches!(status(), Some(ui::ImageStatus::Ready { .. })),
            "a removed image must not publish after its transcript is replaced"
        );
        update(&snapshot, |state| {
            let mut current = preview_state(1, "msg_user", true);
            state.chat.image_previews = vec![loading()];
            if let ui::Read::Ready(messages) = &mut current.chat.transcript
                && let ui::MessagePart::Attachment { bytes, .. } = &mut messages.value[0].parts[0]
            {
                *bytes = png.len() as u64;
            }
            state.chat.transcript = current.chat.transcript;
            state.chat.selected_session = current.chat.selected_session;
        });
        for wrong in [
            asset("image/gif", png.clone()),
            asset("image/png", png[..png.len() - 1].to_vec()),
            asset("image/png", ui::test_png(4001, 4000, false)),
            asset("image/png", ui::test_png(8, 8, true)),
        ] {
            finish_image(
                &workspace,
                &snapshot,
                &mut view,
                (2, 1),
                key(),
                declared(),
                Ok(wrong),
            );
            assert!(matches!(status(), Some(ui::ImageStatus::Failed(_))));
            update(&snapshot, |state| {
                state.chat.image_previews[0].status = ui::ImageStatus::Loading;
            });
        }
        let other = ("ses_a".to_owned(), "msg_other".to_owned(), "a".repeat(64));
        finish_image(
            &workspace,
            &snapshot,
            &mut view,
            (2, 1),
            other,
            declared(),
            Ok(ok()),
        );
        assert_eq!(status(), Some(ui::ImageStatus::Loading));
        finish_image(
            &workspace,
            &snapshot,
            &mut view,
            (2, 1),
            key(),
            declared(),
            Ok(ok()),
        );
        assert_eq!(
            status(),
            Some(ui::ImageStatus::Ready {
                mime: "image/png".into(),
                bytes: png[..].into(),
            })
        );
    }

    #[test]
    fn stop_intents_are_scoped_and_deduplicated_until_settled() {
        let mut view = View {
            selected: Some("ses_a".into()),
            ..View::default()
        };
        assert!(!view.begin_stop(Some(2), 1, "ses_a"));
        assert!(!view.begin_stop(Some(2), 2, "ses_b"));
        assert!(view.begin_stop(Some(2), 2, "ses_a"));
        assert!(!view.begin_stop(Some(2), 2, "ses_a"));

        view.selected = Some("ses_b".into());
        assert!(view.begin_stop(Some(2), 2, "ses_b"));
        assert!(!view.finish_stop(Some(2), 2, "ses_a".into()));
        assert!(view.finish_stop(Some(2), 2, "ses_b".into()));
        assert!(view.begin_stop(Some(2), 2, "ses_b"));

        assert!(view.begin_stop(Some(3), 3, "ses_b"));
        assert!(!view.finish_stop(Some(3), 2, "ses_b".into()));
        assert!(!view.begin_stop(Some(3), 3, "ses_b"));
        assert!(view.finish_stop(Some(3), 3, "ses_b".into()));
    }

    #[compio::test]
    async fn stop_controller_dispatches_one_scoped_interrupt() {
        let client = workspace_support::Script::new(|request| {
            Box::pin(async {
                assert_eq!(
                    workspace_support::operation(&request).diagnostic_name,
                    "session.interrupt"
                );
                assert_eq!(request.scope.target, Some(session_scope("ses_a")));
                Ok(workspace_support::success(request, json!({ "data": {} })))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client.clone()).unwrap();
        let mut view = View {
            selected: Some("ses_a".into()),
            ..View::default()
        };
        let mut jobs = JoinSet::new();
        view.start_stop(&workspace, &mut jobs, 1, "ses_a".into());
        view.start_stop(&workspace, &mut jobs, 2, "ses_b".into());
        view.start_stop(&workspace, &mut jobs, 2, "ses_a".into());
        view.start_stop(&workspace, &mut jobs, 2, "ses_a".into());
        assert_eq!(jobs.len(), 1);
        let Job::Stop {
            revision,
            session_id,
            outcome,
        } = jobs.join_next().await.unwrap().unwrap()
        else {
            panic!("expected the Stop result");
        };
        assert!(outcome.is_ok());
        assert!(view.finish_stop(workspace.revision(), revision, session_id));
        assert_eq!(client.calls().len(), 1);
    }

    #[compio::test]
    async fn usage_publication_notice_refreshes_only_selected_session_cost_and_preserves_confirmed_value()
     {
        use crate::client::ClientError;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use workspace_support::{operation, success};

        let global = invalidation(
            Some(&json!({"kind": "INDEX_NOTICE_USAGE_UPDATED"})),
            Some("ses_cost"),
        );
        assert!(global.cost && !global.chat && !global.rail && !global.transcript && !global.page);
        let matching = invalidation(
            Some(&json!({"kind": "INDEX_NOTICE_USAGE_UPDATED", "session_id": "ses_cost"})),
            Some("ses_cost"),
        );
        assert!(matching.cost && !matching.chat);
        assert!(
            !invalidation(
                Some(&json!({"kind": "INDEX_NOTICE_USAGE_UPDATED", "session_id": "ses_other"})),
                Some("ses_cost"),
            )
            .cost
        );
        assert!(!invalidation(Some(&json!({"kind": "INDEX_NOTICE_USAGE_UPDATED"})), None).cost);

        let phase = Arc::new(AtomicUsize::new(0));
        let seen = phase.clone();
        let client = workspace_support::Script::new(move |request| {
            let seen = seen.clone();
            Box::pin(async move {
                assert_eq!(operation(&request).diagnostic_name, "session.usage");
                let tokens =
                    json!({"input":1,"output":1,"reasoning":0,"cache":{"read":0,"write":0}});
                match seen.fetch_add(1, Ordering::SeqCst) {
                    0 => Ok(success(
                        request,
                        json!({"data":{
                            "logical":2,"physical":2,"helpers":0,"continued":0,"fallback":0,
                            "tokens":tokens,"cost":438.37,"scope":"session",
                            "costCoverage":{"pricedRequests":1,"unpricedRequests":1},
                            "models":[{"model":{"providerID":"antigravity","id":"gemini-4-neon"},"requests":2,"tokens":tokens,"cost":438.37}]
                        }}),
                    )),
                    1 => Err(ClientError::ReadUnavailable("Usage preparing")),
                    _ => Ok(success(
                        request,
                        json!({"data":{
                            "logical":2,"physical":2,"helpers":0,"continued":0,"fallback":0,
                            "tokens":tokens,"cost":438.41,"scope":"session",
                            "costCoverage":{"pricedRequests":2,"unpricedRequests":0},
                            "models":[{"model":{"providerID":"antigravity","id":"gemini-4-neon"},"requests":2,"tokens":tokens,"cost":438.41}]
                        }}),
                    )),
                }
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client.clone()).unwrap();
        let snapshot = Snapshot::default();
        connection_ready(
            &mut View::default(),
            &snapshot,
            2,
            "test".into(),
            1,
            ui::Mode::Shared,
            None,
        );
        update(&snapshot, |state| {
            state.page = ui::Page::Chat;
            state.chat.selected_session = Some("ses_cost".into());
        });
        let run = || {
            refresh(
                workspace.clone(),
                snapshot.clone(),
                Refresh {
                    revision: 2,
                    reads: Reads {
                        cost: true,
                        ..Reads::default()
                    },
                    selected: Some("ses_cost".into()),
                    search: String::new(),
                    cursor: None,
                    page: ui::Page::Chat,
                },
            )
        };
        run().await;
        assert!(matches!(
            &lock(&snapshot).chat.cost,
            ui::Read::Ready(cost) if cost.value == crate::usage::Spend::Incomplete(438.37)
        ));
        run().await;
        assert!(matches!(
            &lock(&snapshot).chat.cost,
            ui::Read::Ready(cost) if cost.value == crate::usage::Spend::Incomplete(438.37)
        ));
        run().await;
        assert!(matches!(
            &lock(&snapshot).chat.cost,
            ui::Read::Ready(cost) if cost.value == crate::usage::Spend::Priced(438.41)
        ));
        assert_eq!(client.calls().len(), 3);
    }

    #[compio::test]
    async fn attachment_controller_reads_current_session_and_cancels_on_reconnect() {
        use crate::client::{
            AttachmentAsset, Cancellation, Client, ClientError, ClientEvent, ClientFuture,
        };
        struct AssetClient {
            started: Arc<maitake_sync::WaitQueue>,
            release: Arc<maitake_sync::WaitQueue>,
        }
        impl Client for AssetClient {
            fn read_attachment<'a>(
                &'a self,
                session: &'a str,
                digest: &'a str,
                cancel: Cancellation,
            ) -> ClientFuture<'a, Result<AttachmentAsset, ClientError>> {
                Box::pin(async move {
                    assert_eq!(session, "ses_example");
                    assert_eq!(digest, "a".repeat(64));
                    self.started.wake();
                    let mut cancelled = std::pin::pin!(cancel.cancelled().fuse());
                    let mut released = std::pin::pin!(self.release.wait().fuse());
                    futures_util::select! {
                        _ = cancelled => Err(ClientError::Cancelled),
                        _ = released => Ok(AttachmentAsset { mime: "application/octet-stream".into(), bytes: vec![0, 255] }),
                    }
                })
            }
            fn request(
                &self,
                _: ycoding_protocol::v5::Request,
                _: Cancellation,
            ) -> ClientFuture<'_, Result<ycoding_protocol::v5::Result, ClientError>> {
                panic!("unexpected request")
            }
            fn next_event(
                &self,
                _: Cancellation,
            ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>> {
                panic!("unexpected event read")
            }
            fn close(&self) -> ClientFuture<'_, Result<(), ClientError>> {
                Box::pin(async { Ok(()) })
            }
        }
        let started = Arc::new(maitake_sync::WaitQueue::new());
        let release = Arc::new(maitake_sync::WaitQueue::new());
        let client = Arc::new(AssetClient {
            started: started.clone(),
            release: release.clone(),
        });
        let workspace = Workspace::default();
        workspace.connect(1, client.clone()).unwrap();
        let worker = workspace.clone();
        let read = crate::runtime::spawn(async move {
            worker
                .attachment_at_revision(1, "ses_example", &"a".repeat(64))
                .await
        });
        let _ = started.wait().await;
        release.wake();
        assert_eq!(read.await.unwrap().unwrap().bytes, vec![0, 255]);
        let worker = workspace.clone();
        let read = crate::runtime::spawn(async move {
            worker
                .attachment_at_revision(1, "ses_example", &"a".repeat(64))
                .await
        });
        let _ = started.wait().await;
        workspace.connect(2, client).unwrap();
        assert!(read.await.unwrap().is_err());
    }

    pub(super) mod workspace_support {
        use crate as ycoding_desktop;
        include!("../tests/workspace_support/mod.rs");
    }

    #[compio::test]
    async fn backend_settings_keep_awake_accepts_canonical_confirmation_states() {
        for (enabled, state, manual, defer_hold, confirmed) in [
            (true, "on", None, false, true),
            (false, "off", None, false, true),
            (true, "on", Some(true), true, true),
            (false, "on", Some(false), true, true),
            (true, "unsupported", None, false, true),
            (false, "unsupported", Some(false), false, true),
            (true, "off", None, false, false),
            (false, "on", None, false, false),
            (true, "on", Some(false), true, false),
            (false, "on", Some(true), true, false),
            (true, "error", Some(true), false, false),
            (false, "error", None, false, false),
        ] {
            let client = workspace_support::Script::new(move |request| {
                Box::pin(async move {
                    assert_eq!(
                        workspace_support::operation(&request).diagnostic_name,
                        "keepAwake.set"
                    );
                    assert_eq!(request.scope.target, Some(machine()));
                    assert_eq!(
                        workspace_support::request_data(&request),
                        workspace_support::json_domain(json!({"payload":{"enabled":enabled}}))
                    );
                    let mut reply = json!({"state":state,"deferHold":defer_hold});
                    if let Some(manual) = manual {
                        reply["manual"] = json!(manual);
                    }
                    Ok(workspace_support::success(request, json!({"data":reply})))
                })
            });
            let workspace = Workspace::default();
            workspace.connect(1, client.clone()).unwrap();
            let result = crate::settings::apply_backend_change(
                &workspace,
                1,
                &ui::ModelSource::Directory(None),
                ui::BackendSettingsChange::KeepAwake(enabled),
            )
            .await;
            assert_eq!(
                result.is_ok(),
                confirmed,
                "{state}, requested {enabled:?}, reported {manual:?}"
            );
            assert_eq!(client.calls().len(), 1);
        }
    }

    #[compio::test]
    async fn backend_settings_returns_saved_permissions_when_telemetry_samples_stall() {
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                let name = workspace_support::operation(&request)
                    .diagnostic_name
                    .as_str();
                let data = match name {
                    "keepAwake.get" => json!({"state":"on","manual":true}),
                    "telemetry.consent.get" => json!({"noticeVersion":1,
                        "consent":{"enabled":true,"noticeVersion":1,"decidedAt":1}}),
                    "permission.saved.list" => json!([]),
                    "monitoring.get" => {
                        assert_eq!(request.scope.target, Some(machine()));
                        json!({"scope":"machine","live":{"state":"healthy","observedAtMs":1},
                            "historical":{"availability":"unavailable"}})
                    }
                    "telemetry.list" => {
                        assert_eq!(request.scope.target, Some(machine()));
                        assert_eq!(
                            workspace_support::request_data(&request),
                            workspace_support::json_domain(json!({"query":{"limit":10}}))
                        );
                        return std::future::pending().await;
                    }
                    _ => panic!("Unexpected Settings operation"),
                };
                Ok(workspace_support::success(request, json!({"data":data})))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(1, client.clone()).unwrap();
        let source = ui::ModelSource::Directory(Some("/synthetic".into()));
        let settings = crate::runtime::timeout(
            Duration::from_secs(8),
            crate::settings::backend(&workspace, 1, source),
        )
        .await
        .expect("Settings must settle despite the sample read")
        .unwrap()
        .value;
        assert_eq!(settings.telemetry, ui::Read::Ready(Some(true)));
        assert_eq!(settings.saved_permissions, ui::Read::Ready(Vec::new()));
        assert!(
            matches!(settings.keep_awake, ui::Read::Ready(ref status) if status.manual == Some(true))
        );
        assert!(
            matches!(settings.samples, ui::Read::Failed(ref message) if message.contains("Telemetry samples could not be read."))
        );
        assert!(
            matches!(settings.monitoring, ui::Read::Ready(ref lines) if lines.iter().any(|line| line.contains("state: healthy")))
        );
        assert_eq!(client.calls().len(), 5);
    }

    #[compio::test]
    async fn backend_settings_scope_consent_and_saved_permission_mutations() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use workspace_support::{json_domain, operation, success};
        let local = "/synthetic";
        let agreed = Arc::new(AtomicBool::new(false));
        let removed = Arc::new(AtomicBool::new(false));
        let client = workspace_support::Script::new(move |request| {
            let agreed = agreed.clone();
            let removed = removed.clone();
            Box::pin(async move {
                let descriptor = operation(&request);
                let name = descriptor.diagnostic_name.as_str();
                let location_scoped = name.starts_with("permission.saved.");
                assert_eq!(
                    matches!(
                        request.scope.target.as_ref(),
                        Some(ycoding_protocol::v5::scope::Target::Location(_))
                    ),
                    location_scoped
                );
                let (input, data) = match name {
                    "keepAwake.get" => (
                        json!({}),
                        json!({"state":"on","manual":false,"deferHold":true}),
                    ),
                    "keepAwake.set" => (
                        json!({"payload":{"enabled":true}}),
                        json!({"state":"on","manual":true,"deferHold":true}),
                    ),
                    "telemetry.consent.get" => {
                        let enabled = agreed.load(Ordering::Relaxed);
                        (
                            json!({}),
                            json!({"noticeVersion":1,"consent":{"enabled":enabled,"noticeVersion":1,"decidedAt":1}}),
                        )
                    }
                    "telemetry.consent.set" => {
                        agreed.store(true, Ordering::Relaxed);
                        (
                            json!({"payload":{"enabled":true,"noticeVersion":1}}),
                            json!({"enabled":true,"noticeVersion":1,"decidedAt":2}),
                        )
                    }
                    "monitoring.get" => (
                        json!({}),
                        json!({"scope":"machine","live":{"state":"healthy","observedAtMs":1},
                            "historical":{"availability":"unavailable"}}),
                    ),
                    "telemetry.list" => {
                        assert!(agreed.load(Ordering::Relaxed));
                        (
                            json!({"query":{"limit":10}}),
                            json!({"data":[],"cursor":{}}),
                        )
                    }
                    "permission.saved.list" => {
                        let items = if removed.load(Ordering::Relaxed) {
                            json!([])
                        } else {
                            json!([{"id":"per_saved","projectID":"global","action":"edit","resource":"src/**"}])
                        };
                        (json!({"query":{}}), items)
                    }
                    "permission.saved.remove" => {
                        removed.store(true, Ordering::Relaxed);
                        (json!({"params":{"id":"per_saved"}}), json!({}))
                    }
                    _ => panic!("unexpected Settings operation"),
                };
                let expected = ycoding_protocol::domain_json::encode(
                    &descriptor.request_type,
                    &json_domain(input),
                    1_048_576,
                )
                .unwrap();
                assert_eq!(request.payload, expected, "{name}");
                Ok(success(request, json!({"data":data})))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client.clone()).unwrap();
        let source = ui::ModelSource::Directory(Some(local.into()));
        let initial = crate::settings::backend(&workspace, 2, source.clone())
            .await
            .unwrap()
            .value;
        assert!(matches!(initial.samples, ui::Read::Unavailable));
        assert!(matches!(initial.monitoring, ui::Read::Ready(_)));
        assert_eq!(client.calls().len(), 4);
        let awake = ui::BackendSettingsChange::KeepAwake(true);
        assert!(crate::settings::allows_backend_change(&initial, &awake));
        crate::settings::apply_backend_change(&workspace, 2, &source, awake)
            .await
            .unwrap();
        let share = ui::BackendSettingsChange::Telemetry(true);
        assert!(crate::settings::allows_backend_change(&initial, &share));
        crate::settings::apply_backend_change(&workspace, 2, &source, share)
            .await
            .unwrap();
        assert!(!crate::settings::allows_backend_change(
            &initial,
            &ui::BackendSettingsChange::RemovePermission("per_other".into())
        ));
        let remove = ui::BackendSettingsChange::RemovePermission("per_saved".into());
        assert!(crate::settings::allows_backend_change(&initial, &remove));
        crate::settings::apply_backend_change(&workspace, 2, &source, remove)
            .await
            .unwrap();

        let updated = crate::settings::backend(&workspace, 2, source)
            .await
            .unwrap()
            .value;
        assert_eq!(updated.telemetry, ui::Read::Ready(Some(true)));
        assert_eq!(updated.samples, ui::Read::Ready(Vec::new()));
        assert_eq!(updated.saved_permissions, ui::Read::Ready(Vec::new()));
        assert_eq!(client.calls().len(), 13);
    }

    #[compio::test]
    async fn workspace_saved_permission_removal_requires_exact_placement_and_fresh_project_membership()
     {
        use workspace_support::{json_domain, operation, request_data, success};
        for (workspace_id, project_id, rule_id, removes) in [
            ("work_selected", "prj_selected", "per_selected", true),
            ("work_other", "prj_selected", "per_selected", false),
            ("work_selected", "prj_other", "per_selected", false),
            ("work_selected", "prj_selected", "per_other", false),
        ] {
            let client = workspace_support::Script::new(move |request| {
                Box::pin(async move {
                    let name = operation(&request).diagnostic_name.as_str();
                    let (input, output) = match name {
                        "session.get" => (
                            json!({"params":{"sessionID":"ses_selected"}}),
                            json!({"id":"ses_selected","projectID":"prj_selected","scope":"bound","cost":0,
                                "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},
                                "time":{"created":1,"updated":1},"title":"Selected",
                                "location":{"directory":"/synthetic","workspaceID":"work_selected"}}),
                        ),
                        "location.get" => (
                            json!({"query":{"location":{"directory":"/synthetic","workspace":"work_selected"}}}),
                            json!({"directory":"/synthetic","workspaceID":workspace_id,
                                "project":{"id":"prj_selected","directory":"/synthetic"}}),
                        ),
                        "permission.saved.list" => (
                            json!({"query":{"projectID":"prj_selected"}}),
                            json!([{"id":rule_id,"projectID":project_id,"action":"edit","resource":"src/**"}]),
                        ),
                        "permission.saved.remove" => {
                            assert!(
                                removes,
                                "attempted to remove a rule outside its listed scope"
                            );
                            (json!({"params":{"id":"per_selected"}}), json!({}))
                        }
                        _ => panic!("unexpected saved permissions operation {name}"),
                    };
                    if name != "session.get" {
                        assert_eq!(
                            request.scope.target,
                            Some(workspace::location_scope("/synthetic"))
                        );
                    }
                    assert_eq!(request_data(&request), json_domain(input), "{name}");
                    Ok(success(request, json!({"data":output})))
                })
            });
            let workspace = Workspace::default();
            workspace.connect(2, client.clone()).unwrap();
            let result = crate::settings::apply_backend_change(
                &workspace,
                2,
                &ui::ModelSource::Session("ses_selected".into()),
                ui::BackendSettingsChange::RemovePermission("per_selected".into()),
            )
            .await;
            assert_eq!(result.is_ok(), removes, "{result:?}");
            let calls = client.calls();
            assert_eq!(
                calls.len(),
                if removes {
                    4
                } else if workspace_id != "work_selected" {
                    2
                } else {
                    3
                }
            );
        }
    }

    #[test]
    fn provider_changes_invalidate_pending_and_cached_model_inventory() {
        let snapshot = Snapshot::default();
        let mut view = View {
            model_request: 7,
            ..View::default()
        };
        update(&snapshot, |state| state.models = ui::Read::Loading);
        let pending = Ok(ServiceResult::Attempt(ui::ServiceAttempt {
            integration: "fixture_provider".into(),
            id: "con_fixture".into(),
            oauth: true,
            details: ui::DisplayValue::Empty,
        }));
        let rejected = Err(WorkspaceError::NotSent("fixture rejected"));
        let applied = Ok(ServiceResult::Applied(Err(WorkspaceError::Read(
            "provider inventory unavailable",
        ))));
        invalidate_provider_models(&mut view, &snapshot, ui::Service::Providers, &pending);
        invalidate_provider_models(&mut view, &snapshot, ui::Service::Providers, &rejected);
        invalidate_provider_models(&mut view, &snapshot, ui::Service::Mcp, &applied);
        assert_eq!(view.model_request, 7);
        assert_eq!(lock(&snapshot).model_catalog_epoch, 0);
        assert!(matches!(lock(&snapshot).models, ui::Read::Loading));

        invalidate_provider_models(&mut view, &snapshot, ui::Service::Providers, &applied);
        assert_eq!(view.model_request, 8);
        assert_eq!(lock(&snapshot).model_catalog_epoch, 1);
        assert!(matches!(lock(&snapshot).models, ui::Read::Unavailable));
    }

    #[test]
    fn explicit_provider_refresh_resets_review_and_invalidates_models() {
        let mut state = ui::State {
            service_review_required: true,
            service_notice: Some("Review the provider change".into()),
            models: ui::Read::Loading,
            ..ui::State::default()
        };
        let mut view = View::default();
        let source = ui::ModelSource::Directory(Some("/fixture".into()));
        begin_service_read(
            &mut view,
            &mut state,
            7,
            &source,
            ui::Service::Providers,
            false,
        );
        assert_eq!(view.model_request, 0);
        assert!(matches!(state.models, ui::Read::Loading));
        state.service_review_required = true;
        state.service_notice = Some("Review the provider change".into());
        begin_service_read(
            &mut view,
            &mut state,
            7,
            &source,
            ui::Service::Providers,
            true,
        );
        assert!(!state.service_review_required);
        assert!(state.service_notice.is_none());
        assert!(matches!(state.system, ui::Read::Loading));
        assert_eq!(view.model_request, 1);
        assert_eq!(state.model_catalog_epoch, 1);
        assert!(matches!(state.models, ui::Read::Unavailable));
    }

    #[compio::test]
    async fn service_mutations_send_exact_scoped_key_attempt_and_mcp_configuration() {
        use workspace_support::{json_domain, operation, success};
        let directory = "/synthetic";
        let sample = "synthetic-placeholder";
        let client = workspace_support::Script::new(move |request| {
            Box::pin(async move {
                let query = json!({"location":{"directory":directory}});
                let location =
                    json!({"directory":directory,"project":{"id":"global","directory":directory}});
                let descriptor = operation(&request);
                let operation = descriptor.diagnostic_name.as_str();
                let (input, response) = match operation {
                    "integration.connect.key" => (
                        json!({"params":{"integrationID":"test_provider"},"payload":{"key":sample,"label":"Work"},"query":query}),
                        json!({"data":{}}),
                    ),
                    "integration.oauth.connect" => (
                        json!({"params":{"integrationID":"test_provider"},"payload":{"methodID":"browser","inputs":{"selection":"one"}},"query":query}),
                        json!({"location":location,"data":{"attemptID":"con_synthetic","url":"https://example.test/authorize","instructions":"Open the test URL","mode":"code","manualCode":true,"time":{"created":10,"expires":1000}}}),
                    ),
                    "integration.oauth.status" => (
                        json!({"params":{"integrationID":"test_provider","attemptID":"con_synthetic"},"query":query}),
                        json!({"location":location,"data":{"status":"pending","time":{"created":10,"expires":1000}}}),
                    ),
                    "integration.oauth.complete" => (
                        json!({"params":{"integrationID":"test_provider","attemptID":"con_synthetic"},"query":query,"payload":{"code":sample}}),
                        json!({"data":{}}),
                    ),
                    "integration.list" => (
                        json!({"query":query}),
                        json!({"location":location,"data":[]}),
                    ),
                    "mcp.add" => (
                        json!({"params":{"server":"synthetic"},"payload":{"config":{"type":"local","command":["example-program","argument",""],"disabled":true}},"query":query}),
                        json!({"data":{}}),
                    ),
                    "mcp.list" => (
                        json!({"query":query}),
                        json!({"location":location,"data":[]}),
                    ),
                    "mcp.resource.catalog" => (
                        json!({"query":query}),
                        json!({"location":location,"data":{"resources":[],"templates":[]}}),
                    ),
                    _ => panic!("unexpected service operation"),
                };
                // Compare silently so even a failed assertion cannot print a key or code.
                let expected = ycoding_protocol::domain_json::encode(
                    &descriptor.request_type,
                    &json_domain(input),
                    1_048_576,
                )
                .unwrap_or_else(|_| panic!("could not encode synthetic {operation} arguments"));
                assert!(
                    request.payload == expected,
                    "unexpected {operation} arguments"
                );
                Ok(success(request, response))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client.clone()).unwrap();
        let source = ui::ModelSource::Directory(Some(directory.into()));
        let key = ui::ServiceChange::Key {
            integration: "test_provider".into(),
            key: sample.into(),
            label: Some("Work".into()),
        };
        assert!(!format!("{key:?}").contains(sample));
        let applied = change_service(&workspace, 2, source.clone(), key, None)
            .await
            .unwrap();
        assert!(matches!(applied, ServiceResult::Applied(Ok(_))));
        let start = ui::ServiceChange::Authorize {
            integration: "test_provider".into(),
            method: "browser".into(),
            oauth: true,
            label: None,
            inputs: BTreeMap::from([("selection".into(), "one".into())]),
        };
        let ServiceResult::Attempt(active) =
            change_service(&workspace, 2, source.clone(), start, None)
                .await
                .unwrap()
        else {
            panic!("expected an attempt")
        };
        assert_eq!(active.id, "con_synthetic");
        let refresh = ui::ServiceChange::Attempt {
            id: active.id.clone(),
            action: ui::AttemptAction::Refresh,
            code: None,
        };
        let ServiceResult::Attempt(active) =
            change_service(&workspace, 2, source.clone(), refresh, Some(active))
                .await
                .unwrap()
        else {
            panic!("expected a pending attempt")
        };
        assert_eq!(
            crate::management::text(&active.details, "url"),
            Some("https://example.test/authorize")
        );
        let complete = ui::ServiceChange::Attempt {
            id: active.id.clone(),
            action: ui::AttemptAction::Complete,
            code: Some(sample.into()),
        };
        assert!(matches!(
            change_service(&workspace, 2, source.clone(), complete, Some(active))
                .await
                .unwrap(),
            ServiceResult::Applied(Ok(_))
        ));
        let server = ui::ServiceChange::McpAdd {
            name: "synthetic".into(),
            disabled: true,
            configuration: ui::McpSetup::Local {
                command: vec!["example-program".into(), "argument".into(), "".into()],
                directory: None,
            },
        };
        assert!(matches!(
            change_service(&workspace, 2, source, server, None)
                .await
                .unwrap(),
            ServiceResult::Applied(Ok(_))
        ));
        assert_eq!(client.calls().len(), 9);
    }

    #[compio::test]
    async fn settings_provider_and_mcp_reads_are_location_scoped_and_disjoint() {
        use workspace_support::{operation, request_data, success};
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                let name = operation(&request).diagnostic_name.as_str();
                assert!(matches!(
                    request.scope.target.as_ref(),
                    Some(ycoding_protocol::v5::scope::Target::Location(_))
                ));
                assert_eq!(
                    request_data(&request),
                    workspace_support::json_domain(
                        json!({"query":{"location":{"directory":"/synthetic"}}})
                    )
                );
                let location = json!({"directory":"/synthetic","project":{"id":"global","directory":"/synthetic"}});
                let data = match name {
                    "integration.list" | "mcp.list" => json!([]),
                    "mcp.resource.catalog" => json!({"resources":[],"templates":[]}),
                    _ => panic!("unexpected service read"),
                };
                Ok(success(request, json!({"location":location,"data":data})))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client.clone()).unwrap();
        let source = ui::ModelSource::Directory(Some("/synthetic".into()));
        let providers = read_service(&workspace, 2, source.clone(), ui::Service::Providers)
            .await
            .unwrap();
        assert_eq!(providers.sections.keys().collect::<Vec<_>>(), ["Providers"]);
        assert_eq!(client.calls().len(), 1);
        let mcp = read_service(&workspace, 2, source, ui::Service::Mcp)
            .await
            .unwrap();
        assert_eq!(
            mcp.sections.keys().collect::<Vec<_>>(),
            ["MCP resources", "MCP servers"]
        );
        let calls = client.calls();
        let mut names = calls
            .iter()
            .map(|call| operation(call).diagnostic_name.as_str())
            .collect::<Vec<_>>();
        names.sort_unstable();
        assert_eq!(
            names,
            ["integration.list", "mcp.list", "mcp.resource.catalog"]
        );
    }

    #[compio::test]
    async fn voice_integrations_load_sanitized_provider_profiles_and_ignore_stale_reads() {
        use workspace_support::success;
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                let location = json!({"directory":"/synthetic","project":{"id":"global","directory":"/synthetic"}});
                Ok(success(
                    request,
                    json!({"location":location,"data":[
                        {"id":"google","name":"Google","methods":[{"type":"key","label":"API key"}],"connections":[
                            {"type":"credential","id":"crd_work","label":"work","active":true,"kind":"key","status":"expired","message":"never shown"},
                            {"type":"credential","id":"crd_oauth","label":"Browser sign-in","active":false,"kind":"oauth"},
                            {"type":"env","name":"GEMINI_API_KEY"}
                        ]},
                        {"id":"anthropic","name":"Anthropic","methods":[],"connections":[
                            {"type":"credential","id":"crd_team","label":"team","active":true,"kind":"key"}
                        ]}
                    ]}),
                ))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client.clone()).unwrap();
        let source = ui::ModelSource::Directory(Some("/synthetic".into()));
        let mut state = ui::State::default();
        assert!(matches!(state.voice_integrations, ui::Read::Unavailable));
        let outcome = read_voice_integrations(&workspace, source.clone()).await;
        settle_voice_integrations(&mut state, false, 2, outcome);
        assert!(
            matches!(state.voice_integrations, ui::Read::Unavailable),
            "a superseded read changes nothing"
        );
        let outcome = read_voice_integrations(&workspace, source.clone()).await;
        settle_voice_integrations(&mut state, true, 2, outcome);
        let ui::Read::Ready(read) = &state.voice_integrations else {
            panic!("{:?}", state.voice_integrations)
        };
        assert_eq!(read.revision, 2);
        assert_eq!(read.value.0, source);
        let text = serde_json::to_string(&read.value.1).unwrap();
        assert!(!text.contains("never shown"), "{text}");
        use crate::voice_audio::{Cloud, KeyProfile, key_profiles};
        assert_eq!(
            key_profiles(Cloud::GeminiLive, &read.value.1),
            [KeyProfile {
                name: "work".into(),
                active: true,
                status: Some("expired".into()),
            }]
        );
        assert_eq!(
            key_profiles(Cloud::OpenaiRealtime, &read.value.1),
            Vec::<KeyProfile>::new()
        );
        let outcome = read_voice_integrations(&workspace, source.clone()).await;
        settle_voice_integrations(&mut state, true, 3, outcome);
        assert!(matches!(state.voice_integrations, ui::Read::Failed(_)));
        workspace.disconnect();
        let outcome = read_voice_integrations(&workspace, source).await;
        settle_voice_integrations(&mut state, true, 2, outcome);
        assert!(matches!(state.voice_integrations, ui::Read::Failed(_)));
    }

    #[compio::test]
    async fn remote_enable_then_disable_suppresses_old_status_and_settles_in_order() {
        use workspace_support::{get, operation, request_data, success};
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                assert_eq!(operation(&request).diagnostic_name, "remote.set");
                let input = request_data(&request);
                let enabled = get(get(&input, "payload"), "enabled")
                    == &workspace_support::json_domain(json!(true));
                let state = if enabled { "connecting" } else { "off" };
                Ok(success(request, json!({"data":{"state":state}})))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client.clone()).unwrap();
        let snapshot = Snapshot::default();
        let source = ui::ModelSource::Directory(None);
        let remote = || json!({"state":"off"});
        update(&snapshot, |state| {
            state.system = ui::Read::Ready(ui::AtRevision {
                revision: 2,
                value: ui::SystemView {
                    source: source.clone(),
                    sections: BTreeMap::from([("Remote".into(), display(remote()))]),
                    notices: Vec::new(),
                    pairing: None,
                    dots_attachment: None,
                    dots_consent_binding: None,
                },
            });
        });

        let mut view = View {
            remote_read: Some((0, 0)),
            ..View::default()
        };
        let mut jobs = JoinSet::new();
        request_remote_change(
            &workspace, &mut view, &snapshot, &mut jobs, 2, &source, true,
        );
        assert_eq!(view.remote_read, None);
        assert_eq!(lock(&snapshot).remote_pending, Some(true));
        request_remote_change(
            &workspace, &mut view, &snapshot, &mut jobs, 2, &source, false,
        );
        assert_eq!(jobs.len(), 1);
        let Job::RemoteChanged(enable, enabled) = jobs.join_next().await.unwrap().unwrap() else {
            panic!()
        };
        assert_eq!(
            settle_remote_change(&workspace, &mut view, &snapshot, enable, enabled),
            Some(false)
        );
        assert_eq!(lock(&snapshot).remote_pending, Some(false));
        assert_eq!(
            crate::view::visible(&lock(&snapshot).system, Some(2))
                .unwrap()
                .sections["Remote"],
            display(remote())
        );

        begin_remote_change(&workspace, &mut view, &mut jobs, 2, false);
        let Job::RemoteChanged(disable, disabled) = jobs.join_next().await.unwrap().unwrap() else {
            panic!()
        };
        assert_eq!(
            settle_remote_change(&workspace, &mut view, &snapshot, disable, disabled),
            None
        );
        assert_eq!(lock(&snapshot).remote_pending, None);
        assert_eq!(
            crate::view::visible(&lock(&snapshot).system, Some(2))
                .unwrap()
                .sections["Remote"],
            display(remote())
        );
        let calls = client.calls();
        let inputs = calls.iter().map(request_data).collect::<Vec<_>>();
        assert_eq!(
            inputs,
            [
                workspace_support::json_domain(json!({"payload":{"enabled":true}})),
                workspace_support::json_domain(json!({"payload":{"enabled":false}}))
            ]
        );
    }

    #[compio::test]
    async fn editor_context_admission_precedes_send_and_does_not_retry_an_unknown_write() {
        use workspace_support::{get, operation, request_data, success};
        const SESSION: &str = "ses_fixture";
        const MESSAGE: &str = "msg_11111111-1111-4111-8111-111111111111";
        let fixture: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/editor-literal-prompt-journey.json"
        ))
        .unwrap();
        let literal = fixture["prompt"].as_str().unwrap();
        let unknown_command = fixture["unknownCommand"].as_str().unwrap();
        let backend_command = fixture["backendCommand"].as_str().unwrap();
        for (unknown, prompt) in [
            (false, "First prompt"),
            (true, "First prompt"),
            (false, literal),
            (false, unknown_command),
            (false, backend_command),
        ] {
            let owner = crate::editor_context::Owner {
                revision: 2,
                session: Some(SESSION.into()),
                directory: "/synthetic".into(),
                workspace: None,
            };
            let mut report = crate::editor_context::Report::new(owner, 1);
            report.update("IDE connected", Some(json!({"filePath":"/synthetic/a.rs","ranges":[
                {"text":"sample text","selection":{"start":{"line":1,"character":1},"end":{"line":1,"character":5}}}
            ]})));
            let mut shown = ui::Draft {
                revision: 2,
                attempt: 1,
                ids: ui::DraftIds {
                    session_id: SESSION.into(),
                    message_id: MESSAGE.into(),
                },
                target: ui::DraftTarget::Existing,
                text: prompt.into(),
                picks: Vec::new(),
                images: Default::default(),
                pastes: Default::default(),
                restored: None,
                revert: None,
                editor: None,
            };
            shown.editor = report.key(&shown);
            let admission = report.capture(&shown).unwrap();
            if prompt == literal {
                shown.text = fixture["knownCommand"].as_str().unwrap().into();
                assert!(report.key(&shown).is_none());
            }
            let editor_id = admission.id.clone();
            let prompt_text = prompt.to_owned();
            let backend = prompt == backend_command;
            let candidate = crate::slash::command_candidate(prompt);
            let client = workspace_support::Script::new(move |request| {
                let editor_id = editor_id.clone();
                let prompt_text = prompt_text.clone();
                Box::pin(async move {
                    let name = operation(&request).diagnostic_name.as_str();
                    let input = request_data(&request);
                    let output = match name {
                        "session.get" => {
                            json!({"data":{"id":SESSION,"projectID":"prj_example","scope":"bound","cost":0,
                            "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},
                            "time":{"created":1,"updated":1},"title":"Test","location":{"directory":"/synthetic"}}})
                        }
                        "command.list" | "skill.list" | "agent.list" => {
                            let rows = if name == "command.list" {
                                json!([{"name":"review","template":"Review changes"}])
                            } else {
                                json!([])
                            };
                            json!({"data":rows,"location":{"directory":"/synthetic","project":{"id":"prj_example","directory":"/synthetic"}}})
                        }
                        "session.command" => {
                            assert!(backend);
                            assert_eq!(
                                get(get(&input, "payload"), "command"),
                                &workspace_support::json_domain(json!("review"))
                            );
                            return Err(crate::client::ClientError::Unavailable);
                        }
                        "session.synthetic" => {
                            assert!(!backend, "commands must never send the IDE selection");
                            let payload = get(&input, "payload");
                            assert_eq!(
                                get(payload, "resume"),
                                &workspace_support::json_domain(json!(false))
                            );
                            assert_eq!(
                                get(payload, "id"),
                                &workspace_support::json_domain(json!(editor_id))
                            );
                            if unknown {
                                return Err(crate::client::ClientError::Unavailable);
                            }
                            json!({"data":{"id":editor_id,"sessionID":SESSION,"admittedSeq":1,"timeCreated":1,
                                "type":"synthetic","delivery":"steer"}})
                        }
                        "session.prompt" => {
                            assert!(!unknown, "draft was sent before editor admission");
                            assert_eq!(
                                get(get(&input, "payload"), "text"),
                                &workspace_support::json_domain(json!(prompt_text))
                            );
                            json!({"data":{"id":MESSAGE,"sessionID":SESSION,"admittedSeq":2,"timeCreated":1,
                                "type":"user","delivery":"steer"}})
                        }
                        _ => panic!("unexpected operation {name}"),
                    };
                    Ok(success(request, output))
                })
            });
            let workspace = Workspace::default();
            workspace.connect(2, client.clone()).unwrap();
            let draft = Draft {
                revision: 2,
                session_id: SESSION.into(),
                message_id: MESSAGE.into(),
                target: DraftTarget::Existing,
                text: prompt.into(),
                picks: Vec::new(),
            };
            let mut progress = workspace::DraftProgress::default();
            progress.editor = Some(admission);
            let result = workspace
                .send_staged(&draft, None, None, &mut progress)
                .await;
            assert_eq!(result.is_ok(), !unknown && !backend);
            if unknown {
                assert!(
                    workspace
                        .send_staged(&draft, None, None, &mut progress)
                        .await
                        .is_err()
                );
            }
            let calls = client.calls();
            let names = calls
                .iter()
                .map(|request| operation(request).diagnostic_name.as_str())
                .collect::<Vec<_>>();
            let mut expected = vec![];
            if candidate {
                expected.extend(["session.get", "command.list"]);
                if !backend {
                    expected.push("skill.list");
                }
            }
            if backend {
                expected.push("session.command");
            } else {
                expected.extend(["session.get", "session.synthetic"]);
                if !unknown {
                    expected.push("session.prompt");
                }
            }
            assert_eq!(names, expected);
        }
    }

    #[compio::test]
    async fn session_project_panel_loads_only_coordination_while_open() {
        use workspace_support::{json_domain, operation, request_data, success};
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                let input = request_data(&request);
                let value = match operation(&request).diagnostic_name.as_str() {
                    "coordination.list" => {
                        assert_eq!(input, json_domain(json!({})));
                        json!({"data":[{
                            "id":"cgrp_example", "name":"Build", "revision":4, "active":true,
                            "masterSessionID":"ses_example", "memberCount":0,
                            "settings":{"concurrency":2}, "time":{"created":1,"updated":2}
                        }]})
                    }
                    "coordination.get" => {
                        assert_eq!(
                            input,
                            json_domain(json!({"params":{"groupID":"cgrp_example"}}))
                        );
                        json!({"data":{
                            "id":"cgrp_example", "name":"Build", "revision":4, "active":true,
                            "settings":{"concurrency":2}, "time":{"created":1,"updated":2},
                            "members":[], "master":{
                                "sessionID":"ses_example", "title":"Lead", "location":{"directory":"/synthetic"},
                                "state":"running", "lastActivity":1, "pending":[]
                            }
                        }})
                    }
                    other => panic!("unexpected request {other}"),
                };
                Ok(success(request, value))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client.clone()).unwrap();
        let snapshot = Snapshot::default();
        let mut view = View {
            selected: Some("ses_example".into()),
            ..View::default()
        };
        connection_ready(
            &mut view,
            &snapshot,
            2,
            "test".into(),
            1,
            ui::Mode::Shared,
            None,
        );
        for (open, expected) in [(false, 0), (true, 2), (false, 2)] {
            update(&snapshot, |state| {
                state.page = ui::Page::Chat;
                state.project_panel = open;
            });
            refresh(
                workspace.clone(),
                snapshot.clone(),
                Refresh {
                    revision: 2,
                    reads: Reads {
                        page: true,
                        ..Reads::default()
                    },
                    selected: view.selected.clone(),
                    search: String::new(),
                    cursor: None,
                    page: ui::Page::Chat,
                },
            )
            .await;
            assert_eq!(client.calls().len(), expected);
        }
        let state = lock(&snapshot);
        let projects = crate::view::visible(&state.projects, Some(2)).unwrap();
        assert_eq!(projects[0].master.session_id, "ses_example");
        assert!(crate::view::visible(&state.projects, Some(3)).is_none());
    }

    #[compio::test]
    async fn project_board_reads_only_the_selected_group_and_rejects_foreign_data() {
        use workspace_support::{json_domain, operation, request_data, success};
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                assert_eq!(operation(&request).diagnostic_name, "coordination.board");
                let input = request_data(&request);
                let local = input == json_domain(json!({"params":{"groupID":"cgrp_example"}}));
                assert!(local || input == json_domain(json!({"params":{"groupID":"cgrp_other"}})));
                Ok(success(
                    request,
                    json!({"data":{
                        "groupID":"cgrp_example",
                        "nodes":[{"sessionID":"ses_master","role":"master","title":"Lead","state":"running"}],
                        "tasks":[{"taskID":"task_build","title":"Build","sessionID":"ses_member",
                            "ownerSessionID":"ses_master","dependsOnTaskIDs":["task_prep"],"state":"blocked"}],
                        "handoffs":[{"sessionID":"ses_member","fromSessionID":"ses_master","time":20}],
                        "reviews":[{"sessionID":"ses_member","request":{
                            "kind":"question","requestID":"req_example","fingerprint":"fixture","summary":"Confirm plan"
                        }}]
                    }}),
                ))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client.clone()).unwrap();
        let target = ui::ProjectBoardTarget {
            revision: 2,
            group_id: "cgrp_example".into(),
            group_revision: 6,
        };
        let mut stale = target.clone();
        stale.revision = 1;
        assert!(workspace.project_board(&stale).await.is_err());
        assert!(client.calls().is_empty());

        let board = workspace.project_board(&target).await.unwrap();
        assert_eq!(board.nodes, ["Lead · master · running"]);
        assert!(board.tasks[0].contains("Depends on task_prep"));
        assert!(board.handoffs[0].contains("ses_master → Unassigned"));
        assert!(board.reviews[0].contains("Confirm plan"));

        let mut other = target;
        other.group_id = "cgrp_other".into();
        assert!(workspace.project_board(&other).await.is_err());
        assert_eq!(client.calls().len(), 2);
    }

    #[compio::test]
    async fn project_home_reads_one_paused_project_and_drops_data_when_the_scope_fails() {
        use workspace_support::{assert_request_data, operation, success};
        let fixture: Value =
            serde_json::from_str(include_str!("../tests/fixtures/project-home.json")).unwrap();
        let mut continuity = fixture["continuity"].clone();
        continuity["active"] = json!(false);
        let mut detail = fixture["detail"].clone();
        detail["active"] = json!(false);
        let variant = Arc::new(std::sync::atomic::AtomicU8::new(0));
        let script_variant = variant.clone();
        let client = workspace_support::Script::new(move |request| {
            let mut continuity = continuity.clone();
            let detail = detail.clone();
            let variant = script_variant.load(std::sync::atomic::Ordering::Relaxed);
            Box::pin(async move {
                assert_request_data(&request, json!({"params":{"groupID":"cgrp_release"}}));
                let response = match operation(&request).diagnostic_name.as_str() {
                    "coordination.continuity" => {
                        if variant == 1 {
                            return Err(crate::client::ClientError::Unavailable);
                        }
                        if variant == 2 {
                            continuity["masterSessionID"] = json!("ses_other");
                        }
                        continuity
                    }
                    "coordination.get" => {
                        if variant == 3 {
                            return Err(crate::client::ClientError::Authentication);
                        }
                        detail
                    }
                    name => panic!("unexpected operation {name}"),
                };
                Ok(success(request, json!({"data":response})))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client.clone()).unwrap();
        let group = crate::members::parse_group(&json!({
            "id":"cgrp_release","name":"Release train","revision":3,"active":false,
            "master":{"sessionID":"ses_lead","title":"Lead","directory":"/synthetic/release","state":"idle"},
            "members":[]
        })).unwrap();
        let other = ui::ProjectGroup {
            id: "cgrp_other".into(),
            master: ui::Participant {
                session_id: "ses_other".into(),
                ..group.master.clone()
            },
            ..group.clone()
        };
        let snapshot = Snapshot::default();
        update(&snapshot, |state| {
            state.page = ui::Page::Projects;
            state.connection.phase = ui::ConnectionPhase::Ready {
                revision: 2,
                version: "fixture".into(),
                pid: 1,
            };
            state.chat.selected_session = Some("ses_lead".into());
            state.projects = ui::Read::Ready(ui::AtRevision {
                revision: 2,
                value: vec![other, group],
            });
        });
        for mode in [0, 1, 2, 0, 3] {
            variant.store(mode, std::sync::atomic::Ordering::Relaxed);
            invalidate_project_home(&snapshot);
            refresh_project_home(&workspace, &snapshot, 2).await;
            let state = lock(&snapshot);
            let result = state.project_home.projection.as_ref().unwrap();
            assert!(!result.target.active);
            assert_eq!(result.target.master_session_id, "ses_lead");
            assert!(!result.refreshing);
            if matches!(mode, 0 | 1) {
                assert_eq!(
                    result.brief.value.as_ref().unwrap().revision,
                    "snapshot_release_7"
                );
                let inbox = result.inbox.value.as_ref().unwrap();
                assert_eq!(inbox[0].session_id.as_deref(), Some("ses_relay"));
                assert_eq!(inbox[0].detail.as_deref(), Some("From ses_check"));
                assert_eq!(result.brief.error.is_some(), mode == 1);
            } else {
                assert!(result.brief.value.is_none());
                assert!(result.inbox.value.is_none());
                assert!(result.brief.error.is_some());
                assert!(result.inbox.error.is_some());
            }
        }
        assert_eq!(client.calls().len(), 10);
    }

    fn dashboard_response(request: &ycoding_protocol::v5::Request) -> Value {
        let input = workspace_support::request_data(request);
        let payload = workspace_support::get(&input, "payload");
        let ycoding_protocol::domain_json::Domain::Object(fields) = payload else {
            panic!("expected a dashboard payload");
        };
        let refresh: Vec<u16> = "refresh".encode_utf16().collect();
        let refreshing = fields.iter().any(|(name, _)| name == &refresh);
        if refreshing {
            json!({"status":"preparing"})
        } else {
            json!({
                "status":"ready","asOf":5,"revision":"test",
                "summary": {"logical":2,"physical":2,"helpers":0,"continued":0,
                    "fallback":0,"tokens":{"input":3,"output":4,"reasoning":0,"cache":{"read":0,"write":0}}},
                "quota":{"status":"preparing"},
                "live":{"asOf":5,"active":0,"streaming":0,"models":[],"history":[]},
                "daily":{"group":"day","rows":[],"rowCount":0,"total":{"logical":2,"physical":2,
                    "helpers":0,"continued":0,"fallback":0,
                    "tokens":{"input":3,"output":4,"reasoning":0,"cache":{"read":0,"write":0}}}}
            })
        }
    }

    #[compio::test]
    async fn usage_page_reads_composed_dashboard_with_refresh_once() {
        use workspace_support::{operation, success};
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                assert_eq!(operation(&request).diagnostic_name, "usage.dashboard");
                let value = dashboard_response(&request);
                Ok(success(request, json!({"data":value})))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client.clone()).unwrap();
        let snapshot = Snapshot::default();
        connection_ready(
            &mut View::default(),
            &snapshot,
            2,
            "test".into(),
            1,
            ui::Mode::Shared,
            None,
        );
        update(&snapshot, |state| state.page = ui::Page::Usage);

        refresh_with_usage(
            workspace.clone(),
            snapshot.clone(),
            Refresh {
                revision: 2,
                reads: Reads {
                    page: true,
                    ..Reads::default()
                },
                selected: None,
                search: String::new(),
                cursor: None,
                page: ui::Page::Usage,
            },
            true,
            None,
        )
        .await;
        assert_eq!(
            client.calls().len(),
            1,
            "preparation must wait for publication"
        );
        assert!(
            matches!(&lock(&snapshot).usage, ui::Read::Ready(report) if report.value.preparing)
        );
        assert!(crate::usage::invalidated(Some(
            &json!({"kind":"INDEX_NOTICE_USAGE_UPDATED"})
        )));
        refresh_with_usage(
            workspace,
            snapshot.clone(),
            Refresh {
                revision: 2,
                reads: Reads {
                    page: true,
                    ..Reads::default()
                },
                selected: None,
                search: String::new(),
                cursor: None,
                page: ui::Page::Usage,
            },
            false,
            None,
        )
        .await;
        assert_eq!(client.calls().len(), 2);
        let state = lock(&snapshot);
        assert!(matches!(&state.usage, ui::Read::Ready(report)
            if report.value.ledger.as_ref().is_some_and(|ledger| ledger.steps == Some(2))));
    }

    async fn assert_retained_usage_breakdown(
        response: fn(&ycoding_protocol::v5::Request) -> Value,
        expected: crate::usage::Freshness,
    ) {
        use workspace_support::{assert_request_data, operation, success};
        let client = workspace_support::Script::new(move |request| {
            Box::pin(async move {
                assert_eq!(operation(&request).diagnostic_name, "usage.dashboard");
                assert_request_data(
                    &request,
                    json!({"payload":{"breakdown":{"group":"session","offset":0,"limit":100,"sort":"tokens","order":"desc"}}}),
                );
                let value = response(&request);
                Ok(success(request, json!({"data":value})))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client.clone()).unwrap();
        let snapshot = Snapshot::default();
        connection_ready(
            &mut View::default(),
            &snapshot,
            2,
            "test".into(),
            1,
            ui::Mode::Shared,
            None,
        );
        update(&snapshot, |state| {
            state.page = ui::Page::Usage;
            state.usage_query.view = crate::usage::View::Sessions;
            let value = crate::usage::present(
                &state.usage_query,
                &json!({
                    "status":"ready","asOf":5,"revision":"confirmed",
                    "breakdown":{"rows":[{"key":"ses_confirmed","logical":2}],"rowCount":2,"nextOffset":1,"total":{"logical":3}}
                }),
                6,
            );
            assert_eq!(value.rows[1].label, "Session ses_confirmed");
            state.usage = ui::Read::Ready(ui::AtRevision { revision: 2, value });
        });
        refresh_with_usage(
            workspace,
            snapshot.clone(),
            Refresh {
                revision: 2,
                reads: Reads {
                    page: true,
                    ..Reads::default()
                },
                selected: None,
                search: String::new(),
                cursor: None,
                page: ui::Page::Usage,
            },
            false,
            None,
        )
        .await;
        assert_eq!(client.calls().len(), 1);
        let state = lock(&snapshot);
        let ui::Read::Ready(report) = &state.usage else {
            panic!("lost confirmed Usage")
        };
        assert_eq!(
            report.value.rows.len(),
            2,
            "lost confirmed breakdown: {:?}",
            report.value.status
        );
        assert_eq!(report.value.rows[1].label, "Session ses_confirmed");
        assert_eq!(report.value.next, Some(1));
        assert_eq!(report.value.freshness, expected);
        assert_eq!(
            report.value.preparing,
            expected == crate::usage::Freshness::Snapshot(5)
        );
        assert!(report.value.status.is_some());
        assert!(report.value.guidance_clear.is_none());
    }

    #[compio::test]
    async fn review_desktop_missing_breakdown_retains_matching_usage_rows() {
        assert_retained_usage_breakdown(dashboard_response, crate::usage::Freshness::Snapshot(5))
            .await;
    }

    #[compio::test]
    async fn review_desktop_dashboard_error_retains_matching_usage_rows() {
        assert_retained_usage_breakdown(
            |_| json!({"status":"error","message":"The usage store is closed"}),
            crate::usage::Freshness::Stale,
        )
        .await;
    }

    #[compio::test]
    async fn stream_performance_usage_preparation_retains_only_matching_confirmed_rows() {
        use workspace_support::{operation, success};
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                assert_eq!(operation(&request).diagnostic_name, "usage.dashboard");
                let value = dashboard_response(&request);
                Ok(success(request, json!({"data":value})))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client.clone()).unwrap();
        let snapshot = Snapshot::default();
        connection_ready(
            &mut View::default(),
            &snapshot,
            2,
            "test".into(),
            1,
            ui::Mode::Shared,
            None,
        );
        update(&snapshot, |state| state.page = ui::Page::Usage);
        for force in [false, true] {
            refresh_with_usage(
                workspace.clone(),
                snapshot.clone(),
                Refresh {
                    revision: 2,
                    reads: Reads {
                        page: true,
                        ..Reads::default()
                    },
                    selected: None,
                    search: String::new(),
                    cursor: None,
                    page: ui::Page::Usage,
                },
                force,
                None,
            )
            .await;
        }
        assert_eq!(client.calls().len(), 2);
        let state = lock(&snapshot);
        let ui::Read::Ready(report) = &state.usage else {
            panic!("lost confirmed Usage")
        };
        assert_eq!(report.value.freshness, crate::usage::Freshness::Partial);
        assert!(report.value.preparing, "an explicit refresh shows Updating");
        assert_eq!(report.value.ledger.as_ref().unwrap().steps, Some(2));
        assert!(report.value.guidance_clear.is_none());
    }

    #[compio::test]
    async fn usage_reads_exact_prompt_and_task_accounting_from_retained_rows() {
        use crate::usage::{AccountingTarget, Control, Query, View as UsageView};
        use workspace_support::{json_domain, operation, success};

        let fixture: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/usage-accounting-drilldown.json"
        ))
        .unwrap();
        let pairs = [
            (
                UsageView::Prompts,
                "prompt",
                "session.promptCosts",
                "inputIDs",
                "units",
            ),
            (
                UsageView::Tasks,
                "task",
                "session.taskCosts",
                "sessionIDs",
                "tasks",
            ),
        ];
        for (usage_view, group, cost_op, filter, response_key) in pairs {
            let local = fixture.clone();
            let client = workspace_support::Script::new(move |request| {
                let fixture = local.clone();
                Box::pin(async move {
                    let descriptor = operation(&request);
                    let verify = |val| {
                        assert_eq!(
                            request.payload,
                            ycoding_protocol::domain_json::encode(
                                &descriptor.request_type,
                                &json_domain(val),
                                ycoding_protocol::limits::BULK_MESSAGE_BYTES as usize,
                            )
                            .unwrap()
                        )
                    };
                    let session = &fixture["session"];
                    let input = &fixture["input"];
                    let metrics = json!({"logical":3,"physical":3,"helpers":1,"continued":0,"fallback":0,"tokens":fixture["total"]["tokens"]});
                    let result = match descriptor.diagnostic_name.as_str() {
                        "usage.dashboard" => {
                            verify(
                                json!({"payload":{"breakdown":{"group":group,"offset":0,"limit":100,"sort":"tokens","order":"desc"}}}),
                            );
                            let mut retained = metrics.clone();
                            retained["key"] = json!("fixture");
                            retained["label"] = json!("Fixture");
                            retained["dimensions"] = if group == "prompt" {
                                json!({"group":group,"anchor":{"sessionID":session,"inputID":input},"attribution":"partial"})
                            } else {
                                json!({"group":group,"sessionID":session,"attribution":"partial"})
                            };
                            json!({"data":{"status":"ready","asOf":5,"revision":"fixture",
                                "summary":metrics,"quota":{"status":"preparing"},
                                "live":{"asOf":5,"active":0,"streaming":0,"models":[],"history":[]},
                                "breakdown":{"group":group,"rows":[retained],"total":metrics,"rowCount":1}}})
                        }
                        name if name == cost_op => {
                            let filter_value = if group == "prompt" { input } else { session };
                            verify(
                                json!({"params":{"sessionID":session}, "query":{(filter):[filter_value]}}),
                            );
                            let mut unit = json!({"status":"so-far","attribution":"partial","history":"partial",
                                "total":fixture["total"],"main":fixture["main"],"children":fixture["children"],"helpers":fixture["helpers"]});
                            let mut data = json!({"history":"partial"});
                            if group == "prompt" {
                                unit["anchor"] = json!({"sessionID":session,"inputID":input});
                                data["unattributed"] = fixture["children"].clone();
                            } else {
                                unit["sessionID"] = session.clone();
                                data["total"] = fixture["total"].clone();
                            }
                            data[response_key] = json!([unit]);
                            json!({"data":data})
                        }
                        name => panic!("unexpected operation {name}"),
                    };
                    Ok(success(request, result))
                })
            });
            let workspace = Workspace::default();
            workspace.connect(2, client.clone()).unwrap();
            let mut query = Query {
                view: usage_view,
                ..Query::default()
            };
            let initial = crate::usage::read(&workspace, 2, None, &query, false)
                .await
                .unwrap();
            assert!(initial.value.accounting.is_none());
            let target = initial.value.rows[1].accounting.clone().unwrap();
            assert_eq!(
                matches!(target, AccountingTarget::Prompt { .. }),
                group == "prompt"
            );
            query.change(Control::ReadAccounting(target), None).unwrap();
            let loaded = crate::usage::read(&workspace, 2, None, &query, false)
                .await
                .unwrap();
            let detail = loaded.value.accounting.unwrap();
            for line in fixture["expected"].as_array().unwrap() {
                assert!(
                    detail
                        .lines
                        .iter()
                        .any(|actual| Some(actual.as_str()) == line.as_str())
                );
            }
            assert!(detail.lines.iter().any(|line| line == "Main $0.01"));
            assert!(
                !detail
                    .lines
                    .iter()
                    .any(|line| line.starts_with("Children $"))
            );
            query.change(Control::CloseAccounting, None).unwrap();
            let closed = crate::usage::read(&workspace, 2, None, &query, false)
                .await
                .unwrap();
            assert!(closed.value.accounting.is_none());
            assert_eq!(
                client
                    .calls()
                    .iter()
                    .filter(|request| operation(request).diagnostic_name == cost_op)
                    .count(),
                1
            );
        }
    }

    #[compio::test]
    async fn incident_usage_report_to_contextual_guidance_clear_and_reread() {
        use crate::usage::{Control, IncidentDetail, View as UsageView};
        use std::sync::atomic::{AtomicBool, Ordering};
        use workspace_support::{json_domain, operation, success};

        let fixture: Value =
            serde_json::from_str(include_str!("../tests/fixtures/incident-journey.json")).unwrap();
        let fixture_reply = fixture.clone();
        let cleared = Arc::new(AtomicBool::new(false));
        let observed = cleared.clone();
        let client = workspace_support::Script::new(move |request| {
            let observed = observed.clone();
            let fixture = fixture_reply.clone();
            Box::pin(async move {
                let descriptor = operation(&request);
                let name = descriptor.diagnostic_name.as_str();
                let matches_payload = |expected| {
                    let expected = ycoding_protocol::domain_json::encode(
                        &descriptor.request_type,
                        &json_domain(expected),
                        ycoding_protocol::limits::BULK_MESSAGE_BYTES as usize,
                    )
                    .unwrap();
                    request.payload == expected
                };
                let result = match name {
                    "incident.report" => {
                        assert!(matches_payload(json!({"query":fixture["reportQuery"]})));
                        json!({"data":fixture["report"]})
                    }
                    "incident.recent" => {
                        assert!(matches_payload(json!({"query":fixture["recentQuery"]})));
                        json!({"data":fixture["recent"]})
                    }
                    "session.get" => {
                        let mut session = fixture["session"].clone();
                        if matches_payload(json!({"params":{"sessionID":"ses_alternate"}})) {
                            session["id"] = json!("ses_alternate");
                            session["location"]["workspaceID"] = json!("ws_alternate");
                        }
                        assert!(matches_payload(
                            json!({"params":{"sessionID":session["id"]}})
                        ));
                        json!({"data":session})
                    }
                    "incident.guidance.get" => {
                        assert!(matches_payload(json!({"query":fixture["guidanceQuery"]})));
                        let key = if observed.load(Ordering::SeqCst) {
                            "clearedGuidance"
                        } else {
                            "guidance"
                        };
                        json!({"data":fixture[key]})
                    }
                    "incident.guidance.clear" => {
                        assert!(matches_payload(json!({"query":fixture["guidanceQuery"]})));
                        assert!(!observed.swap(true, Ordering::SeqCst));
                        json!({"data":fixture["clearedGuidance"]})
                    }
                    _ => panic!("unexpected operation {name}"),
                };
                Ok(success(request, result))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client.clone()).unwrap();
        let snapshot = Snapshot::default();
        connection_ready(
            &mut View::default(),
            &snapshot,
            2,
            "test".into(),
            1,
            ui::Mode::Shared,
            None,
        );
        let refresh = || {
            refresh_with_usage(
                workspace.clone(),
                snapshot.clone(),
                Refresh {
                    revision: 2,
                    reads: Reads {
                        page: true,
                        ..Reads::default()
                    },
                    selected: Some("ses_fixture".into()),
                    search: String::new(),
                    cursor: None,
                    page: ui::Page::Usage,
                },
                false,
                None,
            )
        };
        update(&snapshot, |state| {
            state.page = ui::Page::Usage;
            state
                .usage_query
                .change(Control::Select(UsageView::Incidents), None)
                .unwrap();
            state
                .usage_query
                .change(
                    Control::ReadIncidentReport(
                        fixture["rangeFrom"].as_str().unwrap().into(),
                        "".into(),
                    ),
                    None,
                )
                .unwrap();
        });
        refresh().await;
        assert!(matches!(&lock(&snapshot).usage, ui::Read::Ready(report)
            if report.value.status.as_deref() == Some("No incidents reported for this range.")
            && report.value.guidance_clear.is_none()));

        let fields = || {
            ["provider", "model", "agent"]
                .map(|key| fixture["recentQuery"][key].as_str().unwrap().to_owned())
        };
        update(&snapshot, |state| {
            state
                .usage_query
                .change(
                    Control::ReadIncidentDetail(IncidentDetail::Recent, fields()),
                    None,
                )
                .unwrap();
        });
        refresh().await;
        assert!(matches!(&lock(&snapshot).usage, ui::Read::Ready(report)
            if report.value.incident_details[1].lines == ["All quiet: no recent incidents."]
            && report.value.guidance_clear.is_none()));

        update(&snapshot, |state| {
            state
                .usage_query
                .change(
                    Control::ReadIncidentDetail(IncidentDetail::Guidance, fields()),
                    None,
                )
                .unwrap();
        });
        refresh().await;
        let target = IncidentDetail::Guidance.target(&fields()).unwrap();
        let clear = {
            let mut snapshot = lock(&snapshot);
            let state = Arc::make_mut(&mut snapshot);
            assert!(usage_clear_admission(state, 2, &target, true).is_none());
            assert!(usage_clear_admission(state, 2, &target, false).is_none());
            assert!(usage_clear_admission(state, 1, &target, true).is_none());
            usage_clear_admission(state, 2, &target, true).expect("matching guidance confirmation")
        };
        assert!(
            crate::usage::clear_guidance(&workspace, 2, Some("ses_alternate"), &clear)
                .await
                .is_err()
        );
        assert!(!cleared.load(Ordering::SeqCst));
        crate::usage::clear_guidance(&workspace, 2, Some("ses_fixture"), &clear)
            .await
            .unwrap();
        assert!(cleared.load(Ordering::SeqCst));
        refresh().await;
        assert!(matches!(&lock(&snapshot).usage, ui::Read::Ready(report)
            if report.value.guidance_clear.is_none()
            && report.value.incident_details[1].lines.starts_with(&["No guidance for this model".into()])));
    }

    #[compio::test]
    async fn context_review_deferral_uses_current_session_without_changing_approval_categories() {
        use workspace_support::{json_domain, operation, success};

        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                let op = operation(&request);
                let (deferred, input) = match op.diagnostic_name.as_str() {
                    "session.autonomy.get" => (false, json!({"params":{"sessionID":"ses_policy"}})),
                    "session.autonomy.set" => (
                        true,
                        json!({"params":{"sessionID":"ses_policy"},"payload":{"defer":true}}),
                    ),
                    other => panic!("unexpected operation {other}"),
                };
                assert_eq!(
                    request.payload,
                    ycoding_protocol::domain_json::encode(
                        &op.request_type,
                        &json_domain(input),
                        ycoding_protocol::limits::BULK_MESSAGE_BYTES as usize,
                    )
                    .unwrap()
                );
                if let Some(ycoding_protocol::v5::scope::Target::Session(session)) =
                    request.scope.target.as_ref()
                {
                    assert_eq!(session, "ses_policy");
                } else {
                    panic!("lost Session scope");
                }
                Ok(success(
                    request,
                    json!({"data":{
                        "mode":"normal","permissions":"manual","guardrails":"auto","answers":"manual",
                        "effective":{"permissions":"manual","guardrails":"auto","answers":"manual",
                            "inherited":{},"deferred":deferred,"guardrailsEnabled":true,"execution":"sandboxed"}
                    }}),
                ))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client.clone()).unwrap();
        assert!(
            workspace
                .manage_session(1, "ses_policy", SessionChange::Defer)
                .await
                .is_err()
        );
        assert!(client.calls().is_empty());
        assert!(matches!(
            workspace
                .manage_session(
                    2,
                    "ses_policy",
                    SessionChange::SetDeferral { expected: true }
                )
                .await,
            Err(WorkspaceError::NotSent(_))
        ));
        assert_eq!(client.calls().len(), 1);
        workspace
            .manage_session(
                2,
                "ses_policy",
                SessionChange::SetDeferral { expected: false },
            )
            .await
            .unwrap();
        let calls = client.calls();
        assert_eq!(calls.len(), 3);
        assert_eq!(operation(&calls[0]).diagnostic_name, "session.autonomy.get");
        assert_eq!(operation(&calls[1]).diagnostic_name, "session.autonomy.get");
        assert_eq!(operation(&calls[2]).diagnostic_name, "session.autonomy.set");
    }

    #[compio::test]
    async fn context_stop_goal_keeps_original_text_and_rejects_stale_or_unconfirmed_results() {
        use workspace_support::{json_domain, operation, request_data, success};
        for retained in [true, false] {
            let client = workspace_support::Script::new(move |request| {
                Box::pin(async move {
                    let op = operation(&request);
                    let (text, status) = match op.diagnostic_name.as_str() {
                        "session.autonomy.get" => {
                            assert_eq!(
                                request_data(&request),
                                json_domain(json!({"params":{"sessionID":"ses_policy"}}))
                            );
                            ("Keep this goal", "active")
                        }
                        "session.autonomy.set" => {
                            assert_eq!(
                                request_data(&request),
                                json_domain(
                                    json!({"params":{"sessionID":"ses_policy"},"payload":{"goal":null}})
                                )
                            );
                            (
                                if retained {
                                    "Keep this goal"
                                } else {
                                    "Different text"
                                },
                                "stopped",
                            )
                        }
                        other => panic!("unexpected operation {other}"),
                    };
                    assert!(matches!(request.scope.target.as_ref(),
                        Some(ycoding_protocol::v5::scope::Target::Session(id)) if id == "ses_policy"));
                    Ok(success(
                        request,
                        json!({"data":{
                            "mode":"normal","permissions":"manual","guardrails":"auto","answers":"manual",
                            "goal":{"text":text,"status":status,"iteration":0,"noProgress":0,"maxNoProgress":3},
                            "effective":{"permissions":"manual","guardrails":"auto","answers":"manual",
                                "inherited":{},"deferred":false,"guardrailsEnabled":true,"execution":"sandboxed"}
                        }}),
                    ))
                })
            });
            let workspace = Workspace::default();
            workspace.connect(2, client.clone()).unwrap();
            let stop = |text: &str| SessionChange::StopGoal {
                text: text.into(),
                status: "active".into(),
            };
            assert!(
                workspace
                    .manage_session(1, "ses_policy", stop("Keep this goal"))
                    .await
                    .is_err()
            );
            assert!(client.calls().is_empty());
            assert!(matches!(
                workspace
                    .manage_session(2, "ses_policy", stop("Old goal"))
                    .await,
                Err(WorkspaceError::NotSent(_))
            ));
            assert_eq!(client.calls().len(), 1);
            let result = workspace
                .manage_session(2, "ses_policy", stop("Keep this goal"))
                .await;
            if retained {
                result.unwrap();
            } else {
                assert!(matches!(result, Err(WorkspaceError::NotConfirmed(_))));
            }
            assert_eq!(client.calls().len(), 3);
        }
    }

    #[compio::test]
    async fn killing_a_shell_sends_one_scoped_removal_without_lookups() {
        use workspace_support::{assert_request_data, operation, success};
        let client = workspace_support::Script::new(move |request| {
            Box::pin(async move {
                assert_eq!(operation(&request).diagnostic_name, "shell.remove");
                assert_eq!(
                    request.scope.target,
                    Some(workspace::location_request("/work/project", None).0)
                );
                assert_request_data(
                    &request,
                    json!({"params":{"id":"sh_fixture"},"query":{"location":{"directory":"/work/project"}}}),
                );
                Ok(success(request, json!({"data":{}})))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client.clone()).unwrap();
        workspace
            .manage_session(
                2,
                "ses_fixture",
                SessionChange::KillShell {
                    shell: "sh_fixture".into(),
                    directory: "/work/project".into(),
                    workspace: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(client.calls().len(), 1);
    }

    #[compio::test]
    async fn native_goal_long_replacement_checks_selection_revision_and_generation_without_prompt_admission()
     {
        use workspace_support::{assert_request_data, operation, success};
        let objective = format!("Review every item\n{}", "Verify Ω 🧪\n".repeat(600))
            .trim()
            .to_owned();
        let expected = objective.clone();
        let client = workspace_support::Script::new(move |request| {
            let expected = expected.clone();
            Box::pin(async move {
                assert_eq!(
                    request.scope.target,
                    Some(workspace::session_scope("ses_fixture"))
                );
                let receipt = match operation(&request).diagnostic_name.as_str() {
                    "session.autonomy.get" => {
                        assert_request_data(
                            &request,
                            json!({"params":{"sessionID":"ses_fixture"}}),
                        );
                        json!({"text":"Previous request","generation":7,"status":"active","maxNoProgress":3})
                    }
                    "session.autonomy.set" => {
                        assert_request_data(
                            &request,
                            json!({"params":{"sessionID":"ses_fixture"},"payload":{"goal":expected,"generation":8}}),
                        );
                        json!({"text":expected,"generation":8,"status":"accepted","maxNoProgress":3})
                    }
                    op => panic!("unexpected {op}"),
                };
                Ok(success(
                    request,
                    json!({"data":{
                        "mode":"normal","permissions":"manual","guardrails":"auto","answers":"manual","revision":12,
                        "goal":{"text":"Existing","status":"active","iteration":0,"noProgress":0,"maxNoProgress":3},"goalRequest":receipt,
                        "effective":{"permissions":"manual","guardrails":"auto","answers":"manual","inherited":{},"deferred":false,"guardrailsEnabled":true,"execution":"sandboxed"}
                    }}),
                ))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client.clone()).unwrap();
        let change = |text: &str, revision| SessionChange::SetGoal {
            text: text.into(),
            previous: Some(("Existing".into(), "active".into())),
            policy_revision: Some(revision),
        };
        for (text, revision, selected) in [
            ("Previous request", 12, true),
            ("Existing", 12, true),
            ("Next", 11, true),
            ("Next", 12, false),
        ] {
            assert!(matches!(
                workspace
                    .manage_selected(2, "ses_fixture", change(text, revision), || selected)
                    .await,
                Err(WorkspaceError::NotSent(_))
            ));
        }
        assert_eq!(client.calls().len(), 4);
        workspace
            .manage_session(2, "ses_fixture", change(&objective, 12))
            .await
            .unwrap();
        assert_eq!(client.calls().len(), 6);
    }

    #[compio::test]
    async fn context_set_goal_validates_owned_baseline_and_durable_receipt() {
        use workspace_support::{json_domain, operation, success};
        for matched in [true, false] {
            let client = workspace_support::Script::new(move |request| {
                Box::pin(async move {
                    let op = operation(&request);
                    let (receipt, expected) = match op.diagnostic_name.as_str() {
                        "session.autonomy.get" => {
                            (Value::Null, json!({"params":{"sessionID":"ses_policy"}}))
                        }
                        "session.autonomy.set" => (
                            json!({"text":"New goal","generation":if matched { 1 } else { 2 },"status":"accepted","maxNoProgress":3}),
                            json!({"params":{"sessionID":"ses_policy"},"payload":{"goal":"New goal","generation":1}}),
                        ),
                        other => panic!("unexpected operation {other}"),
                    };
                    assert_eq!(
                        request.payload,
                        ycoding_protocol::domain_json::encode(
                            &op.request_type,
                            &json_domain(expected),
                            ycoding_protocol::limits::BULK_MESSAGE_BYTES as usize
                        )
                        .unwrap()
                    );
                    assert!(matches!(request.scope.target.as_ref(),
                        Some(ycoding_protocol::v5::scope::Target::Session(id)) if id == "ses_policy"));
                    let mut payload = json!({"data":{
                        "mode":"normal","permissions":"manual","guardrails":"auto","answers":"manual",
                        "effective":{"permissions":"manual","guardrails":"auto","answers":"manual",
                            "inherited":{},"deferred":false,"guardrailsEnabled":true,"execution":"sandboxed"}
                    }});
                    if !receipt.is_null() {
                        payload["data"]["goalRequest"] = receipt;
                    }
                    Ok(success(request, payload))
                })
            });
            let workspace = Workspace::default();
            workspace.connect(2, client.clone()).unwrap();
            let set = |text: &str, previous| SessionChange::SetGoal {
                text: text.into(),
                previous,
                policy_revision: None,
            };
            assert!(
                workspace
                    .manage_session(1, "ses_policy", set("New goal", None))
                    .await
                    .is_err()
            );
            assert!(
                workspace
                    .manage_session(2, "ses_policy", set("   ", None))
                    .await
                    .is_err()
            );
            assert!(client.calls().is_empty());
            assert!(matches!(
                workspace
                    .manage_session(
                        2,
                        "ses_policy",
                        set("New goal", Some(("Previous".into(), "active".into())))
                    )
                    .await,
                Err(WorkspaceError::NotSent(_))
            ));
            assert_eq!(client.calls().len(), 1);
            let result = workspace
                .manage_session(2, "ses_policy", set("  New goal  ", None))
                .await;
            if matched {
                result.unwrap();
            } else {
                assert!(matches!(result, Err(WorkspaceError::NotConfirmed(_))));
            }
            assert_eq!(client.calls().len(), 3);
        }
    }

    #[compio::test]
    async fn context_autonomy_apply_requires_fresh_scoped_modes_and_exact_response() {
        use workspace_support::{json_domain, operation, success};
        let previous = ui::AutonomyModes::reported(["manual", "auto", "manual"]).unwrap();
        let modes = ui::AutonomyModes::reported(["auto", "auto", "manual"]).unwrap();
        assert_eq!(
            modes.confirmation(),
            "Change autonomy decisions to auto/auto/manual?"
        );
        assert_eq!(
            ui::AutonomyModes::reported(["auto", "yolo", "manual"]),
            None
        );
        for matched in [true, false] {
            let client = workspace_support::Script::new(move |request| {
                Box::pin(async move {
                    let op = operation(&request);
                    let (expected, permissions, answers) = match op.diagnostic_name.as_str() {
                        "session.autonomy.get" => (
                            json!({"params":{"sessionID":"ses_policy"}}),
                            "manual",
                            "manual",
                        ),
                        "session.autonomy.set" => (
                            json!({"params":{"sessionID":"ses_policy"},"payload":{"permissions":"auto","guardrails":"auto","answers":"manual"}}),
                            "auto",
                            if matched { "manual" } else { "auto" },
                        ),
                        other => panic!("unexpected operation {other}"),
                    };
                    assert_eq!(
                        request.payload,
                        ycoding_protocol::domain_json::encode(
                            &op.request_type,
                            &json_domain(expected),
                            ycoding_protocol::limits::BULK_MESSAGE_BYTES as usize,
                        )
                        .unwrap()
                    );
                    assert!(matches!(request.scope.target.as_ref(),
                        Some(ycoding_protocol::v5::scope::Target::Session(id)) if id == "ses_policy"));
                    Ok(success(
                        request,
                        json!({"data":{
                            "mode":"normal","permissions":permissions,"guardrails":"auto","answers":answers,
                            "effective":{"permissions":"manual","guardrails":"auto","answers":"manual",
                                "inherited":{},"deferred":false,"guardrailsEnabled":true,"execution":"sandboxed"}
                        }}),
                    ))
                })
            });
            let workspace = Workspace::default();
            workspace.connect(2, client.clone()).unwrap();
            let apply = |previous| SessionChange::ApplyAutonomy { previous, modes };
            assert!(
                workspace
                    .manage_session(1, "ses_policy", apply(previous))
                    .await
                    .is_err()
            );
            assert!(client.calls().is_empty());
            assert!(matches!(
                workspace
                    .manage_session(2, "ses_policy", apply(modes))
                    .await,
                Err(WorkspaceError::NotSent(_))
            ));
            assert_eq!(client.calls().len(), 1);
            let result = workspace
                .manage_session(2, "ses_policy", apply(previous))
                .await;
            if matched {
                result.unwrap();
            } else {
                assert!(matches!(result, Err(WorkspaceError::NotConfirmed(_))));
            }
            assert_eq!(client.calls().len(), 3);
        }
    }

    #[compio::test]
    async fn autonomy_defaults_check_the_saved_mode_and_write_one_machine_category() {
        use workspace_support::{json_domain, operation, success};
        let category = ui::AutonomyCategory::Answers;
        assert!(ui::AutonomyCategory::ALL.contains(&category));
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                let op = operation(&request);
                let (answers, input) = match op.diagnostic_name.as_str() {
                    "autonomyDefaults.get" => ("manual", json!({})),
                    "autonomyDefaults.set" => ("auto", json!({"payload":{"answers":"auto"}})),
                    other => panic!("unexpected operation {other}"),
                };
                assert_eq!(request.scope.target, Some(machine()));
                assert_eq!(
                    request.payload,
                    ycoding_protocol::domain_json::encode(
                        &op.request_type,
                        &json_domain(input),
                        ycoding_protocol::limits::BULK_MESSAGE_BYTES as usize
                    )
                    .unwrap()
                );
                Ok(success(
                    request,
                    json!({"data":{"permissions":"auto","guardrails":"manual","answers":answers}}),
                ))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client.clone()).unwrap();
        let change = |previous| SessionChange::SaveAutonomyDefault {
            category,
            mode: ui::Autonomy::Auto,
            previous,
        };
        assert!(
            workspace
                .manage_session(1, "ses_policy", change(ui::Autonomy::Manual))
                .await
                .is_err()
        );
        assert!(client.calls().is_empty());
        assert!(matches!(
            workspace
                .manage_session(2, "ses_policy", change(ui::Autonomy::Auto))
                .await,
            Err(WorkspaceError::NotSent(_))
        ));
        assert_eq!(client.calls().len(), 1);
        workspace
            .manage_session(2, "ses_policy", change(ui::Autonomy::Manual))
            .await
            .unwrap();
        assert_eq!(client.calls().len(), 3);
    }

    #[compio::test]
    async fn captured_origins_page_the_exact_session_and_use_runtime_group_counts() {
        use workspace_support::{operation, request_data, success};
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                assert_eq!(
                    operation(&request).diagnostic_name,
                    "session.capturedChanges.list"
                );
                assert_eq!(
                    request.scope.target,
                    Some(workspace::session_scope("ses_origin"))
                );
                let first =
                    request_data(&request) == workspace_support::json_domain(json!({"payload":{}}));
                let (message, path) = if first {
                    ("msg_first", "first.rs")
                } else {
                    assert_eq!(
                        request_data(&request),
                        workspace_support::json_domain(json!({"payload":{"cursor":"next"}})),
                    );
                    ("msg_second", "second.rs")
                };
                let mut result = json!({"data":[
                    {"placementMessageID":message,"path":path,
                     "status":"modified","additions":4,"deletions":2,"files":[
                      {"path":path,"diff":"","status":"modified","additions":0,"deletions":0,"unavailable":true}
                    ]}
                ]});
                if first {
                    result["cursor"] = json!({"next":"next"});
                }
                Ok(success(request, result))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client.clone()).unwrap();
        let owner = companion::Owner {
            revision: 2,
            generation: 9,
            session: "ses_origin".into(),
        };
        let capture = crate::captured_origin::read(&workspace, owner.clone(), None)
            .await
            .unwrap();
        assert_eq!(capture.owner, owner);
        assert!(!capture.partial);
        assert_eq!(client.calls().len(), 2);
        assert_eq!(capture.groups[0].message, "msg_first");
        assert_eq!(capture.groups[1].message, "msg_second");
        assert_eq!(
            (capture.groups[1].additions, capture.groups[1].deletions),
            (4, 2)
        );
        assert!(capture.groups[1].files[0].patch.is_none());
    }

    #[compio::test]
    async fn context_accounting_scopes_refresh_independently_and_recover_without_crossing_owners() {
        use companion::{Account, Owner, Query, Request};
        use workspace_support::{assert_request_data, operation, success};
        let workspace = Workspace::default();
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let client = workspace_support::Script::new(move |request| {
            let index = attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async move {
                assert_eq!(
                    request.scope.target,
                    Some(workspace::session_scope("ses_root"))
                );
                let fixture: Value = serde_json::from_str(include_str!(
                    "../tests/fixtures/usage-accounting-drilldown.json"
                ))
                .unwrap();
                let data = match operation(&request).diagnostic_name.as_str() {
                    "session.usage" => {
                        let scope = if index == 1 { "subtree" } else { "session" };
                        assert_request_data(
                            &request,
                            json!({"params":{"sessionID":"ses_root"},"query":{"scope":scope}}),
                        );
                        if index == 3 {
                            return Err(crate::client::ClientError::ReadUnavailable(
                                "Usage preparation failed and is retrying.",
                            ));
                        }
                        json!({"scope":if index==1 {"family"} else {scope},"logical":3,"physical":3,"helpers":0,"continued":0,"fallback":0,"tokens":fixture["total"]["tokens"],"cost":if index==5 {1.5} else {1.2},"models":[]})
                    }
                    "session.taskCosts" => {
                        assert_request_data(
                            &request,
                            json!({"params":{"sessionID":"ses_root"},"query":{"sessionIDs":["ses_child"]}}),
                        );
                        if index == 4 {
                            return Err(crate::client::ClientError::ReadUnavailable(
                                "The usage consumer is still catching up with the change log.",
                            ));
                        }
                        json!({"history":"partial","total":fixture["total"],"tasks":[{"sessionID":"ses_child","status":"so-far","history":"partial","attribution":"partial","total":fixture["total"],"main":fixture["main"],"children":fixture["children"],"helpers":fixture["helpers"]}]})
                    }
                    op => panic!("unexpected {op}"),
                };
                Ok(success(request, json!({"data":data})))
            })
        });
        workspace.connect(2, client.clone()).unwrap();
        let owner = Owner {
            session: "ses_root".into(),
            generation: 1,
            revision: 2,
        };
        let mut panel = companion::Snapshot::new(owner.clone());
        panel.cost_children = vec!["ses_child".into()];
        for (index, account) in [
            Account::Session,
            Account::Recursive,
            Account::Children,
            Account::Session,
            Account::Children,
            Account::Session,
            Account::Children,
        ]
        .into_iter()
        .enumerate()
        {
            let request = Request {
                owner: owner.clone(),
                query: Query::Accounting(account),
            };
            let before = panel.accounting.clone();
            panel.finish(
                companion::read(&workspace, &request, &panel, panel.cost_children.clone()).await,
            );
            let metric = &panel.accounting[account as usize];
            assert!(metric.value.is_some());
            assert_eq!(metric.error.is_some(), matches!(index, 3 | 4));
            if index == 3 || index == 4 {
                assert_eq!(metric.value, before[account as usize].value);
            }
            if index == 5 {
                assert_ne!(metric.value, before[0].value);
            }
            if index >= 3 {
                assert_eq!(panel.accounting[1], before[1]);
            }
        }
        assert!(panel.accounting.iter().all(|m| m.error.is_none()));
        assert_eq!(client.calls().len(), 7);
        for (session, expected) in [
            ("ses_root", true),
            ("ses_child", true),
            ("ses_other", false),
        ] {
            assert_eq!(
                accounting_event(
                    Some(&json!({"kind":"INDEX_NOTICE_USAGE_UPDATED","session_id":session})),
                    &panel
                ),
                expected
            );
        }
        assert!(!accounting_event(
            Some(&json!({"type":"session.message.delta"})),
            &panel
        ));
        panel.rebind_owner(Owner {
            session: "ses_new".into(),
            ..owner
        });
        assert!(panel.accounting.iter().all(|m| m.value.is_none()));
        assert!(panel.cost_children.is_empty());
    }

    #[compio::test]
    async fn session_cost_reads_the_sessions_own_usage_summary_under_the_revision() {
        use workspace_support::{operation, request_data, success};
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                assert_eq!(operation(&request).diagnostic_name, "session.usage");
                assert_eq!(
                    request.scope.target,
                    Some(workspace::session_scope("ses_cost"))
                );
                assert_eq!(
                    request_data(&request),
                    workspace_support::json_domain(
                        json!({"params":{"sessionID":"ses_cost"},"query":{"scope":"session"}})
                    )
                );
                let tokens =
                    json!({"input":1,"output":1,"reasoning":0,"cache":{"read":0,"write":0}});
                Ok(success(
                    request,
                    json!({"data":{"logical":2,"physical":2,"helpers":0,"continued":0,"fallback":0,
                    "tokens":tokens,"cost":0.14,"scope":"session","models":[
                        {"model":{"providerID":"openai","id":"a"},"requests":1,"tokens":tokens,"cost":0.14},
                        {"model":{"providerID":"local","id":"b"},"requests":1,"tokens":tokens}
                    ]}}),
                ))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client.clone()).unwrap();
        assert!(
            crate::usage::read_session_spend(&workspace, 1, "ses_cost")
                .await
                .is_err(),
            "a read from an earlier revision is refused before any request"
        );
        assert!(client.calls().is_empty());
        assert_eq!(
            crate::usage::read_session_spend(&workspace, 2, "ses_cost")
                .await
                .unwrap(),
            crate::usage::Spend::Incomplete(0.14)
        );
        assert_eq!(client.calls().len(), 1);
    }

    #[compio::test]
    async fn companion_reads_captured_turns_only_for_the_selected_session_and_connection() {
        use crate::client::ClientError;
        use workspace_support::{operation, request_data, success};
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                assert_eq!(
                    operation(&request).diagnostic_name,
                    "session.capturedInputs"
                );
                let input = request_data(&request);
                assert_eq!(
                    input,
                    workspace_support::json_domain(
                        json!({"params":{"sessionID":"ses_companion"},"query":{"limit":50}})
                    )
                );
                Ok(success(
                    request,
                    json!({"data":{"data":[
                        {"id":"msg_turn","type":"user"},
                        {"id":"msg_response","type":"assistant","content":[{"type":"tool","name":"edit","state":{"structured":{"files":[{"file":"note.txt","patch":"--- a/note.txt\n+++ b/note.txt\n@@ -1 +1 @@\n-before\n+after"}]}}}]}
                    ]}}),
                ))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client.clone()).unwrap();
        let mut view = View {
            selected: Some("ses_companion".into()),
            ..View::default()
        };
        let snapshot = Snapshot::default();
        connection_ready(
            &mut view,
            &snapshot,
            2,
            "test".into(),
            1,
            ui::Mode::Shared,
            None,
        );
        update(&snapshot, |state| {
            state.chat.session = Some(ui::SessionRow {
                id: "ses_companion".into(),
                title: "Companion".into(),
                directory: None,
                parent_id: None,
                origin: None,
                activity: 0,
                archived: false,
                pinned: false,
                ordinary: true,
                status_known: true,
                running: false,
                waiting: false,
            })
        });
        let owner = companion::Owner::current(&lock(&snapshot)).unwrap();
        let request = companion::Request {
            owner: owner.clone(),
            query: companion::Query::Changes,
        };
        let mut jobs = JoinSet::new();
        let stale = companion::Request {
            owner: companion::Owner {
                generation: owner.generation.wrapping_add(1),
                ..owner.clone()
            },
            ..request.clone()
        };
        start_companion(&workspace, &snapshot, &mut view, &mut jobs, stale);
        assert!(jobs.is_empty());
        start_companion(&workspace, &snapshot, &mut view, &mut jobs, request.clone());
        assert!(
            matches!(&lock(&snapshot).companion,Some(data) if data.changes == ui::Read::Loading)
        );
        let Job::Companion(token, completed, output) = jobs.join_next().await.unwrap().unwrap()
        else {
            panic!("expected Companion result");
        };
        finish_companion(&workspace, &snapshot, &mut view, token, completed, output);
        {
            let state = lock(&snapshot);
            let Some(data) = &state.companion else {
                panic!("missing Companion state");
            };
            let ui::Read::Ready(data) = &data.changes else {
                panic!("missing captured changes: {:?}", data.changes);
            };
            assert_eq!(data.turns.len(), 1);
            assert_eq!(data.turns[0].id, "msg_turn");
            assert_eq!(data.turns[0].files[0].path, "note.txt");
            assert_eq!(
                (
                    data.turns[0].files[0].additions,
                    data.turns[0].files[0].deletions
                ),
                (1, 1)
            );
        }
        workspace
            .connect(
                3,
                workspace_support::Script::new(|_| {
                    Box::pin(async { Err(ClientError::Unavailable) })
                }),
            )
            .unwrap();
        finish_companion(
            &workspace,
            &snapshot,
            &mut view,
            token,
            request,
            companion::Output::Changes(Ok(companion::Changes {
                turns: Vec::new(),
                partial: false,
            })),
        );
        assert!(
            matches!(&lock(&snapshot).companion,Some(data) if matches!(&data.changes,ui::Read::Ready(changes) if changes.turns.len() == 1))
        );
        close_companion(&snapshot, &mut view);
        assert!(lock(&snapshot).companion.is_none());
        assert_eq!(client.calls().len(), 1);
    }

    #[test]
    fn ready_revision_keeps_selected_session_for_refresh() {
        let mut view = View {
            selected: Some("ses_example".into()),
            ..View::default()
        };
        let snapshot = Snapshot::default();
        connection_ready(
            &mut view,
            &snapshot,
            2,
            "test".into(),
            1,
            ui::Mode::Shared,
            None,
        );
        assert_eq!(view.selected.as_deref(), Some("ses_example"));
        assert_eq!(lock(&snapshot).connection.revision(), Some(2));
    }

    #[compio::test]
    async fn ready_revision_reloads_selected_session() {
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                if workspace_support::operation(&request).diagnostic_name == "session.get" {
                    Ok(workspace_support::success(
                        request,
                        json!({"data":{"id":"ses_example","projectID":"prj_example","scope":"bound","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},"time":{"created":1,"updated":1},"title":"Reopened","location":{"directory":"/synthetic"}}}),
                    ))
                } else {
                    Err(crate::client::ClientError::Unavailable)
                }
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client).unwrap();
        let snapshot = Snapshot::default();
        let mut view = View {
            selected: Some("ses_example".into()),
            ..View::default()
        };
        connection_ready(
            &mut view,
            &snapshot,
            2,
            "test".into(),
            1,
            ui::Mode::Shared,
            None,
        );
        refresh(
            workspace,
            snapshot.clone(),
            Refresh {
                revision: 2,
                reads: Reads {
                    chat: true,
                    ..Reads::default()
                },
                selected: view.selected.clone(),
                search: String::new(),
                cursor: None,
                page: ui::Page::Chat,
            },
        )
        .await;
        assert_eq!(
            lock(&snapshot)
                .chat
                .session
                .as_ref()
                .map(|session| session.title.as_str()),
            Some("Reopened")
        );
    }

    #[compio::test]
    async fn ready_revision_does_not_display_unavailable_session() {
        let client = workspace_support::Script::new(|_| {
            Box::pin(async { Err(crate::client::ClientError::Unavailable) })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client).unwrap();
        let snapshot = Snapshot::default();
        let mut view = View {
            selected: Some("ses_example".into()),
            ..View::default()
        };
        connection_ready(
            &mut view,
            &snapshot,
            2,
            "test".into(),
            1,
            ui::Mode::Shared,
            None,
        );
        refresh(
            workspace,
            snapshot.clone(),
            Refresh {
                revision: 2,
                reads: Reads {
                    chat: true,
                    ..Reads::default()
                },
                selected: view.selected.clone(),
                search: String::new(),
                cursor: None,
                page: ui::Page::Chat,
            },
        )
        .await;
        assert!(lock(&snapshot).chat.session.is_none());
        assert!(lock(&snapshot).notice.is_some());
    }

    #[compio::test]
    async fn staged_large_paste_sends_full_text_and_shifts_the_original_mentions() {
        let body = "quoted @main\n🧪\nquoted @review";
        let expected = format!("{body} @main @review");
        let outbound = expected.clone();
        let client = workspace_support::Script::new(move |request| {
            let expected = outbound.clone();
            Box::pin(async move {
                use workspace_support::{get, json_domain, operation, request_data, success};
                let name = operation(&request).diagnostic_name.as_str();
                if name == "session.get" {
                    return Ok(success(
                        request,
                        json!({"data":{
                            "id":"ses_example","projectID":"prj_example","scope":"bound","cost":0,
                            "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},
                            "time":{"created":1,"updated":1},"title":"Paste fixture","location":{"directory":"/synthetic"}
                        }}),
                    ));
                }
                assert_eq!(name, "session.prompt");
                let input = request_data(&request);
                let payload = get(&input, "payload");
                assert_eq!(get(payload, "text"), &json_domain(json!(expected)));
                for (key, label) in [("files", "@main"), ("agents", "@review")] {
                    let ycoding_protocol::domain_json::Domain::List(items) = get(payload, key)
                    else {
                        panic!("missing {key}")
                    };
                    assert_eq!(items.len(), 1);
                    let mention = get(&items[0], "mention");
                    let start =
                        crate::slash::utf16_offset(&expected, expected.rfind(label).unwrap());
                    assert_eq!(get(mention, "start"), &json_domain(json!(start)));
                    assert_eq!(
                        get(mention, "end"),
                        &json_domain(json!(start + label.len()))
                    );
                }
                Ok(success(
                    request,
                    json!({"data":{"id":"msg_12345678-1234-4abc-8def-123456789abc","sessionID":"ses_example",
                    "admittedSeq":1,"timeCreated":1,"type":"user","delivery":"steer"}}),
                ))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(1, client.clone()).unwrap();
        let draft = Draft {
            revision: 1,
            session_id: "ses_example".into(),
            message_id: "msg_12345678-1234-4abc-8def-123456789abc".into(),
            target: DraftTarget::Existing,
            text: "[Pasted ~3 lines] @main @review".into(),
            picks: vec![
                crate::slash::MentionPick::File {
                    display: "@main".into(),
                    uri: "file:///tmp/main".into(),
                },
                crate::slash::MentionPick::Agent {
                    display: "@review".into(),
                    name: "review".into(),
                },
            ],
        };
        let mut progress = workspace::DraftProgress::default();
        progress.desktop = Some(workspace::DesktopDraft {
            pastes: [crate::paste::PastedText {
                label: "[Pasted ~3 lines]".into(),
                text: body.into(),
            }]
            .into(),
            ..Default::default()
        });
        assert_eq!(
            workspace
                .send_staged(&draft, None, None, &mut progress)
                .await
                .unwrap()
                .value,
            "ses_example"
        );
        assert_eq!(client.calls().len(), 2);
    }

    fn transcript_snapshot(messages: Value, before: Option<&str>) -> Value {
        let mut data = json!({"sourceEpoch":"epoch", "session":{"id":"ses_example","projectID":"prj_example","scope":"bound","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},"time":{"created":1,"updated":1},"title":"Test","location":{"directory":"/synthetic"}}, "watermark":{"type":"log.synced","aggregateID":"ses_example"}, "messages":messages});
        if let Some(before) = before {
            data["before"] = json!(before);
        }
        json!({"data":data})
    }

    fn conditional_snapshot(
        request: ycoding_protocol::v5::Request,
        ids: &[&str],
        before: Option<&str>,
        watermark: u64,
    ) -> ycoding_protocol::v5::Result {
        use prost::Message as _;
        use ycoding_protocol::{domain_json, transcript::segment_revision, v5};
        let query = v5::SessionSnapshotRequest::decode(request.payload.as_slice())
            .unwrap()
            .query;
        let known = query.transcript.unwrap();
        let mut envelope = transcript_snapshot(json!([]), before);
        envelope["data"]["watermark"]["seq"] = json!(watermark);
        let mut result = workspace_support::success(request, envelope);
        let Some(v5::result::Outcome::Success(payload)) = &mut result.outcome else {
            unreachable!()
        };
        let mut response = v5::SessionSnapshotResult::decode(payload.payload.as_slice()).unwrap();
        let mut page = v5::SnapshotTranscriptPage::default();
        for id in ids {
            let data = domain_json::encode(
                "ycoding.v5.Session_Message_Info",
                &workspace_support::json_domain(json!({
                    "id":id,"type":"user","text":id,"time":{"created":1}
                })),
                1024,
            )
            .unwrap();
            let revision = segment_revision(&data);
            let row = v5::SnapshotMessageRevision {
                message_id: v5::LosslessString {
                    encoding: Some(v5::lossless_string::Encoding::Utf8((*id).to_owned())),
                },
                revision: revision.clone(),
                encoded_bytes: Some(data.len() as u64),
            };
            let references = (!known.rows.contains(&row)).then(|| {
                page.segments.push(v5::SnapshotTranscriptSegment {
                    revision: revision.clone(),
                    data,
                });
                v5::SnapshotTranscriptReferences {
                    items: vec![revision],
                }
            });
            page.rows
                .push(v5::SnapshotTranscriptRow { row, references });
        }
        response.data.transcript = Some(page);
        payload.payload = response.encode_to_vec();
        result
    }

    #[compio::test]
    async fn rolling_conditional_head_recovers_the_original_prompt_without_manual_paging() {
        use workspace_support::{operation, request_data};
        let next = std::sync::atomic::AtomicUsize::new(0);
        let mut client = workspace_support::Script::new(move |request| {
            let index = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async move {
                assert_eq!(operation(&request).diagnostic_name, "session.snapshot");
                let value = ycoding_client::to_json(request_data(&request)).unwrap();
                let value: Value =
                    serde_json::from_str(&ycoding_schema::stringify_json(&value)).unwrap();
                assert_eq!(value["params"]["sessionID"], "ses_example");
                if index == 4 {
                    assert_eq!(value["query"], json!({"limit":12}));
                    let mut response = transcript_snapshot(
                        json!([
                            {"id":"msg_tail","type":"user","text":"tail","time":{"created":3}},
                            {"id":"msg_retry","type":"user","text":"retry","time":{"created":4}}
                        ]),
                        Some("cursor-tail"),
                    );
                    response["data"]["watermark"]["seq"] = json!(3);
                    return Ok(workspace_support::success(request, response));
                }
                assert_eq!(value["query"]["limit"], 100);
                assert_eq!(value["query"]["transcript"]["sourceEpoch"], "epoch");
                let cursor = match index {
                    2 | 5 => Some("cursor-tail"),
                    7 => Some("cursor-retry"),
                    _ => None,
                };
                assert_eq!(value["query"]["before"].as_str(), cursor);
                Ok(match index {
                    0 => conditional_snapshot(
                        request,
                        &["msg_prompt", "msg_previous"],
                        Some("cursor-original"),
                        1,
                    ),
                    1 => conditional_snapshot(request, &["msg_tail"], Some("cursor-tail"), 2),
                    2 => conditional_snapshot(
                        request,
                        &["msg_prompt", "msg_previous"],
                        Some("cursor-original"),
                        2,
                    ),
                    3 => unavailable_snapshot(request),
                    5 => conditional_snapshot(
                        request,
                        &["msg_prompt", "msg_previous"],
                        Some("cursor-original"),
                        3,
                    ),
                    6 => conditional_snapshot(
                        request,
                        &["msg_retry", "msg_after"],
                        Some("cursor-retry"),
                        4,
                    ),
                    7 => conditional_snapshot(
                        request,
                        &["msg_prompt", "msg_tail"],
                        Some("cursor-original"),
                        4,
                    ),
                    _ => panic!("read past the original window"),
                })
            })
        });
        Arc::get_mut(&mut client).unwrap().snapshot_source = Some((
            url::Url::parse("https://example.test").unwrap(),
            "epoch".into(),
        ));
        let workspace = Workspace::default();
        workspace.connect(2, client.clone()).unwrap();
        let snapshot = Snapshot::default();
        let mut view = View {
            selected: Some("ses_example".into()),
            ..View::default()
        };
        connection_ready(
            &mut view,
            &snapshot,
            2,
            "test".into(),
            1,
            ui::Mode::Shared,
            crate::client::Client::snapshot_source(client.as_ref()),
        );
        for (calls, expected) in [
            (1, vec!["msg_prompt", "msg_previous"]),
            (3, vec!["msg_prompt", "msg_previous", "msg_tail"]),
            (
                6,
                vec!["msg_prompt", "msg_previous", "msg_tail", "msg_retry"],
            ),
            (8, vec!["msg_prompt", "msg_tail", "msg_retry", "msg_after"]),
        ] {
            if calls == 6 {
                mark_connection(
                    &snapshot,
                    connection::State::Reconnecting {
                        mode: Mode::Shared,
                        cause: connection::LifecycleError::Stream,
                    },
                );
                workspace.connect(3, client.clone()).unwrap();
                connection_ready(
                    &mut view,
                    &snapshot,
                    3,
                    "test".into(),
                    1,
                    ui::Mode::Shared,
                    crate::client::Client::snapshot_source(client.as_ref()),
                );
            }
            if calls == 8 {
                let mut pending = Reads::default();
                open_session(&mut view, &snapshot, &mut pending, "ses_other".into());
                open_session(&mut view, &snapshot, &mut pending, "ses_example".into());
                assert!(lock(&snapshot).chat.transcript_pages.is_none());
            }
            let revision = workspace.revision().unwrap();
            refresh(
                workspace.clone(),
                snapshot.clone(),
                Refresh {
                    revision,
                    reads: Reads {
                        transcript: true,
                        ..Reads::default()
                    },
                    selected: view.selected.clone(),
                    search: String::new(),
                    cursor: None,
                    page: ui::Page::Chat,
                },
            )
            .await;
            let state = lock(&snapshot);
            let rows = crate::view::visible(&state.chat.transcript, Some(revision)).unwrap();
            assert_eq!(
                rows.iter()
                    .map(|message| message.id.as_str())
                    .collect::<Vec<_>>(),
                expected,
                "rolling a conditional head must keep the original prompt and its resident history"
            );
            assert_eq!(
                state
                    .chat
                    .transcript_pages
                    .as_ref()
                    .unwrap()
                    .page
                    .before
                    .as_deref(),
                Some("cursor-original")
            );
            assert_eq!(client.calls().len(), calls);
        }
    }

    #[test]
    fn unchanged_transcript_rebinds_the_resident_window_without_replacing_rows_or_cursor() {
        use workspace::transcript_paging::Page;
        let origin = url::Url::parse("https://example.test").unwrap();
        let projection = |messages, before, watermark, unchanged| {
            let mut envelope = transcript_snapshot(messages, before);
            envelope["data"]["headToken"] = json!("opaque-token");
            envelope["data"]["watermark"]["seq"] = json!(watermark);
            envelope["data"]["headUnchanged"] = json!(unchanged);
            let mut page = Page::parse(&envelope["data"], "ses_example").unwrap();
            page.origin = Some(origin.clone());
            page
        };
        let current = projection(
            json!([{"id":"msg_new","type":"user","text":"new","time":{"created":2}}]),
            Some("cursor"),
            10,
            false,
        );
        let older = projection(
            json!([{"id":"msg_old","type":"user","text":"old","time":{"created":1}}]),
            Some("older-cursor"),
            10,
            false,
        );
        let transcript = Workspace::project_transcript(current.older(older).unwrap()).unwrap();
        let mut state = ui::State::default();
        state.connection.generation = 2;
        state.chat.selected_session = Some("ses_example".into());
        state.chat.transcript = ui::Read::Ready(ui::AtRevision {
            revision: 1,
            value: transcript
                .messages
                .into_iter()
                .map(ui_transcript_message)
                .collect(),
        });
        state.chat.transcript_pages = Some(ui::TranscriptPages {
            revision: 1,
            generation: 1,
            loading: false,
            error: None,
            prepend: 1,
            page: transcript.page,
        });
        let head = resident_head(&state, "ses_example").unwrap();
        assert_eq!(
            head.page.known_head("ses_example", &origin, "epoch"),
            Some("opaque-token")
        );
        assert_eq!(
            head.page.known_head("ses_example", &origin, "next-epoch"),
            None
        );
        let rows = head.page.messages.as_ptr();
        let mut matched = projection(json!([]), None, 12, true);
        assert!(revalidate_transcript(
            &mut state,
            "ses_example",
            2,
            &matched
        ));
        let head = resident_head(&state, "ses_example").unwrap();
        assert_eq!(head.page.messages.as_ptr(), rows);
        assert_eq!(head.page.before.as_deref(), Some("older-cursor"));
        assert_eq!(head.page.watermark, Some(12));
        assert_eq!(head.generation, 2);
        assert_eq!(head.prepend, 1);
        let ui::Read::Ready(rendered) = &state.chat.transcript else {
            panic!()
        };
        assert_eq!(rendered.revision, 2);
        assert_eq!(
            rendered
                .value
                .iter()
                .map(|row| row.text.as_str())
                .collect::<Vec<_>>(),
            ["old", "new"]
        );
        matched.epoch = "next-epoch".into();
        assert!(!revalidate_transcript(
            &mut state,
            "ses_example",
            3,
            &matched
        ));
        matched.epoch = "epoch".into();
        state.chat.transcript_pages.as_mut().unwrap().page.head = None;
        assert!(!revalidate_transcript(
            &mut state,
            "ses_example",
            3,
            &matched
        ));
        let mut full = projection(
            json!([{"id":"msg_replaced","type":"user","text":"replacement","time":{"created":3}}]),
            Some("fresh-cursor"),
            1,
            false,
        );
        full.epoch = "next-epoch".into();
        let current = &state.chat.transcript_pages.as_ref().unwrap().page;
        let replaced = Page::refresh(Some(current), full).unwrap();
        assert_eq!(replaced.before.as_deref(), Some("fresh-cursor"));
        assert_eq!(replaced.messages.len(), 1);
        assert_eq!(replaced.messages[0]["id"], "msg_replaced");
    }

    #[test]
    fn transcript_paging_rejects_duplicate_and_stale_results_and_allows_retry() {
        let page = workspace::transcript_paging::Page::parse(
            &transcript_snapshot(json!([]), Some("cursor"))["data"],
            "ses_example",
        )
        .unwrap();
        let mut state = ui::State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 1,
            version: "fixture".into(),
            pid: 1,
        };
        state.chat.selected_session = Some("ses_example".into());
        state.chat.transcript = ui::Read::Ready(ui::AtRevision {
            revision: 1,
            value: vec![],
        });
        state.chat.transcript_pages = Some(ui::TranscriptPages {
            revision: 1,
            generation: state.connection.generation,
            page,
            loading: false,
            error: None,
            prepend: 0,
        });
        let generation = claim_transcript_page(&mut state, 1, "ses_example", "cursor").unwrap();
        assert_eq!(
            claim_transcript_page(&mut state, 1, "ses_example", "cursor"),
            None
        );
        settle_transcript_page(
            &mut state,
            1,
            generation + 1,
            "ses_example",
            "cursor",
            Err(INVALID_DATA),
        );
        assert!(state.chat.transcript_pages.as_ref().unwrap().loading);
        settle_transcript_page(
            &mut state,
            1,
            generation,
            "ses_example",
            "old-cursor",
            Err(INVALID_DATA),
        );
        assert!(state.chat.transcript_pages.as_ref().unwrap().loading);
        settle_transcript_page(
            &mut state,
            1,
            generation,
            "ses_example",
            "cursor",
            Err(INVALID_DATA),
        );
        let history = state.chat.transcript_pages.as_ref().unwrap();
        assert!(!history.loading);
        assert!(history.error.is_some());
        assert_eq!(history.page.before.as_deref(), Some("cursor"));
        assert_eq!(
            claim_transcript_page(&mut state, 1, "ses_example", "cursor"),
            Some(generation)
        );
        assert!(
            state
                .chat
                .transcript_pages
                .as_ref()
                .unwrap()
                .error
                .is_none()
        );
        state.chat.selected_session = Some("ses_other".into());
        settle_transcript_page(
            &mut state,
            1,
            generation,
            "ses_example",
            "cursor",
            Err(INVALID_DATA),
        );
        assert!(state.chat.transcript_pages.as_ref().unwrap().loading);
        state.chat.selected_session = Some("ses_example".into());
        let older = workspace::transcript_paging::Page::parse(
            &transcript_snapshot(
                json!([{"id":"msg_old","type":"user","text":"old","time":{"created":1}}]),
                None,
            )["data"],
            "ses_example",
        )
        .unwrap();
        let response = AtRevision {
            revision: 1,
            value: workspace::SessionData {
                session_id: "ses_example".into(),
                data: Workspace::project_transcript(older).unwrap(),
            },
        };
        settle_transcript_page(
            &mut state,
            1,
            generation,
            "ses_example",
            "cursor",
            Ok(response),
        );
        let ui::Read::Ready(transcript) = &state.chat.transcript else {
            panic!("transcript not ready")
        };
        assert_eq!(
            transcript
                .value
                .iter()
                .map(|message| message.text.as_str())
                .collect::<Vec<_>>(),
            ["old"]
        );
        let history = state.chat.transcript_pages.as_ref().unwrap();
        assert!(!history.loading);
        assert!(history.page.before.is_none());
        assert_eq!(history.prepend, 1);
    }

    #[compio::test]
    async fn transcript_paging_ignores_late_response_after_newer_page_completes() {
        let starts = [
            Arc::new(maitake_sync::WaitQueue::new()),
            Arc::new(maitake_sync::WaitQueue::new()),
        ];
        let releases = [
            Arc::new(maitake_sync::WaitQueue::new()),
            Arc::new(maitake_sync::WaitQueue::new()),
        ];
        let sequence = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let client = workspace_support::Script::new({
            let starts = starts.clone();
            let releases = releases.clone();
            move |request| {
                let index = sequence.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let start = starts[index].clone();
                let release = releases[index].clone();
                Box::pin(async move {
                    assert_eq!(
                        workspace_support::operation(&request).diagnostic_name,
                        "session.snapshot"
                    );
                    start.wake();
                    let _ = release.wait().await;
                    let text = if index == 0 { "stale" } else { "current" };
                    Ok(workspace_support::success(
                        request,
                        transcript_snapshot(
                            json!([{"id":format!("msg_{text}"),"type":"user","text":text,"time":{"created":1}}]),
                            None,
                        ),
                    ))
                })
            }
        });
        let workspace = Workspace::default();
        workspace.connect(1, client).unwrap();
        let mut state = ui::State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 1,
            version: "fixture".into(),
            pid: 1,
        };
        state.chat.selected_session = Some("ses_example".into());
        state.chat.transcript = ui::Read::Ready(ui::AtRevision {
            revision: 1,
            value: vec![],
        });
        let page = workspace::transcript_paging::Page::parse(
            &transcript_snapshot(json!([]), Some("first"))["data"],
            "ses_example",
        )
        .unwrap();
        state.chat.transcript_pages = Some(ui::TranscriptPages {
            revision: 1,
            generation: state.connection.generation,
            page,
            loading: false,
            error: None,
            prepend: 0,
        });
        let generation = claim_transcript_page(&mut state, 1, "ses_example", "first").unwrap();
        let first_workspace = workspace.clone();
        let first = crate::runtime::spawn(async move {
            first_workspace
                .transcript_page("ses_example", Some("first"))
                .await
        });
        let _ = starts[0].wait().await;
        let history = state.chat.transcript_pages.as_mut().unwrap();
        history.page.before = Some("second".into());
        history.loading = false;
        assert_eq!(
            claim_transcript_page(&mut state, 1, "ses_example", "second"),
            Some(generation)
        );
        let second_workspace = workspace.clone();
        let second = crate::runtime::spawn(async move {
            second_workspace
                .transcript_page("ses_example", Some("second"))
                .await
        });
        let _ = starts[1].wait().await;
        releases[1].wake();
        settle_transcript_page(
            &mut state,
            1,
            generation,
            "ses_example",
            "second",
            second.await.unwrap(),
        );
        releases[0].wake();
        settle_transcript_page(
            &mut state,
            1,
            generation,
            "ses_example",
            "first",
            first.await.unwrap(),
        );
        let ui::Read::Ready(transcript) = &state.chat.transcript else {
            panic!("transcript not ready")
        };
        assert_eq!(
            transcript
                .value
                .iter()
                .map(|message| message.text.as_str())
                .collect::<Vec<_>>(),
            ["current"]
        );
        assert_eq!(state.chat.transcript_pages.as_ref().unwrap().prepend, 1);
    }

    #[compio::test]
    async fn transcript_header_updates_only_the_current_session_model_catalog() {
        use workspace_support::{assert_request_data, operation, success};
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                assert_eq!(operation(&request).diagnostic_name, "session.snapshot");
                assert_request_data(
                    &request,
                    json!({"params":{"sessionID":"ses_example"},"query":{"limit":100}}),
                );
                let mut response = transcript_snapshot(json!([]), None);
                response["data"]["session"]["model"] =
                    json!({"id":"selected","providerID":"provider","variant":"high"});
                Ok(success(request, response))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client).unwrap();
        for (revision, id, expected) in [
            (1, "ses_example", None),
            (2, "ses_other", None),
            (2, "ses_example", Some("high")),
        ] {
            let snapshot = Snapshot::default();
            let mut view = View {
                selected: Some("ses_example".into()),
                ..View::default()
            };
            connection_ready(
                &mut view,
                &snapshot,
                2,
                "test".into(),
                1,
                ui::Mode::Shared,
                None,
            );
            update(&snapshot, |state| {
                state.models = ui::Read::Ready(ui::AtRevision {
                    revision,
                    value: ui::ModelCatalog {
                        source: ui::ModelSource::Session(id.into()),
                        current: None,
                        default: None,
                        items: vec![],
                        running: false,
                    },
                });
            });
            refresh(
                workspace.clone(),
                snapshot.clone(),
                Refresh {
                    revision: 2,
                    reads: Reads {
                        transcript: true,
                        ..Default::default()
                    },
                    selected: view.selected,
                    search: String::new(),
                    cursor: None,
                    page: ui::Page::Chat,
                },
            )
            .await;
            let state = lock(&snapshot);
            assert!(matches!(state.chat.transcript, ui::Read::Ready(_)));
            let ui::Read::Ready(catalog) = &state.models else {
                panic!("missing catalog")
            };
            assert_eq!(
                catalog
                    .value
                    .current
                    .as_ref()
                    .and_then(|choice| choice.variant.as_deref()),
                expected
            );
        }
    }

    #[compio::test]
    async fn transcript_is_visible_while_pending_inputs_are_still_loading() {
        use workspace_support::{operation, success};
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                let response = transcript_snapshot(
                    json!([{"id":"msg_one","type":"user","text":"ready","time":{"created":1}}]),
                    None,
                );
                let name = operation(&request).diagnostic_name.as_str();
                match name {
                    "session.get" => std::future::pending().await,
                    "session.snapshot" => Ok(success(request, response)),
                    "session.pending.list" => std::future::pending().await,
                    _ => {
                        assert_eq!(
                            operation(&request).mutation,
                            ycoding_protocol::v5::MutationClass::Read as i32,
                            "{name}"
                        );
                        Err(crate::client::ClientError::Unavailable)
                    }
                }
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client).unwrap();
        let snapshot = Snapshot::default();
        let mut view = View {
            selected: Some("ses_example".into()),
            ..View::default()
        };
        connection_ready(
            &mut view,
            &snapshot,
            2,
            "test".into(),
            1,
            ui::Mode::Shared,
            None,
        );
        let mut loading = std::pin::pin!(refresh(
            workspace,
            snapshot.clone(),
            Refresh {
                revision: 2,
                reads: Reads {
                    chat: true,
                    ..Reads::default()
                },
                selected: view.selected.clone(),
                search: String::new(),
                cursor: None,
                page: ui::Page::Chat,
            }
        ));
        assert!(futures_util::poll!(&mut loading).is_pending());
        let state = lock(&snapshot);
        assert!(matches!(state.chat.pending_inputs, ui::Read::Loading));
        assert!(
            matches!(&state.chat.transcript, ui::Read::Ready(rows) if rows.value[0].text == "ready")
        );
        assert_eq!(state.chat.session.as_ref().unwrap().id, "ses_example");
    }

    #[compio::test]
    async fn transcript_does_not_publish_after_switching_to_an_unloaded_session() {
        let gate = Arc::new(maitake_sync::WaitQueue::new());
        let client = workspace_support::Script::new({
            let gate = gate.clone();
            move |request| {
                let gate = gate.clone();
                Box::pin(async move {
                    let response = transcript_snapshot(json!([]), None);
                    match workspace_support::operation(&request)
                        .diagnostic_name
                        .as_str()
                    {
                        "session.snapshot" => {
                            let _ = gate.wait().await;
                            Ok(workspace_support::success(request, response))
                        }
                        _ => Err(crate::client::ClientError::Unavailable),
                    }
                })
            }
        });
        let workspace = Workspace::default();
        workspace.connect(2, client).unwrap();
        let snapshot = Snapshot::default();
        let mut view = View {
            selected: Some("ses_example".into()),
            ..View::default()
        };
        connection_ready(
            &mut view,
            &snapshot,
            2,
            "test".into(),
            1,
            ui::Mode::Shared,
            None,
        );
        let mut loading = std::pin::pin!(refresh(
            workspace,
            snapshot.clone(),
            Refresh {
                revision: 2,
                reads: Reads {
                    chat: true,
                    ..Reads::default()
                },
                selected: view.selected.clone(),
                search: String::new(),
                cursor: None,
                page: ui::Page::Chat,
            }
        ));
        assert!(futures_util::poll!(&mut loading).is_pending());
        update(&snapshot, |state| {
            clear_chat(state);
            state.chat.selected_session = Some("ses_other".into());
        });
        gate.wake();
        loading.await;
        let state = lock(&snapshot);
        assert!(state.chat.session.is_none());
        assert!(state.chat.transcript_pages.is_none());
        assert!(matches!(state.chat.pending_inputs, ui::Read::Unavailable));
    }

    fn unavailable_snapshot(
        request: ycoding_protocol::v5::Request,
    ) -> ycoding_protocol::v5::Result {
        use ycoding_protocol::{domain_json, v5};
        let op = workspace_support::operation(&request);
        let type_name = "ycoding.v5.InvalidRequestError".to_string();
        let payload = domain_json::encode(&type_name, &workspace_support::json_domain(json!({
            "_tag":"InvalidRequestError", "kind":"unavailable", "message":"Session store unavailable"
        })), 1024).unwrap();
        v5::Result {
            request_id: request.request_id,
            operation_id: op.operation_id,
            settlement: op.settlement,
            outcome: Some(v5::result::Outcome::Error(v5::TypedPayload {
                type_name,
                payload,
            })),
        }
    }

    fn removed_session(request: ycoding_protocol::v5::Request) -> ycoding_protocol::v5::Result {
        use ycoding_protocol::{domain_json, v5};
        let op = workspace_support::operation(&request);
        let type_name = "ycoding.v5.SessionNotFoundError".to_string();
        let payload = domain_json::encode(
            &type_name,
            &workspace_support::json_domain(json!({
                "_tag":"SessionNotFoundError", "sessionID":"ses_example", "message":"Session not found"
            })),
            1024,
        )
        .unwrap();
        v5::Result {
            request_id: request.request_id,
            operation_id: op.operation_id,
            settlement: op.settlement,
            outcome: Some(v5::result::Outcome::Error(v5::TypedPayload {
                type_name,
                payload,
            })),
        }
    }

    #[compio::test]
    async fn a_session_removed_elsewhere_is_retired_after_reconnect_and_a_late_read_cannot_reopen_it()
     {
        use workspace_support::{operation, success};
        let removed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let gone = removed.clone();
        let client = workspace_support::Script::new(move |request| {
            let gone = gone.clone();
            Box::pin(async move {
                let response = transcript_snapshot(
                    json!([{"id":"msg_one","type":"user","text":"hello","time":{"created":1}}]),
                    None,
                );
                let removed = gone.load(std::sync::atomic::Ordering::SeqCst);
                match operation(&request).diagnostic_name.as_str() {
                    "session.get" if removed => Ok(removed_session(request)),
                    "session.snapshot" if removed => Ok(removed_session(request)),
                    "session.get" => Ok(success(
                        request,
                        json!({"data":response["data"]["session"]}),
                    )),
                    "session.snapshot" => Ok(success(request, response)),
                    other => panic!("unexpected operation {other}"),
                }
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client).unwrap();
        let snapshot = Snapshot::default();
        let mut view = View {
            selected: Some("ses_example".into()),
            ..View::default()
        };
        connection_ready(
            &mut view,
            &snapshot,
            2,
            "test".into(),
            1,
            ui::Mode::Shared,
            None,
        );
        let read = || Refresh {
            revision: 2,
            reads: Reads {
                transcript: true,
                ..Reads::default()
            },
            selected: view.selected.clone(),
            search: String::new(),
            cursor: None,
            page: ui::Page::Chat,
        };
        assert_eq!(
            refresh(workspace.clone(), snapshot.clone(), read()).await,
            None
        );
        assert!(
            matches!(&lock(&snapshot).chat.transcript, ui::Read::Ready(rows) if rows.value[0].text == "hello")
        );

        removed.store(true, std::sync::atomic::Ordering::SeqCst);
        let affected = refresh(workspace.clone(), snapshot.clone(), read()).await;
        assert_eq!(affected.as_deref(), Some("ses_example"));
        {
            let state = lock(&snapshot);
            assert!(state.chat.selected_session.is_none());
            assert!(matches!(state.chat.transcript, ui::Read::Unavailable));
            assert_eq!(state.page, ui::Page::Sessions);
        }
        assert_eq!(
            refresh(workspace.clone(), snapshot.clone(), read()).await,
            None
        );
        {
            let state = lock(&snapshot);
            assert!(state.chat.selected_session.is_none());
            assert!(!matches!(state.chat.transcript, ui::Read::Ready(_)));
        }

        let late = json!({
            "type": "session.text.delta",
            "data": {"sessionID": "ses_example", "assistantMessageID": "msg_late", "ordinal": 0, "delta": "late"}
        });
        let mut overlay = crate::live_overlay::TranscriptOverlay::default();
        assert!(overlay.observe_event(&late, view.selected.as_deref()));
        assert_eq!(
            retire_removed_selection(&mut view, affected).as_deref(),
            Some("ses_example")
        );
        assert!(view.selected.is_none());
        overlay.clear_session("ses_example");
        assert!(!overlay.observe_event(&late, view.selected.as_deref()));
        assert!(!overlay.has_live_messages("ses_example"));
        assert!(desired_live_sessions(&view, &lock(&snapshot)).is_empty());
        assert_eq!(
            retire_removed_selection(&mut view, Some("ses_example".into())),
            None
        );
    }

    #[test]
    fn only_the_exact_removed_id_retires_the_current_selection() {
        let mut view = View {
            selected: Some("ses_example".into()),
            ..View::default()
        };
        assert_eq!(retire_removed_selection(&mut view, None), None);
        assert_eq!(
            retire_removed_selection(&mut view, Some("ses_other".into())),
            None
        );
        assert_eq!(view.selected.as_deref(), Some("ses_example"));
        assert_eq!(
            retire_removed_selection(&mut view, Some("ses_example".into())).as_deref(),
            Some("ses_example")
        );
        assert!(view.selected.is_none());
    }

    #[compio::test]
    async fn a_transient_unavailable_read_does_not_retire_the_selected_session() {
        let client = workspace_support::Script::new(move |request| {
            Box::pin(async move {
                match workspace_support::operation(&request)
                    .diagnostic_name
                    .as_str()
                {
                    "session.get" | "session.snapshot" => Ok(unavailable_snapshot(request)),
                    other => panic!("unexpected operation {other}"),
                }
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client).unwrap();
        let snapshot = Snapshot::default();
        let mut view = View {
            selected: Some("ses_example".into()),
            ..View::default()
        };
        connection_ready(
            &mut view,
            &snapshot,
            2,
            "test".into(),
            1,
            ui::Mode::Shared,
            None,
        );
        let affected = refresh(
            workspace,
            snapshot.clone(),
            Refresh {
                revision: 2,
                reads: Reads {
                    transcript: true,
                    ..Reads::default()
                },
                selected: view.selected.clone(),
                search: String::new(),
                cursor: None,
                page: ui::Page::Chat,
            },
        )
        .await;
        assert_eq!(affected, None);
        assert_eq!(retire_removed_selection(&mut view, affected), None);
        assert_eq!(view.selected.as_deref(), Some("ses_example"));
    }

    #[compio::test]
    async fn transcript_unavailable_recovers_a_smaller_head_and_preserves_confirmed_rows() {
        use workspace_support::{assert_request_data, operation, success};
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = calls.clone();
        let client = workspace_support::Script::new(move |request| {
            let count = count.clone();
            Box::pin(async move {
                let response = transcript_snapshot(
                    json!([{"id":"msg_one","type":"user","text":"hello","time":{"created":1}}]),
                    Some("previous"),
                );
                match operation(&request).diagnostic_name.as_str() {
                    "session.get" => Ok(success(
                        request,
                        json!({"data":response["data"]["session"]}),
                    )),
                    "session.snapshot" => {
                        let index = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let limit = if matches!(index, 1 | 3) { 12 } else { 100 };
                        assert_request_data(
                            &request,
                            json!({"params":{"sessionID":"ses_example"},"query":{"limit":limit}}),
                        );
                        match index {
                            0 | 2 | 3 => Ok(unavailable_snapshot(request)),
                            1 | 4 => Ok(success(request, response)),
                            _ => panic!("unbounded snapshot recovery"),
                        }
                    }
                    other => panic!("unexpected operation {other}"),
                }
            })
        });
        let workspace = Workspace::default();
        workspace.connect(2, client).unwrap();
        let snapshot = Snapshot::default();
        let mut view = View {
            selected: Some("ses_example".into()),
            ..View::default()
        };
        connection_ready(
            &mut view,
            &snapshot,
            2,
            "test".into(),
            1,
            ui::Mode::Shared,
            None,
        );
        for expected in [2, 4, 5] {
            refresh(
                workspace.clone(),
                snapshot.clone(),
                Refresh {
                    revision: 2,
                    reads: Reads {
                        transcript: true,
                        ..Reads::default()
                    },
                    selected: view.selected.clone(),
                    search: String::new(),
                    cursor: None,
                    page: ui::Page::Chat,
                },
            )
            .await;
            let state = lock(&snapshot);
            assert!(
                matches!(&state.chat.transcript, ui::Read::Ready(rows) if rows.value[0].text == "hello")
            );
            assert_eq!(
                state
                    .chat
                    .transcript_pages
                    .as_ref()
                    .unwrap()
                    .page
                    .before
                    .as_deref(),
                Some("previous")
            );
            assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), expected);
            assert_eq!(
                state.chat.transcript_refresh_error.as_deref(),
                (expected == 4)
                    .then_some("Could not load the conversation: Session store unavailable")
            );
        }
    }

    #[compio::test]
    async fn transcript_reads_a_bounded_session_snapshot() {
        let mut client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                assert_eq!(
                    workspace_support::operation(&request).diagnostic_name,
                    "session.snapshot"
                );
                workspace_support::assert_request_data(
                    &request,
                    json!({"params":{"sessionID":"ses_example"},"query":{"limit":100}}),
                );
                Ok(workspace_support::success(
                    request,
                    transcript_snapshot(json!([]), Some("older")),
                ))
            })
        });
        let origin = url::Url::parse("https://snapshot.invalid").unwrap();
        let peer = Arc::get_mut(&mut client).unwrap();
        peer.snapshot_source = Some((origin.clone(), "epoch".into()));
        peer.conditional = false;
        let workspace = Workspace::default();
        workspace.connect(1, client).unwrap();
        let lease = workspace.lease(Some(1), false).unwrap();
        assert!(lease.client.snapshot_head_source().is_none());
        let (session, page) = workspace
            .transcript_head(&lease, "ses_example", None, None)
            .await
            .unwrap();
        assert_eq!(session.item.id, "ses_example");
        assert_eq!(page.origin.as_ref(), Some(&origin));
        assert!(!page.matches_source("ses_example", Some((&origin, "another-epoch"))));
        assert!(page.messages.is_empty());
        assert_eq!(page.before.as_deref(), Some("older"));
    }

    #[compio::test]
    async fn transcript_older_page_sends_the_resident_cursor_and_keeps_newer_messages() {
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let sequence = calls.clone();
        let client = workspace_support::Script::new(move |request| {
            let step = sequence.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async move {
                assert_eq!(
                    workspace_support::operation(&request).diagnostic_name,
                    "session.snapshot"
                );
                if step > 0 {
                    let payload = workspace_support::request_data(&request);
                    let payload = ycoding_client::to_json(payload).unwrap();
                    let actual: Value =
                        serde_json::from_str(&ycoding_schema::stringify_json(&payload)).unwrap();
                    assert_eq!(
                        actual,
                        json!({"params":{"sessionID":"ses_example"},"query":{"limit":if step == 1 {100} else {12},"before":"cursor-1"}})
                    );
                    if step == 1 {
                        return Ok(unavailable_snapshot(request));
                    }
                }
                let messages = if step == 0 {
                    json!([{"id":"msg_new","type":"user","text":"new","time":{"created":2}}])
                } else {
                    json!([{"id":"msg_old","type":"user","text":"old","time":{"created":1}}, {"id":"msg_new","type":"user","text":"stale","time":{"created":2}}])
                };
                Ok(workspace_support::success(
                    request,
                    transcript_snapshot(messages, (step == 0).then_some("cursor-1")),
                ))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(1, client).unwrap();
        let current = workspace
            .transcript("ses_example")
            .await
            .unwrap()
            .value
            .data
            .page;
        let earlier = workspace
            .transcript_page("ses_example", current.before.as_deref())
            .await
            .unwrap()
            .value
            .data
            .page;
        let combined = Workspace::project_transcript(current.older(earlier).unwrap()).unwrap();
        assert_eq!(
            combined
                .messages
                .iter()
                .map(|message| message.text.as_str())
                .collect::<Vec<_>>(),
            ["old", "new"]
        );
        assert!(combined.page.before.is_none());
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[compio::test]
    async fn transcript_find_pages_until_an_older_match_and_rejects_a_switched_owner() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let sequence = calls.clone();
        let client = workspace_support::Script::new(move |request| {
            let step = sequence.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async move {
                assert_eq!(
                    workspace_support::operation(&request).diagnostic_name,
                    "session.snapshot"
                );
                let data =
                    ycoding_client::to_json(workspace_support::request_data(&request)).unwrap();
                let data: Value =
                    serde_json::from_str(&ycoding_schema::stringify_json(&data)).unwrap();
                assert_eq!(data["params"]["sessionID"], "ses_example");
                let (cursor, next, message, text) = [
                    (None, Some("first"), "msg_head", "recent"),
                    (Some("first"), Some("second"), "msg_middle", "middle"),
                    (Some("second"), None, "msg_match", "hidden needle"),
                ][step];
                assert_eq!(data["query"]["before"].as_str(), cursor);
                Ok(workspace_support::success(
                    request,
                    transcript_snapshot(
                        json!([{"id":message,"type":"user","text":text,"time":{"created":3-step}}]),
                        next,
                    ),
                ))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(1, client).unwrap();
        let head = workspace
            .transcript("ses_example")
            .await
            .unwrap()
            .value
            .data
            .page;
        let connection = ui::Connection {
            phase: ui::ConnectionPhase::Ready {
                revision: 1,
                version: "fixture".into(),
                pid: 1,
            },
            ..Default::default()
        };
        let mut state = ui::State {
            page: ui::Page::Chat,
            chat: ui::Chat {
                selected_session: Some("ses_example".into()),
                transcript: ui::Read::Ready(ui::AtRevision {
                    revision: 1,
                    value: vec![],
                }),
                transcript_pages: Some(ui::TranscriptPages {
                    revision: 1,
                    generation: connection.generation,
                    page: head,
                    loading: false,
                    error: None,
                    prepend: 0,
                }),
                ..Default::default()
            },
            connection,
            ..Default::default()
        };
        assert_eq!(ui::find_transcript_page(&state, ""), None);
        for expected in ["first", "second"] {
            let Some(Intent::MoreTranscript {
                revision,
                session_id,
                cursor,
            }) = ui::find_transcript_page(&state, "needle")
            else {
                panic!("missing find page for {expected}");
            };
            assert_eq!(cursor, expected);
            let generation =
                claim_transcript_page(&mut state, revision, &session_id, &cursor).unwrap();
            assert_eq!(ui::find_transcript_page(&state, "needle"), None);
            let result = workspace.transcript_page(&session_id, Some(&cursor)).await;
            if expected == "second" {
                let mut switched = state.clone();
                switched.chat.selected_session = Some("ses_other".into());
                let page = result.as_ref().unwrap().value.data.page.clone();
                let late = workspace::AtRevision {
                    revision,
                    value: workspace::SessionData {
                        session_id: session_id.clone(),
                        data: Workspace::project_transcript(page).unwrap(),
                    },
                };
                settle_transcript_page(
                    &mut switched,
                    revision,
                    generation,
                    &session_id,
                    &cursor,
                    Ok(late),
                );
                assert_eq!(switched.chat.transcript, state.chat.transcript);
                assert_eq!(ui::find_transcript_page(&switched, "needle"), None);
            }
            settle_transcript_page(
                &mut state,
                revision,
                generation,
                &session_id,
                &cursor,
                result,
            );
        }
        let mut found = crate::view::displayable(&state.chat.transcript, &state.connection)
            .unwrap()
            .clone();
        crate::view::filter_transcript(&mut found, "needle");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].text, "hidden needle");
        assert_eq!(ui::find_transcript_page(&state, "needle"), None);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[compio::test]
    async fn transcript_keeps_reasoning_and_tool_only_messages() {
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                assert_eq!(
                    workspace_support::operation(&request).diagnostic_name,
                    "session.snapshot"
                );
                Ok(workspace_support::success(
                    request,
                    transcript_snapshot(
                        json!([{"id":"msg_reasoning","type":"assistant","agent":"build","model":{"id":"model","providerID":"provider"},"content":[{"type":"reasoning","text":"Thought"},{"type":"tool","id":"call_1","name":"read","state":{"status":"completed","input":{},"content":[{"type":"text","text":"result"}],"structured":{}},"time":{"created":1}}],"cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},"time":{"created":1}}]),
                        None,
                    ),
                ))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(1, client).unwrap();
        let messages = workspace.transcript("ses_example").await.unwrap();
        assert_eq!(messages.value.data.messages.len(), 1);
        let message = &messages.value.data.messages[0];
        let rendered = ui::Message {
            id: message.id.clone(),
            created: message.created,
            streaming: message.streaming,
            author: message.author.clone(),
            text: message.text.clone(),
            from_user: message.from_user,
            delivery: ui::DeliveryStatus::Sent,
            parts: message.parts.clone(),
            rating: None,
        };
        let hidden = crate::view::transcript_body(&rendered, false);
        assert!(!hidden.contains("Thought"));
        assert!(hidden.contains("read (completed)"));
        assert!(hidden.contains("result"));
        assert!(crate::view::transcript_body(&rendered, true).contains("Thought"));
    }

    #[compio::test]
    async fn reasoning_disclosure_uses_the_first_and_last_visible_part_times() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/reasoning-duration-journey.json"
        ))
        .unwrap();
        let client = workspace_support::Script::new(move |request| {
            let content = fixture.clone();
            Box::pin(async move {
                assert_eq!(
                    workspace_support::operation(&request).diagnostic_name,
                    "session.snapshot"
                );
                Ok(workspace_support::success(
                    request,
                    transcript_snapshot(
                        json!([{
                            "id":"msg_reasoning", "type":"assistant", "agent":"build",
                            "model":{"id":"model","providerID":"provider"}, "time":{"created":1},
                            "content":content
                        }]),
                        None,
                    ),
                ))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(1, client).unwrap();
        let response = workspace.transcript("ses_example").await.unwrap();
        let message = &response.value.data.messages[0];
        let rendered = ui::Message {
            id: message.id.clone(),
            created: message.created,
            streaming: message.streaming,
            author: message.author.clone(),
            text: message.text.clone(),
            from_user: message.from_user,
            delivery: ui::DeliveryStatus::Sent,
            parts: message.parts.clone(),
            rating: None,
        };
        let groups = crate::view::transcript_blocks(&rendered, Default::default());
        let reasoning = groups
            .iter()
            .filter_map(|group| match group {
                crate::view::TranscriptBlock::Reasoning {
                    index,
                    text,
                    seconds,
                } => Some((*index, text.as_str(), *seconds)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            reasoning,
            [
                (0, "First thought\n\nLater thought", Some(3)),
                (5, "Unfinished thought", None),
                (7, "Clock skew", Some(0)),
                (9, "Unreported timing", None),
            ]
        );
    }

    #[compio::test]
    async fn transcript_shows_user_attachment_metadata() {
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                Ok(workspace_support::success(
                    request,
                    transcript_snapshot(
                        json!([{"id":"msg_user","type":"user","text":"See file","files":[{"mime":"text/plain","name":"note.txt","content":{"type":"managed","digest":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","bytes":2,"path":"attachments/sha256/aa/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}}],"time":{"created":1}}]),
                        None,
                    ),
                ))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(1, client).unwrap();
        let messages = workspace.transcript("ses_example").await.unwrap();
        let message = &messages.value.data.messages[0];
        assert!(
            matches!(&message.parts[1], ui::MessagePart::Attachment { digest, bytes: 2, .. } if digest == &"a".repeat(64))
        );
        let rendered = ui::Message {
            id: message.id.clone(),
            created: message.created,
            streaming: message.streaming,
            author: message.author.clone(),
            text: message.text.clone(),
            from_user: message.from_user,
            delivery: ui::DeliveryStatus::Sent,
            parts: message.parts.clone(),
            rating: None,
        };
        let body = crate::view::transcript_body(&rendered, false);
        assert!(body.contains("See file"));
        assert!(body.contains("note.txt (text/plain)"));
        assert!(!body.contains("attachments/sha256"));
    }

    #[test]
    fn reading_room_structured_outcomes_survive_snapshot_projection() {
        for (name, result, status, summary) in [
            ("shell", json!({"exit":1}), "failed", "exit 1"),
            ("shell", json!({"exit":1.0}), "failed", "exit 1"),
            ("bash", json!({"exit":-1.0}), "failed", "exit -1"),
            (
                "shell",
                json!({"timeout":true,"exit":0.0}),
                "failed",
                "Timed out",
            ),
            (
                "shell",
                json!({"memoryLimit":true}),
                "failed",
                "Memory limit",
            ),
            ("shell", json!({"exit":0.0}), "completed", "exit 0"),
            ("bash", json!({"exit":0}), "completed", "exit 0"),
        ] {
            let envelope = transcript_snapshot(
                json!([{
                    "id":"msg_check","type":"assistant","agent":"build","time":{"created":100,"completed":400},
                    "content":[{"type":"tool","id":"check","name":name,"state":{"status":"completed","input":{"command":"cargo test"},"structured":result}}]
                }]),
                None,
            );
            let page = workspace::transcript_paging::Page::parse(&envelope["data"], "ses_example")
                .unwrap();
            let messages = Workspace::project_transcript(page)
                .unwrap()
                .messages
                .into_iter()
                .map(ui_transcript_message)
                .collect::<Vec<_>>();
            let units = crate::atelier::units(&messages, false);
            let check = &units[0].shells[0];
            assert_eq!(check.status, status, "{result}");
            assert_eq!(check.summary.as_deref(), Some(summary));
            assert_eq!(
                units[0].status == crate::atelier::Status::Failed,
                status == "failed"
            );
        }
    }

    #[test]
    fn project_transcript_keeps_latest_visible_compaction_without_creating_a_unit() {
        let envelope = transcript_snapshot(
            json!([
                {
                    "id": "msg_cmp_old",
                    "type": "compaction",
                    "status": "completed",
                    "jobID": "cmp_7",
                    "time": { "created": 100 },
                    "metrics": { "excludedMessages": 10, "inputTokens": 20000, "retainedTokens": 5000 }
                },
                {
                    "id": "msg_cmp_new",
                    "type": "compaction",
                    "status": "completed",
                    "jobID": "cmp_8",
                    "trigger": "auto",
                    "time": { "created": 1900 },
                    "metrics": { "excludedMessages": 176, "inputTokens": 806000, "retainedTokens": 85000 }
                },
                {
                    "id": "msg_step",
                    "type": "assistant",
                    "agent": "GSD",
                    "time": { "created": 2000, "completed": 2100 },
                    "content": [{ "type": "tool", "id": "call_1", "name": "shell", "state": { "status": "completed", "input": { "command": "git status" } } }]
                }
            ]),
            None,
        );
        let page =
            workspace::transcript_paging::Page::parse(&envelope["data"], "ses_example").unwrap();
        let messages: Vec<_> = Workspace::project_transcript(page)
            .unwrap()
            .messages
            .into_iter()
            .map(ui_transcript_message)
            .collect();
        assert_eq!(messages.len(), 2);
        let compaction = messages[0].compaction().expect("latest compaction kept");
        assert_eq!(messages[0].id, "msg_cmp_new");
        assert_eq!(compaction.status, "completed");
        assert_eq!(
            compaction.metrics,
            Some(ui::CompactionMetrics {
                excluded_messages: 176,
                input_tokens: 806_000,
                retained_tokens: 85_000,
            })
        );
        let units = crate::atelier::units(&messages, false);
        assert_eq!(units.len(), 1);
        assert_eq!(units[0].id, "msg_step");
        assert_eq!(units[0].steps, 1);
    }

    fn recorded_timeline(
        replies: serde_json::Value,
    ) -> (crate::atelier::Unit, crate::timeline::Timeline) {
        use crate::{atelier, captured_origin, timeline};
        let mut messages = vec![
            json!({"id":"prompt","type":"user","time":{"created":5000},"text":"Keep the selection"}),
        ];
        messages.extend_from_slice(replies.as_array().unwrap());
        let envelope = transcript_snapshot(json!(messages), None);
        let page =
            workspace::transcript_paging::Page::parse(&envelope["data"], "ses_example").unwrap();
        let messages = Workspace::project_transcript(page)
            .unwrap()
            .messages
            .into_iter()
            .map(ui_transcript_message)
            .collect::<Vec<_>>();
        let units = atelier::units(&messages, false);
        let origins = captured_origin::CapturedOrigins {
            owner: crate::companion::Owner {
                session: "ses_example".into(),
                revision: 1,
                generation: 1,
            },
            groups: vec![captured_origin::Group {
                message: "msg_candidate".into(),
                path: "src/selection.ts".into(),
                status: "modified".into(),
                additions: 1,
                deletions: 1,
                files: vec![],
            }],
            partial: false,
        };
        let canvas = atelier::canvas(&atelier::Input {
            session: Some("ses_example"),
            units: &units,
            children: &[],
            origins: Some(&origins),
            gates: vec![],
            older_history: false,
            picked: None,
            live: None,
        });
        let line = timeline::timeline(&canvas);
        (canvas.unit.unwrap(), line)
    }

    #[test]
    fn timeline_keeps_recorded_parts_then_their_own_change_before_the_next_step() {
        use crate::timeline::{Event, State};
        let (unit, line) = recorded_timeline(json!([
            {"id":"msg_candidate","type":"assistant","agent":"YCoding","time":{"created":6000,"completed":8000},"content":[
                {"id":"call_edit","type":"tool","name":"edit","state":{"status":"completed","input":{"path":"src/selection.ts"}}},
                {"id":"call_after","type":"tool","name":"shell","time":{"created":6500,"completed":7500},"state":{"status":"completed","input":{"command":"bun test selection.test.ts"},"structured":{"exit":1}}},
                {"type":"text","text":"The selection moved after sorting."}]},
            {"id":"followup","type":"assistant","agent":"YCoding","time":{"created":8100,"completed":9000},"content":[
                {"type":"text","text":"Checking again."},
                {"id":"call_read","type":"tool","name":"read","time":{"created":8500},"state":{"status":"completed","input":{}}}]}
        ]));
        assert_eq!(
            line.rows
                .iter()
                .map(|r| (r.event, r.state))
                .collect::<Vec<_>>(),
            [
                (Event::Prompt, None),
                (Event::Tool, Some(State::Done)),
                (Event::Tool, Some(State::Failed)),
                (Event::Reply, Some(State::Done)),
                (Event::Artifact, Some(State::Done)),
                (Event::Reply, Some(State::Done)),
                (Event::Tool, Some(State::Done))
            ]
        );
        assert_eq!(line.rows[1].title, "Edit file");
        assert!(line.rows[1].key.contains("call_edit") && line.rows[1].shell_part.is_none());
        assert_eq!(line.rows[1].offset, None);
        assert_eq!(line.rows[2].shell_part.as_deref(), Some("call_after"));
        assert_eq!(line.rows[2].summary.as_deref(), Some("exit 1 · 1.0s"));
        assert_eq!(line.rows[3].title, "The selection moved after sorting.");
        assert_eq!(line.rows[3].offset, Some(3000));
        assert_eq!(line.rows[4].title, "src/selection.ts");
        assert_eq!(line.rows[4].offset, Some(3000));
        assert_ne!(line.rows[3].key, line.rows[5].key);
        assert_eq!(line.rows[5].title, "Checking again.");
        assert_eq!(unit.tools, 3);
    }

    #[test]
    fn assistant_status_is_independent_of_tool_failure_and_of_error_like_prose() {
        use crate::{
            atelier::Status,
            timeline::{Event, State},
        };
        let (unit, line) = recorded_timeline(json!([
            {"id":"answer","type":"assistant","agent":"YCoding","time":{"created":6000,"completed":8000},"content":[
                {"id":"call_after","type":"tool","name":"shell","state":{"status":"completed","input":{"command":"bun test selection.test.ts"},"structured":{"exit":1}}},
                {"type":"text","text":"Error: one test failed."}]}
        ]));
        assert_eq!(unit.shells[0].status, "failed");
        assert_eq!(line.rows[1].state, Some(State::Failed));
        assert_eq!(line.rows[2].event, Event::Reply);
        assert_eq!(line.rows[2].state, Some(State::Done));
        assert_eq!(unit.status, Status::Done);
    }

    #[test]
    fn assistant_error_fails_even_without_a_failed_tool() {
        use crate::{
            atelier::Status,
            timeline::{Event, State},
        };
        for content in [json!([]), json!([{"type":"text","text":"Partial answer"}])] {
            let (unit, line) = recorded_timeline(json!([
                {"id":"answer","type":"assistant","agent":"YCoding","time":{"created":6000,"completed":8000},"error":{"message":"Interrupted response"},"content":content}
            ]));
            let reply = line.rows.last().unwrap();
            assert_eq!(reply.event, Event::Reply);
            assert_eq!(reply.state, Some(State::Failed));
            assert_eq!(unit.status, Status::Failed);
            assert_eq!(unit.tools, 0);
        }
    }

    #[test]
    fn timeline_shells_from_a_snapshot_have_safe_distinct_activity_and_outcomes() {
        use crate::{atelier, timeline};
        let envelope = transcript_snapshot(
            json!([{
                "id":"msg_tools", "type":"assistant", "agent":"build", "time":{"created":100,"completed":4000},
                "content":[
                    {"type":"tool","id":"one","name":"shell","time":{"created":110,"ran":200,"completed":1450},
                        "state":{"status":"completed","input":{"command":"cargo test --locked private_argument", "env":{"KEY":"private_value"}},"structured":{"exit":0}}},
                    {"type":"tool","id":"two","name":"shell","time":{"created":1500},
                        "state":{"status":"completed","input":{"command":"git diff -- private_path"},"structured":{"exit":1}}},
                    {"type":"tool","id":"three","name":"shell","time":{"created":2000},
                        "state":{"status":"running","input":{}}}
                ]
            }]),
            None,
        );
        let page =
            workspace::transcript_paging::Page::parse(&envelope["data"], "ses_example").unwrap();
        let messages: Vec<_> = Workspace::project_transcript(page)
            .unwrap()
            .messages
            .into_iter()
            .map(ui_transcript_message)
            .collect();
        assert!(!format!("{messages:?}").contains("private_"));
        let units = atelier::units(&messages, true);
        let canvas = atelier::canvas(&atelier::Input {
            session: Some("ses_example"),
            units: &units,
            children: &[],
            origins: None,
            gates: Vec::new(),
            older_history: false,
            picked: None,
            live: None,
        });
        let line = timeline::timeline(&canvas);
        let tools: Vec<_> = line
            .rows
            .iter()
            .filter(|row| row.event == timeline::Event::Tool)
            .collect();
        assert_eq!(tools.len(), 3);
        assert_eq!(tools[0].title, "Run tests");
        assert_eq!(tools[0].summary.as_deref(), Some("exit 0 · 1.2s"));
        assert_eq!(tools[1].title, "Compare changes");
        assert_eq!(tools[1].summary.as_deref(), Some("exit 1"));
        assert_eq!(tools[1].state, Some(timeline::State::Failed));
        assert_eq!(tools[2].title, "Command 03");
        assert_eq!(tools[2].state, Some(timeline::State::Running));
        assert!(tools[2].summary.is_none());
    }

    #[test]
    fn transcript_rendering_bounds_and_redacts_content() {
        let message = ui::Message {
            id: "msg_example".into(),
            created: 1,
            streaming: false,
            author: "Agent".into(),
            text: String::new(),
            from_user: false,
            delivery: ui::DeliveryStatus::Sent,
            parts: vec![ui::MessagePart::Text(format!(
                "password=synthetic {}",
                "x".repeat(20_000)
            ))],
            rating: None,
        };
        let body = crate::view::transcript_body(&message, true);
        assert!(!body.contains("synthetic"));
        assert!(body.chars().count() <= 16_384);
    }

    #[compio::test]
    async fn transcript_labels_msg_goal_restart_and_omits_settled_question_provenance() {
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                assert_eq!(
                    workspace_support::operation(&request).diagnostic_name,
                    "session.snapshot"
                );
                Ok(workspace_support::success(
                    request,
                    transcript_snapshot(
                        json!([
                            {
                                "id":"msg_goal_0123456789abcdef01234567",
                                "type":"synthetic",
                                "text":"Inspect interrupted tools and continue.",
                                "description":"Goal · restart",
                                "metadata":{"autonomy":{"goal":true,"iteration":2,"restart":true}},
                                "time":{"created":10}
                            },
                            {
                                "id":"msg_asst_1",
                                "type":"assistant",
                                "agent":"build",
                                "model":{"providerID":"openai","id":"gpt-5.6"},
                                "cost":0,
                                "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},
                                "time":{"created":20,"completed":25},
                                "content":[{
                                    "type":"tool",
                                    "id":"call_q1",
                                    "name":"question",
                                    "time":{"created":20},
                                    "state":{
                                        "status":"completed",
                                        "input":{"questions":[{"question":"Deploy now?","options":[{"label":"Yes"}]}]},
                                        "content":[{"type":"text","text":"Questions answered: Deploy now? -> Yes"}],
                                        "structured":{
                                            "automatic":true,
                                            "via":"auto-answer",
                                            "source":{"type":"coordinator","via":"goal"},
                                            "dots":{"threadID":"dot_1"}
                                        }
                                    }
                                }]
                            }
                        ]),
                        None,
                    ),
                ))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(1, client).unwrap();
        let transcript = workspace
            .transcript("ses_example")
            .await
            .unwrap()
            .value
            .data;
        assert_eq!(transcript.messages.len(), 2);
        assert_eq!(
            transcript.messages[0].id,
            "msg_goal_0123456789abcdef01234567"
        );
        assert_eq!(transcript.messages[0].author, "Goal · restart");
        assert!(!transcript.messages[0].from_user);
        assert_eq!(
            transcript.messages[0].text,
            "Inspect interrupted tools and continue."
        );
        let ui::MessagePart::Tool { content, .. } = &transcript.messages[1].parts[0] else {
            panic!("expected settled question tool part");
        };
        let joined = content.join("\n");
        assert!(joined.contains("Deploy now? -> Yes"));
        for forbidden in [
            "automatically answered",
            "answered by client",
            "answered by coordinator",
            "auto-answer",
            "via",
            "dot_1",
        ] {
            assert!(
                !joined.to_lowercase().contains(forbidden),
                "unexpected provenance {forbidden:?} in {joined:?}"
            );
        }
    }

    #[compio::test]
    async fn transcript_maps_adaptive_goal_intervention_author() {
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                assert_eq!(
                    workspace_support::operation(&request).diagnostic_name,
                    "session.snapshot"
                );
                Ok(workspace_support::success(
                    request,
                    transcript_snapshot(
                        json!([
                            {
                                "id":"msg_goal_change_strategy",
                                "type":"synthetic",
                                "text":"Switch to a narrower search.",
                                "description":"Goal · Change strategy",
                                "metadata":{"autonomy":{"goal":true,"iteration":2,"intervention":"change_strategy"}},
                                "time":{"created":10}
                            }
                        ]),
                        None,
                    ),
                ))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(1, client).unwrap();
        let transcript = workspace
            .transcript("ses_example")
            .await
            .unwrap()
            .value
            .data;
        assert_eq!(transcript.messages.len(), 1);
        assert_eq!(transcript.messages[0].id, "msg_goal_change_strategy");
        assert_eq!(transcript.messages[0].author, "Goal · Change strategy");
        assert!(!transcript.messages[0].from_user);
        assert_eq!(transcript.messages[0].text, "Switch to a narrower search.");
    }

    #[compio::test]
    async fn live_control_facts_follow_their_prompt_as_read_only_lines() {
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                Ok(workspace_support::success(
                    request,
                    transcript_snapshot(
                        json!([
                            {"id":"msg_prompt","type":"user","text":"Find the build settings","time":{"created":10}},
                            {
                                "id":"msg_fact_verified",
                                "type":"synthetic",
                                "text":"ignored wire line",
                                "description":"Live control",
                                "metadata":{"liveControl":{"kind":"outcome","outcome":"verified","summary":"Parallel jobs is 8","generation":"g","intent":2,"time":12,"control":"attended"}},
                                "time":{"created":12}
                            },
                            {
                                "id":"msg_other_synthetic",
                                "type":"synthetic",
                                "text":"internal",
                                "metadata":{"unrelated":true},
                                "time":{"created":13}
                            }
                        ]),
                        None,
                    ),
                ))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(1, client).unwrap();
        let transcript = workspace
            .transcript("ses_example")
            .await
            .unwrap()
            .value
            .data;
        let ids = transcript
            .messages
            .iter()
            .map(|message| message.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(ids, ["msg_prompt", "msg_fact_verified"]);
        let fact = &transcript.messages[1];
        assert_eq!(fact.author, "Live control · Verified");
        assert_eq!(fact.text, "Parallel jobs is 8");
        assert!(!fact.from_user);
    }

    #[test]
    fn task_index_does_not_reload_an_unrelated_selected_conversation() {
        let task = json!({
            "kind": "INDEX_NOTICE_TASK",
            "session_id": "ses_child",
            "parent_id": "ses_parent",
            "root_session_id": "ses_root",
            "event_type": "session.task.updated.1",
            "detail": "lost",
            "task_completed": true
        });
        let other = invalidation(Some(&task), Some("ses_other"));
        assert!(other.rail);
        assert!(!other.chat);
        assert!(!other.transcript);
        assert!(!other.transcript_history);
        for id in ["ses_child", "ses_parent", "ses_root"] {
            assert!(invalidation(Some(&task), Some(id)).chat);
        }
    }

    #[test]
    fn family_refresh_handles_unscoped_shell_notices_without_loading_history() {
        let mut notice = json!({"kind":"INDEX_NOTICE_SHELL_CHANGED","request_id":"sh_fixture"});
        let reads = invalidation(Some(&notice), Some("ses_root"));
        assert!(reads.page);
        assert!(!reads.transcript_history && !reads.transcript);
        assert!(!invalidation(Some(&notice), None).page);
        notice["session_id"] = json!("ses_other");
        assert!(!invalidation(Some(&notice), Some("ses_root")).page);
    }

    #[test]
    fn task_progress_refreshes_the_team_without_reading_conversation_history() {
        let task = json!({
            "kind": "INDEX_NOTICE_TASK",
            "session_id": "ses_child",
            "parent_id": "ses_parent",
            "root_session_id": "ses_root",
            "detail": "progressed",
            "task_completed": false
        });
        let reads = invalidation(Some(&task), Some("ses_root"));
        assert!(reads.page);
        assert!(!reads.chat);
        assert!(!reads.transcript_history);
        let unrelated = invalidation(Some(&task), Some("ses_other"));
        assert!(!unrelated.page);
        assert!(!unrelated.chat);
    }

    #[test]
    fn live_family_request_events_invalidate_chat_and_project_immediately() {
        let asked = json!({
            "type": "guardrail.asked",
            "data": {
                "id": "grq_live",
                "rootSessionID": "ses_root",
                "sessionID": "ses_child",
                "action": "shell",
                "resources": ["git reset --hard"],
                "ruleIDs": ["destructive-git"],
                "reason": "Destructive git operation",
                "created": 42
            }
        });
        assert!(invalidation(Some(&asked), Some("ses_root")).chat);
        let Some(crate::pending::LiveRequestEvent::Upsert(item)) =
            crate::pending::from_live_event(&asked, "ses_root")
        else {
            panic!("expected live guardrail upsert");
        };
        assert_eq!(item.id, "grq_live");
        assert_eq!(item.owner_session_id, "ses_child");
        assert_eq!(item.created, Some(42));
        let settled = json!({
            "type": "guardrail.replied",
            "data": {
                "requestID": "grq_live",
                "sessionID": "ses_child",
                "rootSessionID": "ses_root"
            }
        });
        assert!(matches!(
            crate::pending::from_live_event(&settled, "ses_root"),
            Some(crate::pending::LiveRequestEvent::Remove { ref id, .. }) if id == "grq_live"
        ));
    }

    #[compio::test]
    async fn workspaces_page_shows_registered_repositories() {
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                assert_eq!(
                    workspace_support::operation(&request).diagnostic_name,
                    "project.inventory"
                );
                Ok(workspace_support::success(
                    request,
                    json!({"data":{"data":[{"projectID":"prj_example","projectWorktree":"/synthetic","directory":"/synthetic","projectName":"Example","sessions":2,"timeActive":0,"available":true}],"cursor":{}}}),
                ))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(1, client.clone()).unwrap();
        let page = workspace_rows(&workspace, ui::Page::Workspaces, None)
            .await
            .unwrap();
        assert_eq!(page.value.rows.len(), 1);
        assert_eq!(page.value.rows[0].title, "Example");
        let ui::DisplayValue::Fields(fields) = &page.value.rows[0].details else {
            panic!("expected workspace details");
        };
        assert_eq!(
            fields["directory"],
            ui::DisplayValue::Text("/synthetic".into())
        );
        assert_eq!(fields["available"], ui::DisplayValue::Flag(true));
        assert_eq!(client.calls().len(), 1);
    }

    #[compio::test]
    async fn plugins_refresh_projects_the_reported_location_inventory() {
        use crate::management::{PluginInventory, Tab};
        use workspace_support::{json_domain, operation, request_data, success};
        let stage = std::sync::atomic::AtomicUsize::new(0);
        let client = workspace_support::Script::new(move |request| {
            if operation(&request).diagnostic_name != "plugin.list" {
                return Box::pin(async { Err(crate::client::ClientError::Unavailable) });
            }
            let stage = stage.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Box::pin(async move {
                let directory = if stage >= 4 {
                    "/synthetic/next"
                } else {
                    "/synthetic/current"
                };
                let (scope, query) = location_request(directory, None);
                assert_eq!(request.scope.target, Some(scope));
                assert_eq!(request_data(&request), json_domain(json!({"query":query})));
                let (directory, items) = match stage {
                    0 => (
                        "/synthetic/current",
                        json!([{"id":"synthetic-z"},{"id":"synthetic-a"}]),
                    ),
                    1 => ("/synthetic/current", json!([])),
                    2 => ("/synthetic/stale", json!([{"id":"foreign"}])),
                    3 => return Err(crate::client::ClientError::Unavailable),
                    4 => ("/synthetic/current", json!([{"id":"stale-after-switch"}])),
                    _ => ("/synthetic/next", json!([{"id":"recovered"}])),
                };
                Ok(success(
                    request,
                    json!({"location":{"directory":directory,
                    "project":{"id":"proj_test","directory":directory}}, "data":items}),
                ))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(1, client).unwrap();
        for (stage, expected) in [
            PluginInventory::Loaded(vec!["synthetic-z", "synthetic-a"]),
            PluginInventory::Empty,
            PluginInventory::Failed,
            PluginInventory::Failed,
            PluginInventory::Failed,
            PluginInventory::Loaded(vec!["recovered"]),
        ]
        .into_iter()
        .enumerate()
        {
            let directory = if stage >= 4 {
                "/synthetic/next"
            } else {
                "/synthetic/current"
            };
            let source = ui::ModelSource::Directory(Some(directory.into()));
            let Intent::ReadSystem { revision, source } =
                Tab::Plugins.read_intent(1, source.clone())
            else {
                panic!("Plugins refresh must be read-only")
            };
            let status = workspace
                .system_snapshot(native_source(source.clone()))
                .await
                .unwrap();
            assert_eq!(status.revision, revision);
            let view = system_view(source, status.value, None);
            assert_eq!(PluginInventory::from_view(Some(&view)), expected);
        }
    }

    #[compio::test]
    async fn dots_attachment_is_reported_separately_without_target_identifiers() {
        use crate::management::{DOTS_COMPUTER_ATTACHMENT, Tab, body};
        for response in [
            Some(json!({
                "state": "attached",
                "readiness": "connected",
                "usableForTasks": true,
                "name": "Synthetic desk",
                "message": "Synthetic attachment detail",
                "target": {"dotID": "dot_synthetic", "threadID": "thread_synthetic",
                    "environmentID": "env_synthetic", "revision": "a".repeat(64)},
            })),
            Some(json!({"state": "detached"})),
            Some(Value::Null),
            None,
        ] {
            let reported = response.clone();
            let client = workspace_support::Script::new(move |request| {
                let response = response.clone();
                Box::pin(async move {
                    if workspace_support::operation(&request).diagnostic_name != "dots.get" {
                        return Err(crate::client::ClientError::Unavailable);
                    }
                    assert_eq!(request.scope.target, Some(machine()));
                    let Some(response) = response else {
                        return Err(crate::client::ClientError::Unavailable);
                    };
                    let mut data = json!({
                        "access": {"enabled": true, "revision": 1},
                        "configuration": {"ready": true},
                        "connection": {"state": "connected"},
                    });
                    if !response.is_null() {
                        data["computer"] = response;
                    }
                    Ok(workspace_support::success(request, json!({"data": data})))
                })
            });
            let workspace = Workspace::default();
            workspace.connect(1, client.clone()).unwrap();
            let snapshot = workspace
                .system_snapshot(Source::Directory(None))
                .await
                .unwrap();
            let attachment = snapshot.value.sections.get(DOTS_COMPUTER_ATTACHMENT);
            let expected = reported.map(|value| {
                if value.is_null() {
                    json!("Not provided by the runtime")
                } else {
                    pick(
                        &value,
                        &["state", "name", "readiness", "usableForTasks", "message"],
                    )
                }
            });
            assert_eq!(attachment, expected.as_ref());
            if let Some(attachment) = attachment {
                assert!(attachment.get("target").is_none());
            }
            let system = system_view(ui::ModelSource::Directory(None), snapshot.value, None);
            let dots = body(&system, Tab::Dots, None, false);
            assert_eq!(
                dots.rows
                    .iter()
                    .any(|row| row.title == DOTS_COMPUTER_ATTACHMENT),
                expected.is_some()
            );
            assert_eq!(
                dots.notices
                    .iter()
                    .any(|notice| notice.starts_with("Dots could not")),
                expected.is_none()
            );
            assert!(
                body(&system, Tab::RemotePairing, None, false)
                    .rows
                    .iter()
                    .all(|row| row.title != DOTS_COMPUTER_ATTACHMENT)
            );
        }
    }

    #[test]
    fn rejected_dots_attachment_requires_an_explicit_refresh_before_rearming() {
        use crate::management::{Tab, body};
        let source = ui::ModelSource::Directory(None);
        let snapshot = ui::SystemView {
            source,
            sections: BTreeMap::new(),
            notices: Vec::new(),
            pairing: None,
            dots_consent_binding: None,
            dots_attachment: Some(ui::DotsAttachment {
                attached: false,
                access_revision: 3,
                target: None,
            }),
        };
        let mut state = ui::State {
            system: ui::Read::Ready(ui::AtRevision {
                revision: 4,
                value: snapshot.clone(),
            }),
            system_busy: true,
            ..ui::State::default()
        };
        let before = crate::view::visible(&state.system, Some(4)).unwrap();
        let attach = body(before, Tab::Dots, None, false)
            .controls
            .remove(0)
            .change;
        assert!(crate::management::dots_computer_allows(before, &attach));

        settle_system(
            &mut state,
            4,
            SystemJobKind::Dots,
            true,
            Err(WorkspaceError::NotSent("The Dots computer changed.")),
        );
        assert!(!state.system_busy);
        assert!(
            state
                .notice
                .as_deref()
                .is_some_and(|notice| notice.contains("Not sent"))
        );
        assert!(
            matches!(state.system, ui::Read::Failed(ref message) if message.contains("Refresh"))
        );
        assert!(crate::view::visible(&state.system, Some(4)).is_none());

        begin_system_read(&mut state);
        assert!(state.notice.is_none());
        assert!(crate::view::visible(&state.system, Some(4)).is_none());
        let mut fresh = snapshot;
        fresh.dots_attachment.as_mut().unwrap().access_revision = 5;
        settle_system(&mut state, 4, SystemJobKind::Read, true, Ok(fresh));
        let current = crate::view::visible(&state.system, Some(4)).unwrap();
        assert!(!crate::management::dots_computer_allows(current, &attach));
        let attach = body(current, Tab::Dots, None, false)
            .controls
            .remove(0)
            .change;
        assert!(crate::management::dots_computer_allows(current, &attach));
    }

    #[compio::test]
    async fn dots_computer_changes_recheck_receipts_and_submit_once() {
        let target = |revision: &str| {
            json!({
                "dotID":"dot_synthetic", "threadID":"thread_synthetic",
                "environmentID":"env_synthetic", "revision":revision.repeat(64),
            })
        };
        let status = |state: &str, access_revision: u64, target: Option<Value>| {
            let mut computer = json!({"state":state});
            if let Some(target) = target {
                computer["target"] = target;
            }
            json!({"access":{"enabled":true,"revision":access_revision},
                "configuration":{"ready":true},"connection":{"state":"connected"},
                "computer":computer})
        };
        let first = status("detached", 1, Some(target("a")));
        let attached = status("attached", 1, Some(target("a")));
        let absent = status("detached", 1, None);
        assert!(dots_computer_receipt(&status("detached", 1, Some(Value::Null))).is_none());
        assert!(dots_computer_receipt(&status("detached", 1, Some(target("x")))).is_none());
        for (shown, fresh, reply, expected) in [
            (first.clone(), first.clone(), "attached", Some(true)),
            (attached.clone(), attached.clone(), "detached", Some(true)),
            (absent.clone(), absent.clone(), "attached", Some(true)),
            (absent, first.clone(), "attached", None),
            (
                first.clone(),
                status("detached", 1, Some(target("b"))),
                "attached",
                None,
            ),
            (
                first.clone(),
                status("detached", 2, Some(target("a"))),
                "attached",
                None,
            ),
            (first.clone(), attached, "attached", None),
            (first.clone(), first, "detached", Some(false)),
        ] {
            let receipt = dots_computer_receipt(&shown).unwrap();
            let detach = receipt.attached;
            let operation = if detach { "dots.detach" } else { "dots.attach" };
            let expected_target = receipt.target.as_ref().map(|target| target.0.clone());
            let settled = std::sync::atomic::AtomicBool::new(false);
            let initial = std::sync::atomic::AtomicBool::new(true);
            let client = workspace_support::Script::new(move |request| {
                let mut fresh = if workspace_support::operation(&request).diagnostic_name
                    == "dots.get"
                    && initial.swap(false, std::sync::atomic::Ordering::Relaxed)
                {
                    shown.clone()
                } else {
                    fresh.clone()
                };
                if settled.load(std::sync::atomic::Ordering::Relaxed) {
                    fresh["computer"]["state"] = json!(reply);
                }
                if workspace_support::operation(&request).diagnostic_name == operation {
                    settled.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                let expected_target = expected_target.clone();
                Box::pin(async move {
                    match workspace_support::operation(&request)
                        .diagnostic_name
                        .as_str()
                    {
                        "dots.get" => {
                            assert_eq!(request.scope.target, Some(machine()));
                            Ok(workspace_support::success(request, json!({"data":fresh})))
                        }
                        "dots.attach" | "dots.detach" => {
                            assert_eq!(
                                workspace_support::operation(&request).diagnostic_name,
                                operation
                            );
                            assert_eq!(request.scope.target, Some(machine()));
                            let value =
                                ycoding_client::to_json(workspace_support::request_data(&request))
                                    .unwrap();
                            let input: Value =
                                serde_json::from_str(&ycoding_schema::stringify_json(&value))
                                    .unwrap();
                            assert_eq!(
                                input["payload"].get("expectedTarget"),
                                expected_target.as_ref()
                            );
                            assert_eq!(
                                input["payload"].get("replaceOthers"),
                                (!detach).then(|| json!(true)).as_ref()
                            );
                            let mut result = fresh;
                            result["computer"]["state"] = json!(reply);
                            Ok(workspace_support::success(request, json!({"data":result})))
                        }
                        _ => Err(crate::client::ClientError::Unavailable),
                    }
                })
            });
            let workspace = Workspace::default();
            workspace.connect(1, client.clone()).unwrap();
            let inventory = workspace
                .system_snapshot(Source::Directory(None))
                .await
                .unwrap();
            let view = system_view(ui::ModelSource::Directory(None), inventory.value, None);
            let control = crate::management::body(&view, crate::management::Tab::Dots, None, false)
                .controls
                .into_iter()
                .find(|control| matches!(control.change, ui::SystemChange::DotsComputer(_)))
                .expect("reported attachment action");
            assert!(control.enabled);
            assert!(crate::management::dots_computer_allows(
                &view,
                &control.change
            ));
            let ui::SystemChange::DotsComputer(shown) = control.change else {
                unreachable!()
            };
            assert_eq!(shown, receipt);
            assert!(!format!("{shown:?}").contains("dot_synthetic"));
            let result = workspace
                .manage_system(
                    1,
                    Source::Directory(None),
                    SystemChange::DotsComputer(shown),
                )
                .await;
            assert_eq!(result.is_ok(), expected == Some(true));
            let calls = client.calls();
            let operations = calls
                .iter()
                .map(|request| {
                    workspace_support::operation(request)
                        .diagnostic_name
                        .as_str()
                })
                .filter(|name| name.starts_with("dots."))
                .collect::<Vec<_>>();
            match expected {
                Some(true) => {
                    assert_eq!(operations, ["dots.get", "dots.get", operation, "dots.get"]);
                    let status = result.unwrap().value.snapshot.dots_attachment.unwrap();
                    assert_ne!(status.attached, detach);
                }
                Some(false) => {
                    assert!(matches!(result, Err(WorkspaceError::NotConfirmed(_))));
                    assert_eq!(operations, ["dots.get", "dots.get", operation]);
                }
                None => {
                    assert!(matches!(result, Err(WorkspaceError::NotSent(_))));
                    assert_eq!(operations, ["dots.get", "dots.get"]);
                }
            }
        }
    }

    #[compio::test]
    async fn isolated_browser_controls_recheck_backend_status_and_keep_session_scope() {
        use ui::IsolatedBrowserControl::{Pause, Resume};
        let owned = Some(("ses_example", "shared"));
        let foreign = Some(("ses_other", "shared"));
        let unavailable = Some(("ses_example", "unavailable"));
        for (control, state, tab, action, revision, source, expected) in [
            (Pause, "ready", owned, "pause", 1, Some("ses_example"), true),
            (
                Resume,
                "paused",
                None,
                "resume",
                1,
                Some("ses_example"),
                true,
            ),
            (Pause, "ready", None, "pause", 1, Some("ses_example"), false),
            (
                Pause,
                "ready",
                foreign,
                "pause",
                1,
                Some("ses_example"),
                false,
            ),
            (
                Pause,
                "ready",
                unavailable,
                "pause",
                1,
                Some("ses_example"),
                false,
            ),
            (
                Resume,
                "paused",
                foreign,
                "resume",
                1,
                Some("ses_example"),
                false,
            ),
            (
                Pause,
                "paused",
                owned,
                "pause",
                1,
                Some("ses_example"),
                false,
            ),
            (
                Resume,
                "ready",
                owned,
                "resume",
                1,
                Some("ses_example"),
                false,
            ),
            (
                Pause,
                "ready",
                owned,
                "pause",
                2,
                Some("ses_example"),
                false,
            ),
            (Pause, "ready", owned, "pause", 1, None, false),
        ] {
            let client = workspace_support::Script::new(move |request| {
                Box::pin(async move {
                    match workspace_support::operation(&request)
                        .diagnostic_name
                        .as_str()
                    {
                        "isolatedBrowser.status" => {
                            let mut data = json!({"mode": "isolated", "state": state});
                            if let Some((owner, status)) = tab {
                                data["tab"] = json!({
                                    "id":"btab_fixture", "sessionID":owner, "title":"Fixture",
                                    "page":{"origin":"https://example.test","path":"/"},
                                    "status":status, "generation":1, "documentGeneration":1,
                                    "observationRevision":0
                                });
                            }
                            Ok(workspace_support::success(request, json!({"data": data})))
                        }
                        "isolatedBrowser.control" => {
                            let input = workspace_support::request_data(&request);
                            assert_eq!(request.scope.target, Some(session_scope("ses_example")));
                            assert_eq!(
                                workspace_support::get(
                                    workspace_support::get(&input, "payload"),
                                    "action"
                                ),
                                &ycoding_protocol::domain_json::Domain::Text(
                                    action.encode_utf16().collect()
                                )
                            );
                            Ok(workspace_support::success(
                                request,
                                json!({"data": {"mode": "isolated", "state": if action == "pause" { "paused" } else { "ready" }}}),
                            ))
                        }
                        _ => Err(crate::client::ClientError::Unavailable),
                    }
                })
            });
            let workspace = Workspace::default();
            workspace.connect(1, client.clone()).unwrap();
            let result = workspace
                .manage_system(
                    revision,
                    source.map_or(Source::Directory(None), |id| Source::Session(id.into())),
                    SystemChange::IsolatedBrowserControl(control),
                )
                .await;
            let calls = client.calls();
            assert_eq!(result.is_ok(), expected);
            assert_eq!(
                calls
                    .iter()
                    .filter(
                        |request| workspace_support::operation(request).diagnostic_name
                            == "isolatedBrowser.control"
                    )
                    .count(),
                usize::from(expected),
            );
            if revision != 1 || source.is_none() {
                assert!(calls.is_empty());
            } else {
                assert_eq!(
                    workspace_support::operation(&calls[0]).diagnostic_name,
                    "isolatedBrowser.status"
                );
                assert_eq!(calls[0].scope.target, Some(session_scope("ses_example")));
            }
        }
    }

    #[compio::test]
    async fn isolated_browser_rejects_unsafe_urls_without_sending() {
        let client = workspace_support::Script::new(|_| {
            Box::pin(async { panic!("invalid URL must not reach the server") })
        });
        let workspace = Workspace::default();
        workspace.connect(1, client.clone()).unwrap();
        for url in [
            "",
            "javascript:alert(1)",
            "https://user:password@example.test/",
        ] {
            let result = workspace
                .manage_system(
                    1,
                    Source::Session("ses_example".into()),
                    SystemChange::IsolatedBrowserStart { url: url.into() },
                )
                .await;
            assert!(matches!(result, Err(WorkspaceError::NotSent(_))));
        }
        assert!(client.calls().is_empty());
    }

    #[test]
    fn explicit_remote_refresh_discards_only_the_matching_pairing_receipt() {
        let source = ui::ModelSource::Session("ses_example".into());
        let mut state = ui::State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 1,
            version: "fixture".into(),
            pid: 1,
        };
        state.system = ui::Read::Ready(ui::AtRevision {
            revision: 1,
            value: ui::SystemView {
                source: source.clone(),
                sections: BTreeMap::from([("Remote".into(), display(json!({"state":"on"})))]),
                notices: Vec::new(),
                pairing: Some(ui::Pairing {
                    secret: "synthetic".into(),
                    expires_at: 42,
                }),
                dots_attachment: None,
                dots_consent_binding: None,
            },
        });
        assert!(matches!(
            crate::management::Tab::RemotePairing.read_intent(1, source.clone()),
            Intent::RefreshRemote {
                discard_pairing: false,
                ..
            }
        ));
        discard_pairing_receipt(&mut state, 2, &source);
        discard_pairing_receipt(&mut state, 1, &ui::ModelSource::Session("ses_other".into()));
        assert!(
            crate::view::visible(&state.system, Some(1))
                .unwrap()
                .pairing
                .is_some()
        );
        discard_pairing_receipt(&mut state, 1, &source);
        let snapshot = crate::view::visible(&state.system, Some(1)).unwrap();
        assert!(snapshot.pairing.is_none());
        assert_eq!(
            snapshot.sections.get("Remote"),
            Some(&display(json!({"state":"on"})))
        );
    }

    #[compio::test]
    async fn dots_allow_is_one_profile_fenced_machine_change_without_a_session() {
        use workspace_support::{operation, request_data, success};
        const BINDING: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                assert_eq!(request.scope.target, Some(machine()));
                match operation(&request).diagnostic_name.as_str() {
                    "dots.get" => Ok(success(
                        request,
                        json!({"data":{
                            "access":{"enabled":false,"revision":17},
                            "configuration":{"ready":true,"profile":"fixture-profile","consentBinding":BINDING},
                            "connection":{"state":"off"}
                        }}),
                    )),
                    "dots.allow" => {
                        workspace_support::assert_request_data(
                            &request,
                            json!({
                                "payload":{"expectedRevision":17,"expectedProfile":"fixture-profile","expectedBinding":BINDING}
                            }),
                        );
                        Ok(success(
                            request,
                            json!({"data":{
                                "access":{"enabled":true,"revision":18},
                                "configuration":{"ready":true,"profile":"fixture-profile","consentBinding":BINDING},
                                "connection":{"state":"error"},
                                "computer":{"state":"detached","usableForTasks":false}
                            }}),
                        ))
                    }
                    "dots.set" => {
                        assert_eq!(
                            request_data(&request),
                            workspace_support::json_domain(json!({
                                "payload":{"enabled":false,"expectedRevision":18}
                            }))
                        );
                        Ok(success(
                            request,
                            json!({"data":{
                                "access":{"enabled":false,"revision":19},
                                "configuration":{"ready":true,"profile":"fixture-profile"},
                                "connection":{"state":"off"}
                            }}),
                        ))
                    }
                    "remote.get" | "server.get" => Err(crate::client::ClientError::Unavailable),
                    unexpected => panic!("unexpected operation: {unexpected}"),
                }
            })
        });
        let workspace = Workspace::default();
        workspace.connect(1, client.clone()).unwrap();
        let source = Source::Directory(None);
        let initial = workspace.system_snapshot(source.clone()).await.unwrap();
        assert_eq!(
            initial.value.sections["Dots"]["configuration"]["profile"],
            "fixture-profile"
        );
        assert!(
            initial.value.sections["Dots"]["configuration"]
                .get("consentBinding")
                .is_none()
        );
        assert!(!format!("{:?}", initial.value).contains(BINDING));
        let dot_calls = || {
            client
                .calls()
                .iter()
                .map(operation)
                .filter(|op| op.diagnostic_name.starts_with("dots."))
                .map(|op| op.diagnostic_name.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(dot_calls(), ["dots.get"]);
        let view = system_view(ui::ModelSource::Directory(None), initial.value, None);
        let Some(allow) = crate::management::dots_access_actions(&view)
            .into_iter()
            .find(|action| {
                matches!(
                    action,
                    ui::DotsAccess::Allow {
                        already_enabled: false,
                        ..
                    }
                )
            })
        else {
            panic!("expected a profile-fenced Dots access control");
        };
        assert!(!format!("{allow:?}").contains(BINDING));
        let allowed = workspace
            .manage_system(1, source.clone(), SystemChange::DotsAccess(allow))
            .await
            .unwrap();
        assert_eq!(
            allowed.value.snapshot.sections["Dots"]["access"]["enabled"],
            true
        );
        assert_eq!(
            allowed.value.snapshot.sections[crate::management::DOTS_COMPUTER_ATTACHMENT]["state"],
            "detached"
        );
        assert_eq!(dot_calls(), ["dots.get", "dots.allow"]);
        let view = system_view(
            ui::ModelSource::Directory(None),
            allowed.value.snapshot,
            None,
        );
        let Some(revoke) = crate::management::dots_access_actions(&view)
            .into_iter()
            .find(|action| matches!(action, ui::DotsAccess::Revoke { .. }))
        else {
            panic!("expected the Dots access revoke control");
        };
        let revoked = workspace
            .manage_system(1, source, SystemChange::DotsAccess(revoke))
            .await
            .unwrap();
        assert_eq!(
            revoked.value.snapshot.sections["Dots"]["access"]["enabled"],
            false
        );
        assert_eq!(dot_calls(), ["dots.get", "dots.allow", "dots.set"]);
    }

    #[compio::test]
    async fn dots_allow_notice_uses_only_known_readiness_from_the_matching_result() {
        use workspace_support::{json_domain, operation};
        use ycoding_protocol::{domain_json, v5};
        const BINDING: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        const INVALID: &str = "ycoding.v5.InvalidRequestError";
        const RESTART: &str = "Dots was not configured when this service started. Configure the ChatGPT profile and restart the local YCoding service before allowing access.";
        const CHECK: &str = "The local YCoding service could not prepare a restricted Dots executor. Check its startup diagnostics before allowing access.";
        const HELD: &str = "The local Dots executor cannot start: packaging_openssl_defaults. Resolve this prerequisite and restart the local YCoding service before allowing access.";
        const GENERIC: &str =
            "The runtime sent no result for this request. Check its state before trying again.";
        for (method, type_name, kind, message, variant, expected) in [
            (
                "dots.allow",
                INVALID,
                "unavailable",
                RESTART,
                "matching",
                RESTART,
            ),
            (
                "dots.allow",
                INVALID,
                "unavailable",
                CHECK,
                "matching",
                CHECK,
            ),
            (
                "dots.allow",
                INVALID,
                "unavailable",
                HELD,
                "matching",
                "The local Dots executor is missing its OpenSSL defaults. Check the service startup diagnostics, then restart the local YCoding service before allowing access.",
            ),
            (
                "dots.allow",
                INVALID,
                "unavailable",
                RESTART,
                "request",
                GENERIC,
            ),
            (
                "dots.allow",
                INVALID,
                "unavailable",
                RESTART,
                "operation",
                GENERIC,
            ),
            (
                "dots.allow",
                INVALID,
                "unavailable",
                RESTART,
                "settlement",
                GENERIC,
            ),
            (
                "dots.allow",
                INVALID,
                "unavailable",
                RESTART,
                "malformed",
                GENERIC,
            ),
            (
                "dots.allow",
                INVALID,
                "unavailable",
                RESTART,
                "oversized",
                GENERIC,
            ),
            ("dots.allow", INVALID, "other", RESTART, "matching", GENERIC),
            (
                "dots.allow",
                "ycoding.v5.ConflictError",
                "unavailable",
                RESTART,
                "matching",
                GENERIC,
            ),
            (
                "dots.allow",
                INVALID,
                "unavailable",
                "Unknown server content: /private/fixture",
                "matching",
                GENERIC,
            ),
            (
                "dots.allow",
                INVALID,
                "unavailable",
                RESTART,
                "transport",
                GENERIC,
            ),
            (
                "dots.set",
                INVALID,
                "unavailable",
                RESTART,
                "matching",
                GENERIC,
            ),
        ] {
            let client = workspace_support::Script::new(move |request| {
                Box::pin(async move {
                    let op = operation(&request);
                    assert_eq!(op.diagnostic_name, method);
                    assert_eq!(request.scope.target, Some(machine()));
                    let body = if method == "dots.allow" {
                        json!({"expectedRevision":17,"expectedProfile":"fixture-profile","expectedBinding":BINDING})
                    } else {
                        json!({"enabled":false,"expectedRevision":17})
                    };
                    workspace_support::assert_request_data(&request, json!({"payload":body}));
                    if variant == "transport" {
                        return Err(crate::client::ClientError::Unavailable);
                    }
                    let body = if type_name == INVALID {
                        json!({"_tag":"InvalidRequestError","message":message,"kind":kind})
                    } else {
                        json!({"_tag":"ConflictError","message":message})
                    };
                    let payload = match variant {
                        "malformed" => vec![0xff],
                        "oversized" => vec![0; 4096],
                        _ => domain_json::encode(type_name, &json_domain(body), 4096).unwrap(),
                    };
                    Ok(v5::Result {
                        request_id: if variant == "request" {
                            "stale-receipt".into()
                        } else {
                            request.request_id
                        },
                        operation_id: if variant == "operation" {
                            op.operation_id + 1
                        } else {
                            op.operation_id
                        },
                        settlement: if variant == "settlement" {
                            op.settlement + 1
                        } else {
                            op.settlement
                        },
                        outcome: Some(v5::result::Outcome::Error(v5::TypedPayload {
                            type_name: type_name.into(),
                            payload,
                        })),
                    })
                })
            });
            let workspace = Workspace::default();
            workspace.connect(1, client.clone()).unwrap();
            let change = if method == "dots.allow" {
                ui::DotsAccess::Allow {
                    already_enabled: false,
                    expected_revision: 17,
                    expected_profile: "fixture-profile".into(),
                    expected_binding: ui::DotsConsentBinding(BINDING.into()),
                }
            } else {
                ui::DotsAccess::Revoke {
                    expected_revision: 17,
                }
            };
            let Err(error) = workspace
                .manage_system(1, Source::Directory(None), SystemChange::DotsAccess(change))
                .await
            else {
                panic!("a Dots failure must not confirm a change");
            };
            assert!(matches!(error, WorkspaceError::NotConfirmed(_)));
            let mut state = ui::State::default();
            settle_system(&mut state, 1, SystemJobKind::Dots, true, Err(error));
            assert_eq!(
                state.notice,
                Some(format!(
                    "Not confirmed: {expected} Refresh before deciding what to do next."
                )),
                "{method} {variant} {kind}"
            );
            assert!(
                matches!(&state.system, ui::Read::Failed(message) if message == DOTS_REFRESH_REQUIRED)
            );
            assert_eq!(client.calls().len(), 1);
        }
    }

    #[compio::test]
    async fn dots_failed_attachment_rearms_only_after_a_fresh_status_read() {
        use workspace_support::{operation, success};
        use ycoding_protocol::{domain_json, v5};
        const BINDING: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let access_enabled = std::sync::atomic::AtomicBool::new(false);
        let client = workspace_support::Script::new(move |request| {
            let previously_enabled = if operation(&request).diagnostic_name == "dots.allow" {
                access_enabled.swap(true, std::sync::atomic::Ordering::Relaxed)
            } else {
                access_enabled.load(std::sync::atomic::Ordering::Relaxed)
            };
            Box::pin(async move {
                let op = operation(&request);
                assert_eq!(request.scope.target, Some(machine()));
                let status = |enabled, revision, connection, attachment, usable| {
                    json!({"data":{
                        "access":{"enabled":enabled,"revision":revision},
                        "configuration":{"ready":true,"profile":"fixture-profile","consentBinding":BINDING},
                        "connection":{"state":connection},
                        "computer":{"state":attachment,"usableForTasks":usable}
                    }})
                };
                match op.diagnostic_name.as_str() {
                    "dots.get" if previously_enabled => Ok(success(
                        request,
                        status(true, 18, "error", "detached", false),
                    )),
                    "dots.get" => Ok(success(
                        request,
                        status(false, 17, "off", "unavailable", false),
                    )),
                    "dots.allow" => {
                        let revision = if previously_enabled { 18 } else { 17 };
                        workspace_support::assert_request_data(
                            &request,
                            json!({
                                "payload":{"expectedRevision":revision,"expectedProfile":"fixture-profile","expectedBinding":BINDING}
                            }),
                        );
                        if previously_enabled {
                            return Ok(success(
                                request,
                                status(true, 18, "connected", "attached", true),
                            ));
                        }
                        let type_name = "ycoding.v5.InvalidRequestError";
                        let payload = domain_json::encode(type_name, &workspace_support::json_domain(json!({
                            "_tag":"InvalidRequestError","message":"Dots access is on, but attachment was not confirmed.","kind":"unavailable"
                        })), 4096).unwrap();
                        Ok(v5::Result {
                            request_id: request.request_id,
                            operation_id: op.operation_id,
                            settlement: op.settlement,
                            outcome: Some(v5::result::Outcome::Error(v5::TypedPayload {
                                type_name: type_name.into(),
                                payload,
                            })),
                        })
                    }
                    "remote.get" | "server.get" => Err(crate::client::ClientError::Unavailable),
                    unexpected => panic!("unexpected operation: {unexpected}"),
                }
            })
        });
        let workspace = Workspace::default();
        workspace.connect(1, client.clone()).unwrap();
        let source = Source::Directory(None);
        let ui_source = ui::ModelSource::Directory(None);
        let initial = workspace.system_snapshot(source.clone()).await.unwrap();
        let initial = system_view(ui_source.clone(), initial.value, None);
        let allow = crate::management::dots_access_actions(&initial).remove(0);
        let outcome = workspace
            .manage_system(1, source.clone(), SystemChange::DotsAccess(allow.clone()))
            .await;
        assert!(matches!(outcome, Err(WorkspaceError::NotConfirmed(_))));
        let mut state = ui::State {
            system: ui::Read::Ready(ui::AtRevision {
                revision: 1,
                value: initial,
            }),
            system_busy: true,
            ..ui::State::default()
        };
        settle_system(
            &mut state,
            1,
            SystemJobKind::Dots,
            true,
            outcome.map(|result| system_view(ui_source.clone(), result.value.snapshot, None)),
        );
        assert!(
            matches!(&state.system, ui::Read::Failed(message) if message == DOTS_REFRESH_REQUIRED)
        );
        assert!(!state.system_busy);
        let dot_calls = || {
            client
                .calls()
                .iter()
                .map(operation)
                .filter(|op| op.diagnostic_name.starts_with("dots."))
                .map(|op| op.diagnostic_name.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(dot_calls(), ["dots.get", "dots.allow"]);
        begin_system_read(&mut state);
        let current = workspace.system_snapshot(source.clone()).await.unwrap();
        settle_system(
            &mut state,
            1,
            SystemJobKind::Read,
            true,
            Ok(system_view(ui_source, current.value, None)),
        );
        let current = crate::view::visible(&state.system, Some(1)).unwrap();
        let actions = crate::management::dots_access_actions(current);
        assert!(!actions.contains(&allow));
        let finish = actions
            .into_iter()
            .find(|action| crate::management::dots_access_label(action) == "Finish access")
            .unwrap();
        let outcome = workspace
            .manage_system(1, source, SystemChange::DotsAccess(finish))
            .await
            .unwrap();
        assert_eq!(
            outcome.value.snapshot.sections[crate::management::DOTS_COMPUTER_ATTACHMENT]["state"],
            "attached"
        );
        assert_eq!(
            dot_calls(),
            ["dots.get", "dots.allow", "dots.get", "dots.allow"]
        );
    }

    #[compio::test]
    async fn dots_repair_accepts_only_the_scoped_receipt_without_guessing_attachment() {
        use workspace_support::{operation, success};
        const BINDING: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        const OTHER: &str = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";
        for (returned_revision, returned_profile, returned_binding, confirmed) in [
            (18, "fixture-profile", BINDING, true),
            (19, "fixture-profile", BINDING, true),
            (20, "fixture-profile", BINDING, false),
            (18, "fixture-profile", OTHER, false),
            (18, "other-profile", BINDING, false),
        ] {
            let status = move |revision, profile, binding, attached: bool| {
                json!({
                    "access":{"enabled":true,"revision":revision},
                    "configuration":{"ready":true,"profile":profile,"consentBinding":binding},
                    "connection":{"state":if attached { "connected" } else { "error" }},
                    "computer":{"state":if attached { "attached" } else { "detached" },"usableForTasks":attached}
                })
            };
            let client = workspace_support::Script::new(move |request| {
                Box::pin(async move {
                    assert_eq!(request.scope.target, Some(machine()));
                    match operation(&request).diagnostic_name.as_str() {
                        "dots.get" => Ok(success(
                            request,
                            json!({"data":status(18, "fixture-profile", BINDING, false)}),
                        )),
                        "dots.allow" => {
                            workspace_support::assert_request_data(
                                &request,
                                json!({
                                    "payload":{"expectedRevision":18,"expectedProfile":"fixture-profile","expectedBinding":BINDING}
                                }),
                            );
                            Ok(success(
                                request,
                                json!({"data":status(returned_revision, returned_profile, returned_binding, true)}),
                            ))
                        }
                        "remote.get" | "server.get" => Err(crate::client::ClientError::Unavailable),
                        unexpected => panic!("unexpected operation: {unexpected}"),
                    }
                })
            });
            let workspace = Workspace::default();
            workspace.connect(1, client.clone()).unwrap();
            let source = Source::Directory(None);
            let current = workspace.system_snapshot(source.clone()).await.unwrap();
            let view = system_view(ui::ModelSource::Directory(None), current.value, None);
            let finish = crate::management::body(&view, crate::management::Tab::Dots, None, false)
                .controls
                .into_iter()
                .find(|control| control.label == "Finish access")
                .expect("scoped repair control on detached computer");
            let ui::SystemChange::DotsAccess(change) = finish.change else {
                panic!("repair must use the scoped access operation");
            };
            let result = workspace
                .manage_system(1, source, SystemChange::DotsAccess(change))
                .await;
            if confirmed {
                let status = result.unwrap().value.snapshot;
                assert_eq!(status.sections["Dots"]["access"]["enabled"], true);
                assert_eq!(
                    status.sections[crate::management::DOTS_COMPUTER_ATTACHMENT]["state"],
                    "attached"
                );
                assert_eq!(
                    status.sections[crate::management::DOTS_COMPUTER_ATTACHMENT]["usableForTasks"],
                    true
                );
            } else {
                assert!(matches!(result, Err(WorkspaceError::NotConfirmed(_))));
            }
            assert_eq!(
                client
                    .calls()
                    .iter()
                    .map(operation)
                    .filter(|op| op.diagnostic_name.starts_with("dots."))
                    .map(|op| op.diagnostic_name.as_str())
                    .collect::<Vec<_>>(),
                ["dots.get", "dots.allow"]
            );
        }
    }

    #[compio::test]
    async fn browser_start_returns_pairing_separately_from_status() {
        const SECRET: &str = "synthetic-pairing-secret-123456789";
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                if workspace_support::operation(&request).diagnostic_name == "browser.start" {
                    Ok(workspace_support::success(
                        request,
                        json!({"data":{"secret":SECRET,"expiresAt":42}}),
                    ))
                } else {
                    Err(crate::client::ClientError::Unavailable)
                }
            })
        });
        let workspace = Workspace::default();
        workspace.connect(1, client.clone()).unwrap();
        let result = workspace
            .manage_system(
                1,
                Source::Session("ses_example".into()),
                SystemChange::BrowserStart,
            )
            .await
            .unwrap();
        assert!(result.value.snapshot.notices.contains(&"Paired browser"));
        for (revision, source) in [
            (1, Source::Directory(None)),
            (2, Source::Session("ses_example".into())),
        ] {
            assert!(
                workspace
                    .manage_system(revision, source, SystemChange::BrowserStart)
                    .await
                    .is_err()
            );
        }
        let read = workspace
            .system_snapshot(Source::Session("ses_example".into()))
            .await
            .unwrap();
        assert!(!format!("{:?}", read.value).contains(SECRET));
        let pairing = result.value.pairing.unwrap();
        assert_eq!(pairing.secret, SECRET);
        assert_eq!(pairing.expires_at, 42);
        assert!(!format!("{:?}", result.value.snapshot).contains(SECRET));
        assert_eq!(client.calls().iter().filter(|call| workspace_support::operation(call).diagnostic_name == "browser.start").count(), 1);
    }

    #[compio::test]
    async fn browser_start_failure_is_not_retried() {
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                assert_eq!(
                    workspace_support::operation(&request).diagnostic_name,
                    "browser.start"
                );
                Err(crate::client::ClientError::Unavailable)
            })
        });
        let workspace = Workspace::default();
        workspace.connect(1, client.clone()).unwrap();
        let result = workspace
            .manage_system(
                1,
                Source::Session("ses_example".into()),
                SystemChange::BrowserStart,
            )
            .await;
        assert!(matches!(result, Err(WorkspaceError::NotConfirmed(_))));
        assert_eq!(client.calls().len(), 1);
    }

    #[compio::test]
    async fn workspaces_page_reads_all_inventory_pages() {
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                assert_eq!(
                    workspace_support::operation(&request).diagnostic_name,
                    "project.inventory"
                );
                let input = workspace_support::request_data(&request);
                let query = workspace_support::get(&input, "query");
                let second = matches!(query, ycoding_protocol::domain_json::Domain::Object(fields) if fields.iter().any(|(key, _)| key == &"cursor".encode_utf16().collect::<Vec<_>>()));
                let (directory, next) = if second {
                    ("/second", json!({}))
                } else {
                    ("/first", json!({"next":"next-page"}))
                };
                Ok(workspace_support::success(
                    request,
                    json!({"data":{"data":[{"projectID":"prj_example","projectWorktree":directory,"directory":directory,"sessions":0,"timeActive":0,"available":true}],"cursor":next}}),
                ))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(1, client.clone()).unwrap();
        let page = workspace_rows(&workspace, ui::Page::Workspaces, None)
            .await
            .unwrap();
        assert_eq!(page.value.rows.len(), 2);
        assert_eq!(client.calls().len(), 2);
    }

    #[compio::test]
    async fn workspaces_page_rejects_repeated_inventory_cursor() {
        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                Ok(workspace_support::success(
                    request,
                    json!({"data":{"data":[],"cursor":{"next":"same"}}}),
                ))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(1, client.clone()).unwrap();
        assert!(
            workspace_rows(&workspace, ui::Page::Workspaces, None)
                .await
                .is_err()
        );
        assert_eq!(client.calls().len(), 2);
    }

    #[compio::test]
    async fn dot_threads_load_with_revision_fencing_and_omit_gracefully_on_failure() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let dots_enabled = Arc::new(AtomicBool::new(true));
        let enabled_flag = dots_enabled.clone();
        let client = workspace_support::Script::new(move |request| {
            let enabled = enabled_flag.load(Ordering::SeqCst);
            Box::pin(async move {
                match workspace_support::operation(&request)
                    .diagnostic_name
                    .as_str()
                {
                    "session.list" => Ok(workspace_support::success(
                        request,
                        json!({"data":{"data":[{"id":"ses_local","projectID":"prj_1","scope":"bound","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},"time":{"created":1,"updated":10},"title":"Local Session","location":{"directory":"/work"}}],"cursor":{}}}),
                    )),
                    "session.outstanding" => Ok(workspace_support::success(
                        request,
                        json!({"data":[],"running":[],"failed":[],"lost":[]}),
                    )),
                    "decision.list" => Ok(workspace_support::success(request, json!({"data":[]}))),
                    "dots.threads" if enabled => {
                        assert!(matches!(
                            request.scope.target,
                            Some(ycoding_protocol::v5::scope::Target::Location(_))
                        ));
                        Ok(workspace_support::success(
                            request,
                            json!({"data":{
                                "dotID":"dot_1",
                                "rootThreadID":"thr_root",
                                "threads":[
                                    {"threadID":"thr_root","kind":"root","status":"idle","updatedAt":1796400200},
                                    {"threadID":"thr_renewal","kind":"task","name":"Renewal Notice report summary design","status":"idle","updatedAt":1796400400},
                                    {"threadID":"thr_smoke","kind":"task","name":"Fresh V native smoke test","status":"active","updatedAt":1796400500}
                                ],
                                "tasks":[]
                            }}),
                        ))
                    }
                    "dots.threads" => Err(crate::client::ClientError::Unavailable),
                    _ => Err(crate::client::ClientError::Unavailable),
                }
            })
        });
        let workspace = Workspace::default();
        workspace.connect(3, client.clone()).unwrap();
        let snapshot = Snapshot::default();
        connection_ready(
            &mut View::default(),
            &snapshot,
            3,
            "test".into(),
            1,
            ui::Mode::Shared,
            None,
        );
        refresh(
            workspace.clone(),
            snapshot.clone(),
            Refresh {
                revision: 3,
                reads: Reads {
                    rail: true,
                    ..Reads::default()
                },
                selected: None,
                search: String::new(),
                cursor: None,
                page: ui::Page::Chat,
            },
        )
        .await;
        let state = lock(&snapshot).clone();
        assert!(matches!(
            &state.sessions,
            ui::Read::Ready(page) if page.revision == 3 && page.value.items.len() == 1
        ));
        let threads = crate::view::visible_dot_threads(&state, 3);
        assert_eq!(
            threads
                .iter()
                .map(|thread| thread.title())
                .collect::<Vec<_>>(),
            [
                "Fresh V native smoke test",
                "Renewal Notice report summary design",
                "Root Dot thread",
            ]
        );
        assert!(crate::view::visible_dot_threads(&state, 4).is_empty());

        dots_enabled.store(false, Ordering::SeqCst);
        refresh(
            workspace.clone(),
            snapshot.clone(),
            Refresh {
                revision: 3,
                reads: Reads {
                    rail: true,
                    ..Reads::default()
                },
                selected: None,
                search: String::new(),
                cursor: None,
                page: ui::Page::Chat,
            },
        )
        .await;
        let state = lock(&snapshot).clone();
        assert_eq!(state.dot_threads, ui::Read::Unavailable);
        assert!(state.notice.is_none());
        assert!(matches!(
            &state.sessions,
            ui::Read::Ready(page) if page.revision == 3 && page.value.items.len() == 1
        ));
    }

    #[compio::test]
    async fn dot_thread_conversation_lifecycle_send_interrupt_respond_and_return_to_session() {
        use crate::client::{
            Acquisition, Cancellation, Client, ClientError, ClientEvent, ClientFuture, Endpoint,
            Health, ManagedRegistration,
        };
        use std::path::Path;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use ycoding_protocol::{domain_json, v5};

        struct Backend;
        impl crate::backend::Backend for Backend {
            fn version(&self) -> &str {
                APP_VERSION
            }
            fn prepare(
                &self,
            ) -> ClientFuture<
                '_,
                Result<crate::resources::VerifiedRuntime, crate::backend::BackendError>,
            > {
                panic!("unexpected backend prepare")
            }
            fn spawn(
                &self,
                _: &crate::resources::VerifiedRuntime,
            ) -> Result<crate::backend::Spawned, crate::backend::BackendError> {
                panic!("unexpected backend spawn")
            }
        }
        struct Transport {
            script: Arc<workspace_support::Script>,
            connected: AtomicBool,
        }
        impl Client for Transport {
            fn read_attachment<'a>(
                &'a self,
                _: &'a str,
                _: &'a str,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<crate::client::AttachmentAsset, ClientError>> {
                panic!("unexpected attachment")
            }
            fn request(
                &self,
                request: v5::Request,
                cancel: Cancellation,
            ) -> ClientFuture<'_, Result<v5::Result, ClientError>> {
                self.script.request(request, cancel)
            }
            fn next_event(
                &self,
                cancel: Cancellation,
            ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>> {
                if !self.connected.swap(true, Ordering::SeqCst) {
                    return Box::pin(async {
                        Ok(Some(ClientEvent::Connected {
                            source_epoch: "source".into(),
                            connection_epoch: "connection".into(),
                        }))
                    });
                }
                Box::pin(async move {
                    cancel.cancelled().await;
                    Err(ClientError::Cancelled)
                })
            }
            fn close(&self) -> ClientFuture<'_, Result<(), ClientError>> {
                Box::pin(async { Ok(()) })
            }
        }
        struct Factory(Arc<Transport>);
        impl ClientFactory for Factory {
            fn acquire<'a>(
                &'a self,
                _: &'a Endpoint,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<Acquisition, ClientError>> {
                Box::pin(async {
                    Ok(Acquisition {
                        health: Health {
                            version: APP_VERSION.into(),
                            pid: 42,
                            source_epoch: "source".into(),
                        },
                        client: self.0.clone(),
                    })
                })
            }
            fn discover_managed<'a>(
                &'a self,
                _: &'a crate::resources::VerifiedRuntime,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<ManagedRegistration, ClientError>> {
                panic!("unexpected discovery")
            }
            fn ensure_managed<'a>(
                &'a self,
                _: &'a crate::resources::VerifiedRuntime,
                _: &'a Path,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<(), ClientError>> {
                panic!("unexpected managed start")
            }
        }

        let send_calls = Arc::new(AtomicUsize::new(0));
        let respond_calls = Arc::new(AtomicUsize::new(0));
        let send_counter = send_calls.clone();
        let respond_counter = respond_calls.clone();
        let script = workspace_support::Script::new(move |request| {
            let send_counter = send_counter.clone();
            let respond_counter = respond_counter.clone();
            Box::pin(async move {
                let op = workspace_support::operation(&request);
                match op.diagnostic_name.as_str() {
                    "session.list" => Ok(workspace_support::success(
                        request,
                        json!({"data":{"data":[{"id":"ses_local","projectID":"prj_1","scope":"bound","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},"time":{"created":1,"updated":10},"title":"Local Session","location":{"directory":"/work"}}],"cursor":{}}}),
                    )),
                    "session.outstanding" => Ok(workspace_support::success(
                        request,
                        json!({"data":[],"running":[],"failed":[],"lost":[]}),
                    )),
                    "decision.list" => Ok(workspace_support::success(request, json!({"data":[]}))),
                    "session.get" => Ok(workspace_support::success(
                        request,
                        json!({"data":{"id":"ses_local","projectID":"prj_1","scope":"bound","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},"time":{"created":1,"updated":10},"title":"Local Session","location":{"directory":"/work"}}}),
                    )),
                    "dots.threads" => Ok(workspace_support::success(
                        request,
                        json!({"data":{
                            "dotID":"dot_1",
                            "rootThreadID":"thr_root",
                            "threads":[
                                {"threadID":"thr_smoke","kind":"task","name":"Fresh V native smoke test","status":"active","updatedAt":1796400500}
                            ],
                            "tasks":[]
                        }}),
                    )),
                    "dots.thread.read" => {
                        let input = workspace_support::request_data(&request);
                        assert_eq!(
                            workspace_support::get(
                                workspace_support::get(&input, "params"),
                                "threadID"
                            ),
                            &workspace_support::json_domain(json!("thr_smoke"))
                        );
                        Ok(workspace_support::success(
                            request,
                            json!({"data":{
                                "thread":{"threadID":"thr_smoke","kind":"task","name":"Fresh V native smoke test","status":"active","updatedAt":1796400500},
                                "turns":[
                                    {
                                        "turnID":"turn_1",
                                        "status":"inProgress",
                                        "items":[
                                            {"itemID":"i1","type":"userMessage","text":"Run smoke test"},
                                            {"itemID":"i2","type":"agentMessage","text":"Running checks"}
                                        ]
                                    }
                                ]
                            }}),
                        ))
                    }
                    "dots.thread.requests" => {
                        let pending = if respond_counter.load(Ordering::SeqCst) == 0 {
                            json!([
                                {
                                    "requestID":"req_1",
                                    "threadID":"thr_smoke",
                                    "turnID":"turn_1",
                                    "kind":"command-approval",
                                    "reason":"Run tests",
                                    "command":"cargo test",
                                    "cwd":"/work"
                                }
                            ])
                        } else if respond_counter.load(Ordering::SeqCst) == 1 {
                            json!([
                                {
                                    "requestID":"req_stale",
                                    "threadID":"thr_smoke",
                                    "turnID":"turn_1",
                                    "kind":"command-approval",
                                    "command":"echo stale"
                                }
                            ])
                        } else {
                            json!([])
                        };
                        Ok(workspace_support::success(
                            request,
                            json!({"data":{"threadID":"thr_smoke","requests":pending}}),
                        ))
                    }
                    "dots.thread.send" => {
                        let call = send_counter.fetch_add(1, Ordering::SeqCst);
                        let input = workspace_support::request_data(&request);
                        assert_eq!(
                            workspace_support::get(
                                workspace_support::get(&input, "payload"),
                                "mode"
                            ),
                            &workspace_support::json_domain(json!("send"))
                        );
                        if call == 0 {
                            Ok(workspace_support::success(
                                request,
                                json!({"data":{"admission":"started","turnID":"turn_2"}}),
                            ))
                        } else if call == 1 {
                            Ok(workspace_support::success(
                                request,
                                json!({"data":{"admission":"unknown"}}),
                            ))
                        } else {
                            Ok(workspace_support::success(
                                request,
                                json!({"data":{"admission":"started","turnID":"turn_3"}}),
                            ))
                        }
                    }
                    "dots.thread.interrupt" => {
                        let input = workspace_support::request_data(&request);
                        assert_eq!(
                            workspace_support::get(
                                workspace_support::get(&input, "payload"),
                                "turnID"
                            ),
                            &workspace_support::json_domain(json!("turn_1"))
                        );
                        Ok(workspace_support::success(
                            request,
                            json!({"data":{"outcome":"interrupted"}}),
                        ))
                    }
                    "dots.thread.respond" => {
                        let call = respond_counter.fetch_add(1, Ordering::SeqCst);
                        if call == 0 {
                            let input = workspace_support::request_data(&request);
                            assert_eq!(
                                workspace_support::get(
                                    workspace_support::get(&input, "payload"),
                                    "decision"
                                ),
                                &workspace_support::json_domain(json!("accept"))
                            );
                            Ok(workspace_support::success(
                                request,
                                json!({"data":{"outcome":"sent"}}),
                            ))
                        } else {
                            let payload = domain_json::encode(
                                "ycoding.v5.ConflictError",
                                &workspace_support::json_domain(json!({
                                    "_tag":"ConflictError",
                                    "message":"This request was already answered or is no longer pending."
                                })),
                                4096,
                            )
                            .unwrap();
                            Ok(v5::Result {
                                request_id: request.request_id,
                                operation_id: op.operation_id,
                                settlement: op.settlement,
                                outcome: Some(v5::result::Outcome::Error(v5::TypedPayload {
                                    type_name: "ycoding.v5.ConflictError".into(),
                                    payload,
                                })),
                            })
                        }
                    }
                    _ => Err(ClientError::Unavailable),
                }
            })
        });

        let directory = std::env::temp_dir().join(format!(
            "ycoding-desktop-dot-lifecycle-{}-{}",
            std::process::id(),
            new_id("t").unwrap()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let fixture = Fixture(directory);
        let preferences_path = fixture.0.join("preferences.json");

        let app = DesktopApplication::start(
            Arc::new(Backend),
            Arc::new(Factory(Arc::new(Transport {
                script: script.clone(),
                connected: AtomicBool::new(false),
            }))),
            preferences_path,
            Some("/work".into()),
        )
        .unwrap();
        app.submit(Intent::Connect(ui::Selection::Shared {
            endpoint: Some("https://example.test".into()),
        }))
        .unwrap();

        let wait = |predicate: Box<dyn Fn(&ui::State) -> bool>| {
            let app = &app;
            async move {
                crate::runtime::timeout(Duration::from_secs(5), async {
                    loop {
                        let state = app.snapshot();
                        if predicate(&state) {
                            break state;
                        }
                        crate::runtime::yield_now().await;
                    }
                })
                .await
                .unwrap()
            }
        };

        let ready = wait(Box::new(|state| {
            state.connection.revision().is_some()
                && matches!(&state.dot_threads, ui::Read::Ready(items) if !items.value.is_empty())
        }))
        .await;
        let revision = ready.connection.revision().unwrap();

        app.submit(Intent::OpenDotThread("thr_smoke".into()))
            .unwrap();
        let opened = wait(Box::new(|state| {
            state
                .dot_thread
                .as_ref()
                .is_some_and(|dot| !dot.loading && dot.turns.len() == 1 && dot.requests.len() == 1)
        }))
        .await;
        let dot = opened.dot_thread.as_ref().unwrap();
        assert_eq!(dot.title(), "Fresh V native smoke test");
        assert_eq!(dot.active_turn_id(), Some("turn_1"));
        assert_eq!(dot.requests[0].request_id, "req_1");

        app.submit(Intent::SendDotThreadMessage {
            thread_id: "thr_smoke".into(),
            text: "First prompt".into(),
        })
        .unwrap();
        let confirmed = wait(Box::new(|state| {
            state.dot_thread.as_ref().is_some_and(|dot| {
                !dot.sending
                    && matches!(
                        &dot.send_outcome,
                        Some(ui::DotSendOutcome::Confirmed { admission, turn_id })
                            if admission == "started" && turn_id.as_deref() == Some("turn_2")
                    )
            })
        }))
        .await;
        assert_eq!(confirmed.dot_thread.as_ref().unwrap().send_attempt, 1);

        app.submit(Intent::SendDotThreadMessage {
            thread_id: "thr_smoke".into(),
            text: "Uncertain prompt".into(),
        })
        .unwrap();
        let retried = wait(Box::new(|state| {
            state.dot_thread.as_ref().is_some_and(|dot| {
                !dot.sending
                    && dot.error.is_none()
                    && matches!(
                        &dot.send_outcome,
                        Some(ui::DotSendOutcome::Confirmed { admission, turn_id })
                            if admission == "started" && turn_id.as_deref() == Some("turn_3")
                    )
            })
        }))
        .await;
        assert!(retried.dot_thread.as_ref().unwrap().error.is_none());
        assert_eq!(send_calls.load(Ordering::SeqCst), 3);

        app.submit(Intent::InterruptDotThread {
            thread_id: "thr_smoke".into(),
            turn_id: "turn_1".into(),
        })
        .unwrap();
        wait(Box::new(|state| {
            state.dot_thread.as_ref().is_some_and(|dot| {
                !dot.interrupting && dot.notice.as_deref() == Some("Turn interrupted.")
            })
        }))
        .await;

        app.submit(Intent::RespondDotThreadRequest {
            thread_id: "thr_smoke".into(),
            request_id: "req_1".into(),
            decision: Some("accept".into()),
            answers: None,
        })
        .unwrap();
        let after_accept = wait(Box::new(|state| {
            state.dot_thread.as_ref().is_some_and(|dot| {
                dot.responding_request_id.is_none()
                    && dot
                        .requests
                        .first()
                        .is_some_and(|request| request.request_id == "req_stale")
            })
        }))
        .await;
        assert_eq!(
            after_accept.dot_thread.as_ref().unwrap().requests[0].request_id,
            "req_stale"
        );

        app.submit(Intent::RespondDotThreadRequest {
            thread_id: "thr_smoke".into(),
            request_id: "req_stale".into(),
            decision: Some("decline".into()),
            answers: None,
        })
        .unwrap();
        let after_stale = wait(Box::new(|state| {
            state
                .dot_thread
                .as_ref()
                .is_some_and(|dot| dot.responding_request_id.is_none() && dot.requests.is_empty())
        }))
        .await;
        assert!(
            after_stale
                .dot_thread
                .as_ref()
                .unwrap()
                .notice
                .as_deref()
                .is_some_and(|notice| notice.contains("no longer pending"))
        );

        app.submit(Intent::SelectSession {
            revision,
            session_id: "ses_local".into(),
        })
        .unwrap();
        let local = wait(Box::new(|state| {
            state.dot_thread.is_none()
                && state.chat.selected_session.as_deref() == Some("ses_local")
        }))
        .await;
        assert!(local.dot_thread.is_none());

        app.submit(Intent::OpenDotThread("thr_smoke".into()))
            .unwrap();
        wait(Box::new(|state| state.dot_thread.is_some())).await;
        app.submit(Intent::PinDotThread {
            thread_id: "thr_smoke".into(),
            pinned: true,
        })
        .unwrap();
        let pinned = wait(Box::new(|state| {
            state.pinned_dot_threads == vec!["thr_smoke".to_owned()]
        }))
        .await;
        assert!(pinned.archived_dot_threads.is_empty());

        app.submit(Intent::ArchiveDotThread {
            thread_id: "thr_smoke".into(),
            archived: true,
        })
        .unwrap();
        let archived = wait(Box::new(|state| {
            state.archived_dot_threads == vec!["thr_smoke".to_owned()]
        }))
        .await;
        assert!(archived.pinned_dot_threads.is_empty());

        app.submit(Intent::SearchDotThreads("smoke".into()))
            .unwrap();
        wait(Box::new(|state| state.dot_threads_search == "smoke")).await;
        app.submit(Intent::FindSessions("local".into())).unwrap();
        crate::runtime::sleep(Duration::from_millis(30)).await;
        assert_eq!(app.snapshot().dot_threads_search, "smoke");

        app.submit(Intent::RefreshDotThreads).unwrap();
        app.submit(Intent::NewChat).unwrap();
        wait(Box::new(|state| state.dot_thread.is_none())).await;
        app.shutdown();

        let reloaded_prefs = Preferences::load(&fixture.0.join("preferences.json")).unwrap();
        assert_eq!(reloaded_prefs.archived_dot_threads, vec!["thr_smoke"]);
        assert!(reloaded_prefs.pinned_dot_threads.is_empty());
    }

    #[compio::test]
    async fn outbox_queues_offline_retries_transient_errors_drains_in_order_and_reconciles_receipts()
     {
        use crate::client::{
            Acquisition, Cancellation, Client, ClientError, ClientEvent, ClientFactory,
            ClientFuture, Endpoint, Health, ManagedRegistration,
        };
        use maitake_sync::WaitQueue;
        use std::path::Path;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use ycoding_protocol::{domain_json::Domain, v5};

        struct Backend;
        impl crate::backend::Backend for Backend {
            fn version(&self) -> &str {
                APP_VERSION
            }
            fn prepare(
                &self,
            ) -> ClientFuture<
                '_,
                Result<crate::resources::VerifiedRuntime, crate::backend::BackendError>,
            > {
                panic!("unexpected backend prepare")
            }
            fn spawn(
                &self,
                _: &crate::resources::VerifiedRuntime,
            ) -> Result<crate::backend::Spawned, crate::backend::BackendError> {
                panic!("unexpected backend spawn")
            }
        }

        struct ScriptedTransport {
            script: Arc<workspace_support::Script>,
            connected: AtomicBool,
            drop_signal: Arc<WaitQueue>,
            epoch: AtomicUsize,
        }
        impl Client for ScriptedTransport {
            fn read_attachment<'a>(
                &'a self,
                _: &'a str,
                _: &'a str,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<crate::client::AttachmentAsset, ClientError>> {
                panic!("unexpected attachment")
            }
            fn request(
                &self,
                request: v5::Request,
                cancel: Cancellation,
            ) -> ClientFuture<'_, Result<v5::Result, ClientError>> {
                self.script.request(request, cancel)
            }
            fn next_event(
                &self,
                cancel: Cancellation,
            ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>> {
                if !self.connected.swap(true, Ordering::SeqCst) {
                    let epoch = self.epoch.fetch_add(1, Ordering::SeqCst);
                    return Box::pin(async move {
                        Ok(Some(ClientEvent::Connected {
                            source_epoch: "source".into(),
                            connection_epoch: format!("connection-{epoch}"),
                        }))
                    });
                }
                let drop_signal = self.drop_signal.clone();
                Box::pin(async move {
                    let mut dropped = std::pin::pin!(drop_signal.wait().fuse());
                    let mut cancelled = std::pin::pin!(cancel.cancelled().fuse());
                    futures_util::select! {
                        _ = dropped => Ok(None),
                        _ = cancelled => Err(ClientError::Cancelled),
                    }
                })
            }
            fn close(&self) -> ClientFuture<'_, Result<(), ClientError>> {
                Box::pin(async { Ok(()) })
            }
        }

        struct Factory {
            script: Arc<workspace_support::Script>,
            drop_signal: Arc<WaitQueue>,
            gate_reconnect: Arc<WaitQueue>,
            acquire_count: Arc<AtomicUsize>,
        }
        impl ClientFactory for Factory {
            fn acquire<'a>(
                &'a self,
                _: &'a Endpoint,
                cancel: Cancellation,
            ) -> ClientFuture<'a, Result<Acquisition, ClientError>> {
                let count = self.acquire_count.fetch_add(1, Ordering::SeqCst);
                let script = self.script.clone();
                let drop_signal = self.drop_signal.clone();
                let gate = self.gate_reconnect.clone();
                Box::pin(async move {
                    if count == 1 {
                        let mut gated = std::pin::pin!(gate.wait().fuse());
                        let mut cancelled = std::pin::pin!(cancel.cancelled().fuse());
                        futures_util::select! {
                            _ = gated => {}
                            _ = cancelled => return Err(ClientError::Cancelled),
                        }
                    }
                    let transport = Arc::new(ScriptedTransport {
                        script,
                        connected: AtomicBool::new(false),
                        drop_signal,
                        epoch: AtomicUsize::new(count),
                    });
                    Ok(Acquisition {
                        health: Health {
                            version: APP_VERSION.into(),
                            pid: 42,
                            source_epoch: "source".into(),
                        },
                        client: transport,
                    })
                })
            }
            fn discover_managed<'a>(
                &'a self,
                _: &'a crate::resources::VerifiedRuntime,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<ManagedRegistration, ClientError>> {
                panic!("unexpected discovery")
            }
            fn ensure_managed<'a>(
                &'a self,
                _: &'a crate::resources::VerifiedRuntime,
                _: &'a Path,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<(), ClientError>> {
                panic!("unexpected managed start")
            }
        }

        const MSG_FIRST: &str = "msg_11111111-1111-4111-8111-111111111111";
        const MSG_SECOND: &str = "msg_22222222-2222-4222-8222-222222222222";
        const MSG_THIRD: &str = "msg_33333333-3333-4333-8333-333333333333";

        const MSG_COMMAND: &str = "msg_44444444-4444-4444-8444-444444444444";
        let (release, hold) = async_channel::bounded(1);
        let prompt_log: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        type AdmittedMessage = (String, String, Option<u64>);
        let admitted_ids: Arc<Mutex<Vec<AdmittedMessage>>> = Arc::new(Mutex::new(Vec::new()));
        let fail_first_prompt = Arc::new(AtomicUsize::new(0));
        let log_ref = prompt_log.clone();
        let admitted_ref = admitted_ids.clone();
        let fail_ref = fail_first_prompt.clone();

        let script = workspace_support::Script::new(move |request| {
            let log_ref = log_ref.clone();
            let admitted_ref = admitted_ref.clone();
            let fail_ref = fail_ref.clone();
            let hold = hold.clone();
            Box::pin(async move {
                let op = workspace_support::operation(&request);
                match op.diagnostic_name.as_str() {
                    "session.list" => Ok(workspace_support::success(
                        request,
                        json!({"data":{"data":[{
                            "id":"ses_example","projectID":"prj_1","scope":"bound","cost":0,
                            "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},
                            "time":{"created":1,"updated":2},"title":"Chat",
                            "location":{"directory":"/work"}
                        }],"cursor":{}}}),
                    )),
                    "session.outstanding" => Ok(workspace_support::success(
                        request,
                        json!({"data":[],"running":[],"failed":[],"lost":[]}),
                    )),
                    "session.get" => Ok(workspace_support::success(
                        request,
                        json!({"data":{
                            "id":"ses_example","projectID":"prj_1","scope":"bound","cost":0,
                            "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},
                            "time":{"created":1,"updated":2},"title":"Chat",
                            "location":{"directory":"/work"}
                        }}),
                    )),
                    "session.snapshot" => {
                        let messages: Vec<Value> = admitted_ref
                            .lock()
                            .unwrap()
                            .iter()
                            .enumerate()
                            .map(|(idx, (id, text, consumed))| {
                                let mut time = json!({"created": (idx + 1) as u64});
                                if let Some(ts) = consumed {
                                    time["consumed"] = json!(ts);
                                }
                                json!({"id":id,"type":"user","text":text,"time":time})
                            })
                            .collect();
                        Ok(workspace_support::success(
                            request,
                            transcript_snapshot(Value::Array(messages), None),
                        ))
                    }
                    "session.pending.list"
                    | "permission.list"
                    | "form.list"
                    | "question.list"
                    | "session.review.list"
                    | "guardrail.request.list"
                    | "decision.list"
                    | "session.diff"
                    | "project.list"
                    | "dots.threads" => Ok(workspace_support::success(
                        request,
                        if op.diagnostic_name == "dots.threads" {
                            json!({"data":{"dotID":"dot_1","rootThreadID":"thr_root","threads":[],"tasks":[]}})
                        } else {
                            json!({"data":[]})
                        },
                    )),
                    "session.active" => Ok(workspace_support::success(request, json!({"data":{}}))),
                    "model.list" | "model.default" | "command.list" => {
                        let mut model = json!({"id":"code","modelID":"api-code","providerID":"fixture","name":"Code","capabilities":{"tools":true,"input":["text"],"output":["text"]},"variants":[{"id":"high"}],"time":{"released":1},"cost":[],"status":"active","enabled":true,"limit":{"context":4096,"output":96}});
                        let data = match op.diagnostic_name.as_str() {
                            "command.list" => json!([{"name":"dev:check","template":"private"}]),
                            "model.list" => json!([model]),
                            _ => {
                                model["selection"] = json!({"id":"code","providerID":"fixture"});
                                model
                            }
                        };
                        Ok(workspace_support::success(
                            request,
                            json!({"location":{"directory":"/work","project":{"id":"prj_1","directory":"/work"}},"data":data}),
                        ))
                    }
                    "session.switchModel" => {
                        workspace_support::assert_request_data(
                            &request,
                            json!({"params":{"sessionID":"ses_example"},"payload":{"model":{"id":"code","providerID":"fixture","variant":"high"}}}),
                        );
                        hold.recv().await.unwrap();
                        Ok(workspace_support::success(request, json!({"data":{}})))
                    }
                    "session.command" => {
                        workspace_support::assert_request_data(
                            &request,
                            json!({"params":{"sessionID":"ses_example"},"payload":{"id":MSG_COMMAND,"command":"dev:check","arguments":"one two"}}),
                        );
                        admitted_ref.lock().unwrap().push((
                            MSG_COMMAND.into(),
                            "reviewed".into(),
                            None,
                        ));
                        Err(ClientError::Unavailable)
                    }
                    "session.prompt" => {
                        let input = workspace_support::request_data(&request);
                        let payload = workspace_support::get(&input, "payload");
                        let id = match workspace_support::get(payload, "id") {
                            Domain::Text(units) => String::from_utf16_lossy(units),
                            _ => panic!("expected message id"),
                        };
                        let text = match workspace_support::get(payload, "text") {
                            Domain::Text(units) => String::from_utf16_lossy(units),
                            _ => panic!("expected text"),
                        };
                        log_ref.lock().unwrap().push((id.clone(), text.clone()));
                        if id == MSG_FIRST && fail_ref.fetch_add(1, Ordering::SeqCst) == 0 {
                            return Err(ClientError::Unavailable);
                        }
                        {
                            let mut list = admitted_ref.lock().unwrap();
                            if !list.iter().any(|(existing, _, _)| existing == &id) {
                                let consumed = (id == MSG_FIRST).then_some(42);
                                list.push((id.clone(), text.clone(), consumed));
                            }
                        }
                        Ok(workspace_support::success(
                            request,
                            json!({"data":{
                                "id":id,"sessionID":"ses_example","admittedSeq":1,"timeCreated":1,
                                "type":"user","delivery":"steer"
                            }}),
                        ))
                    }
                    _ => Err(ClientError::Unavailable),
                }
            })
        });

        let directory = std::env::temp_dir().join(format!(
            "ycoding-desktop-outbox-{}-{}",
            std::process::id(),
            new_id("t").unwrap()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let fixture = Fixture(directory);
        let preferences_path = fixture.0.join("preferences.json");
        let drop_signal = Arc::new(WaitQueue::new());
        let gate_reconnect = Arc::new(WaitQueue::new());
        let app = DesktopApplication::start(
            Arc::new(Backend),
            Arc::new(Factory {
                script: script.clone(),
                drop_signal: drop_signal.clone(),
                gate_reconnect: gate_reconnect.clone(),
                acquire_count: Arc::new(AtomicUsize::new(0)),
            }),
            preferences_path,
            Some("/work".into()),
        )
        .unwrap();

        let wait = |label: &'static str, predicate: Box<dyn Fn(&ui::State) -> bool>| {
            let app = &app;
            async move {
                crate::runtime::timeout(Duration::from_secs(5), async {
                    loop {
                        let state = app.snapshot();
                        if predicate(&state) {
                            break state;
                        }
                        crate::runtime::yield_now().await;
                    }
                })
                .await
                .unwrap_or_else(|_| {
                    let s = app.snapshot();
                    panic!(
                        "timeout waiting for {label}: phase={:?} selected={:?} outbox={:?} transcript={:?} notice={:?}",
                        s.connection.phase, s.chat.selected_session, s.chat.outbox, s.chat.transcript, s.notice
                    )
                })
            }
        };

        let make_draft = |message_id: &str, text: &str| ui::Draft {
            revision: 0,
            attempt: 1,
            ids: ui::DraftIds {
                session_id: "ses_example".into(),
                message_id: message_id.into(),
            },
            target: ui::DraftTarget::Existing,
            text: text.into(),
            picks: Vec::new(),
            images: Default::default(),
            pastes: Default::default(),
            restored: None,
            editor: None,
            revert: None,
        };

        app.submit(Intent::Send(make_draft(MSG_FIRST, "First offline")))
            .unwrap();
        app.submit(Intent::Send(make_draft(MSG_SECOND, "Second offline")))
            .unwrap();
        app.submit(Intent::Connect(ui::Selection::Shared {
            endpoint: Some("https://example.test".into()),
        }))
        .unwrap();

        let ready = wait(
            "ready",
            Box::new(|state| state.connection.revision().is_some()),
        )
        .await;
        let revision = ready.connection.revision().unwrap();
        app.submit(Intent::SelectSession {
            revision,
            session_id: "ses_example".into(),
        })
        .unwrap();

        let reconciled = wait(
            "reconciled",
            Box::new(|state| {
                state.chat.outbox.is_empty()
                    && matches!(
                        &state.chat.transcript,
                        ui::Read::Ready(messages) if messages.value.len() == 2
                    )
            }),
        )
        .await;
        assert!(reconciled.notice.is_none());
        let ui::Read::Ready(messages) = &reconciled.chat.transcript else {
            panic!("expected transcript");
        };
        assert_eq!(messages.value[0].id, MSG_FIRST);
        assert_eq!(messages.value[0].delivery, ui::DeliveryStatus::Read);
        assert_eq!(messages.value[1].id, MSG_SECOND);
        assert_eq!(messages.value[1].delivery, ui::DeliveryStatus::Sent);

        let calls = prompt_log.lock().unwrap().clone();
        assert_eq!(
            calls,
            vec![
                (MSG_FIRST.into(), "First offline".into()),
                (MSG_FIRST.into(), "First offline".into()),
                (MSG_SECOND.into(), "Second offline".into()),
            ]
        );

        drop_signal.wake();
        wait(
            "reconnecting",
            Box::new(|state| matches!(state.connection.phase, ui::ConnectionPhase::Reconnecting)),
        )
        .await;
        app.submit(Intent::Send(make_draft(MSG_THIRD, "During reconnect")))
            .unwrap();
        let queued =
            wait(
                "queued_third",
                Box::new(|state| {
                    state.chat.outbox.iter().any(|item| {
                        item.id == MSG_THIRD && item.status == ui::DeliveryStatus::Sending
                    })
                }),
            )
            .await;
        assert!(queued.notice.is_none());
        gate_reconnect.wake();

        let after_reconnect = wait(
            "after_reconnect",
            Box::new(|state| {
                state.connection.revision().is_some_and(|r| r > revision)
                    && state.chat.outbox.is_empty()
                    && matches!(
                        &state.chat.transcript,
                        ui::Read::Ready(messages) if messages.value.len() == 3
                    )
            }),
        )
        .await;
        assert!(after_reconnect.notice.is_none());
        let ui::Read::Ready(messages) = &after_reconnect.chat.transcript else {
            panic!("expected transcript");
        };
        assert_eq!(messages.value[2].id, MSG_THIRD);
        assert_eq!(messages.value[2].delivery, ui::DeliveryStatus::Sent);

        let revision = after_reconnect.connection.revision().unwrap();
        let choice = ui::ModelChoice {
            identity: ui::ModelIdentity {
                id: "code".into(),
                provider_id: "fixture".into(),
            },
            profile: None,
            variant: Some("high".into()),
        };
        let start = Instant::now();
        app.submit(Intent::SwitchModel {
            revision,
            session_id: "ses_example".into(),
            choice: choice.clone(),
        })
        .unwrap();
        assert_eq!(app.snapshot().model_changes["ses_example"].choice, choice);
        let model_feedback = start.elapsed();
        let send = Instant::now();
        app.submit(Intent::Send(make_draft(MSG_COMMAND, "/dev:check one two")))
            .unwrap();
        assert_eq!(
            app.snapshot().send.as_ref().unwrap().outcome,
            ui::SendOutcome::Pending
        );
        let send_feedback = send.elapsed();
        let waiting = wait(
            "queued behind model",
            Box::new(|state| state.chat.outbox.iter().any(|item| item.id == MSG_COMMAND)),
        )
        .await;
        assert!(waiting.model_changes["ses_example"].failure.is_none());
        let count = |name: &str| {
            script
                .calls()
                .iter()
                .filter(|call| workspace_support::operation(call).diagnostic_name == name)
                .count()
        };
        assert_eq!(count("session.command"), 0);
        release.try_send(()).unwrap();
        wait(
            "lost command ack",
            Box::new(|state| {
                state.chat.outbox.is_empty()
                    && state.send.as_ref().is_some_and(|r| {
                        r.ids.message_id == MSG_COMMAND && r.outcome == ui::SendOutcome::Confirmed
                    })
            }),
        )
        .await;
        eprintln!(
            "model feedback {model_feedback:?}, command feedback {send_feedback:?}, release + delivery + lost ack reconciliation {:?}",
            start.elapsed()
        );
        assert!(model_feedback < Duration::from_millis(50));
        assert_eq!(count("session.switchModel"), 1);
        assert_eq!(count("session.command"), 1);
        assert_eq!(count("command.list"), 1);
        assert_eq!(prompt_log.lock().unwrap().len(), 4);

        app.shutdown();
    }

    #[compio::test]
    async fn track_resync_events_keep_connection_ready_and_scope_reads() {
        use crate::client::{
            Acquisition, Cancellation, Client, ClientError, ClientEvent, ClientFactory,
            ClientFuture, Endpoint, Health, ManagedRegistration,
        };
        use std::path::Path;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use ycoding_protocol::v5;

        struct Backend;
        impl crate::backend::Backend for Backend {
            fn version(&self) -> &str {
                APP_VERSION
            }
            fn prepare(
                &self,
            ) -> ClientFuture<
                '_,
                Result<crate::resources::VerifiedRuntime, crate::backend::BackendError>,
            > {
                panic!("unexpected backend prepare")
            }
            fn spawn(
                &self,
                _: &crate::resources::VerifiedRuntime,
            ) -> Result<crate::backend::Spawned, crate::backend::BackendError> {
                panic!("unexpected backend spawn")
            }
        }

        struct EventTransport {
            script: Arc<workspace_support::Script>,
            events: Arc<maitake_sync::Mutex<async_channel::Receiver<ClientEvent>>>,
            live_sessions: Arc<Mutex<Vec<Vec<String>>>>,
        }
        impl Client for EventTransport {
            fn read_attachment<'a>(
                &'a self,
                _: &'a str,
                _: &'a str,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<crate::client::AttachmentAsset, ClientError>> {
                panic!("unexpected attachment")
            }
            fn request(
                &self,
                request: v5::Request,
                cancel: Cancellation,
            ) -> ClientFuture<'_, Result<v5::Result, ClientError>> {
                self.script.request(request, cancel)
            }
            fn transcript_events<'a>(
                &'a self,
                _: &'a str,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<Vec<Value>, ClientError>> {
                Box::pin(async { Ok(Vec::new()) })
            }
            fn next_event(
                &self,
                cancel: Cancellation,
            ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>> {
                let events = self.events.clone();
                Box::pin(async move {
                    let rx = events.lock().await;
                    let mut cancelled = std::pin::pin!(cancel.cancelled().fuse());
                    let mut received = std::pin::pin!(rx.recv().fuse());
                    futures_util::select_biased! {
                        _ = cancelled => Err(ClientError::Cancelled),
                        item = received => Ok(item.ok()),
                    }
                })
            }
            fn set_live_sessions(&self, sessions: Vec<String>) {
                self.live_sessions.lock().unwrap().push(sessions);
            }
            fn close(&self) -> ClientFuture<'_, Result<(), ClientError>> {
                Box::pin(async { Ok(()) })
            }
        }

        struct Factory {
            transport: Arc<EventTransport>,
            acquires: Arc<AtomicUsize>,
        }
        impl ClientFactory for Factory {
            fn acquire<'a>(
                &'a self,
                _: &'a Endpoint,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<Acquisition, ClientError>> {
                self.acquires.fetch_add(1, Ordering::SeqCst);
                let client = self.transport.clone();
                Box::pin(async move {
                    Ok(Acquisition {
                        health: Health {
                            version: APP_VERSION.into(),
                            pid: 71,
                            source_epoch: "source".into(),
                        },
                        client,
                    })
                })
            }
            fn discover_managed<'a>(
                &'a self,
                _: &'a crate::resources::VerifiedRuntime,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<ManagedRegistration, ClientError>> {
                panic!("unexpected discovery")
            }
            fn ensure_managed<'a>(
                &'a self,
                _: &'a crate::resources::VerifiedRuntime,
                _: &'a Path,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<(), ClientError>> {
                panic!("unexpected managed start")
            }
        }

        let list_calls = Arc::new(AtomicUsize::new(0));
        let snapshot_calls = Arc::new(AtomicUsize::new(0));
        let list_counter = list_calls.clone();
        let snapshot_counter = snapshot_calls.clone();
        let usage_calls = Arc::new(AtomicUsize::new(0));
        let usage_counter = usage_calls.clone();
        let script = workspace_support::Script::new(move |request| {
            let list_counter = list_counter.clone();
            let snapshot_counter = snapshot_counter.clone();
            let usage_counter = usage_counter.clone();
            Box::pin(async move {
                let op = workspace_support::operation(&request);
                let sid = match &request.scope.target {
                    Some(v5::scope::Target::Session(id)) => id.clone(),
                    _ => "ses_selected".to_owned(),
                };
                match op.diagnostic_name.as_str() {
                    "session.list" => {
                        list_counter.fetch_add(1, Ordering::SeqCst);
                        Ok(workspace_support::success(
                            request,
                            json!({"data":{"data":[{
                                "id":"ses_selected","projectID":"prj_1","scope":"bound","cost":0,
                                "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},
                                "time":{"created":1,"updated":2},"title":"Selected",
                                "location":{"directory":"/work"}
                            }],"cursor":{}}}),
                        ))
                    }
                    "session.outstanding" => Ok(workspace_support::success(
                        request,
                        json!({"data":[],"running":[],"failed":[],"lost":[]}),
                    )),
                    "session.get" => Ok(workspace_support::success(
                        request,
                        json!({"data":{
                            "id":sid,"projectID":"prj_1","scope":"bound","cost":0,
                            "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},
                            "time":{"created":1,"updated":2},"title":"Selected",
                            "location":{"directory":"/work"}
                        }}),
                    )),
                    "session.snapshot" => {
                        snapshot_counter.fetch_add(1, Ordering::SeqCst);
                        let mut body = transcript_snapshot(json!([]), None);
                        body["data"]["session"]["id"] = json!(sid);
                        body["data"]["watermark"]["aggregateID"] = json!(sid);
                        Ok(workspace_support::success(request, body))
                    }
                    "session.usage" => {
                        let data = workspace_support::request_data(&request);
                        let query = workspace_support::get(&data, "query");
                        if workspace_support::get(query, "scope")
                            == &workspace_support::json_domain(json!("session"))
                        {
                            return Err(ClientError::Unavailable);
                        }
                        assert_eq!(sid, "ses_selected");
                        workspace_support::assert_request_data(
                            &request,
                            json!({"params":{"sessionID":sid},"query":{"scope":"subtree"}}),
                        );
                        let attempt = usage_counter.fetch_add(1, Ordering::SeqCst);
                        match attempt {
                            1 => Err(ClientError::ReadUnavailable(
                                "The usage consumer is still catching up with the change log.",
                            )),
                            2 => Err(ClientError::ReadUnavailable(
                                "Usage preparation failed and is retrying.",
                            )),
                            0 | 3 => Ok(workspace_support::success(
                                request,
                                json!({"data":{
                                    "scope":"subtree","logical":1,"physical":1,"helpers":0,"continued":0,"fallback":0,"models":[],
                                    "tokens":{"input":12,"output":5,"reasoning":0,"cache":{"read":0,"write":0}},
                                    "cost":if attempt==0 {1.2} else {1.5}
                                }}),
                            )),
                            _ => panic!("unexpected extra usage request"),
                        }
                    }
                    "session.pending.list"
                    | "permission.list"
                    | "form.list"
                    | "question.list"
                    | "session.review.list"
                    | "guardrail.request.list"
                    | "decision.list"
                    | "session.diff"
                    | "project.list"
                    | "dots.threads" => Ok(workspace_support::success(
                        request,
                        if op.diagnostic_name == "dots.threads" {
                            json!({"data":{"dotID":"dot_1","rootThreadID":"thr_root","threads":[],"tasks":[]}})
                        } else {
                            json!({"data":[]})
                        },
                    )),
                    _ => Err(ClientError::Unavailable),
                }
            })
        });

        let (event_tx, event_rx) = async_channel::unbounded();
        event_tx
            .try_send(ClientEvent::Connected {
                connection_epoch: "tracks".into(),
                source_epoch: "source".into(),
            })
            .unwrap();
        let live_sessions = Arc::new(Mutex::new(Vec::new()));
        let acquires = Arc::new(AtomicUsize::new(0));
        let transport = Arc::new(EventTransport {
            script: script.clone(),
            events: Arc::new(maitake_sync::Mutex::new(event_rx)),
            live_sessions: live_sessions.clone(),
        });
        let directory = std::env::temp_dir().join(format!(
            "ycoding-desktop-track-resync-{}-{}",
            std::process::id(),
            new_id("t").unwrap()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let fixture = Fixture(directory);
        let app = DesktopApplication::start(
            Arc::new(Backend),
            Arc::new(Factory {
                transport,
                acquires: acquires.clone(),
            }),
            fixture.0.join("preferences.json"),
            Some("/work".into()),
        )
        .unwrap();
        app.submit(Intent::Connect(ui::Selection::Shared {
            endpoint: Some("https://example.test".into()),
        }))
        .unwrap();

        let wait = |predicate: Box<dyn Fn(&ui::State) -> bool>| {
            let app = &app;
            async move {
                crate::runtime::timeout(Duration::from_secs(5), async {
                    loop {
                        let state = app.snapshot();
                        if predicate(&state) {
                            break state;
                        }
                        crate::runtime::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .unwrap()
            }
        };

        let ready = wait(Box::new(|state| {
            state.connection.revision().is_some() && matches!(&state.sessions, ui::Read::Ready(_))
        }))
        .await;
        let revision = ready.connection.revision().unwrap();
        app.submit(Intent::SelectSession {
            revision,
            session_id: "ses_selected".into(),
        })
        .unwrap();
        wait(Box::new(|state| {
            state.chat.selected_session.as_deref() == Some("ses_selected")
                && matches!(&state.chat.transcript, ui::Read::Ready(_))
        }))
        .await;

        let baseline_list = list_calls.load(Ordering::SeqCst);
        let baseline_snapshot = snapshot_calls.load(Ordering::SeqCst);
        let account = companion::Account::Recursive;
        let read = Intent::ReadCompanion(companion::Request {
            owner: companion::Owner::current(&app.snapshot()).unwrap(),
            query: companion::Query::Accounting(account),
        });
        app.submit(read.clone()).unwrap();
        let first = wait(Box::new(move |state| {
            state
                .companion
                .as_ref()
                .is_some_and(|data| data.accounting[account as usize].value.is_some())
        }))
        .await;
        let confirmed = &first.companion.as_ref().unwrap().accounting[account as usize];
        app.submit(read).unwrap();
        for reason in [
            "The usage consumer is still catching up with the change log.",
            "Usage preparation failed and is retrying.",
        ] {
            let delayed = wait(Box::new(move |state| {
                state.companion.as_ref().is_some_and(|data| {
                    data.accounting[account as usize].error.as_deref() == Some(reason)
                })
            }))
            .await;
            assert_eq!(
                delayed.companion.as_ref().unwrap().accounting[account as usize].value,
                confirmed.value
            );
        }
        let recovered = wait(Box::new(move |state| {
            state
                .companion
                .as_ref()
                .is_some_and(|data| data.accounting[account as usize].error.is_none())
        }))
        .await;
        let current = &recovered.companion.as_ref().unwrap().accounting[account as usize];
        assert!(current.value.is_some());
        assert_ne!(current.value, confirmed.value);
        assert_eq!(usage_calls.load(Ordering::SeqCst), 4);
        app.submit(Intent::CloseCompanion(
            first.companion.as_ref().unwrap().owner.clone(),
        ))
        .unwrap();
        assert_eq!(
            live_sessions.lock().unwrap().last(),
            Some(&vec!["ses_selected".into()])
        );

        event_tx
            .try_send(ClientEvent::SessionResync("ses_other".into()))
            .unwrap();
        crate::runtime::sleep(Duration::from_millis(60)).await;
        assert_eq!(list_calls.load(Ordering::SeqCst), baseline_list);
        assert_eq!(snapshot_calls.load(Ordering::SeqCst), baseline_snapshot);
        assert!(matches!(
            app.snapshot().connection.phase,
            ui::ConnectionPhase::Ready { revision: r, .. } if r == revision
        ));

        event_tx
            .try_send(ClientEvent::SessionResync("ses_selected".into()))
            .unwrap();
        crate::runtime::timeout(Duration::from_secs(5), async {
            while snapshot_calls.load(Ordering::SeqCst) <= baseline_snapshot {
                crate::runtime::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(list_calls.load(Ordering::SeqCst), baseline_list);
        assert!(matches!(
            app.snapshot().connection.phase,
            ui::ConnectionPhase::Ready { revision: r, .. } if r == revision
        ));

        let after_session_resync_snapshot = snapshot_calls.load(Ordering::SeqCst);
        event_tx.try_send(ClientEvent::IndexResync).unwrap();
        crate::runtime::timeout(Duration::from_secs(5), async {
            while list_calls.load(Ordering::SeqCst) <= baseline_list {
                crate::runtime::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            snapshot_calls.load(Ordering::SeqCst),
            after_session_resync_snapshot
        );
        assert_eq!(acquires.load(Ordering::SeqCst), 1);
        assert!(matches!(
            app.snapshot().connection.phase,
            ui::ConnectionPhase::Ready { revision: r, .. } if r == revision
        ));

        app.shutdown();
    }

    #[compio::test]
    async fn live_deltas_update_transcript_in_memory_without_snapshot_reload_and_ignore_late_deltas()
     {
        use crate::client::{
            Acquisition, Cancellation, Client, ClientError, ClientEvent, ClientFactory,
            ClientFuture, Endpoint, Health, ManagedRegistration,
        };
        use std::path::Path;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use ycoding_protocol::v5;

        struct Backend;
        impl crate::backend::Backend for Backend {
            fn version(&self) -> &str {
                APP_VERSION
            }
            fn prepare(
                &self,
            ) -> ClientFuture<
                '_,
                Result<crate::resources::VerifiedRuntime, crate::backend::BackendError>,
            > {
                panic!("unexpected backend prepare")
            }
            fn spawn(
                &self,
                _: &crate::resources::VerifiedRuntime,
            ) -> Result<crate::backend::Spawned, crate::backend::BackendError> {
                panic!("unexpected backend spawn")
            }
        }

        struct EventTransport {
            script: Arc<workspace_support::Script>,
            events: Arc<maitake_sync::Mutex<async_channel::Receiver<ClientEvent>>>,
        }
        impl Client for EventTransport {
            fn read_attachment<'a>(
                &'a self,
                _: &'a str,
                _: &'a str,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<crate::client::AttachmentAsset, ClientError>> {
                panic!("unexpected attachment")
            }
            fn request(
                &self,
                request: v5::Request,
                cancel: Cancellation,
            ) -> ClientFuture<'_, Result<v5::Result, ClientError>> {
                self.script.request(request, cancel)
            }
            fn transcript_events<'a>(
                &'a self,
                _: &'a str,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<Vec<Value>, ClientError>> {
                Box::pin(async { Ok(Vec::new()) })
            }
            fn next_event(
                &self,
                cancel: Cancellation,
            ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>> {
                let events = self.events.clone();
                Box::pin(async move {
                    let rx = events.lock().await;
                    let mut cancelled = std::pin::pin!(cancel.cancelled().fuse());
                    let mut received = std::pin::pin!(rx.recv().fuse());
                    futures_util::select_biased! {
                        _ = cancelled => Err(ClientError::Cancelled),
                        item = received => Ok(item.ok()),
                    }
                })
            }
            fn close(&self) -> ClientFuture<'_, Result<(), ClientError>> {
                Box::pin(async { Ok(()) })
            }
        }

        struct Factory(Arc<EventTransport>);
        impl ClientFactory for Factory {
            fn acquire<'a>(
                &'a self,
                _: &'a Endpoint,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<Acquisition, ClientError>> {
                let client = self.0.clone();
                Box::pin(async move {
                    Ok(Acquisition {
                        health: Health {
                            version: APP_VERSION.into(),
                            pid: 72,
                            source_epoch: "source".into(),
                        },
                        client,
                    })
                })
            }
            fn discover_managed<'a>(
                &'a self,
                _: &'a crate::resources::VerifiedRuntime,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<ManagedRegistration, ClientError>> {
                panic!("unexpected discovery")
            }
            fn ensure_managed<'a>(
                &'a self,
                _: &'a crate::resources::VerifiedRuntime,
                _: &'a Path,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<(), ClientError>> {
                panic!("unexpected managed start")
            }
        }

        let snapshot_calls = Arc::new(AtomicUsize::new(0));
        let snapshot_counter = snapshot_calls.clone();
        let script = workspace_support::Script::new(move |request| {
            let snapshot_counter = snapshot_counter.clone();
            Box::pin(async move {
                let op = workspace_support::operation(&request);
                match op.diagnostic_name.as_str() {
                    "session.list" => Ok(workspace_support::success(
                        request,
                        json!({"data":{"data":[{
                            "id":"ses_live","projectID":"prj_1","scope":"bound","cost":0,
                            "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},
                            "time":{"created":1,"updated":2},"title":"Live",
                            "location":{"directory":"/work"}
                        }],"cursor":{}}}),
                    )),
                    "session.outstanding" => Ok(workspace_support::success(
                        request,
                        json!({"data":[],"running":[],"failed":[],"lost":[]}),
                    )),
                    "session.get" => Ok(workspace_support::success(
                        request,
                        json!({"data":{
                            "id":"ses_live","projectID":"prj_1","scope":"bound","cost":0,
                            "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},
                            "time":{"created":1,"updated":2},"title":"Live",
                            "location":{"directory":"/work"}
                        }}),
                    )),
                    "session.snapshot" => {
                        snapshot_counter.fetch_add(1, Ordering::SeqCst);
                        let mut body = transcript_snapshot(
                            json!([{
                                "id":"msg_user",
                                "type":"user",
                                "text":"Explain",
                                "time":{"created":1}
                            }]),
                            None,
                        );
                        body["data"]["session"]["id"] = json!("ses_live");
                        body["data"]["watermark"]["aggregateID"] = json!("ses_live");
                        Ok(workspace_support::success(request, body))
                    }
                    "session.pending.list"
                    | "permission.list"
                    | "form.list"
                    | "question.list"
                    | "session.review.list"
                    | "guardrail.request.list"
                    | "decision.list"
                    | "session.diff"
                    | "project.list"
                    | "dots.threads" => Ok(workspace_support::success(
                        request,
                        if op.diagnostic_name == "dots.threads" {
                            json!({"data":{"dotID":"dot_1","rootThreadID":"thr_root","threads":[],"tasks":[]}})
                        } else {
                            json!({"data":[]})
                        },
                    )),
                    _ => Err(ClientError::Unavailable),
                }
            })
        });

        let (event_tx, event_rx) = async_channel::unbounded();
        event_tx
            .try_send(ClientEvent::Connected {
                connection_epoch: "tracks".into(),
                source_epoch: "source".into(),
            })
            .unwrap();
        let directory = std::env::temp_dir().join(format!(
            "ycoding-desktop-live-deltas-{}-{}",
            std::process::id(),
            new_id("t").unwrap()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let fixture = Fixture(directory);
        let app = DesktopApplication::start(
            Arc::new(Backend),
            Arc::new(Factory(Arc::new(EventTransport {
                script,
                events: Arc::new(maitake_sync::Mutex::new(event_rx)),
            }))),
            fixture.0.join("preferences.json"),
            Some("/work".into()),
        )
        .unwrap();
        app.submit(Intent::Connect(ui::Selection::Shared {
            endpoint: Some("https://example.test".into()),
        }))
        .unwrap();

        let wait = |predicate: Box<dyn Fn(&ui::State) -> bool>| {
            let app = &app;
            async move {
                crate::runtime::timeout(Duration::from_secs(5), async {
                    loop {
                        let state = app.snapshot();
                        if predicate(&state) {
                            break state;
                        }
                        crate::runtime::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .unwrap()
            }
        };

        let ready = wait(Box::new(|state| state.connection.revision().is_some())).await;
        let revision = ready.connection.revision().unwrap();
        app.submit(Intent::SelectSession {
            revision,
            session_id: "ses_live".into(),
        })
        .unwrap();
        wait(Box::new(|state| {
            matches!(
                &state.chat.transcript,
                ui::Read::Ready(messages) if messages.value.len() == 1
            )
        }))
        .await;
        let baseline_snapshots = snapshot_calls.load(Ordering::SeqCst);

        for event in [
            json!({
                "type": "session.text.delta",
                "data": {"sessionID": "ses_live", "assistantMessageID": "msg_asst", "ordinal": 0, "delta": "Live "}
            }),
            json!({
                "type": "session.text.delta",
                "data": {"sessionID": "ses_live", "assistantMessageID": "msg_asst", "ordinal": 0, "delta": "answer"}
            }),
            json!({
                "type": "session.reasoning.delta",
                "data": {"sessionID": "ses_live", "assistantMessageID": "msg_asst", "ordinal": 0, "delta": "Step 1"}
            }),
            json!({
                "type": "session.tool.input.delta",
                "data": {"sessionID": "ses_live", "assistantMessageID": "msg_asst", "callID": "call_1", "delta": "{\"cmd\":\"ls\"}"}
            }),
        ] {
            event_tx
                .try_send(ClientEvent::Event(event.to_string()))
                .unwrap();
        }

        let streamed = wait(Box::new(|state| {
            matches!(
                &state.chat.transcript,
                ui::Read::Ready(messages)
                    if messages.value.iter().any(|m| {
                        m.id == "msg_asst"
                            && m.text == "Live answer"
                            && m.parts.iter().any(|p| matches!(p, ui::MessagePart::Reasoning(r) if r.text == "Step 1"))
                            && m.parts.iter().any(|p| matches!(p, ui::MessagePart::Tool { id, input, .. } if id == "call_1" && input == "{\"cmd\":\"ls\"}"))
                    })
            )
        }))
        .await;
        assert_eq!(snapshot_calls.load(Ordering::SeqCst), baseline_snapshots);
        assert!(matches!(&streamed.chat.transcript, ui::Read::Ready(_)));

        event_tx
            .try_send(ClientEvent::Event(
                json!({
                    "type": "session.text.ended",
                    "data": {"sessionID": "ses_live", "assistantMessageID": "msg_empty", "ordinal": 0, "text": ""}
                })
                .to_string(),
            ))
            .unwrap();
        event_tx
            .try_send(ClientEvent::Event(
                json!({
                    "type": "session.text.delta",
                    "data": {"sessionID": "ses_live", "assistantMessageID": "msg_empty", "ordinal": 0, "delta": "late-ghost"}
                })
                .to_string(),
            ))
            .unwrap();
        crate::runtime::sleep(Duration::from_millis(60)).await;
        let final_state = app.snapshot();
        if let ui::Read::Ready(messages) = &final_state.chat.transcript {
            assert!(
                !messages
                    .value
                    .iter()
                    .any(|m| m.id == "msg_empty" || m.text.contains("late-ghost")),
                "late delta after empty session.text.ended must be ignored"
            );
        }

        app.shutdown();
    }

    #[compio::test]
    async fn open_session_updates_live_sessions_and_index_notices_drive_rail() {
        use crate::client::{
            Acquisition, Cancellation, Client, ClientError, ClientEvent, ClientFactory,
            ClientFuture, Endpoint, Health, ManagedRegistration,
        };
        use std::path::Path;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use ycoding_protocol::v5;

        struct Backend;
        impl crate::backend::Backend for Backend {
            fn version(&self) -> &str {
                APP_VERSION
            }
            fn prepare(
                &self,
            ) -> ClientFuture<
                '_,
                Result<crate::resources::VerifiedRuntime, crate::backend::BackendError>,
            > {
                panic!("unexpected backend prepare")
            }
            fn spawn(
                &self,
                _: &crate::resources::VerifiedRuntime,
            ) -> Result<crate::backend::Spawned, crate::backend::BackendError> {
                panic!("unexpected backend spawn")
            }
        }

        struct EventTransport {
            script: Arc<workspace_support::Script>,
            events: Arc<maitake_sync::Mutex<async_channel::Receiver<ClientEvent>>>,
            live_sessions: Arc<Mutex<Vec<Vec<String>>>>,
        }
        impl Client for EventTransport {
            fn read_attachment<'a>(
                &'a self,
                _: &'a str,
                _: &'a str,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<crate::client::AttachmentAsset, ClientError>> {
                panic!("unexpected attachment")
            }
            fn request(
                &self,
                request: v5::Request,
                cancel: Cancellation,
            ) -> ClientFuture<'_, Result<v5::Result, ClientError>> {
                self.script.request(request, cancel)
            }
            fn transcript_events<'a>(
                &'a self,
                _: &'a str,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<Vec<Value>, ClientError>> {
                Box::pin(async { Ok(Vec::new()) })
            }
            fn next_event(
                &self,
                cancel: Cancellation,
            ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>> {
                let events = self.events.clone();
                Box::pin(async move {
                    let rx = events.lock().await;
                    let mut cancelled = std::pin::pin!(cancel.cancelled().fuse());
                    let mut received = std::pin::pin!(rx.recv().fuse());
                    futures_util::select_biased! {
                        _ = cancelled => Err(ClientError::Cancelled),
                        item = received => Ok(item.ok()),
                    }
                })
            }
            fn set_live_sessions(&self, sessions: Vec<String>) {
                self.live_sessions.lock().unwrap().push(sessions);
            }
            fn close(&self) -> ClientFuture<'_, Result<(), ClientError>> {
                Box::pin(async { Ok(()) })
            }
        }

        struct Factory(Arc<EventTransport>);
        impl ClientFactory for Factory {
            fn acquire<'a>(
                &'a self,
                _: &'a Endpoint,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<Acquisition, ClientError>> {
                let client = self.0.clone();
                Box::pin(async move {
                    Ok(Acquisition {
                        health: Health {
                            version: APP_VERSION.into(),
                            pid: 73,
                            source_epoch: "source".into(),
                        },
                        client,
                    })
                })
            }
            fn discover_managed<'a>(
                &'a self,
                _: &'a crate::resources::VerifiedRuntime,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<ManagedRegistration, ClientError>> {
                panic!("unexpected discovery")
            }
            fn ensure_managed<'a>(
                &'a self,
                _: &'a crate::resources::VerifiedRuntime,
                _: &'a Path,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<(), ClientError>> {
                panic!("unexpected managed start")
            }
        }

        let list_calls = Arc::new(AtomicUsize::new(0));
        let list_counter = list_calls.clone();
        let usage_calls = Arc::new(AtomicUsize::new(0));
        let usage_counter = usage_calls.clone();
        let usage_refreshes = Arc::new(AtomicUsize::new(0));
        let refresh_counter = usage_refreshes.clone();
        let script = workspace_support::Script::new(move |request| {
            let list_counter = list_counter.clone();
            let usage_counter = usage_counter.clone();
            let refresh_counter = refresh_counter.clone();
            Box::pin(async move {
                let op = workspace_support::operation(&request);
                let sid = match &request.scope.target {
                    Some(v5::scope::Target::Session(id)) => id.clone(),
                    _ => "ses_a".to_owned(),
                };
                match op.diagnostic_name.as_str() {
                    "project.inventory" => Ok(workspace_support::success(
                        request,
                        json!({"data":{"data":[{"projectID":"prj_1","projectWorktree":"/work","directory":"/work","sessions":3,"timeActive":0,"available":true}],"cursor":{}}}),
                    )),
                    "meeting.start" | "meeting.join" => {
                        assert_eq!(
                            request.scope.target,
                            Some(workspace::location_scope("/work"))
                        );
                        let data = workspace_support::request_data(&request);
                        let ycoding_protocol::domain_json::Domain::Text(id) =
                            workspace_support::get(&data, "request_id")
                        else {
                            panic!("missing meeting request ID")
                        };
                        let mut expected = json!({"query":{"location":{"directory":"/work"}},"request_id":String::from_utf16(id).unwrap()});
                        let (phase, revision) = if op.diagnostic_name == "meeting.join" {
                            expected["meeting_id"] = json!("meet_2");
                            expected["meet"] = json!("https://meet.google.com/abc-defg-hij");
                            expected["mode"] = json!("when-addressed");
                            expected["speaking_enabled"] = json!(false);
                            ("denied", 2)
                        } else {
                            ("ready", 1)
                        };
                        workspace_support::assert_request_data(&request, expected);
                        Ok(workspace_support::success(
                            request,
                            json!({"meeting_id":"meet_2","session_id":"ses_bg","phase":phase,"mode":"when-addressed","muted":false,"revision":revision,"speaking":false,"speaking_enabled":false,"dropped_audio_ms":0}),
                        ))
                    }
                    "meeting.capabilities" | "meeting.snapshot" | "meeting.intelligence" => {
                        assert_eq!(
                            request.scope.target,
                            Some(workspace::location_scope("/work"))
                        );
                        let mut expected = json!({"query":{"location":{"directory":"/work"}}});
                        let data = match op.diagnostic_name.as_str() {
                            "meeting.capabilities" => {
                                json!({"enabled":true,"configured":true,"providers":["google"]})
                            }
                            "meeting.snapshot" => {
                                json!({"meeting_id":"meet_1","session_id":"ses_b","phase":"left","mode":"when-addressed","muted":false,"revision":1,"speaking":false,"speaking_enabled":false,"dropped_audio_ms":0})
                            }
                            _ => {
                                expected["meeting_id"] = json!("meet_1");
                                json!({"meeting_id":"meet_1","segments":[],"findings":[],"proposals":[]})
                            }
                        };
                        workspace_support::assert_request_data(&request, expected);
                        Ok(workspace_support::success(request, data))
                    }
                    "usage.dashboard" => {
                        usage_counter.fetch_add(1, Ordering::SeqCst);
                        let data = dashboard_response(&request);
                        if data["status"] == "preparing" {
                            refresh_counter.fetch_add(1, Ordering::SeqCst);
                        }
                        Ok(workspace_support::success(request, json!({"data":data})))
                    }
                    "session.list" => {
                        list_counter.fetch_add(1, Ordering::SeqCst);
                        Ok(workspace_support::success(
                            request,
                            json!({"data":{"data":[
                                {
                                    "id":"ses_a","projectID":"prj_1","scope":"bound","cost":0,
                                    "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},
                                    "time":{"created":1,"updated":2},"title":"A",
                                    "location":{"directory":"/work"}
                                },
                                {
                                    "id":"ses_b","projectID":"prj_1","scope":"bound","cost":0,
                                    "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},
                                    "time":{"created":1,"updated":3},"title":"B",
                                    "location":{"directory":"/work"}
                                },
                                {
                                    "id":"ses_bg","projectID":"prj_1","scope":"bound","cost":0,
                                    "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},
                                    "time":{"created":1,"updated":4},"title":"Background",
                                    "location":{"directory":"/work"}
                                }
                            ],"cursor":{}}}),
                        ))
                    }
                    "session.outstanding" => Ok(workspace_support::success(
                        request,
                        json!({"data":[],"running":[],"failed":[],"lost":[]}),
                    )),
                    "session.get" => Ok(workspace_support::success(
                        request,
                        json!({"data":{
                            "id":sid,"projectID":"prj_1","scope":"bound","cost":0,
                            "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},
                            "time":{"created":1,"updated":2},"title":sid,
                            "location":{"directory":"/work"}
                        }}),
                    )),
                    "session.snapshot" => Ok(workspace_support::success(
                        request,
                        transcript_snapshot(json!([]), None),
                    )),
                    "session.pending.list"
                    | "permission.list"
                    | "form.list"
                    | "question.list"
                    | "session.review.list"
                    | "guardrail.request.list"
                    | "decision.list"
                    | "session.diff"
                    | "project.list"
                    | "dots.threads" => Ok(workspace_support::success(
                        request,
                        if op.diagnostic_name == "dots.threads" {
                            json!({"data":{"dotID":"dot_1","rootThreadID":"thr_root","threads":[],"tasks":[]}})
                        } else {
                            json!({"data":[]})
                        },
                    )),
                    _ => Err(ClientError::Unavailable),
                }
            })
        });

        let (event_tx, event_rx) = async_channel::unbounded();
        event_tx
            .try_send(ClientEvent::Connected {
                connection_epoch: "tracks".into(),
                source_epoch: "source".into(),
            })
            .unwrap();
        let live_sessions = Arc::new(Mutex::new(Vec::new()));
        let directory = std::env::temp_dir().join(format!(
            "ycoding-desktop-live-sessions-{}-{}",
            std::process::id(),
            new_id("t").unwrap()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let fixture = Fixture(directory);
        let app = DesktopApplication::start(
            Arc::new(Backend),
            Arc::new(Factory(Arc::new(EventTransport {
                script: script.clone(),
                events: Arc::new(maitake_sync::Mutex::new(event_rx)),
                live_sessions: live_sessions.clone(),
            }))),
            fixture.0.join("preferences.json"),
            Some("/work".into()),
        )
        .unwrap();
        app.submit(Intent::Connect(ui::Selection::Shared {
            endpoint: Some("https://example.test".into()),
        }))
        .unwrap();

        let wait_live = |expected: Vec<String>| {
            let live = live_sessions.clone();
            async move {
                crate::runtime::timeout(Duration::from_secs(5), async {
                    loop {
                        if live.lock().unwrap().last() == Some(&expected) {
                            break;
                        }
                        crate::runtime::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .unwrap();
            }
        };

        let revision = crate::runtime::timeout(Duration::from_secs(5), async {
            loop {
                let state = app.snapshot();
                if let Some(rev) = state.connection.revision()
                    && matches!(&state.sessions, ui::Read::Ready(_))
                {
                    break rev;
                }
                crate::runtime::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        wait_live(Vec::new()).await;

        let before_notice = list_calls.load(Ordering::SeqCst);
        event_tx
            .try_send(ClientEvent::Event(
                json!({
                    "kind": "INDEX_NOTICE_SESSION_STATE",
                    "session_id": "ses_bg",
                    "state": "INDEX_SESSION_STATE_RUNNING",
                    "event_type": "session.status"
                })
                .to_string(),
            ))
            .unwrap();
        crate::runtime::timeout(Duration::from_secs(5), async {
            while list_calls.load(Ordering::SeqCst) <= before_notice {
                crate::runtime::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(live_sessions.lock().unwrap().last(), Some(&Vec::new()));

        app.submit(Intent::SelectSession {
            revision,
            session_id: "ses_a".into(),
        })
        .unwrap();
        wait_live(vec!["ses_a".into()]).await;

        let secondary = app.meeting_window().unwrap();
        let (wake, changes) = async_channel::bounded(1);
        assert!(secondary.watch(wake));
        secondary.submit(Intent::MeetingWindow(true)).unwrap();
        secondary
            .submit(Intent::Meeting(Box::new(crate::meeting::Request {
                directory: "/work".into(),
                revision,
                epoch: secondary.snapshot().meeting.epoch,
                id: None,
                command: crate::meeting::Command::Load,
            })))
            .unwrap();
        wait_live(vec!["ses_a".into(), "ses_b".into()]).await;
        assert!(changes.try_recv().is_ok());
        assert_eq!(
            secondary.snapshot().chat.selected_session.as_deref(),
            Some("ses_b")
        );
        assert_eq!(secondary.snapshot().meeting.session(), Some("ses_b"));
        assert_eq!(
            app.snapshot().chat.selected_session.as_deref(),
            Some("ses_a")
        );
        assert!(app.snapshot().meeting.room.is_none());

        app.submit(Intent::SelectSession {
            revision,
            session_id: "ses_b".into(),
        })
        .unwrap();
        wait_live(vec!["ses_b".into()]).await;

        secondary.submit(Intent::NewChat).unwrap();
        crate::runtime::timeout(Duration::from_secs(5), async {
            while secondary.snapshot().meeting.session().is_some() {
                changes.recv().await.unwrap();
            }
        })
        .await
        .unwrap();
        assert!(
            secondary.snapshot().chat.selected_session.is_none(),
            "Choosing a model for a new meeting must not change the previous Session"
        );
        assert!(secondary.snapshot().meeting.room.is_none());
        assert_eq!(
            app.snapshot().chat.selected_session.as_deref(),
            Some("ses_b")
        );
        let meeting_calls = || {
            script
                .calls()
                .iter()
                .map(|request| {
                    workspace_support::operation(request)
                        .diagnostic_name
                        .as_str()
                })
                .filter(|name| name.starts_with("meeting."))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            meeting_calls(),
            [
                "meeting.capabilities",
                "meeting.snapshot",
                "meeting.intelligence"
            ]
        );
        let direct = crate::meeting::Request {
            directory: "/work".into(),
            revision,
            epoch: secondary.snapshot().meeting.epoch,
            id: None,
            command: crate::meeting::Command::Start(
                Box::default(),
                Some(crate::meeting::Join {
                    url: "abc-defg-hij".into(),
                    mode: crate::meeting::Mode::default(),
                    speaking: false,
                }),
            ),
        };
        for _ in 0..2 {
            secondary
                .submit(Intent::Meeting(Box::new(direct.clone())))
                .unwrap();
        }
        crate::runtime::timeout(Duration::from_secs(5), async {
            while !secondary
                .snapshot()
                .meeting
                .room
                .as_ref()
                .is_some_and(|room| room.phase == "denied")
            {
                changes.recv().await.unwrap();
            }
        })
        .await
        .unwrap();
        assert_eq!(secondary.snapshot().meeting.session(), Some("ses_bg"));
        assert_eq!(&meeting_calls()[3..], &["meeting.start", "meeting.join"]);
        secondary.submit(Intent::NewChat).unwrap();
        crate::runtime::timeout(Duration::from_secs(5), async {
            while secondary.snapshot().meeting.room.is_some() {
                changes.recv().await.unwrap();
            }
        })
        .await
        .unwrap();
        wait_live(vec!["ses_b".into()]).await;
        secondary.submit(Intent::MeetingWindow(false)).unwrap();
        crate::runtime::timeout(Duration::from_secs(5), async {
            while secondary.snapshot().meeting.connection.is_some() {
                changes.recv().await.unwrap();
            }
        })
        .await
        .unwrap();
        assert_eq!(
            live_sessions.lock().unwrap().last(),
            Some(&vec!["ses_b".to_owned()])
        );
        assert_eq!(app.snapshot().connection.revision(), Some(revision));
        app.submit(Intent::NewChat).unwrap();
        wait_live(Vec::new()).await;

        let prepared_overview = |state: &ui::State| {
            matches!(&state.usage, ui::Read::Ready(report)
                if report.value.freshness != crate::usage::Freshness::Stale
                    && report.value.ledger.as_ref().is_some_and(|ledger| ledger.steps == Some(2)))
        };
        let settle = |calls: usize| {
            let app = &app;
            let usage_calls = &usage_calls;
            async move {
                crate::runtime::timeout(Duration::from_secs(5), async {
                    while usage_calls.load(Ordering::SeqCst) < calls
                        || matches!(app.snapshot().usage, ui::Read::Loading)
                    {
                        crate::runtime::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .unwrap();
            }
        };
        app.submit(Intent::Show(ui::Page::Usage)).unwrap();
        crate::runtime::timeout(Duration::from_secs(5), async {
            while !prepared_overview(&app.snapshot()) {
                crate::runtime::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("opening Usage reads the prepared Overview without forcing a refresh");
        assert_eq!(usage_calls.load(Ordering::SeqCst), 1);
        assert_eq!(usage_refreshes.load(Ordering::SeqCst), 0);
        for view in [crate::usage::View::Daily, crate::usage::View::Overview] {
            let before = usage_calls.load(Ordering::SeqCst);
            app.submit(Intent::Usage(crate::usage::Control::Select(view)))
                .unwrap();
            settle(before + 1).await;
            assert_eq!(
                usage_refreshes.load(Ordering::SeqCst),
                0,
                "switching to {view:?} must read the prepared projection"
            );
        }
        let before = usage_calls.load(Ordering::SeqCst);
        app.submit(Intent::Usage(crate::usage::Control::Refresh))
            .unwrap();
        settle(before + 1).await;
        assert_eq!(usage_refreshes.load(Ordering::SeqCst), 1);
        assert!(
            matches!(&app.snapshot().usage, ui::Read::Ready(report)
                if report.value.preparing
                    && report.value.freshness != crate::usage::Freshness::Stale
                    && report.value.ledger.as_ref().is_some_and(|ledger| ledger.steps == Some(2))),
            "an explicit refresh keeps the saved report visible while it updates"
        );
        let before = usage_calls.load(Ordering::SeqCst);
        event_tx
            .try_send(ClientEvent::Event(
                json!({"kind":"INDEX_NOTICE_USAGE_UPDATED"}).to_string(),
            ))
            .unwrap();
        settle(before + 1).await;
        crate::runtime::timeout(Duration::from_secs(5), async {
            while !prepared_overview(&app.snapshot()) {
                crate::runtime::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(usage_refreshes.load(Ordering::SeqCst), 1);
        app.shutdown();
    }

    fn artifact_session_snapshot() -> Value {
        let mut snapshot = transcript_snapshot(json!([]), None);
        snapshot["data"]["sourceEpoch"] = json!("source");
        snapshot["data"]["session"]["id"] = json!("ses_owner");
        snapshot["data"]["session"]["location"]["directory"] = json!("/runtime-only/workspace");
        snapshot["data"]["watermark"]["aggregateID"] = json!("ses_owner");
        snapshot
    }

    #[compio::test]
    async fn artifact_viewer_controller_consumes_runtime_v5_without_local_fs() {
        use crate::client::{
            Acquisition, Cancellation, Client, ClientError, ClientEvent, ClientFuture, Endpoint,
            Health, ManagedRegistration,
        };
        use std::{
            path::Path,
            sync::atomic::{AtomicBool, Ordering},
        };
        use ycoding_protocol::{
            OPERATIONS,
            domain_json::{self, Domain},
            v5,
        };

        struct DummyBackend;
        impl Backend for DummyBackend {
            fn version(&self) -> &str {
                APP_VERSION
            }
            fn prepare(
                &self,
            ) -> ClientFuture<
                '_,
                Result<crate::resources::VerifiedRuntime, crate::backend::BackendError>,
            > {
                panic!("unexpected backend prepare")
            }
            fn spawn(
                &self,
                _: &crate::resources::VerifiedRuntime,
            ) -> Result<crate::backend::Spawned, crate::backend::BackendError> {
                panic!("unexpected backend spawn")
            }
        }

        fn to_domain(value: Value) -> Domain {
            match value {
                Value::Null => Domain::Null,
                Value::Bool(v) => Domain::Bool(v),
                Value::Number(n) => Domain::Number(n.as_f64().unwrap()),
                Value::String(s) => Domain::Text(s.encode_utf16().collect()),
                Value::Array(items) => Domain::List(items.into_iter().map(to_domain).collect()),
                Value::Object(map) => Domain::Object(
                    map.into_iter()
                        .map(|(k, v)| (k.encode_utf16().collect(), to_domain(v)))
                        .collect(),
                ),
            }
        }

        fn from_domain(value: Domain) -> Value {
            match value {
                Domain::Null | Domain::Bytes(_) => Value::Null,
                Domain::Bool(v) => Value::Bool(v),
                Domain::Number(n) => {
                    if n.fract() == 0.0 && n >= 0.0 {
                        json!(n as u64)
                    } else {
                        json!(n)
                    }
                }
                Domain::Text(units) => Value::String(String::from_utf16(&units).unwrap()),
                Domain::List(items) => Value::Array(items.into_iter().map(from_domain).collect()),
                Domain::Object(entries) => Value::Object(
                    entries
                        .into_iter()
                        .map(|(k, v)| (String::from_utf16(&k).unwrap(), from_domain(v)))
                        .collect(),
                ),
            }
        }

        struct ArtifactTransport {
            connected: AtomicBool,
            recorded: Arc<Mutex<Vec<(String, Value)>>>,
        }

        impl Client for ArtifactTransport {
            fn read_attachment<'a>(
                &'a self,
                _: &'a str,
                _: &'a str,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<crate::client::AttachmentAsset, ClientError>> {
                panic!("unexpected attachment")
            }

            fn next_event(
                &self,
                cancel: Cancellation,
            ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>> {
                if !self.connected.swap(true, Ordering::SeqCst) {
                    return Box::pin(async {
                        Ok(Some(ClientEvent::Connected {
                            source_epoch: "source".into(),
                            connection_epoch: "connection".into(),
                        }))
                    });
                }
                Box::pin(async move {
                    cancel.cancelled().await;
                    Err(ClientError::Cancelled)
                })
            }

            fn close(&self) -> ClientFuture<'_, Result<(), ClientError>> {
                Box::pin(async { Ok(()) })
            }

            fn request(
                &self,
                request: v5::Request,
                _: Cancellation,
            ) -> ClientFuture<'_, Result<v5::Result, ClientError>> {
                let recorded = self.recorded.clone();
                Box::pin(async move {
                    let op = OPERATIONS
                        .iter()
                        .find(|entry| entry.operation_id == request.operation_id)
                        .unwrap();
                    let decoded = domain_json::decode(&op.request_type, &request.payload).unwrap();
                    let input = from_domain(decoded);
                    let params = &input["params"];
                    let encode = |type_name: &str, domain: &Domain| {
                        domain_json::encode(
                            type_name,
                            domain,
                            ycoding_protocol::limits::BULK_MESSAGE_BYTES as usize,
                        )
                        .unwrap_or_else(|error| panic!("{type_name}: {error:?}"))
                    };
                    let ok = |value: Value| {
                        v5::result::Outcome::Success(v5::TypedPayload {
                            type_name: op.result_type.clone(),
                            payload: encode(&op.result_type, &to_domain(value)),
                        })
                    };
                    let conn_err = |code: &str, message: &str| {
                        v5::result::Outcome::Error(v5::TypedPayload {
                            type_name: "ycoding.v5.Connector_Error".into(),
                            payload: encode(
                                "ycoding.v5.Connector_Error",
                                &to_domain(json!({ "code": code, "message": message })),
                            ),
                        })
                    };

                    if op.diagnostic_name.starts_with("session.artifact.") {
                        recorded
                            .lock()
                            .unwrap()
                            .push((op.diagnostic_name.clone(), input.clone()));
                    }

                    let outcome = match op.diagnostic_name.as_str() {
                        "session.artifact.resolve" => match params["path"].as_str().unwrap_or("") {
                            "~/.ycoding/data/tasks/ses_owner/evidence-run4/" => ok(json!({
                                "artifactID": "task:ses_owner:evidence-run4",
                                "ownerSessionID": "ses_owner",
                                "displayName": "evidence-run4",
                                "resolvedPath": "/runtime-only/tasks/ses_owner/evidence-run4",
                                "kind": "directory",
                                "mime": "inode/directory",
                                "size": 0,
                                "modifiedMs": 100,
                                "revision": "dir:v1",
                                "status": "ready",
                                "reportEntry": "report/summary.txt",
                                "entryCount": 312,
                                "actions": ["browse"]
                            })),
                            "~/.ycoding/data/tasks/ses_other/secret/" => {
                                conn_err("forbidden", "Artifact path is not allowed")
                            }
                            "~/.ycoding/data/tasks/ses_owner/expired/" => ok(json!({
                                "artifactID": "task:ses_owner:expired",
                                "ownerSessionID": "ses_owner",
                                "displayName": "expired",
                                "resolvedPath": "/runtime-only/tasks/ses_owner/expired",
                                "kind": "directory",
                                "mime": "inode/directory",
                                "size": 0,
                                "modifiedMs": 100,
                                "revision": "dir:expired",
                                "status": "expired",
                                "actions": []
                            })),
                            "~/.ycoding/data/tasks/ses_owner/generating/" => ok(json!({
                                "artifactID": "task:ses_owner:generating",
                                "ownerSessionID": "ses_owner",
                                "displayName": "generating",
                                "resolvedPath": "/runtime-only/tasks/ses_owner/generating",
                                "kind": "directory",
                                "mime": "inode/directory",
                                "size": 0,
                                "modifiedMs": 100,
                                "revision": "dir:gen",
                                "status": "generating",
                                "actions": []
                            })),
                            _ => conn_err("not_found", "Artifact not found"),
                        },
                        "session.artifact.list" => {
                            assert_eq!(
                                params["artifactID"].as_str(),
                                Some("task:ses_owner:evidence-run4")
                            );
                            assert_eq!(
                                params["path"].as_str(),
                                Some("/runtime-only/tasks/ses_owner/evidence-run4")
                            );
                            if params["kind"].as_str() == Some("video") {
                                ok(json!({
                                    "artifactID": "task:ses_owner:evidence-run4",
                                    "revision": if params["cursor"].is_string() { "dir:v2" } else { "dir:v1" },
                                    "nextCursor": "v1:f:video-page-1",
                                    "subpath": "",
                                    "totalCount": 28,
                                    "items": [{
                                        "path": if params["cursor"].is_string() { "videos/run-02.webm" } else { "videos/run-01.webm" },
                                        "name": "run-01.webm",
                                        "kind": "video",
                                        "mime": "video/webm",
                                        "size": 4096,
                                        "modifiedMs": 101,
                                        "revision": "v1:4096:101"
                                    }],
                                    "reportEntry": "report/summary.txt"
                                }))
                            } else if params["cursor"].as_str() == Some("v1:f:page-1-end") {
                                ok(json!({
                                    "artifactID": "task:ses_owner:evidence-run4",
                                    "revision": "dir:v1",
                                    "subpath": "",
                                    "totalCount": 312,
                                    "items": [{
                                        "path": "report/summary.txt",
                                        "name": "summary.txt",
                                        "kind": "report",
                                        "mime": "text/plain",
                                        "size": 18,
                                        "modifiedMs": 102,
                                        "revision": "v1:18:102"
                                    }],
                                    "reportEntry": "report/summary.txt"
                                }))
                            } else {
                                ok(json!({
                                    "artifactID": "task:ses_owner:evidence-run4",
                                    "revision": "dir:v1",
                                    "subpath": "",
                                    "totalCount": 312,
                                    "items": [{
                                        "path": "screenshots/shot-001.png",
                                        "name": "shot-001.png",
                                        "kind": "image",
                                        "mime": "image/png",
                                        "size": 128,
                                        "modifiedMs": 100,
                                        "revision": "v1:128:100"
                                    }],
                                    "nextCursor": "v1:f:page-1-end",
                                    "reportEntry": "report/summary.txt"
                                }))
                            }
                        }
                        "session.artifact.read" => {
                            assert_eq!(
                                params["artifactID"].as_str(),
                                Some("task:ses_owner:evidence-run4")
                            );
                            assert_eq!(
                                params["path"].as_str(),
                                Some("/runtime-only/tasks/ses_owner/evidence-run4")
                            );
                            if params["resource"].as_str() == Some("report/summary.txt")
                                && params["expectedRevision"].as_str() == Some("v1:18:102")
                            {
                                let domain = Domain::Object(vec![
                                    (
                                        "data".encode_utf16().collect(),
                                        Domain::Bytes(b"verified report ok".to_vec()),
                                    ),
                                    ("size".encode_utf16().collect(), Domain::Number(18.0)),
                                    (
                                        "revision".encode_utf16().collect(),
                                        Domain::Text("v1:18:102".encode_utf16().collect()),
                                    ),
                                    (
                                        "mime".encode_utf16().collect(),
                                        Domain::Text("text/plain".encode_utf16().collect()),
                                    ),
                                ]);
                                v5::result::Outcome::Success(v5::TypedPayload {
                                    type_name: op.result_type.clone(),
                                    payload: encode(&op.result_type, &domain),
                                })
                            } else if params["expectedRevision"].as_str() == Some("v1:18:stale") {
                                conn_err(
                                    "invalid_message",
                                    "Artifact revision changed. Refresh the preview.",
                                )
                            } else {
                                panic!("unexpected artifact.read params: {params}")
                            }
                        }
                        "session.list" => ok(json!({ "data": { "data": [], "cursor": {} } })),
                        "session.outstanding" => {
                            ok(json!({ "data": [], "running": [], "failed": [], "lost": [] }))
                        }
                        "session.get" => {
                            ok(json!({"data": artifact_session_snapshot()["data"]["session"]}))
                        }
                        "session.snapshot" => ok(artifact_session_snapshot()),
                        "session.pending.list"
                        | "permission.list"
                        | "form.list"
                        | "question.list"
                        | "session.review.list"
                        | "guardrail.request.list"
                        | "decision.list"
                        | "session.diff" => ok(json!({ "data": [] })),
                        _ => return Err(ClientError::Unavailable),
                    };
                    Ok(v5::Result {
                        request_id: request.request_id,
                        operation_id: request.operation_id,
                        settlement: op.settlement,
                        outcome: Some(outcome),
                    })
                })
            }
        }

        struct Factory(Arc<ArtifactTransport>);
        impl ClientFactory for Factory {
            fn acquire<'a>(
                &'a self,
                _: &'a Endpoint,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<Acquisition, ClientError>> {
                Box::pin(async {
                    Ok(Acquisition {
                        health: Health {
                            version: APP_VERSION.into(),
                            pid: 77,
                            source_epoch: "source".into(),
                        },
                        client: self.0.clone(),
                    })
                })
            }
            fn discover_managed<'a>(
                &'a self,
                _: &'a crate::resources::VerifiedRuntime,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<ManagedRegistration, ClientError>> {
                panic!("unexpected discovery")
            }
            fn ensure_managed<'a>(
                &'a self,
                _: &'a crate::resources::VerifiedRuntime,
                _: &'a Path,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<(), ClientError>> {
                panic!("unexpected service start")
            }
        }

        let recorded = Arc::new(Mutex::new(Vec::new()));
        let app = DesktopApplication::start(
            Arc::new(DummyBackend),
            Arc::new(Factory(Arc::new(ArtifactTransport {
                connected: AtomicBool::new(false),
                recorded: recorded.clone(),
            }))),
            PathBuf::from("/dev/null/preferences"),
            None,
        )
        .unwrap();
        app.submit(Intent::Connect(ui::Selection::Shared {
            endpoint: Some("https://example.test".into()),
        }))
        .unwrap();
        let revision = crate::runtime::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(rev) = app.snapshot().connection.revision() {
                    break rev;
                }
                crate::runtime::yield_now().await;
            }
        })
        .await
        .unwrap();
        app.submit(Intent::SelectSession {
            revision,
            session_id: "ses_owner".into(),
        })
        .unwrap();
        crate::runtime::timeout(Duration::from_secs(5), async {
            while app.snapshot().chat.selected_session.as_deref() != Some("ses_owner") {
                crate::runtime::yield_now().await;
            }
        })
        .await
        .unwrap();

        app.submit(Intent::Artifact(crate::artifact::Command::Open {
            revision,
            session_id: "ses_owner".into(),
            path: "~/.ycoding/data/tasks/ses_owner/evidence-run4/".into(),
        }))
        .unwrap();
        let opened = crate::runtime::timeout(Duration::from_secs(5), async {
            loop {
                let state = app.snapshot();
                if matches!(
                    state.chat.artifact.as_ref().map(|a| &a.content),
                    Some(crate::artifact::ViewerContent::Folder { entries, .. }) if !entries.is_empty()
                ) {
                    break state;
                }
                crate::runtime::yield_now().await;
            }
        })
        .await
        .unwrap();
        let Some(artifact) = opened.chat.artifact.as_ref() else {
            panic!("missing opened artifact");
        };
        assert_eq!(
            artifact.resolved.as_ref().unwrap().resolved_path,
            "/runtime-only/tasks/ses_owner/evidence-run4"
        );
        match &artifact.content {
            crate::artifact::ViewerContent::Folder {
                entries,
                total_count,
                next_cursor,
                ..
            } => {
                assert_eq!(*total_count, 312);
                assert_eq!(entries.len(), 1);
                assert_eq!(next_cursor.as_deref(), Some("v1:f:page-1-end"));
            }
            other => panic!("expected folder content, got {other:?}"),
        }

        app.submit(Intent::Artifact(crate::artifact::Command::LoadMore {
            revision,
            session_id: "ses_owner".into(),
        }))
        .unwrap();
        let paged = crate::runtime::timeout(Duration::from_secs(5), async {
            loop {
                let state = app.snapshot();
                if matches!(
                    state.chat.artifact.as_ref().map(|a| &a.content),
                    Some(crate::artifact::ViewerContent::Folder { entries, .. }) if entries.len() == 2
                ) {
                    break state;
                }
                crate::runtime::yield_now().await;
            }
        })
        .await
        .unwrap();
        let report_entry = match &paged.chat.artifact.as_ref().unwrap().content {
            crate::artifact::ViewerContent::Folder { entries, .. } => entries[1].clone(),
            other => panic!("expected paged folder, got {other:?}"),
        };

        app.submit(Intent::Artifact(crate::artifact::Command::SelectEntry {
            revision,
            session_id: "ses_owner".into(),
            entry: report_entry.clone(),
        }))
        .unwrap();
        let previewed = crate::runtime::timeout(Duration::from_secs(5), async {
            loop {
                let state = app.snapshot();
                if matches!(
                    state.chat.artifact.as_ref().map(|a| &a.content),
                    Some(crate::artifact::ViewerContent::Folder {
                        selected: Some(crate::artifact::SelectedFileState::Ready(_)),
                        ..
                    })
                ) {
                    break state;
                }
                crate::runtime::yield_now().await;
            }
        })
        .await
        .unwrap();
        match &previewed.chat.artifact.as_ref().unwrap().content {
            crate::artifact::ViewerContent::Folder {
                selected: Some(crate::artifact::SelectedFileState::Ready(preview)),
                ..
            } => {
                assert_eq!(preview.rel_path, "report/summary.txt");
                assert_eq!(
                    preview.body,
                    crate::artifact::FileBody::Text {
                        text: "verified report ok".into(),
                        truncated: false,
                    }
                );
            }
            other => panic!("expected text preview, got {other:?}"),
        }

        let mut stale_entry = report_entry;
        stale_entry.revision = "v1:18:stale".into();
        app.submit(Intent::Artifact(crate::artifact::Command::SelectEntry {
            revision,
            session_id: "ses_owner".into(),
            entry: stale_entry,
        }))
        .unwrap();
        crate::runtime::timeout(Duration::from_secs(5), async {
            loop {
                let state = app.snapshot();
                if matches!(
                    state.chat.artifact.as_ref().map(|a| &a.content),
                    Some(crate::artifact::ViewerContent::Folder {
                        selected: Some(crate::artifact::SelectedFileState::Error { error, .. }),
                        ..
                    }) if error.kind == crate::artifact::ArtifactErrorKind::Changed
                ) {
                    break;
                }
                crate::runtime::yield_now().await;
            }
        })
        .await
        .unwrap();

        app.submit(Intent::Artifact(crate::artifact::Command::Browse {
            revision,
            session_id: "ses_owner".into(),
            subpath: String::new(),
            kind_filter: "video".into(),
            query: String::new(),
        }))
        .unwrap();
        crate::runtime::timeout(Duration::from_secs(5), async {
            loop {
                let state = app.snapshot();
                if matches!(
                    state.chat.artifact.as_ref().map(|a| &a.content),
                    Some(crate::artifact::ViewerContent::Folder {
                        total_count: 28,
                        kind_filter,
                        ..
                    }) if kind_filter == "video"
                ) {
                    break;
                }
                crate::runtime::yield_now().await;
            }
        })
        .await
        .unwrap();

        app.submit(Intent::Artifact(crate::artifact::Command::LoadMore {
            revision,
            session_id: "ses_owner".into(),
        }))
        .unwrap();
        crate::runtime::timeout(Duration::from_secs(5), async {
            loop {
                let state = app.snapshot();
                match state.chat.artifact.as_ref().map(|a| &a.content) {
                    Some(crate::artifact::ViewerContent::Error(error)) => {
                        assert_eq!(error.kind, crate::artifact::ArtifactErrorKind::Changed);
                        break;
                    }
                    Some(crate::artifact::ViewerContent::Folder { entries, .. }) => {
                        assert_eq!(
                            entries.len(),
                            1,
                            "must not append a different directory revision"
                        );
                    }
                    _ => panic!("unexpected viewer state"),
                }
                crate::runtime::yield_now().await;
            }
        })
        .await
        .unwrap();

        for (path, expected_kind) in [
            (
                "~/.ycoding/data/tasks/ses_other/secret/",
                crate::artifact::ArtifactErrorKind::Denied,
            ),
            (
                "~/.ycoding/data/tasks/ses_owner/expired/",
                crate::artifact::ArtifactErrorKind::Expired,
            ),
            (
                "~/.ycoding/data/tasks/ses_owner/generating/",
                crate::artifact::ArtifactErrorKind::Generating,
            ),
            (
                "~/.ycoding/data/tasks/ses_owner/missing/",
                crate::artifact::ArtifactErrorKind::Missing,
            ),
        ] {
            app.submit(Intent::Artifact(crate::artifact::Command::Open {
                revision,
                session_id: "ses_owner".into(),
                path: path.into(),
            }))
            .unwrap();
            crate::runtime::timeout(Duration::from_secs(5), async {
                loop {
                    let state = app.snapshot();
                    if matches!(
                        state.chat.artifact.as_ref().map(|a| &a.content),
                        Some(crate::artifact::ViewerContent::Error(err)) if err.kind == expected_kind
                    ) {
                        break;
                    }
                    crate::runtime::yield_now().await;
                }
            })
            .await
            .unwrap();
        }

        app.submit(Intent::NewChat).unwrap();
        crate::runtime::timeout(Duration::from_secs(5), async {
            while app.snapshot().chat.artifact.is_some() {
                crate::runtime::yield_now().await;
            }
        })
        .await
        .unwrap();

        let ops: Vec<String> = recorded
            .lock()
            .unwrap()
            .iter()
            .map(|(op, _)| op.clone())
            .collect();
        assert_eq!(
            &ops[..5],
            &[
                "session.artifact.resolve",
                "session.artifact.list",
                "session.artifact.list",
                "session.artifact.read",
                "session.artifact.read",
            ]
        );
        app.shutdown();
    }

    #[compio::test]
    async fn desktop_artifact_save_original_streams_chunks_verifies_revision_and_never_overwrites()
    {
        use crate::client::{
            Acquisition, Cancellation, Client, ClientError, ClientEvent, ClientFuture, Endpoint,
            Health, ManagedRegistration,
        };
        use std::{
            os::unix::fs::PermissionsExt,
            path::Path,
            sync::atomic::{AtomicBool, Ordering},
        };
        use ycoding_protocol::{
            OPERATIONS,
            domain_json::{self, Domain},
            v5,
        };

        struct DummyBackend;
        impl Backend for DummyBackend {
            fn version(&self) -> &str {
                APP_VERSION
            }
            fn prepare(
                &self,
            ) -> ClientFuture<
                '_,
                Result<crate::resources::VerifiedRuntime, crate::backend::BackendError>,
            > {
                panic!("unexpected backend prepare")
            }
            fn spawn(
                &self,
                _: &crate::resources::VerifiedRuntime,
            ) -> Result<crate::backend::Spawned, crate::backend::BackendError> {
                panic!("unexpected backend spawn")
            }
        }

        fn to_domain(value: Value) -> Domain {
            match value {
                Value::Null => Domain::Null,
                Value::Bool(v) => Domain::Bool(v),
                Value::Number(v) => Domain::Number(v.as_f64().unwrap()),
                Value::String(v) => Domain::Text(v.encode_utf16().collect()),
                Value::Array(items) => Domain::List(items.into_iter().map(to_domain).collect()),
                Value::Object(map) => Domain::Object(
                    map.into_iter()
                        .map(|(k, v)| (k.encode_utf16().collect(), to_domain(v)))
                        .collect(),
                ),
            }
        }

        fn from_domain(value: Domain) -> Value {
            match value {
                Domain::Null => Value::Null,
                Domain::Bool(v) => Value::Bool(v),
                Domain::Bytes(bytes) => Value::Array(bytes.into_iter().map(Value::from).collect()),
                Domain::Number(n) => {
                    if n.fract() == 0.0 && n >= 0.0 && n <= u64::MAX as f64 {
                        json!(n as u64)
                    } else {
                        json!(n)
                    }
                }
                Domain::Text(units) => Value::String(String::from_utf16(&units).unwrap()),
                Domain::List(items) => Value::Array(items.into_iter().map(from_domain).collect()),
                Domain::Object(entries) => Value::Object(
                    entries
                        .into_iter()
                        .map(|(k, v)| (String::from_utf16(&k).unwrap(), from_domain(v)))
                        .collect(),
                ),
            }
        }

        let payload: Vec<u8> = (0..(600 * 1024usize))
            .map(|index| ((index * 31 + 17) & 0xff) as u8)
            .collect();

        type ArtifactReadLog = Arc<Mutex<Vec<(u64, u64, Option<String>)>>>;

        struct SaveArtifactTransport {
            connected: AtomicBool,
            payload: Arc<Vec<u8>>,
            read_calls: ArtifactReadLog,
            mode: Arc<Mutex<String>>,
        }

        impl Client for SaveArtifactTransport {
            fn read_attachment<'a>(
                &'a self,
                _: &'a str,
                _: &'a str,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<crate::client::AttachmentAsset, ClientError>> {
                panic!("unexpected attachment")
            }

            fn next_event(
                &self,
                cancel: Cancellation,
            ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>> {
                if !self.connected.swap(true, Ordering::SeqCst) {
                    return Box::pin(async {
                        Ok(Some(ClientEvent::Connected {
                            source_epoch: "source".into(),
                            connection_epoch: "connection".into(),
                        }))
                    });
                }
                Box::pin(async move {
                    cancel.cancelled().await;
                    Err(ClientError::Cancelled)
                })
            }

            fn close(&self) -> ClientFuture<'_, Result<(), ClientError>> {
                Box::pin(async { Ok(()) })
            }

            fn request(
                &self,
                request: v5::Request,
                _: Cancellation,
            ) -> ClientFuture<'_, Result<v5::Result, ClientError>> {
                let payload = self.payload.clone();
                let read_calls = self.read_calls.clone();
                let mode = self.mode.clone();
                Box::pin(async move {
                    let op = OPERATIONS
                        .iter()
                        .find(|entry| entry.operation_id == request.operation_id)
                        .unwrap();
                    let decoded = domain_json::decode(&op.request_type, &request.payload).unwrap();
                    let input = from_domain(decoded);
                    let params = &input["params"];
                    let encode = |type_name: &str, domain: &Domain| {
                        domain_json::encode(
                            type_name,
                            domain,
                            ycoding_protocol::limits::BULK_MESSAGE_BYTES as usize,
                        )
                        .unwrap_or_else(|error| panic!("{type_name}: {error:?}"))
                    };
                    let ok = |value: Value| {
                        v5::result::Outcome::Success(v5::TypedPayload {
                            type_name: op.result_type.clone(),
                            payload: encode(&op.result_type, &to_domain(value)),
                        })
                    };
                    let conn_err = |code: &str, message: &str| {
                        v5::result::Outcome::Error(v5::TypedPayload {
                            type_name: "ycoding.v5.Connector_Error".into(),
                            payload: encode(
                                "ycoding.v5.Connector_Error",
                                &to_domain(json!({ "code": code, "message": message })),
                            ),
                        })
                    };
                    let outcome = match op.diagnostic_name.as_str() {
                        "session.artifact.resolve" => ok(json!({
                            "artifactID": "task:ses_owner:evidence-run4",
                            "ownerSessionID": "ses_owner",
                            "displayName": "evidence-run4",
                            "resolvedPath": "/runtime-only/tasks/ses_owner/evidence-run4",
                            "kind": "directory",
                            "mime": "inode/directory",
                            "size": 0,
                            "modifiedMs": 100,
                            "revision": "dir:v1",
                            "status": "ready",
                            "entryCount": 1,
                            "actions": ["browse"]
                        })),
                        "session.artifact.list" => ok(json!({
                            "artifactID": "task:ses_owner:evidence-run4",
                            "revision": "dir:v1",
                            "subpath": "",
                            "totalCount": 1,
                            "items": [{
                                "path": "videos/01.mp4",
                                "name": "01.mp4",
                                "kind": "video",
                                "mime": "video/mp4",
                                "size": payload.len() as u64,
                                "modifiedMs": 101,
                                "revision": "v1:614400:101"
                            }]
                        })),
                        "session.artifact.read" => {
                            let offset = params["offset"].as_u64().unwrap();
                            let length = params["length"].as_u64().unwrap();
                            let expected = params["expectedRevision"].as_str().map(str::to_owned);
                            read_calls
                                .lock()
                                .unwrap()
                                .push((offset, length, expected.clone()));
                            let current_mode = mode.lock().unwrap().clone();
                            if current_mode == "denied" {
                                conn_err("forbidden", "Artifact path is not allowed")
                            } else if current_mode == "change_second_chunk" && offset > 0 {
                                conn_err(
                                    "invalid_message",
                                    "Artifact revision changed. Refresh the preview.",
                                )
                            } else {
                                assert!(
                                    length <= u64::from(crate::artifact::MAX_ARTIFACT_READ_BYTES)
                                );
                                let start = usize::try_from(offset).unwrap().min(payload.len());
                                let end = start
                                    .saturating_add(usize::try_from(length).unwrap())
                                    .min(payload.len());
                                let domain = Domain::Object(vec![
                                    (
                                        "data".encode_utf16().collect(),
                                        Domain::Bytes(payload[start..end].to_vec()),
                                    ),
                                    (
                                        "size".encode_utf16().collect(),
                                        Domain::Number(payload.len() as f64),
                                    ),
                                    (
                                        "revision".encode_utf16().collect(),
                                        Domain::Text("v1:614400:101".encode_utf16().collect()),
                                    ),
                                    (
                                        "mime".encode_utf16().collect(),
                                        Domain::Text("video/mp4".encode_utf16().collect()),
                                    ),
                                ]);
                                v5::result::Outcome::Success(v5::TypedPayload {
                                    type_name: op.result_type.clone(),
                                    payload: encode(&op.result_type, &domain),
                                })
                            }
                        }
                        "session.list" => ok(json!({ "data": { "data": [], "cursor": {} } })),
                        "session.outstanding" => {
                            ok(json!({ "data": [], "running": [], "failed": [], "lost": [] }))
                        }
                        "session.get" => {
                            ok(json!({"data": artifact_session_snapshot()["data"]["session"]}))
                        }
                        "session.snapshot" => ok(artifact_session_snapshot()),
                        "session.pending.list"
                        | "permission.list"
                        | "form.list"
                        | "question.list"
                        | "session.review.list"
                        | "guardrail.request.list"
                        | "decision.list"
                        | "session.diff" => ok(json!({ "data": [] })),
                        _ => return Err(ClientError::Unavailable),
                    };
                    Ok(v5::Result {
                        request_id: request.request_id,
                        operation_id: request.operation_id,
                        settlement: op.settlement,
                        outcome: Some(outcome),
                    })
                })
            }
        }

        struct Factory(Arc<SaveArtifactTransport>);
        impl ClientFactory for Factory {
            fn acquire<'a>(
                &'a self,
                _: &'a Endpoint,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<Acquisition, ClientError>> {
                Box::pin(async {
                    Ok(Acquisition {
                        health: Health {
                            version: APP_VERSION.into(),
                            pid: 77,
                            source_epoch: "source".into(),
                        },
                        client: self.0.clone(),
                    })
                })
            }
            fn discover_managed<'a>(
                &'a self,
                _: &'a crate::resources::VerifiedRuntime,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<ManagedRegistration, ClientError>> {
                panic!("unexpected discovery")
            }
            fn ensure_managed<'a>(
                &'a self,
                _: &'a crate::resources::VerifiedRuntime,
                _: &'a Path,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<(), ClientError>> {
                panic!("unexpected service start")
            }
        }

        let dir = std::env::temp_dir().join(format!(
            "ycoding-desktop-artifact-save-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let read_calls = Arc::new(Mutex::new(Vec::new()));
        let mode = Arc::new(Mutex::new(String::from("ok")));
        let transport = Arc::new(SaveArtifactTransport {
            connected: AtomicBool::new(false),
            payload: Arc::new(payload.clone()),
            read_calls: read_calls.clone(),
            mode: mode.clone(),
        });
        let app = DesktopApplication::start(
            Arc::new(DummyBackend),
            Arc::new(Factory(transport)),
            PathBuf::from("/dev/null/preferences"),
            None,
        )
        .unwrap();
        app.submit(Intent::Connect(ui::Selection::Shared {
            endpoint: Some("https://example.test".into()),
        }))
        .unwrap();
        let revision = crate::runtime::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(rev) = app.snapshot().connection.revision() {
                    break rev;
                }
                crate::runtime::yield_now().await;
            }
        })
        .await
        .unwrap();
        app.submit(Intent::SelectSession {
            revision,
            session_id: "ses_owner".into(),
        })
        .unwrap();
        crate::runtime::timeout(Duration::from_secs(5), async {
            while app.snapshot().chat.selected_session.as_deref() != Some("ses_owner") {
                crate::runtime::yield_now().await;
            }
        })
        .await
        .unwrap();

        app.submit(Intent::Artifact(crate::artifact::Command::Open {
            revision,
            session_id: "ses_owner".into(),
            path: "~/.ycoding/data/tasks/ses_owner/evidence-run4/".into(),
        }))
        .unwrap();
        let entry = crate::runtime::timeout(Duration::from_secs(5), async {
            loop {
                let state = app.snapshot();
                if let Some(crate::artifact::ViewerContent::Folder { entries, .. }) =
                    state.chat.artifact.as_ref().map(|a| &a.content)
                    && let Some(first) = entries.first()
                {
                    break first.clone();
                }
                crate::runtime::yield_now().await;
            }
        })
        .await
        .unwrap();
        app.submit(Intent::Artifact(crate::artifact::Command::SelectEntry {
            revision,
            session_id: "ses_owner".into(),
            entry,
        }))
        .unwrap();
        let target = crate::runtime::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(target) = app
                    .snapshot()
                    .chat
                    .artifact
                    .as_ref()
                    .and_then(crate::artifact::ViewerState::active_save_target)
                {
                    break target;
                }
                crate::runtime::yield_now().await;
            }
        })
        .await
        .unwrap();

        #[cfg(target_os = "macos")]
        {
            let media = app
                .snapshot()
                .chat
                .artifact
                .as_ref()
                .unwrap()
                .media_source()
                .unwrap();
            let (tx, rx) = async_channel::bounded(1);
            let offset = payload.len() - 137;
            app.media_range(
                &media,
                offset as u64,
                2048,
                Box::new(move |data| tx.try_send(data).unwrap()),
            )
            .unwrap();
            let bytes = crate::runtime::timeout(Duration::from_secs(2), rx.recv())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(bytes, payload[offset..]);
            assert_eq!(
                read_calls.lock().unwrap().last(),
                Some(&(offset as u64, 137, Some("v1:614400:101".to_owned())))
            );
            let mut stale = media;
            stale.revision += 1;
            assert!(
                app.media_range(&stale, 0, 32, Box::new(|_| panic!("stale media")))
                    .is_none()
            );
        }
        read_calls.lock().unwrap().clear();
        let saved_dest = dir.join("01.mp4");
        app.submit(Intent::Artifact(crate::artifact::Command::SaveOriginal {
            revision,
            session_id: "ses_owner".into(),
            target: target.clone(),
            destination: saved_dest.to_string_lossy().into_owned(),
        }))
        .unwrap();
        let saved_state = crate::runtime::timeout(Duration::from_secs(2), async {
            loop {
                let state = app.snapshot();
                if matches!(
                    state.chat.artifact.as_ref().and_then(|a| a.save.as_ref()),
                    Some(crate::artifact::SaveState::Saved { .. })
                ) {
                    break state;
                }
                crate::runtime::yield_now().await;
            }
        })
        .await
        .expect("SaveOriginal must settle to Saved");
        assert_eq!(std::fs::read(&saved_dest).unwrap(), payload);
        assert_eq!(
            std::fs::metadata(&saved_dest).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(
            saved_state
                .notice
                .as_deref()
                .unwrap_or("")
                .contains("Saved")
        );
        {
            let calls = read_calls.lock().unwrap();
            assert_eq!(calls.len(), 3);
            assert_eq!(calls[0].0, 0);
            assert_eq!(calls[1].0, u64::from(crate::artifact::SAVE_CHUNK_BYTES));
            assert_eq!(calls[2].0, 2 * u64::from(crate::artifact::SAVE_CHUNK_BYTES));
            assert!(
                calls
                    .iter()
                    .all(|(_, _, rev)| rev.as_deref() == Some("v1:614400:101"))
            );
        }

        app.submit(Intent::Artifact(crate::artifact::Command::SaveOriginal {
            revision,
            session_id: "ses_owner".into(),
            target: target.clone(),
            destination: saved_dest.to_string_lossy().into_owned(),
        }))
        .unwrap();
        crate::runtime::timeout(Duration::from_secs(2), async {
            loop {
                let state = app.snapshot();
                if matches!(
                    state.chat.artifact.as_ref().and_then(|a| a.save.as_ref()),
                    Some(crate::artifact::SaveState::Failed { .. })
                ) {
                    break;
                }
                crate::runtime::yield_now().await;
            }
        })
        .await
        .expect("Existing file must fail without overwriting");
        assert_eq!(std::fs::read(&saved_dest).unwrap(), payload);

        *mode.lock().unwrap() = "change_second_chunk".into();
        let changed_dest = dir.join("changed.webm");
        app.submit(Intent::Artifact(crate::artifact::Command::SaveOriginal {
            revision,
            session_id: "ses_owner".into(),
            target: target.clone(),
            destination: changed_dest.to_string_lossy().into_owned(),
        }))
        .unwrap();
        crate::runtime::timeout(Duration::from_secs(2), async {
            loop {
                let state = app.snapshot();
                if matches!(
                    state.chat.artifact.as_ref().and_then(|a| a.save.as_ref()),
                    Some(crate::artifact::SaveState::Failed { error, .. })
                        if error.kind == crate::artifact::ArtifactErrorKind::Changed
                ) {
                    break;
                }
                crate::runtime::yield_now().await;
            }
        })
        .await
        .expect("Mid-stream revision change must fail with Changed");
        assert!(!changed_dest.exists());

        *mode.lock().unwrap() = "denied".into();
        let denied_dest = dir.join("denied.webm");
        app.submit(Intent::Artifact(crate::artifact::Command::SaveOriginal {
            revision,
            session_id: "ses_owner".into(),
            target: target.clone(),
            destination: denied_dest.to_string_lossy().into_owned(),
        }))
        .unwrap();
        crate::runtime::timeout(Duration::from_secs(2), async {
            loop {
                let state = app.snapshot();
                if matches!(
                    state.chat.artifact.as_ref().and_then(|a| a.save.as_ref()),
                    Some(crate::artifact::SaveState::Failed { error, .. })
                        if error.kind == crate::artifact::ArtifactErrorKind::Denied
                ) {
                    break;
                }
                crate::runtime::yield_now().await;
            }
        })
        .await
        .expect("Revoked save must fail with Denied");
        assert!(!denied_dest.exists());

        read_calls.lock().unwrap().clear();
        let mut wrong_target = target.clone();
        wrong_target.artifact_id = "task:ses_other:secret".into();
        app.submit(Intent::Artifact(crate::artifact::Command::SaveOriginal {
            revision,
            session_id: "ses_owner".into(),
            target: wrong_target,
            destination: dir.join("never.webm").to_string_lossy().into_owned(),
        }))
        .unwrap();
        app.submit(Intent::Artifact(crate::artifact::Command::SaveOriginal {
            revision,
            session_id: "ses_owner".into(),
            target,
            destination: "relative.webm".into(),
        }))
        .unwrap();
        crate::runtime::sleep(Duration::from_millis(50)).await;
        assert!(read_calls.lock().unwrap().is_empty());
        assert!(!dir.join("never.webm").exists());

        let entries_in_dir: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries_in_dir, vec!["01.mp4".to_owned()]);

        let _ = std::fs::remove_dir_all(&dir);
        app.shutdown();
    }
}

#[cfg(test)]
mod live_voice_tests {
    use super::*;
    use crate::interaction::{Command, Generation, Owner, Platform, Status, View};
    use crate::voice::LiveControl;

    const LIVE: &str = "6f1d3c2a-8b4e-4f7a-9c1d-2e3f4a5b6c7d";

    fn controlled(session: &str) -> (Snapshot, Owner) {
        let mut state = crate::ui_state_tests::open_session(4, session);
        state.chat.selected_session = Some(session.into());
        let owner = Owner {
            revision: 4,
            session: crate::session_tools::Session {
                id: session.into(),
                directory: "/synthetic".into(),
                workspace_id: None,
                parent_id: None,
                btw: false,
                standalone: false,
            },
        };
        state.interaction = Some(View {
            owner: owner.clone(),
            local: true,
            status: ui::Read::Ready(Status::Active {
                platform: Platform::Macos,
                generation: Generation(LIVE.into()),
                label: "Selected macOS window".into(),
            }),
            revealed: None,
            preview: ui::Read::Unavailable,
            busy: None,
            notice: None,
            live: None,
            report: None,
            pill_action: None,
        });
        let snapshot = Snapshot::default();
        *lock(&snapshot) = Arc::new(state);
        (snapshot, owner)
    }

    use super::workspace_page_tests::workspace_support;

    fn backend() -> (Workspace, Arc<workspace_support::Script>) {
        use workspace_support::{operation, success};
        let script = workspace_support::Script::new(|request| {
            Box::pin(async move {
                let data = match operation(&request).diagnostic_name.as_str() {
                    "session.interaction.stop" => {
                        json!({"state":"stopped","platform":"macos","generation":LIVE,"reason":"stopped","cleanup":"complete"})
                    }
                    "session.interaction.control" => {
                        json!({"state":"active","platform":"macos","generation":LIVE,"label":"Synthetic window"})
                    }
                    "session.interaction.status" => {
                        json!({"state":"active","platform":"macos","generation":LIVE,"label":"Synthetic window"})
                    }
                    other => panic!("unexpected {other}"),
                };
                Ok(success(request, json!({"data":data})))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(4, script.clone()).unwrap();
        (workspace, script)
    }

    fn sent(script: &workspace_support::Script) -> Vec<String> {
        script
            .calls()
            .iter()
            .map(|call| {
                let name = workspace_support::operation(call).diagnostic_name.clone();
                let data = workspace_support::request_data(call);
                format!("{name} {data:?}")
            })
            .collect()
    }

    fn steer(text: &str) -> Command {
        Command::Steer {
            generation: Generation(LIVE.into()),
            text: text.into(),
            spoken: true,
        }
    }

    #[compio::test]
    async fn spoken_stop_reaches_the_backend_past_a_full_stalled_command_queue() {
        let (snapshot, owner) = controlled("ses_live");
        let scope = crate::voice::Scope::current(&lock(&snapshot)).unwrap();
        let (workspace, script) = backend();
        let (commands, stalled) = async_channel::bounded(64);
        for n in 0..64 {
            commands
                .try_send(Intent::Interaction(
                    owner.clone(),
                    steer(&format!("step {n}")),
                ))
                .unwrap();
        }
        assert!(commands.is_full());
        let (safety, woken) = crate::live_control::Safety::new();
        crate::runtime::spawn(serve_safety(workspace.clone(), safety.clone(), woken)).detach();
        let control = LiveSessionControl {
            grant: Mutex::new(Some(Generation(LIVE.into()))),
            scope,
            snapshot: snapshot.clone(),
            commands,
            safety: safety.clone(),
        };
        control.stop_control();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !sent(&script)
            .iter()
            .any(|call| call.starts_with("session.interaction.stop"))
            && Instant::now() < deadline
        {
            crate::runtime::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            sent(&script)
                .iter()
                .filter(|call| call.starts_with("session.interaction.stop"))
                .count(),
            1,
            "Stop must reach the backend while the ordinary queue is full and unread"
        );
        let generation = Generation(LIVE.into());
        assert_eq!(
            safety.settled(&owner, &generation).await,
            Ok(Ok(())),
            "the backend confirmed the matching generation"
        );
        let mut flow = interaction::Flow::new(owner.clone(), true);
        let status = release(&mut flow, &safety).unwrap();
        flow.finish(
            status,
            interaction::Output::Status(Ok((
                Status::Active {
                    platform: Platform::Macos,
                    generation: generation.clone(),
                    label: "Synthetic window".into(),
                },
                None,
            ))),
        );
        while let Ok(Intent::Interaction(_, command)) = stalled.try_recv() {
            flow.command(command);
        }
        let mut released = vec![];
        while let Some(call) = release(&mut flow, &safety) {
            assert!(released.len() < 8, "{released:?}");
            released.push(format!("{:?}", std::mem::discriminant(&call)));
            let output = match &call {
                interaction::Call::Status => interaction::Output::Status(Ok((
                    Status::Stopped {
                        platform: Platform::Macos,
                        generation: generation.clone(),
                        reason: crate::interaction::StopReason::Stopped,
                        cleanup: crate::interaction::Cleanup::Complete,
                    },
                    None,
                ))),
                interaction::Call::Capabilities => interaction::Output::Capabilities(None),
                interaction::Call::Preview(_) => interaction::Output::Preview(None),
                interaction::Call::Mutation(command) => {
                    panic!("released {command:?} after Stop")
                }
                interaction::Call::Inhibit(generation) => {
                    panic!("released inhibit for {generation:?} after Stop")
                }
            };
            flow.finish(call, output);
        }
        assert_eq!(
            sent(&script)
                .iter()
                .filter(|call| !call.starts_with("session.interaction.stop"))
                .count(),
            0,
            "no queued correction reached the backend after Stop"
        );
    }

    #[test]
    fn speech_onset_and_the_stop_phrase_reach_only_the_scoped_live_target() {
        let (snapshot, owner) = controlled("ses_live");
        let scope = crate::voice::Scope::current(&lock(&snapshot)).unwrap();
        let (commands, sent) = async_channel::unbounded();
        let (safety, _woken) = crate::live_control::Safety::new();
        let control = LiveSessionControl {
            grant: Mutex::new(Some(Generation(LIVE.into()))),
            scope,
            snapshot: snapshot.clone(),
            commands,
            safety: safety.clone(),
        };
        let generation = Generation(LIVE.into());
        control.inhibit();
        assert_eq!(
            safety.take(),
            [crate::live_control::Urgent {
                owner: owner.clone(),
                command: Command::Inhibit(generation.clone())
            }]
        );
        control.stop_control();
        assert_eq!(
            safety.take(),
            [crate::live_control::Urgent {
                owner: owner.clone(),
                command: Command::Stop(generation.clone())
            }]
        );
        let received: Vec<_> = std::iter::from_fn(|| sent.try_recv().ok()).collect();
        assert!(
            matches!(
                received.as_slice(),
                [Intent::Interaction(first, Command::Stop(stopped))]
                    if *first == owner && *stopped == generation
            ),
            "{received:?}"
        );
        let mut replacement = lock(&snapshot).clone();
        Arc::make_mut(&mut replacement)
            .interaction
            .as_mut()
            .unwrap()
            .status = ui::Read::Ready(Status::Active {
            platform: Platform::Macos,
            generation: Generation("61c4ea38-867b-4241-b897-b43f384130ce".into()),
            label: "Replacement".into(),
        });
        *lock(&snapshot) = replacement;
        control.stop_control();
        control.inhibit();
        assert!(sent.try_recv().is_err());
        assert!(
            safety.take().is_empty(),
            "old listener cannot stop a replacement"
        );
        let (other, _) = controlled("ses_other");
        *lock(&snapshot) = lock(&other).clone();
        control.inhibit();
        control.stop_control();
        assert!(sent.try_recv().is_err(), "another Session is never steered");
        assert!(safety.take().is_empty(), "another Session is never stopped");
    }

    #[compio::test]
    async fn a_disconnected_or_closed_route_keeps_control_stopped_without_resending() {
        let (snapshot, owner) = controlled("ses_live");
        let scope = crate::voice::Scope::current(&lock(&snapshot)).unwrap();
        let generation = Generation(LIVE.into());
        let disconnected = Workspace::default();
        let (safety, woken) = crate::live_control::Safety::new();
        crate::runtime::spawn(serve_safety(disconnected, safety.clone(), woken)).detach();
        let (commands, closed) = async_channel::bounded(64);
        drop(closed);
        let control = LiveSessionControl {
            grant: Mutex::new(Some(generation.clone())),
            scope,
            snapshot,
            commands,
            safety: safety.clone(),
        };
        control.stop_control();
        assert_eq!(
            crate::runtime::timeout(Duration::from_secs(2), safety.settled(&owner, &generation))
                .await
                .unwrap(),
            Ok(Err(crate::live_control::STOP_UNCONFIRMED)),
            "an unreachable backend reports an unconfirmed Stop"
        );
        assert!(
            safety.stopped(&generation),
            "the latch survives the failure"
        );
        let mut flow = interaction::Flow::new(owner.clone(), true);
        let status = release(&mut flow, &safety).unwrap();
        flow.finish(
            status,
            interaction::Output::Status(Ok((
                Status::Active {
                    platform: Platform::Macos,
                    generation: generation.clone(),
                    label: "Synthetic window".into(),
                },
                None,
            ))),
        );
        flow.command(Command::Steer {
            generation: generation.clone(),
            text: "continue".into(),
            spoken: true,
        });
        assert!(
            !matches!(
                release(&mut flow, &safety),
                Some(interaction::Call::Mutation(Command::Steer { .. }))
            ),
            "steering never resumes after an unconfirmed Stop"
        );
        assert!(safety.take().is_empty(), "no automatic retry");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn opted_in_cloud_summaries_refuse_a_connection_without_cloud_voice_before_any_audio() {
        let (snapshot, _) = controlled("ses_live");
        update(&snapshot, |state| {
            if let Some(view) = &mut state.interaction {
                view.report = Some(crate::live_control::Report::parse(&json!({
                    "speech": {"input": "system", "output": "system", "stop_phrases": []}
                })));
            }
        });
        let scope = crate::voice::Scope::current(&lock(&snapshot)).unwrap();
        let script = workspace_support::Script::new(|_| panic!("no request expected"));
        let workspace = Workspace::default();
        workspace.connect(4, script.clone()).unwrap();
        let app = DesktopApplication {
            meeting: None,
            commands: Mutex::new(None),
            snapshot,
            workspace,
            safety: crate::live_control::Safety::new().0,
            worker: Mutex::new(None),
        };
        let prefs = crate::voice_audio::Prefs {
            source: crate::voice_audio::Source::GeminiLive,
            live_cloud: true,
            ..Default::default()
        };
        assert!(prefs.live_selection().is_some());
        let refused = match app.start_live_voice(&scope, &prefs) {
            Ok(_) => panic!("cloud summaries started without a cloud-capable connection"),
            Err(reason) => reason,
        };
        assert!(refused.contains("Voice & audio"), "{refused}");
        assert!(script.calls().is_empty());
    }

    #[compio::test]
    async fn set_execution_without_expected_updates_in_one_call_and_returns_confirmed_policy() {
        use workspace_support::{json_domain, operation, success};

        let client = workspace_support::Script::new(|request| {
            Box::pin(async move {
                let op = operation(&request);
                assert_eq!(op.diagnostic_name, "session.autonomy.set");
                assert_eq!(
                    request.payload,
                    ycoding_protocol::domain_json::encode(
                        &op.request_type,
                        &json_domain(json!({
                            "params": { "sessionID": "ses_exec" },
                            "payload": { "execution": "full_access" }
                        })),
                        ycoding_protocol::limits::BULK_MESSAGE_BYTES as usize,
                    )
                    .unwrap()
                );
                Ok(success(
                    request,
                    json!({
                        "data": {
                            "mode": "normal",
                            "permissions": "manual",
                            "guardrails": "manual",
                            "answers": "manual",
                            "effective": {
                                "permissions": "manual",
                                "guardrails": "manual",
                                "answers": "manual",
                                "inherited": {},
                                "deferred": false,
                                "guardrailsEnabled": true,
                                "execution": "full_access"
                            }
                        }
                    }),
                ))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(3, client.clone()).unwrap();
        let result = workspace
            .manage_selected_outcome(
                3,
                "ses_exec",
                SessionChange::SetExecution {
                    expected: None,
                    execution: ui::ExecutionMode::FullAccess,
                },
                || true,
            )
            .await
            .expect("execution update confirmed");
        assert_eq!(client.calls().len(), 1);
        assert_eq!(
            result.value.policy.expect("policy parsed").execution,
            ui::ExecutionMode::FullAccess
        );
    }

    #[test]
    fn priority_control_classification_matches_delete_execution_and_autonomy_only() {
        assert_eq!(
            priority_control(&ui::SessionManage::Delete),
            Some(PriorityControl::Delete)
        );
        assert_eq!(
            priority_control(&ui::SessionManage::Sandbox),
            Some(PriorityControl::Execution)
        );
        assert_eq!(
            priority_control(&ui::SessionManage::SetExecution {
                expected: None,
                execution: ui::ExecutionMode::FullAccess,
            }),
            Some(PriorityControl::Execution)
        );
        assert_eq!(
            priority_control(&ui::SessionManage::SetApproval(ui::Autonomy::Auto)),
            Some(PriorityControl::Autonomy)
        );
        assert_eq!(
            priority_control(&ui::SessionManage::ApplyAutonomy {
                previous: ui::AutonomyModes([ui::Autonomy::Manual; 3]),
                modes: ui::AutonomyModes([ui::Autonomy::Auto; 3]),
            }),
            Some(PriorityControl::Autonomy)
        );
        assert_eq!(priority_control(&ui::SessionManage::Archive), None);
        assert_eq!(priority_control(&ui::SessionManage::Compact), None);
        assert_eq!(priority_control(&ui::SessionManage::Defer), None);
    }
}
