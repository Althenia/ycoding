use std::{collections::BTreeMap, sync::Arc};
use ycoding_client::transcript::{Place, READING};

pub use crate::dot_thread::{
    DotOutboxMessage, DotPendingRequest, DotQuestionOption, DotRequestQuestion, DotSendOutcome,
    DotThreadSummary, DotThreadView, DotTurn, DotTurnItem,
};

pub(crate) const STREAM_FRAME: std::time::Duration = std::time::Duration::from_millis(16);

#[cfg(target_os = "macos")]
pub type PillVoiceStart = futures_util::future::LocalBoxFuture<
    'static,
    Result<Box<dyn crate::live_control::Listening>, String>,
>;

pub trait Application {
    fn meeting_window(&self) -> Option<std::rc::Rc<dyn Application>> {
        None
    }
    fn submit(&self, intent: Intent) -> Result<(), &'static str>;
    fn snapshot(&self) -> Arc<State>;
    fn watch(&self, _wake: async_channel::Sender<()>) -> bool {
        false
    }
    fn take_transcript_copy(&self) -> Option<String> {
        None
    }
    fn drain_attention(&self) -> (Connection, Vec<serde_json::Value>);
    #[cfg(target_os = "macos")]
    fn start_voice(
        &self,
        _scope: &crate::voice::Scope,
        _selection: &crate::voice::Selection,
    ) -> Result<Box<dyn crate::voice::Conversation>, String> {
        Err("Voice is unavailable for this connection.".into())
    }

    #[cfg(target_os = "macos")]
    fn preview_voice(
        &self,
        _scope: &crate::voice::Scope,
        _selection: &crate::voice::Selection,
    ) -> Result<ycoding_client::voice_device::Audition, String> {
        Err("Voice is unavailable for this connection.".into())
    }

    #[cfg(target_os = "macos")]
    fn preview_voice_sessionless(
        &self,
        _revision: u64,
        _selection: &crate::voice::Selection,
    ) -> Result<ycoding_client::voice_device::Audition, String> {
        Err("Voice is unavailable for this connection.".into())
    }
    fn start_live_voice(
        &self,
        _scope: &crate::voice::Scope,
        _prefs: &crate::voice_audio::Prefs,
    ) -> Result<Box<dyn crate::live_control::Listening>, String> {
        Err("Live control voice needs the main Desktop window.".into())
    }
    #[cfg(target_os = "macos")]
    fn start_pill_voice(
        &self,
        scope: &crate::voice::Scope,
        _pressed: &crate::interaction::View,
        prefs: &crate::voice_audio::Prefs,
        _executor: gpui::BackgroundExecutor,
        _claim: std::sync::Weak<ycoding_client::interaction::PillVoiceClaim>,
    ) -> PillVoiceStart {
        Box::pin(std::future::ready(self.start_live_voice(scope, prefs)))
    }
    #[cfg(target_os = "macos")]
    fn media_range(
        &self,
        _source: &crate::artifact::MediaSource,
        _offset: u64,
        _length: u32,
        _reply: Box<dyn FnOnce(Option<Vec<u8>>) + Send>,
    ) -> Option<crate::runtime::AbortHandle> {
        None
    }
    fn shutdown(&self);
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Mode {
    Own,
    #[default]
    Shared,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Selection {
    Own,
    Shared { endpoint: Option<String> },
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Settings {
    pub mode: Mode,
    pub shared_endpoint: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Connection {
    pub generation: u64,
    pub mode: Option<Mode>,
    pub phase: ConnectionPhase,
    /// The latest observed failure while `phase` is `Reconnecting`.
    pub cause: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum ConnectionPhase {
    #[default]
    Idle,
    Connecting,
    Reconnecting,
    Disconnecting,
    Ready {
        revision: u64,
        version: String,
        pid: u32,
    },
    Failed(String),
}

impl Connection {
    pub fn revision(&self) -> Option<u64> {
        match self.phase {
            ConnectionPhase::Ready { revision, .. } => Some(revision),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Page {
    #[default]
    Chat,
    Sessions,
    DotThreads,
    Team,
    Projects,
    Workspaces,
    Usage,
    Settings,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Read<T> {
    #[default]
    Unavailable,
    Loading,
    Failed(String),
    Ready(T),
}

#[derive(Clone, Debug, PartialEq)]
pub struct AtRevision<T> {
    pub revision: u64,
    pub value: T,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Workload {
    pub read_at: u64,
    pub running: Option<usize>,
    pub waiting: Option<usize>,
    pub routes: Vec<RunningRoute>,
    pub open: Option<OpenWork>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RunningRoute {
    pub title: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub profile: Option<String>,
    pub source: RouteSource,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RouteSource {
    #[default]
    Session,
    Default,
    NoDefault,
    DefaultFailed,
    SessionFailed,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct OpenWork {
    pub shells: usize,
    pub subagents: u64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProjectChanges {
    pub failure: Option<String>,
    pub machine: u64,
    pub settled: std::collections::BTreeMap<ProjectRequest, Settled>,
    pub stoppable: Option<(String, String)>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum ProjectRequest {
    Create,
    Add(String),
    Update(String),
    Delete(String),
    Remove(String),
}

impl ProjectRequest {
    pub fn of_intent(intent: &Intent) -> Option<Self> {
        Some(match intent {
            Intent::CreateProject { .. } => Self::Create,
            Intent::UpdateProject { project, .. } => Self::Update(project.clone()),
            Intent::DeleteProject { project, .. } => Self::Delete(project.clone()),
            Intent::ChangeMember { change, .. } => match change {
                MemberChange::Attach { project, .. } | MemberChange::New { project, .. } => {
                    Self::Add(project.clone())
                }
                MemberChange::Detach { project, .. }
                | MemberChange::StopAndDetach { project, .. }
                | MemberChange::Delete { project, .. } => Self::Remove(project.clone()),
            },
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Settled {
    pub saved: u64,
    pub failed: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reply {
    Waiting,
    Saved,
    Refused,
}

impl Settled {
    pub fn reply_since(self, before: Self, busy: bool) -> Reply {
        if busy {
            Reply::Waiting
        } else if self.saved > before.saved {
            Reply::Saved
        } else if self.failed > before.failed {
            Reply::Refused
        } else {
            Reply::Waiting
        }
    }
}

impl ProjectChanges {
    pub fn of(&self, request: &ProjectRequest) -> Settled {
        self.settled.get(request).copied().unwrap_or_default()
    }

    pub fn leave_machine(&mut self) {
        self.machine += 1;
        self.failure = None;
        self.stoppable = None;
    }

    pub fn record(&mut self, request: &ProjectRequest, saved: bool) {
        let settled = self.settled.entry(request.clone()).or_default();
        if saved {
            settled.saved += 1;
        } else {
            settled.failed += 1;
        }
    }
}

#[cfg(test)]
mod project_reply_tests {
    use super::*;

    #[test]
    fn own_reply_a_refused_create_keeps_its_form_when_another_change_succeeds() {
        let mut changes = ProjectChanges::default();
        let before = changes.of(&ProjectRequest::Create);
        changes.record(&ProjectRequest::Create, false);
        changes.record(&ProjectRequest::Add("cgrp_x".into()), true);
        let now = changes.of(&ProjectRequest::Create);
        assert_eq!(now.reply_since(before, false), Reply::Refused);
    }

    #[test]
    fn own_reply_a_save_sent_under_an_old_failure_still_counts() {
        let request = ProjectRequest::Update("cgrp_x".into());
        let mut changes = ProjectChanges::default();
        changes.record(&request, false);
        let before = changes.of(&request);
        assert_eq!(
            changes.of(&request).reply_since(before, false),
            Reply::Waiting
        );
        assert_eq!(
            changes.of(&request).reply_since(before, true),
            Reply::Waiting
        );
        changes.record(&request, true);
        assert_eq!(
            changes.of(&request).reply_since(before, false),
            Reply::Saved
        );
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Branch {
    Reading,
    Known(String),
    Unknown,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum DeletionStatus {
    InFlight,
    Reconciling,
    Unconfirmed { attempts: u8 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeletionRecovery {
    Retry,
    Check,
    Restore,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PendingDeletion {
    pub revision: u64,
    pub search: String,
    pub rows: Vec<(usize, SessionRow)>,
    pub status: DeletionStatus,
    pub reopen_on_restore: bool,
    pub command_id: Option<String>,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub meeting: crate::meeting::View,
    pub connection: Connection,
    pub settings: Settings,
    pub desktop_update: DesktopUpdates,
    pub backend_settings: Read<AtRevision<BackendSettings>>,
    pub backend_settings_busy: bool,
    pub backend_settings_review: bool,
    pub backend_settings_notice: Option<String>,
    pub workload: Option<Workload>,
    pub monitoring_read_at: Option<u64>,
    pub page: Page,
    pub sessions: Read<AtRevision<SessionPage>>,
    pub sessions_search: String,
    pub sessions_error: Option<String>,
    pub sessions_boundary: Option<(u64, String)>,
    pub dot_threads: Read<AtRevision<Vec<DotThreadSummary>>>,
    pub dot_threads_search: String,
    pub pinned_dot_threads: Vec<String>,
    pub archived_dot_threads: Vec<String>,
    pub dot_thread: Option<DotThreadView>,
    pub chat: Chat,
    pub files: Box<crate::files::State>,
    pub review_answer_result: Option<ChildAnswerResult>,
    pub workspace: Read<AtRevision<Vec<DisplayRow>>>,
    pub usage_query: crate::usage::Query,
    pub usage_error: Option<String>,
    pub usage_clear_confirm: Option<crate::usage::GuidanceClear>,
    pub usage_clear_pending: bool,
    pub usage_retries: std::collections::BTreeMap<String, Option<String>>,
    pub usage: Read<AtRevision<crate::usage::Report>>,
    pub usage_dock: bool,
    pub model_changes: std::collections::BTreeMap<String, ModelChange>,
    pub retry_send: Option<String>,
    pub models: Read<AtRevision<ModelCatalog>>,
    pub model_catalog_epoch: u64,
    pub recent_models: Option<AtRevision<Vec<(u64, ModelChoice)>>>,
    pub opened_directory: Option<AtRevision<Directory>>,
    pub send: Option<SendResult>,
    pub just_sent: BTreeMap<String, JustSent>,
    pub stale_sends: Vec<StaleSend>,
    pub unsent: Vec<crate::unsent::Unsent>,
    pub notice: Option<String>,
    pub composer_source: Option<ModelSource>,
    pub composer_generation: u64,
    pub composer: Read<AtRevision<crate::slash::ComposerCatalog>>,
    pub composer_files: Option<FileSearch>,
    pub session_action: SessionAction,
    pub pin_note: Option<Note>,
    pub pending_archives: std::collections::BTreeSet<String>,
    pub(crate) deleting: BTreeMap<String, PendingDeletion>,
    pub(crate) deleted: std::collections::VecDeque<String>,
    pub reaction_note: Option<ReactionNote>,
    pub scenarios:
        std::collections::BTreeMap<crate::scenario_sync::Key, crate::scenario_sync::Block>,
    pub scenarios_session: String,
    pub scenarios_epoch: u64,
    pub meshes: std::collections::BTreeMap<String, crate::mesh_artifact::State>,
    pub meshes_session: String,
    pub meshes_connection: u64,
    pub branches: std::collections::BTreeMap<String, Branch>,
    pub preferences_error: Option<String>,
    pub team: Read<AtRevision<Team>>,
    pub team_controls: crate::team_control::TeamControls,
    pub team_archives: crate::team_control::AgentArchives,
    pub team_shell_controls: crate::team_control::ShellControls,
    pub team_shell_records: Read<AtRevision<Vec<crate::team::ShellRecord>>>,
    pub team_shell_output: Option<(String, Read<crate::team::ShellOutputPage>)>,
    pub project_panel: bool,
    pub projects: Read<AtRevision<Vec<ProjectGroup>>>,
    pub project_board: Option<ProjectBoardRead>,
    pub project_home: crate::project_home::Home,
    pub system: Read<AtRevision<SystemView>>,
    pub voice_integrations: Read<AtRevision<(ModelSource, Vec<serde_json::Value>)>>,
    pub system_busy: bool,
    pub service_attempt: Option<ServiceAttempt>,
    pub service_notice: Option<String>,
    pub service_review_required: bool,
    pub remote_pending: Option<bool>,
    pub project_busy: bool,
    pub project_changes: ProjectChanges,
    pub attachment: Option<AttachmentExport>,
    pub session_tool: Option<crate::session_tools::Progress>,
    pub inspector: Option<(u64, crate::inspector::Content)>,
    pub editor_context: Option<crate::editor_context::Report>,
    pub interaction: Option<crate::interaction::View>,
    pub companion: Option<crate::companion::Snapshot>,
    pub attention_events: Vec<serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AttachmentExport {
    pub message_id: String,
    pub digest: String,
    pub pending: bool,
    pub notice: String,
}

pub const NEEDS_SESSION: &str = "Open a Session to use this command.";
pub const NOT_RUNNING: &str = "This Session is not running.";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Participant {
    pub session_id: String,
    pub title: String,
    pub directory: String,
    pub state: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectGroup {
    pub id: String,
    pub name: String,
    pub outcome: Option<String>,
    pub revision: u64,
    pub active: bool,
    pub master: Participant,
    pub members: Vec<Participant>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectBoardTarget {
    pub revision: u64,
    pub group_id: String,
    pub group_revision: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectBoardRead {
    pub target: ProjectBoardTarget,
    pub read: Read<ProjectBoard>,
    pub open: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectBoard {
    pub nodes: Vec<ProjectBoardEntry>,
    pub tasks: Vec<ProjectBoardTask>,
    pub handoffs: Vec<ProjectBoardEntry>,
    pub reviews: Vec<ProjectBoardEntry>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectBoardEntry {
    pub session_id: String,
    pub text: String,
    pub parent_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectBoardTask {
    pub id: String,
    pub session_id: String,
    pub owner_id: String,
    pub title: String,
    pub state: String,
    pub dependencies: Vec<String>,
    pub summary: Option<String>,
}

impl ProjectBoardTarget {
    pub(crate) fn matches(&self, state: &State) -> bool {
        state.page == Page::Projects
            && state.connection.revision() == Some(self.revision)
            && crate::view::visible(&state.projects, Some(self.revision)).is_some_and(|groups| {
                groups
                    .iter()
                    .any(|group| group.id == self.group_id && group.revision == self.group_revision)
            })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Team {
    pub session_id: String,
    pub total: u64,
    pub active: u64,
    pub next: Option<String>,
    pub paging: Read<()>,
    pub costs_error: Option<String>,
    pub unattributed_shells: usize,
    pub shells_partial: bool,
    pub children: Vec<TeamChild>,
    pub shells: Vec<TeamShell>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TeamChild {
    pub session_id: String,
    pub run: Option<u64>,
    pub title: String,
    pub status: String,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub variant: Option<String>,
    pub profile: Option<String>,
    pub created: Option<u64>,
    pub updated: Option<u64>,
    pub progress: Option<String>,
    pub question: Option<String>,
    pub tokens: Option<u64>,
    pub background: bool,
}

impl From<crate::workspace::Child> for TeamChild {
    fn from(child: crate::workspace::Child) -> Self {
        Self {
            session_id: child.session_id,
            run: child.run,
            title: child.title,
            status: child.status,
            agent: child.agent,
            model: child.model,
            provider: child.provider,
            variant: child.variant,
            profile: child.profile,
            created: child.created,
            updated: child.updated,
            progress: child.progress,
            question: child.question,
            tokens: None,
            background: child.background,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TeamShell {
    pub id: String,
    pub owner_session_id: String,
    pub status: String,
    pub directory: String,
    pub pid: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Service {
    Providers,
    Mcp,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CredentialAction {
    Activate,
    Rename,
    Refresh,
    Remove,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum McpAction {
    Connect,
    Disconnect,
    Remove,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum McpSetup {
    Local {
        command: Vec<String>,
        directory: Option<String>,
    },
    Remote {
        url: String,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AttemptAction {
    Refresh,
    Complete,
    Cancel,
}

#[derive(Clone, PartialEq)]
pub struct ServiceAttempt {
    pub integration: String,
    pub id: String,
    pub oauth: bool,
    pub details: DisplayValue,
}

impl std::fmt::Debug for ServiceAttempt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServiceAttempt")
            .field("oauth", &self.oauth)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq)]
pub enum ServiceChange {
    Key {
        integration: String,
        key: String,
        label: Option<String>,
    },
    Authorize {
        integration: String,
        method: String,
        oauth: bool,
        label: Option<String>,
        inputs: BTreeMap<String, String>,
    },
    Attempt {
        id: String,
        action: AttemptAction,
        code: Option<String>,
    },
    DismissAttempt(String),
    WellKnown(String),
    Credential {
        id: String,
        action: CredentialAction,
        label: Option<String>,
    },
    Mcp {
        name: String,
        action: McpAction,
    },
    McpAdd {
        name: String,
        configuration: McpSetup,
        disabled: bool,
    },
}

impl ServiceChange {
    pub fn service(&self) -> Service {
        match self {
            Self::Mcp { .. } | Self::McpAdd { .. } => Service::Mcp,
            _ => Service::Providers,
        }
    }
}

impl std::fmt::Debug for ServiceChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServiceChange")
            .field("service", &self.service())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DesktopUpdate {
    pub version: String,
    pub available: bool,
    pub release_url: String,
    pub notes: String,
    pub desktop_artifacts_listed: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DesktopUpdates {
    pub latest: Option<DesktopUpdate>,
    pub checking: bool,
    pub error: Option<String>,
    pub installing: bool,
    pub(crate) installed: Option<std::path::PathBuf>,
    pub automatic_off: bool,
}

/// What the status footer says about a Desktop release, from the last check and install.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UpdateNotice {
    Available(String),
    Installing,
    Ready,
}

impl UpdateNotice {
    pub fn label(&self) -> String {
        match self {
            Self::Available(version) => format!("Update {version}"),
            Self::Installing => "Installing update…".into(),
            Self::Ready => "Restart to update".into(),
        }
    }
}

impl DesktopUpdates {
    pub fn notice(&self) -> Option<UpdateNotice> {
        if self.installed.is_some() {
            return Some(UpdateNotice::Ready);
        }
        if self.installing {
            return Some(UpdateNotice::Installing);
        }
        self.latest
            .as_ref()
            .filter(|release| release.available)
            .map(|release| UpdateNotice::Available(release.version.clone()))
    }

    pub(crate) fn finish_install(&mut self, result: Result<std::path::PathBuf, String>) {
        self.installing = false;
        match result {
            Ok(bundle) => self.installed = Some(bundle),
            Err(error) => self.error = Some(error),
        }
    }

    pub(crate) fn install_blocker(&self, phase: &ConnectionPhase) -> Option<&'static str> {
        let release = self.latest.as_ref().filter(|release| release.available)?;
        if !release.desktop_artifacts_listed {
            Some(
                "This release needs the Desktop and terminal archives and their checksum manifest.",
            )
        } else if !crate::updates::supported() {
            Some("In-app updates require a signed Apple silicon Desktop installation.")
        } else if !matches!(phase, ConnectionPhase::Idle) {
            Some("Disconnect from the backend before installing the update.")
        } else {
            None
        }
    }

    pub(crate) fn bundle_replaced(&mut self, app: std::path::PathBuf) {
        if !self.installing {
            self.installed.get_or_insert(app);
        }
    }

    pub(crate) fn automatic(&self, state: &State) -> Option<DesktopUpdate> {
        if self.automatic_off
            || self.checking
            || self.installing
            || self.installed.is_some()
            || self.error.is_some()
        {
            return None;
        }
        self.latest
            .as_ref()
            .filter(|release| {
                state.work_idle() && release.available && release.desktop_artifacts_listed
            })
            .cloned()
    }

    pub(crate) fn start(&mut self) -> bool {
        if self.checking || self.installing || self.installed.is_some() {
            return false;
        }
        self.checking = true;
        self.error = None;
        true
    }

    pub(crate) fn finish(&mut self, result: Result<DesktopUpdate, String>) {
        self.checking = false;
        match result {
            Ok(info) => self.latest = Some(info),
            Err(error) => self.error = Some(error),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct JustSent {
    pub new_chat: bool,
    pub woken: bool,
    pub stop: bool,
}

impl State {
    fn reported_running(&self, session: &str) -> bool {
        self.chat
            .session
            .as_ref()
            .is_some_and(|row| row.id == session && row.running)
            || matches!(&self.sessions, Read::Ready(page)
                if page.value.items.iter().any(|row| row.id == session && row.running))
    }

    pub(crate) fn note_sent(&mut self, session: &str, new_chat: bool) {
        if !self.reported_running(session) {
            self.just_sent.insert(
                session.to_owned(),
                JustSent {
                    new_chat,
                    woken: false,
                    stop: false,
                },
            );
        }
    }

    pub(crate) fn sent_woken(&mut self, session: &str) {
        if let Some(sent) = self.just_sent.get_mut(session) {
            sent.woken = true;
        }
    }

    pub(crate) fn forget_sent(&mut self, session: &str) {
        self.just_sent.remove(session);
    }

    pub(crate) fn just_sent_target(&self) -> Option<&str> {
        let shown = self
            .chat
            .session
            .as_ref()
            .map(|row| row.id.as_str())
            .or(self.chat.selected_session.as_deref());
        self.just_sent
            .iter()
            .find(|(session, sent)| {
                !sent.stop && shown.map_or(sent.new_chat, |shown| shown == session.as_str())
            })
            .map(|(session, _)| session.as_str())
    }

    pub(crate) fn hold_stop(&mut self, session: &str) -> bool {
        if self.reported_running(session) {
            return false;
        }
        let Some(sent) = self.just_sent.get_mut(session) else {
            return false;
        };
        sent.stop = true;
        true
    }

    pub(crate) fn stops_settled(&self) -> bool {
        self.just_sent
            .iter()
            .any(|(session, sent)| self.reported_running(session) || (sent.stop && sent.woken))
    }

    pub(crate) fn drop_reported(&mut self) {
        let running = self
            .just_sent
            .iter()
            .filter(|(session, sent)| !sent.stop && self.reported_running(session))
            .map(|(session, _)| session.clone())
            .collect::<Vec<_>>();
        for session in running {
            self.just_sent.remove(&session);
        }
    }

    pub(crate) fn due_stops(&mut self) -> Vec<String> {
        if self.connection.revision().is_none() {
            return Vec::new();
        }
        self.drop_reported();
        let due = self
            .just_sent
            .iter()
            .filter(|(session, sent)| sent.stop && (sent.woken || self.reported_running(session)))
            .map(|(session, _)| session.clone())
            .collect::<Vec<_>>();
        for session in &due {
            self.just_sent.remove(session);
        }
        due
    }

    pub(crate) fn work_idle(&self) -> bool {
        if self.sessions_error.is_some() {
            return false;
        }
        match &self.sessions {
            Read::Unavailable => true,
            Read::Ready(page) => page
                .value
                .items
                .iter()
                .all(|session| !session.running && !session.waiting),
            Read::Loading | Read::Failed(_) => false,
        }
    }
}

/// Each Settings controller can request at most one restart from a completed exchange.
#[cfg(any(target_os = "macos", test))]
#[derive(Default)]
pub(crate) struct UpdateRelaunch {
    attempted: bool,
}

#[cfg(any(target_os = "macos", test))]
impl UpdateRelaunch {
    pub(crate) fn attempted(&self) -> bool {
        self.attempted
    }

    pub(crate) fn restart_once(
        &mut self,
        updates: &DesktopUpdates,
        unsaved_work: bool,
        restart: impl FnOnce(std::path::PathBuf),
    ) -> bool {
        let Some(path) = updates.installed.as_ref() else {
            return false;
        };
        if self.attempted || unsaved_work {
            return false;
        }
        self.attempted = true;
        restart(path.clone());
        true
    }
}

#[cfg(test)]
mod desktop_update_tests {
    use super::*;

    #[test]
    fn only_a_verified_exchange_restarts_once_and_unsaved_drafts_defer_it() {
        let mut updates = DesktopUpdates::default();
        let mut relaunch = UpdateRelaunch::default();
        assert!(!relaunch.restart_once(&updates, false, |_| panic!("No exchange")));
        updates.installing = true;
        assert!(!relaunch.restart_once(&updates, false, |_| panic!("Exchange incomplete")));
        updates.finish_install(Err("Synthetic exchange failure".into()));
        assert!(!relaunch.restart_once(&updates, false, |_| panic!("Exchange failed")));
        let path = std::path::PathBuf::from("/synthetic path/Desktop.app");
        updates.finish_install(Ok(path.clone()));
        let mut draft = crate::view::DraftEditor::default();
        draft.edit("Unsaved synthetic draft".into());
        assert!(
            !relaunch.restart_once(&updates, draft.blocks_update_relaunch(), |_| panic!(
                "Draft still pending"
            ))
        );
        assert_eq!(draft.text(), "Unsaved synthetic draft");
        assert!(!relaunch.attempted());
        draft.clear();
        assert!(relaunch.restart_once(
            &updates,
            draft.blocks_update_relaunch(),
            |bundle| assert_eq!(bundle, path)
        ));
        assert!(relaunch.attempted());
        assert!(!relaunch.restart_once(&updates, false, |_| panic!("Duplicate relaunch")));
    }

    #[test]
    fn desktop_update_keeps_last_success_until_a_new_check_succeeds() {
        let result = DesktopUpdate {
            version: "8.0.0".into(),
            available: true,
            release_url: "https://example.test/release".into(),
            notes: "Synthetic release notes".into(),
            desktop_artifacts_listed: true,
        };
        let mut updates = DesktopUpdates::default();
        assert!(updates.start());
        updates.finish(Ok(result.clone()));
        assert!(updates.start());
        assert!(!updates.start());
        assert_eq!(updates.latest.as_ref(), Some(&result));

        updates.finish(Err("Synthetic check failed".into()));
        assert!(!updates.checking);
        assert_eq!(updates.error.as_deref(), Some("Synthetic check failed"));
        assert_eq!(updates.latest.as_ref(), Some(&result));

        assert!(updates.start());
        assert!(updates.error.is_none());
        let next = DesktopUpdate {
            version: "8.1.0".into(),
            desktop_artifacts_listed: false,
            ..result
        };
        updates.finish(Ok(next.clone()));
        assert!(!updates.checking);
        assert!(updates.error.is_none());
        assert_eq!(updates.latest, Some(next));
        assert_eq!(
            updates.install_blocker(&ConnectionPhase::Idle),
            Some(
                "This release needs the Desktop and terminal archives and their checksum manifest."
            )
        );
    }

    #[test]
    fn a_bundle_replaced_on_disk_becomes_ready_to_restart_unless_an_install_runs() {
        let app = std::path::PathBuf::from("/synthetic/YCoding Desktop.app");
        let mut updates = DesktopUpdates {
            installing: true,
            ..DesktopUpdates::default()
        };
        updates.bundle_replaced(app.clone());
        assert_eq!(updates.installed, None);
        updates.installing = false;
        updates.bundle_replaced(app.clone());
        assert_eq!(updates.installed, Some(app));
        assert_eq!(updates.notice(), Some(UpdateNotice::Ready));
    }

    #[test]
    fn a_checked_release_never_applies_itself_while_automatic_updates_are_off() {
        let updates = |automatic_off| DesktopUpdates {
            latest: Some(DesktopUpdate {
                version: "8.0.0".into(),
                available: true,
                release_url: "https://example.test/release".into(),
                notes: String::new(),
                desktop_artifacts_listed: true,
            }),
            automatic_off,
            ..DesktopUpdates::default()
        };
        let state = State {
            sessions: Read::Ready(AtRevision {
                revision: 1,
                value: SessionPage {
                    items: Vec::new(),
                    next: None,
                },
            }),
            ..State::default()
        };
        assert!(updates(false).automatic(&state).is_some());
        assert!(updates(true).automatic(&state).is_none());
    }

    #[test]
    fn a_checked_release_applies_itself_only_while_no_work_is_running() {
        let release = DesktopUpdate {
            version: "8.0.0".into(),
            available: true,
            release_url: "https://example.test/release".into(),
            notes: String::new(),
            desktop_artifacts_listed: true,
        };
        let row = |running: bool, waiting: bool| SessionRow {
            id: "ses_a".into(),
            title: "Synthetic".into(),
            directory: None,
            parent_id: None,
            origin: None,
            activity: 1,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running,
            waiting,
        };
        let sessions = |rows: Vec<SessionRow>| {
            Read::Ready(AtRevision {
                revision: 1,
                value: SessionPage {
                    items: rows,
                    next: None,
                },
            })
        };
        let mut state = State::default();
        assert_eq!(state.desktop_update.automatic(&state), None);
        state.desktop_update.start();
        state.desktop_update.finish(Ok(release.clone()));
        assert_eq!(
            state.desktop_update.automatic(&state),
            Some(release.clone())
        );
        state.sessions = sessions(vec![row(false, false)]);
        assert_eq!(
            state.desktop_update.automatic(&state),
            Some(release.clone())
        );
        for blocked in [
            sessions(vec![row(true, false)]),
            sessions(vec![row(false, true)]),
            Read::Loading,
            Read::Failed("Synthetic read failure".into()),
        ] {
            state.sessions = blocked;
            assert_eq!(state.desktop_update.automatic(&state), None);
        }
        state.sessions = sessions(vec![]);
        for (available, listed) in [(false, true), (true, false)] {
            state.desktop_update.latest = Some(DesktopUpdate {
                available,
                desktop_artifacts_listed: listed,
                ..release.clone()
            });
            assert_eq!(state.desktop_update.automatic(&state), None);
        }
        state.desktop_update.latest = Some(release.clone());
        state.desktop_update.error = Some("Synthetic install failure".into());
        assert_eq!(state.desktop_update.automatic(&state), None);
        state.desktop_update.error = None;
        state.desktop_update.installing = true;
        assert_eq!(state.desktop_update.automatic(&state), None);
        state.desktop_update.installing = false;
        state.desktop_update.installed = Some("/Applications/YCoding Desktop.app".into());
        assert_eq!(state.desktop_update.automatic(&state), None);
    }

    #[test]
    fn the_update_notice_follows_reported_release_state_and_never_installs() {
        let release = DesktopUpdate {
            version: "8.0.0".into(),
            available: true,
            release_url: "https://example.test/release".into(),
            notes: String::new(),
            desktop_artifacts_listed: true,
        };
        let mut updates = DesktopUpdates::default();
        assert_eq!(updates.notice(), None, "nothing is reported before a check");
        updates.start();
        updates.finish(Ok(DesktopUpdate {
            available: false,
            ..release.clone()
        }));
        assert_eq!(updates.notice(), None, "the running release is current");
        updates.start();
        updates.finish(Ok(release.clone()));
        assert_eq!(
            updates.notice(),
            Some(UpdateNotice::Available("8.0.0".into()))
        );
        assert!(!updates.installing && updates.installed.is_none());
        updates.installing = true;
        assert_eq!(updates.notice(), Some(UpdateNotice::Installing));
        updates.finish_install(Ok("/Applications/YCoding Desktop.app".into()));
        assert_eq!(updates.notice(), Some(UpdateNotice::Ready));
        assert_eq!(
            UpdateNotice::Available("8.0.0".into()).label(),
            "Update 8.0.0"
        );
        assert_eq!(UpdateNotice::Installing.label(), "Installing update…");
        assert_eq!(UpdateNotice::Ready.label(), "Restart to update");
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BackendSettings {
    pub source: ModelSource,
    pub round_trip_ms: Option<u64>,
    pub runtime_kind: Read<String>,
    pub keep_awake: Read<KeepAwake>,
    pub switches: Read<IntegrationSwitches>,
    pub quota_refresh: Read<crate::quota_interval::Interval>,
    pub telemetry: Read<Option<bool>>,
    pub samples: Read<Vec<LatencySample>>,
    pub monitoring: Read<Vec<String>>,
    pub saved_permissions: Read<Vec<SavedPermission>>,
    pub agent_settings: Read<AgentSettings>,
    pub session_defaults: Read<SessionDefaults>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentSettings {
    pub default_agent: String,
    pub skills: bool,
    pub memory: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct KeepAwake {
    pub state: String,
    pub manual: Option<bool>,
    pub defer_hold: Option<bool>,
    pub message: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LatencySample {
    pub kind: String,
    pub duration_ms: Option<f64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SavedPermission {
    pub id: String,
    pub action: String,
    pub resource: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BackendSettingsChange {
    KeepAwake(bool),
    Telemetry(bool),
    RemovePermission(String),
    QuotaRefreshInterval(u32),
    Plugins(bool),
    McpServers(bool),
    DefaultAgent(String),
    SkillActivation(bool),
    ProjectMemory(bool),
    AgentDefaults,
    AutonomyDefault(bool),
    SandboxDefault(bool),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SessionDefaults {
    pub modes: AutonomyModes,
    pub execution: Option<ExecutionMode>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntegrationSwitches {
    pub plugins: bool,
    pub mcp_servers: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SystemView {
    pub source: ModelSource,
    pub sections: BTreeMap<String, DisplayValue>,
    pub notices: Vec<String>,
    pub pairing: Option<Pairing>,
    pub dots_attachment: Option<DotsAttachment>,
    pub(crate) dots_consent_binding: Option<DotsConsentBinding>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DotsAttachment {
    pub(crate) attached: bool,
    pub(crate) access_revision: u64,
    pub(crate) target: Option<DotsTarget>,
}

#[derive(Clone, Eq, PartialEq)]
pub(crate) struct DotsTarget(pub(crate) serde_json::Value);

impl std::fmt::Debug for DotsTarget {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("DotsTarget(<redacted>)")
    }
}

#[derive(Clone, Eq, PartialEq)]
pub struct DotsConsentBinding(pub(crate) String);

impl std::fmt::Debug for DotsConsentBinding {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("DotsConsentBinding(<redacted>)")
    }
}

#[derive(Clone, Eq, PartialEq)]
pub struct Pairing {
    pub secret: String,
    pub expires_at: u64,
}

impl Pairing {
    pub fn active_at(&self, now_ms: u64) -> bool {
        self.expires_at > now_ms
    }
}

impl std::fmt::Debug for Pairing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pairing")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IsolatedBrowserControl {
    Pause,
    Resume,
}

impl IsolatedBrowserControl {
    pub fn expected_state(self) -> &'static str {
        match self {
            Self::Pause => "ready",
            Self::Resume => "paused",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SystemChange {
    ResolveSkillConflict { winner: String, loser: String },
    BrowserStart,
    BrowserForget,
    IsolatedBrowserStart { url: String },
    IsolatedBrowserStop,
    IsolatedBrowserControl(IsolatedBrowserControl),
    RemoteSet(bool),
    DotsAccess(DotsAccess),
    DotsComputer(DotsAttachment),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DotsAccess {
    Allow {
        already_enabled: bool,
        expected_revision: u64,
        expected_profile: String,
        expected_binding: DotsConsentBinding,
    },
    Revoke {
        expected_revision: u64,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MemberChange {
    Attach {
        project: String,
        session_id: String,
    },
    Detach {
        project: String,
        session_id: String,
    },
    StopAndDetach {
        project: String,
        session_id: String,
    },
    New {
        project: String,
        project_revision: u64,
        directory: String,
        title: Option<String>,
    },
    Delete {
        project: String,
        project_revision: u64,
        session_id: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct FileSearch {
    pub revision: u64,
    pub source: ModelSource,
    pub query: String,
    pub read: Read<Vec<crate::slash::FileEntry>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SessionManage {
    Archive,
    Unarchive,
    RemoveFromWorkspace,
    Background,
    Defer,
    SetDeferral {
        expected: bool,
    },
    Sandbox,
    SetExecution {
        expected: Option<ExecutionMode>,
        execution: ExecutionMode,
    },
    SetApproval(Autonomy),
    StopGoal {
        text: String,
        status: String,
    },
    SaveAutonomyDefault {
        category: AutonomyCategory,
        mode: Autonomy,
        previous: Autonomy,
    },
    ApplyAutonomy {
        previous: AutonomyModes,
        modes: AutonomyModes,
    },
    CompleteGoal {
        text: String,
        status: String,
    },
    SetGoal {
        text: String,
        previous: Option<(String, String)>,
        policy_revision: Option<u64>,
    },
    Delete,
    Compact,
    Redo,
    RedoAt(String),
    Fork,
    ForkAt {
        session_id: String,
        message_id: String,
        epoch: String,
        revision: u64,
        generation: u64,
    },
    Rename(String),
    Move(String),
    Daybreak(Option<Daybreak>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Daybreak {
    Blue,
    Red,
}

impl SessionManage {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "archive" => Some(Self::Archive),
            "unarchive" => Some(Self::Unarchive),
            "background" => Some(Self::Background),
            "defer" => Some(Self::Defer),
            "sandbox" => Some(Self::Sandbox),
            "delete" => Some(Self::Delete),
            _ => None,
        }
    }

    pub fn command(name: &str, args: &str) -> Option<Self> {
        let args = args.trim();
        Some(match name {
            "compact" => Self::Compact,
            "redo" => Self::Redo,
            "fork" => Self::Fork,
            "rename" if !args.is_empty() => Self::Rename(args.to_owned()),
            "cd" if !args.is_empty() => Self::Move(args.to_owned()),
            "daybreak" => Self::Daybreak(match args {
                "blue" => Some(Daybreak::Blue),
                "red" => Some(Daybreak::Red),
                "off" => None,
                _ => return None,
            }),
            "sandbox" => match args {
                "" => Self::Sandbox,
                "sandboxed" | "on" => Self::SetExecution {
                    expected: None,
                    execution: ExecutionMode::Sandboxed,
                },
                "full_access" | "full-access" | "off" => Self::SetExecution {
                    expected: None,
                    execution: ExecutionMode::FullAccess,
                },
                _ => return None,
            },
            "always-ask" if args.is_empty() => Self::SetApproval(Autonomy::Manual),
            "approve-for-me" if args.is_empty() => Self::SetApproval(Autonomy::ApproveForMe),
            "auto" if args.is_empty() => Self::SetApproval(Autonomy::Auto),
            _ => return Self::parse(name),
        })
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Archive => "archive",
            Self::Unarchive => "unarchive",
            Self::RemoveFromWorkspace => "remove from workspace",
            Self::Background => "background",
            Self::Defer | Self::SetDeferral { .. } => "defer",
            Self::Sandbox | Self::SetExecution { .. } => "sandbox",
            Self::SetApproval(Autonomy::Manual) => "always-ask",
            Self::SetApproval(Autonomy::ApproveForMe) => "approve-for-me",
            Self::SetApproval(Autonomy::Auto) => "auto",
            Self::StopGoal { .. } => "stop goal",
            Self::SetGoal { .. } => "set goal",
            Self::CompleteGoal { .. } => "complete goal",
            Self::ApplyAutonomy { .. } => "apply autonomy",
            Self::SaveAutonomyDefault { .. } => "save autonomy default",
            Self::Delete => "delete",
            Self::Compact => "compact",
            Self::Redo | Self::RedoAt(_) => "redo",
            Self::Fork | Self::ForkAt { .. } => "fork",
            Self::Rename(_) => "rename",
            Self::Move(_) => "move",
            Self::Daybreak(_) => "daybreak",
        }
    }

    pub(crate) fn changes_policy(&self) -> bool {
        matches!(
            self,
            Self::Defer
                | Self::SetDeferral { .. }
                | Self::Sandbox
                | Self::SetExecution { .. }
                | Self::SetApproval(_)
                | Self::StopGoal { .. }
                | Self::SetGoal { .. }
                | Self::CompleteGoal { .. }
                | Self::ApplyAutonomy { .. }
                | Self::SaveAutonomyDefault { .. }
        )
    }

    pub fn prompt(&self) -> String {
        match self {
            Self::StopGoal { .. } => "Stop the Session goal? Its text will be retained.".into(),
            Self::SetGoal { .. } => "Replace the Session goal with this text?".into(),
            Self::CompleteGoal { .. } => "Mark the Session goal complete?".into(),
            Self::ApplyAutonomy { modes, .. } => modes.confirmation(),
            Self::SetDeferral { expected: true } => "Disable deferral of unresolved decisions?".into(),
            Self::SetDeferral { expected: false } => "Enable persistent deferral of unresolved decisions?".into(),
            Self::Sandbox => "Toggle execution mode between Sandboxed and Full Access?".into(),
            Self::SetExecution { execution, .. } => {
                format!("Change execution mode to {}?", execution.label())
            }
            Self::SetApproval(mode) => AutonomyModes([*mode, *mode, *mode]).confirmation(),
            Self::RemoveFromWorkspace => {
                "Remove this Session from the workspace? You can restore it later from Removed."
                    .into()
            }
            Self::Delete => "Permanently delete this Session and its descendants?".into(),
            Self::Compact => {
                "Compact this Session now? Earlier messages are replaced by a summary.".into()
            }
            Self::Fork => "Fork this Session?".into(),
            Self::ForkAt { message_id, .. } => format!("Fork this Session immediately before prompt {message_id}? The prompt and all later messages will be excluded."),
            Self::Redo | Self::RedoAt(_) => "Cancel the staged revert? Restoring the original files may overwrite changes made since staging.".into(),
            Self::Rename(title) => format!("Rename this Session to {title}?"),
            Self::Move(directory) => format!("Move this Session to {directory}?"),
            Self::Archive => "Archive this Session? You find it under Archived and can restore it any time.".into(),
            Self::Unarchive => "Restore this Session? It returns to your recent Sessions and you can archive it again.".into(),
            Self::Background => "Continue this Session in the background? It keeps running while you work elsewhere.".into(),
            Self::Defer => "Turn deferral of unresolved decisions on or off for this Session?".into(),
            Self::Daybreak(Some(Daybreak::Blue)) => "Turn on Daybreak Blue for this Session?".into(),
            Self::Daybreak(Some(Daybreak::Red)) => "Turn on Daybreak Red for this Session?".into(),
            Self::Daybreak(None) => "Turn Daybreak off for this Session?".into(),
            Self::SaveAutonomyDefault { category, mode, .. } => {
                let mode = match mode {
                    Autonomy::Manual => "Manual",
                    Autonomy::ApproveForMe => "Approve for me",
                    Autonomy::Auto => "Auto",
                };
                format!("Save {mode} as the default {} mode for new Sessions?", category.key())
            }
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SessionAction {
    pub busy: bool,
    pub(crate) accepted_goal: Option<(String, String)>,
    pub uncertain: Option<String>,
    pub note: Option<String>,
    pub started: u64,
    pub completed: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Note {
    pub text: String,
    pub failed: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SessionPage {
    pub items: Vec<SessionRow>,
    pub next: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionRow {
    pub id: String,
    pub title: String,
    pub directory: Option<String>,
    pub parent_id: Option<String>,
    pub origin: Option<String>,
    pub activity: u64,
    pub archived: bool,
    pub removed: bool,
    pub pinned: bool,
    pub ordinary: bool,
    pub status_known: bool,
    pub running: bool,
    pub waiting: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Chat {
    pub selected_session: Option<String>,
    pub(crate) restoring_origin: Option<url::Url>,
    pub session: Option<SessionRow>,
    pub tool_session: Option<crate::session_tools::Session>,
    pub revert: Read<AtRevision<Option<String>>>,
    pub transcript: Read<AtRevision<Vec<Message>>>,
    pub transcript_refresh_error: Option<String>,
    pub(crate) transcript_pages: Option<TranscriptPages>,
    pub context: Read<AtRevision<Option<crate::companion::ContextReport>>>,
    pub context_transcript: Read<AtRevision<crate::companion::ContextTranscript>>,
    /// The selected Session's own cost from `session.usage` (root R6).
    pub cost: Read<AtRevision<crate::usage::Spend>>,
    pub transcript_history: Option<TranscriptHistory>,
    pub captured_origins: Read<std::sync::Arc<crate::captured_origin::CapturedOrigins>>,
    pub requests: Read<AtRevision<Vec<PendingRequest>>>,
    pub child_answer_result: Option<ChildAnswerResult>,
    pub pending_inputs: Read<AtRevision<Vec<PendingInput>>>,
    pub pending_input_busy: bool,
    pub pending_edit_result: Option<(u64, Result<(), String>)>,
    pub files: Read<AtRevision<Vec<crate::workspace::FileChange>>>,
    pub directories: Read<AtRevision<Vec<Directory>>>,
    pub outbox: Vec<OutboxMessage>,
    pub image_previews: Vec<ImagePreview>,
    pub(crate) videos: crate::video::Deck,
    pub artifact: Option<crate::artifact::ViewerState>,
}

impl Chat {
    #[cfg(target_os = "macos")]
    pub(crate) fn pending_prompts<'a>(
        &'a self,
        messages: &'a [Message],
    ) -> impl Iterator<Item = &'a OutboxMessage> + Clone {
        self.outbox.iter().filter(move |item| {
            self.selected_session
                .as_ref()
                .is_none_or(|session| session == &item.session_id)
                && !messages.iter().any(|message| message.id == item.id)
        })
    }

    pub(crate) fn prepare_image(
        &mut self,
        revision: u64,
        session: &str,
        message: &str,
        digest: &str,
    ) {
        let Read::Ready(rows) = &self.transcript else {
            return;
        };
        let ordinary = image_targets(&rows.value);
        let mut available = DraftImage::MAX_TOTAL_BYTES as u64;
        let mut slots = GENERATED_PREVIEWS;
        let generated = |message: &str, digest: &str| {
            rows.value
                .iter()
                .find(|row| row.id == message && !row.from_user)
                .and_then(|row| row.generated(digest))
        };
        if let Some(next) = generated(message, digest) {
            available -= next.bytes;
            slots -= 1;
        }
        self.image_previews.reverse();
        self.image_previews.retain(|preview| {
            if preview.revision != revision
                || preview.session_id != session
                || preview.message_id == message && preview.digest == digest
            {
                return false;
            }
            if let Some(image) = generated(&preview.message_id, &preview.digest) {
                if slots == 0 || image.bytes > available {
                    return false;
                }
                available -= image.bytes;
                slots -= 1;
                return true;
            }
            ordinary.iter().any(|target| {
                target.message == preview.message_id && target.digest == preview.digest
            })
        });
        self.image_previews.reverse();
    }

    pub(crate) fn image_preview(
        &self,
        revision: u64,
        message: &str,
        digest: &str,
    ) -> Option<&ImagePreview> {
        self.image_previews.iter().find(|preview| {
            preview.revision == revision
                && self.selected_session.as_ref() == Some(&preview.session_id)
                && preview.message_id == message
                && preview.digest == digest
        })
    }
}

pub const IMAGE_PREVIEW_MAX_BYTES: u64 = 8 * 1024 * 1024;
pub const IMAGE_PREVIEW_MAX_PIXELS: u64 = 16 * 1000 * 1000;
pub(crate) const GENERATED_PREVIEWS: usize = 4;
pub(crate) const SAVED_ORIGINAL: &str = "Saved original";
pub(crate) const IMAGE_LIMIT: &str = "Image quota or rate limit reached";

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ImageSelection {
    pub revision: u64,
    pub session: String,
    pub message: String,
    pub digest: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GeneratedImage {
    pub(crate) tool: String,
    pub(crate) digest: String,
    pub(crate) mime: &'static str,
    pub(crate) bytes: u64,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) label: String,
}

impl GeneratedImage {
    pub(crate) fn matches(&self, asset: &crate::client::AttachmentAsset) -> bool {
        if asset.mime != self.mime || asset.bytes.len() as u64 != self.bytes {
            return false;
        }
        let data = &asset.bytes;
        let dimensions = match self.mime {
            "image/png" => png_dimensions(data),
            "image/jpeg" => jpeg_dimensions(data),
            "image/webp" => image_webp::WebPDecoder::new(std::io::Cursor::new(data))
                .ok()
                .filter(|decoder| !decoder.is_animated())
                .map(|decoder| decoder.dimensions()),
            _ => None,
        };
        dimensions == Some((self.width, self.height))
    }

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn extension(&self) -> &'static str {
        match self.mime {
            "image/jpeg" => "jpg",
            "image/webp" => "webp",
            _ => "png",
        }
    }
}

pub(crate) fn image_owner<'a>(state: &'a State, revision: u64, message: &str) -> Option<&'a str> {
    let history = current_pages(state)?;
    let session = &history.page.session;
    (history.revision == revision
        && history.page.holds(message)
        && state.chat.transcript_refresh_error.is_none()
        && history.error.is_none()
        && state
            .chat
            .session
            .as_ref()
            .is_some_and(|row| row.id == *session && !row.removed)
        && (!history.page.unverified || !history.page.above_gap().contains(message)))
    .then_some(session.as_str())
}

pub(crate) fn generated_image<'a>(
    state: &'a State,
    revision: u64,
    message: &str,
    digest: &str,
) -> Option<&'a GeneratedImage> {
    image_owner(state, revision, message)?;
    let rows = crate::view::visible(&state.chat.transcript, Some(revision))?;
    let row = rows
        .iter()
        .find(|row| row.id == message && !row.from_user)?;
    row.generated(digest)
}

pub fn previewable_image(mime: &str, bytes: u64) -> bool {
    matches!(mime, "image/png" | "image/jpeg") && bytes > 0 && bytes <= IMAGE_PREVIEW_MAX_BYTES
}

pub(crate) struct ImageTarget<'a> {
    pub message: &'a str,
    pub digest: &'a str,
    pub mime: &'a str,
    pub bytes: u64,
}

pub(crate) fn image_targets(messages: &[Message]) -> Vec<ImageTarget<'_>> {
    let mut targets = Vec::new();
    let mut remaining = DraftImage::MAX_TOTAL_BYTES as u64;
    for message in messages.iter().rev().filter(|message| message.from_user) {
        for part in &message.parts {
            if let MessagePart::Attachment {
                digest,
                mime,
                bytes,
                ..
            } = part
                && *bytes <= remaining
                && previewable_image(mime, *bytes)
                && !targets.iter().any(|target: &ImageTarget| {
                    target.message == message.id && target.digest == digest
                })
            {
                targets.push(ImageTarget {
                    message: &message.id,
                    digest,
                    mime,
                    bytes: *bytes,
                });
                remaining -= bytes;
                if targets.len() == 20 || remaining == 0 {
                    return targets;
                }
            }
        }
    }
    targets
}

/// Admits only a single-frame PNG or JPEG whose header declares a bounded pixel count, so the
/// decoder never allocates more than `IMAGE_PREVIEW_MAX_PIXELS` RGBA pixels or collects frames.
pub fn safe_static_raster(mime: &str, bytes: &[u8]) -> bool {
    let dimensions = match mime {
        "image/png" => png_dimensions(bytes),
        "image/jpeg" => jpeg_dimensions(bytes),
        _ => None,
    };
    dimensions.is_some_and(|(width, height)| {
        width > 0 && height > 0 && u64::from(width) * u64::from(height) <= IMAGE_PREVIEW_MAX_PIXELS
    })
}

fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.get(12..16)? != b"IHDR" {
        return None;
    }
    let dimensions = (be32(bytes, 16)?, be32(bytes, 20)?);
    let mut at = 8;
    while let (Some(length), Some(kind)) = (be32(bytes, at), bytes.get(at + 4..at + 8)) {
        match kind {
            b"acTL" => return None,
            b"IDAT" | b"IEND" => return Some(dimensions),
            _ => {
                at = at
                    .checked_add(usize::try_from(length).ok()?)?
                    .checked_add(12)?
            }
        }
    }
    None
}

pub(crate) fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut at = 2;
    loop {
        while *bytes.get(at)? != 0xff {
            at += 1;
        }
        while *bytes.get(at)? == 0xff {
            at += 1;
        }
        let marker = *bytes.get(at)?;
        at += 1;
        match marker {
            0x00 | 0x01 | 0xd0..=0xd8 => {}
            0xd9 | 0xda => return None,
            _ => {
                let length =
                    usize::from(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
                if matches!(marker, 0xc0..=0xcf) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
                    let height = u16::from_be_bytes(bytes.get(at + 3..at + 5)?.try_into().ok()?);
                    let width = u16::from_be_bytes(bytes.get(at + 5..at + 7)?.try_into().ok()?);
                    return Some((u32::from(width), u32::from(height)));
                }
                at = at.checked_add(length.max(2))?;
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn test_png(width: u32, height: u32, animated: bool) -> Vec<u8> {
    let chunk = |kind: &[u8; 4], data: &[u8]| {
        [&(data.len() as u32).to_be_bytes()[..], kind, data, &[0; 4]].concat()
    };
    let mut header = [width.to_be_bytes(), height.to_be_bytes()].concat();
    header.extend_from_slice(&[8, 2, 0, 0, 0]);
    [
        b"\x89PNG\r\n\x1a\n".to_vec(),
        chunk(b"IHDR", &header),
        if animated {
            chunk(b"acTL", &[0, 0, 0, 2, 0, 0, 0, 0])
        } else {
            Vec::new()
        },
        chunk(b"IDAT", &[0]),
        chunk(b"IEND", &[]),
    ]
    .concat()
}

#[cfg(test)]
mod image_preview_tests {
    use super::*;

    fn jpeg(width: u16, height: u16) -> Vec<u8> {
        let mut bytes = vec![0xff, 0xd8, 0xff, 0xe0, 0, 4, 0, 0, 0xff, 0xc0, 0, 11, 8];
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&[1, 1, 0x11, 0, 0xff, 0xd9]);
        bytes
    }

    #[test]
    fn only_png_and_jpeg_within_the_byte_bound_are_previewable() {
        for mime in ["image/png", "image/jpeg"] {
            assert!(previewable_image(mime, 1) && previewable_image(mime, IMAGE_PREVIEW_MAX_BYTES));
            assert!(
                !previewable_image(mime, 0)
                    && !previewable_image(mime, IMAGE_PREVIEW_MAX_BYTES + 1)
            );
        }
        for mime in ["image/gif", "image/webp", "image/svg+xml", "text/plain"] {
            assert!(!previewable_image(mime, 4));
        }
    }

    #[test]
    fn headers_bound_decoded_pixels_and_reject_animated_or_malformed_rasters() {
        assert!(safe_static_raster(
            "image/png",
            &test_png(4000, 4000, false)
        ));
        assert!(!safe_static_raster(
            "image/png",
            &test_png(4001, 4000, false)
        ));
        assert!(!safe_static_raster("image/png", &test_png(0, 10, false)));
        assert!(!safe_static_raster("image/png", &test_png(8, 8, true)));
        assert!(!safe_static_raster(
            "image/png",
            &test_png(8, 8, false)[..20]
        ));
        assert!(!safe_static_raster("image/png", b"not an image"));
        assert!(safe_static_raster("image/jpeg", &jpeg(4000, 4000)));
        assert!(!safe_static_raster("image/jpeg", &jpeg(4001, 4000)));
        assert!(!safe_static_raster("image/jpeg", &jpeg(0, 4)));
        assert!(!safe_static_raster("image/jpeg", &[0xff, 0xd8, 0xff, 0xd9]));
        assert!(!safe_static_raster("image/jpeg", b"\x89PNG"));
        assert!(!safe_static_raster("image/gif", &test_png(8, 8, false)));
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImagePreview {
    pub revision: u64,
    pub session_id: String,
    pub message_id: String,
    pub digest: String,
    pub status: ImageStatus,
}

#[derive(Clone, Eq, PartialEq)]
pub enum ImageStatus {
    Loading,
    Ready {
        mime: String,
        bytes: std::sync::Arc<[u8]>,
    },
    Failed(String),
}

impl std::fmt::Debug for ImageStatus {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Loading => "Loading",
            Self::Ready { .. } => "Ready",
            Self::Failed(_) => "Failed",
        })
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DeliveryStatus {
    Sending,
    #[default]
    Sent,
    Read,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutboxMessage {
    pub id: String,
    pub session_id: String,
    pub text: String,
    pub status: DeliveryStatus,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TranscriptPages {
    pub revision: u64,
    pub generation: u64,
    pub page: crate::workspace::transcript_paging::Page,
    pub loading: bool,
    pub error: Option<String>,
    /// Counts the changes of the loaded rows that the reading position has to survive.
    pub prepend: u64,
    pub reading: Reading,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Reading {
    pub pending: Option<Place>,
    pub failed_before: bool,
    pub request: u64,
    pub part: Option<LargePart>,
    pub search: Option<TranscriptSearch>,
}

/// One readable part of a message that is too large to load whole.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct LargePart {
    pub message: String,
    pub slice: Option<Arc<MessageSlice>>,
    pub previous: Vec<u64>,
    pub wanted: u64,
    pub request: Option<u64>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MessageSlice {
    pub revision: String,
    pub text: String,
    pub offset: u64,
    pub next: Option<u64>,
    pub total: u64,
}

pub(crate) const SLICE_BYTES: u64 = 64 * 1024;

/// The matches found outside the loaded newest rows, oldest first.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TranscriptSearch {
    pub query: String,
    pub found: Vec<Message>,
    pub bytes: usize,
    pub next: Option<Place>,
}

impl TranscriptSearch {
    pub fn full(&self) -> bool {
        self.found.len() >= READING.rows || self.bytes >= READING.bytes
    }
}

pub(crate) fn current_pages(state: &State) -> Option<&TranscriptPages> {
    let history = state.chat.transcript_pages.as_ref()?;
    if state.connection.revision() != Some(history.revision)
        || state.connection.generation != history.generation
        || state.chat.selected_session.as_deref() != Some(history.page.session.as_str())
        || !matches!(&state.chat.transcript, Read::Ready(rendered) if rendered.revision == history.revision)
    {
        return None;
    }
    Some(history)
}

fn current_history(state: &State) -> Option<&TranscriptPages> {
    current_pages(state).filter(|history| !history.loading && history.error.is_none())
}

impl TranscriptPages {
    pub fn can_read_part(&self, message: &str) -> bool {
        self.page.large.contains(message)
            && (!self.page.unverified || !self.page.above_gap().contains(message))
            && self
                .reading
                .part
                .as_ref()
                .is_none_or(|part| part.request.is_none())
    }

    pub fn read(&self, place: Place) -> Intent {
        Intent::MoreTranscript {
            revision: self.revision,
            session_id: self.page.session.clone(),
            place,
        }
    }

    /// Reads on from the matches found so far.
    pub fn search_on(&self, query: &str) -> Option<Intent> {
        let text = query.trim();
        let from = match &self.reading.search {
            Some(search) if search.query == text => search.next.clone()?,
            _ if self.page.gap.is_some() => Place::Newest,
            _ => Place::Before(self.page.before.clone()?),
        };
        Some(self.read(Place::Search {
            text: text.into(),
            from: Box::new(from),
        }))
    }

    /// The loaded newest rows and everything found above them, for one search.
    pub fn matches(&self, loaded: &[Message], query: &str) -> Vec<Message> {
        let text = query.trim();
        let above = self.page.above_gap();
        let mut newest: Vec<_> = loaded
            .iter()
            .filter(|message| !above.contains(message.id.as_str()))
            .cloned()
            .collect();
        crate::view::filter_transcript(&mut newest, text);
        let Some(search) = self
            .reading
            .search
            .as_ref()
            .filter(|search| search.query == text)
        else {
            return newest;
        };
        let known: std::collections::HashSet<_> =
            newest.iter().map(|message| message.id.clone()).collect();
        let mut found: Vec<_> = search
            .found
            .iter()
            .filter(|message| !known.contains(&message.id))
            .cloned()
            .collect();
        found.append(&mut newest);
        found
    }
}

pub(crate) fn find_transcript_page(state: &State, query: &str) -> Option<Intent> {
    if state.page != Page::Chat || query.trim().is_empty() {
        return None;
    }
    current_history(state)?.search_on(query).filter(|_| {
        state
            .chat
            .transcript_pages
            .as_ref()
            .and_then(|history| history.reading.search.as_ref())
            .is_none_or(|search| search.query != query.trim() || !search.full())
    })
}

/// Reads the place around `reader` again when it is not loaded or was kept across a break.
pub(crate) fn reader_page(state: &State, reader: &str) -> Option<Intent> {
    let history = current_history(state)?;
    (state.page == Page::Chat
        && history.page.paged
        && (history.page.unverified || !history.page.holds(reader)))
    .then(|| history.read(Place::Around(reader.into())))
}

#[derive(Clone, Debug, PartialEq)]
pub struct TranscriptHistory {
    pub session_id: String,
    pub revision: u64,
    pub generation: u64,
    pub list: u64,
    pub notices: Read<Vec<TranscriptNotice>>,
    pub position: Option<ReadPosition>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReadPosition {
    pub after: u64,
    pub cues: Vec<serde_json::Value>,
}

pub fn next_list() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

#[derive(Clone, Debug, PartialEq)]
pub enum TranscriptNotice {
    Recall(std::sync::Arc<serde_json::Value>),
    Lifecycle(ycoding_client::lifecycle::Step),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingInput {
    pub edit_revision: Option<u64>,
    pub id: String,
    pub text: String,
    pub delivery: PendingDelivery,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingDelivery {
    Queue,
    Steer,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingInputAction {
    Remove,
    Steer,
    Edit {
        expected_revision: u64,
        text: String,
        token: u64,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Directory {
    pub path: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModelChange {
    pub revision: u64,
    pub choice: Option<ModelChoice>,
    pub failure: Option<crate::workspace::WorkspaceError>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ModelSource {
    Session(String),
    Directory(Option<String>),
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModelIdentity {
    pub id: String,
    pub provider_id: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModelProfile {
    pub name: String,
    pub active: bool,
    pub variants: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModelItem {
    pub identity: ModelIdentity,
    pub name: String,
    pub enabled: bool,
    pub context_limit: u64,
    pub variants: Vec<String>,
    pub profiles: Vec<ModelProfile>,
    pub speed: Option<ModelSpeed>,
}

impl ModelItem {
    pub(crate) fn variant_only(&self) -> bool {
        self.identity.provider_id == "antigravity"
            && !self.enabled
            && self.profiles.is_empty()
            && !self.variants.is_empty()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModelSpeed {
    pub base: String,
    pub tier: SpeedTier,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SpeedTier {
    Fast,
    Ultrafast,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModelCatalog {
    pub configured: Vec<ModelIdentity>,
    pub source: ModelSource,
    pub items: Vec<ModelItem>,
    pub current: Option<ModelChoice>,
    pub default: Option<ModelChoice>,
    pub agents: Vec<AgentModel>,
    pub location_default: Option<ModelChoice>,
    pub running: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentModel {
    pub id: String,
    pub selectable: bool,
    pub model: Option<ModelChoice>,
}

impl ModelCatalog {
    pub fn default_for(&self, agent: Option<&str>) -> Option<ModelChoice> {
        self.agents
            .iter()
            .find(|entry| agent.map_or(entry.selectable, |id| entry.id == id))
            .and_then(|entry| entry.model.clone())
            .or_else(|| self.location_default.clone())
    }

    pub fn next_choice(&self) -> Option<&ModelChoice> {
        self.current.as_ref().or(self.default.as_ref())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ModelChoice {
    pub identity: ModelIdentity,
    pub profile: Option<String>,
    pub variant: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Message {
    pub id: String,
    pub created: u64,
    pub streaming: bool,
    pub author: String,
    pub text: String,
    pub from_user: bool,
    pub delivery: DeliveryStatus,
    pub parts: Vec<MessagePart>,
    pub rating: Option<Rating>,
}

impl Message {
    pub(crate) fn generated(&self, digest: &str) -> Option<&GeneratedImage> {
        self.parts.iter().find_map(|part| match part {
            MessagePart::GeneratedImage(image) if image.digest == digest => Some(image),
            _ => None,
        })
    }

    pub(crate) fn shortened(&self) -> bool {
        self.parts.contains(&MessagePart::Shortened)
    }

    pub(crate) fn display_text<'a>(&self, text: &'a str) -> std::borrow::Cow<'a, str> {
        use ycoding_client::atelier::{Segment, compile};
        if !self.shortened() || !text.contains("```ycoding-ui") {
            return text.into();
        }
        let compiled = compile(text);
        let mut readable = String::new();
        for segment in &compiled.segments {
            let line = match segment {
                Segment::Text(prose) => {
                    readable.push_str(prose);
                    continue;
                }
                Segment::Block(id) => compiled.block(id).map(|block| block.spec.fallback.as_str()),
                Segment::Legacy(index) => {
                    compiled.legacy.get(*index).map(|item| item.title.as_str())
                }
                Segment::Issue(index) => compiled
                    .issues
                    .get(*index)
                    .map(|issue| issue.code.message()),
                Segment::Pending => None,
            };
            readable.push_str(&crate::view::safe_text(
                line.unwrap_or("Partial UI composition"),
            ));
            readable.push('\n');
        }
        readable.into()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rating {
    Up,
    Down,
}

impl Rating {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            _ => None,
        }
    }

    pub fn wire(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reaction {
    Rate(Option<Rating>),
    Regenerate,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReactionNote {
    pub message_id: String,
    pub text: String,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ToolTime {
    pub created: Option<u64>,
    pub ran: Option<u64>,
    pub completed: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToolError {
    pub kind: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MessagePart {
    Text(String),
    Reply {
        text: String,
        completed: Option<u64>,
        failed: bool,
    },
    Failure {
        message: String,
        completed: Option<u64>,
    },
    Reasoning(ReasoningPart),
    Tool {
        id: String,
        name: String,
        status: String,
        input: String,
        content: Vec<String>,
        executed: Option<bool>,
        time: ToolTime,
        structured: Option<String>,
        result: Option<String>,
        error: Option<ToolError>,
    },
    Attachment {
        name: String,
        mime: String,
        digest: String,
        bytes: u64,
    },
    GeneratedImage(GeneratedImage),
    Video(Box<crate::video::Card>),
    Shortened,
    Unanswered,
}

impl MessagePart {
    pub(crate) fn image_outcome(&self) -> Option<&str> {
        let Self::Tool { name, content, .. } = self else {
            return None;
        };
        match content.as_slice() {
            [label]
                if name == "image_gen"
                    && matches!(label.as_str(), SAVED_ORIGINAL | IMAGE_LIMIT) =>
            {
                Some(label)
            }
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReasoningPart {
    pub text: String,
    pub created: Option<u64>,
    pub completed: Option<u64>,
}

impl From<&str> for ReasoningPart {
    fn from(text: &str) -> Self {
        Self {
            text: text.into(),
            created: None,
            completed: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DisplayRow {
    pub title: String,
    pub details: DisplayValue,
    pub session_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DisplayValue {
    Empty,
    Text(String),
    Number(f64),
    Flag(bool),
    List(Vec<DisplayValue>),
    Fields(BTreeMap<String, DisplayValue>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct PendingRequest {
    pub id: String,
    pub owner_session_id: String,
    pub title: String,
    pub details: DisplayValue,
    pub kind: RequestKind,
    pub created: Option<u64>,
}

impl PendingRequest {
    pub fn is_question_form(&self) -> bool {
        matches!(
            self.kind,
            RequestKind::Form(_) | RequestKind::Review(ReviewKind::Form(_))
        ) && matches!(
            &self.details,
            DisplayValue::Fields(fields)
                if fields.get("kind") == Some(&DisplayValue::Text("question".into()))
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum RequestKind {
    Permission { allow_always: bool },
    Guardrail,
    Form(Vec<FormField>),
    Question(Vec<Question>),
    ChildQuestion { parent_id: String },
    Review(ReviewKind),
}

impl RequestKind {
    pub fn is_gate(&self) -> bool {
        matches!(
            self,
            Self::Permission { .. }
                | Self::Guardrail
                | Self::Review(ReviewKind::Permission { .. } | ReviewKind::Guardrail)
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ReviewKind {
    Permission { allow_always: bool },
    Guardrail,
    Form(Vec<FormField>),
    Question(Vec<Question>),
    SubagentQuestion,
    Recovery,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    pub title: String,
    pub choices: Vec<Choice>,
    pub multiple: bool,
    pub custom: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FormField {
    pub key: String,
    pub title: String,
    pub description: Option<String>,
    pub required: bool,
    pub when: Vec<Condition>,
    pub kind: FieldKind,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Condition {
    pub key: String,
    pub equals: bool,
    pub value: AnswerValue,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FieldKind {
    Text,
    Number {
        integer: bool,
    },
    Boolean,
    Choice {
        options: Vec<Choice>,
        multiple: bool,
        custom: bool,
    },
    External,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub value: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AnswerValue {
    Text(String),
    Number(f64),
    Boolean(bool),
    Choices(Vec<String>),
}

pub type FormAnswer = BTreeMap<String, AnswerValue>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Allow {
    Once,
    Always,
    Reject,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Decision {
    Permission {
        reply: Allow,
        message: Option<String>,
    },
    Guardrail(Allow),
    Form(FormAnswer),
    CancelForm,
    Question(Vec<Vec<String>>),
    RejectQuestion,
    ChildQuestion {
        parent_id: String,
        text: String,
    },
    Review(ReviewDecision),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ReviewDecision {
    Permission(Allow),
    Guardrail(Allow),
    Form(FormAnswer),
    Question(Vec<Vec<String>>),
    SubagentQuestion(String),
    DismissQuestion,
    DismissSubagentQuestion,
    ContinueRecovery,
    StopRecovery,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    pub revision: u64,
    pub selected_session_id: String,
    pub owner_session_id: String,
    pub request_id: String,
    pub decision: Decision,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChildAnswerResult {
    pub attempt: u64,
    pub revision: u64,
    pub selected_session_id: String,
    pub owner_session_id: String,
    pub request_id: String,
    pub outcome: Result<(), crate::workspace::WorkspaceError>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GuardrailRecovery {
    Cancel,
    Retry,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DraftIds {
    pub session_id: String,
    pub message_id: String,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ExecutionMode {
    #[default]
    Sandboxed,
    FullAccess,
}

impl ExecutionMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "sandboxed" => Some(Self::Sandboxed),
            "full_access" => Some(Self::FullAccess),
            _ => None,
        }
    }

    pub fn value(self) -> &'static str {
        match self {
            Self::Sandboxed => "sandboxed",
            Self::FullAccess => "full_access",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Sandboxed => "Sandboxed",
            Self::FullAccess => "Full Access",
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            Self::Sandboxed => Self::FullAccess,
            Self::FullAccess => Self::Sandboxed,
        }
    }
}

#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, serde::Deserialize, serde::Serialize,
)]
pub enum Autonomy {
    Manual,
    ApproveForMe,
    Auto,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AutonomyModes(pub [Autonomy; 3]);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AutonomyCategory {
    Permissions,
    Guardrails,
    Answers,
}

impl AutonomyCategory {
    #[cfg(any(target_os = "macos", test))]
    pub(crate) const ALL: [Self; 3] = [Self::Permissions, Self::Guardrails, Self::Answers];

    pub(crate) fn key(self) -> &'static str {
        AutonomyModes::KEYS[self as usize]
    }

    pub(crate) fn mode(self, modes: AutonomyModes) -> Autonomy {
        modes.0[self as usize]
    }
}

impl AutonomyModes {
    pub(crate) const KEYS: [&str; 3] = ["permissions", "guardrails", "answers"];

    pub(crate) fn reported(values: [&str; 3]) -> Option<Self> {
        let [permissions, guardrails, answers] = values;
        let parse = |value| match value {
            "manual" => Some(Autonomy::Manual),
            "approve_for_me" => Some(Autonomy::ApproveForMe),
            "auto" => Some(Autonomy::Auto),
            _ => None,
        };
        Some(Self([
            parse(permissions)?,
            parse(guardrails)?,
            parse(answers)?,
        ]))
    }

    pub(crate) fn confirmation(self) -> String {
        let [permissions, guardrails, answers] = self.0.map(Autonomy::value);
        format!("Change autonomy decisions to {permissions}/{guardrails}/{answers}?")
    }
}

impl Autonomy {
    pub fn value(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::ApproveForMe => "approve_for_me",
            Self::Auto => "auto",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Manual => "Always Ask",
            Self::ApproveForMe => "Approve for me",
            Self::Auto => "Auto",
        }
    }
    #[cfg(any(target_os = "macos", test))]
    pub fn category_label(self) -> &'static str {
        match self {
            Self::Manual => "Manual",
            Self::ApproveForMe => "Approve for me",
            Self::Auto => "Auto",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DraftTarget {
    New {
        directory: Option<String>,
        model: Option<ModelChoice>,
        autonomy: Option<Autonomy>,
    },
    Existing,
}

#[derive(Clone, Eq, PartialEq)]
pub struct DraftImage {
    pub(crate) marker: String,
    pub(crate) png: std::sync::Arc<[u8]>,
}

impl std::fmt::Debug for DraftImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DraftImage")
            .field("marker", &self.marker)
            .field("bytes", &self.png.len())
            .finish()
    }
}

pub(crate) fn blank_message(text: &str, pictures: usize) -> bool {
    text.trim().is_empty() && pictures == 0
}

impl DraftImage {
    pub(crate) const MAX_BYTES: usize = 20 * 1024 * 1024;
    pub(crate) const MAX_TOTAL_BYTES: usize = Self::MAX_BYTES;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AnswerTarget {
    pub key: crate::scenario_sync::Key,
    pub revision: u32,
    pub part: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Draft {
    pub revision: u64,
    pub attempt: u64,
    pub ids: DraftIds,
    pub target: DraftTarget,
    pub text: String,
    pub picks: Vec<crate::slash::MentionPick>,
    pub images: std::sync::Arc<[DraftImage]>,
    pub pastes: std::sync::Arc<[crate::paste::PastedText]>,
    pub restored: Option<std::sync::Arc<crate::session_tools::UndoDraft>>,
    pub editor: Option<crate::editor_context::Key>,
    pub answer_targets: Vec<AnswerTarget>,
    pub revert: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SendResult {
    pub revision: u64,
    pub attempt: u64,
    pub ids: DraftIds,
    pub outcome: SendOutcome,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SendOutcome {
    Pending,
    Confirmed,
    Unconfirmed(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StaleSend {
    /// How often this message was refused before.
    pub earlier: u64,
    pub ids: DraftIds,
    pub targets: Vec<AnswerTarget>,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Intent {
    LoadScenarios {
        connection: u64,
        epoch: u64,
        session: String,
    },
    Scenario(Box<crate::scenario_sync::Change>),
    LoadMeshes {
        connection: u64,
        session: String,
        artifacts: std::collections::BTreeSet<String>,
    },
    ReadBranch {
        connection: u64,
        session: String,
    },
    MeetingWindow(bool),
    Meeting(Box<crate::meeting::Request>),
    WatchEditor(Option<crate::editor_context::Owner>),
    ToggleEditor(crate::editor_context::Owner),
    ReadCompanion(crate::companion::Request),
    LoadVoiceIntegrations(ModelSource),
    LoadMeetingCapabilities(Option<String>),
    CloseCompanion(crate::companion::Owner),
    Interaction(crate::interaction::Owner, crate::interaction::Command),
    SessionTool(crate::session_tools::Request),
    CloseSessionTool(u64),
    Inspect(crate::inspector::Request),
    TerminalCommand(u64, u64, crate::inspector::Command),
    CopyTranscript {
        revision: u64,
        session_id: String,
    },
    ExportAttachment {
        revision: u64,
        session_id: String,
        message_id: String,
        digest: String,
        path: String,
    },
    CancelAttachment,
    PreviewImage {
        revision: u64,
        session_id: String,
        message_id: String,
        digest: String,
    },
    Artifact(crate::artifact::Command),
    Video(crate::video::Command),
    Connect(Selection),
    RetryConnection,
    Disconnect,
    Show(Page),
    Usage(crate::usage::Control),
    UsageDock(bool),
    FindSessions(String),
    MoreSessions {
        revision: u64,
        cursor: String,
    },
    MoreTranscript {
        revision: u64,
        session_id: String,
        place: Place,
    },
    /// The message at the top of the view; none while the view follows the newest rows.
    ReadTranscript {
        revision: u64,
        session_id: String,
        message: Option<String>,
    },
    ReadMessagePart {
        revision: u64,
        session_id: String,
        message: String,
        offset: u64,
    },
    MoreTeam {
        revision: u64,
        master_id: String,
        cursor: String,
    },
    OpenTeamChild {
        revision: u64,
        master_id: String,
        child_id: String,
    },
    TeamControl {
        revision: u64,
        master_id: String,
        target: crate::team_control::Target,
    },
    ArchiveTeamChild {
        revision: u64,
        master_id: String,
        child_id: String,
        created: Option<u64>,
        archived: bool,
    },
    TeamShellControl {
        revision: u64,
        master_id: String,
        shell_id: String,
        action: crate::team_control::ShellAction,
        expected_pid: Option<u64>,
    },
    LoadTeamShellOutput {
        revision: u64,
        owner_id: String,
        shell_id: String,
        cursor: u64,
        limit: u64,
    },
    SubagentMessage {
        revision: u64,
        run: u64,
        master_id: String,
        child_id: String,
        created: Option<u64>,
        message_id: String,
        text: String,
        delivery: String,
    },
    SubagentResume {
        revision: u64,
        run: u64,
        master_id: String,
        child_id: String,
        created: Option<u64>,
    },
    SelectSession {
        revision: u64,
        session_id: String,
    },
    NewChat,
    Refresh,
    Send(Draft),
    Stop {
        revision: u64,
        session_id: String,
    },
    ChangePendingInput {
        revision: u64,
        session_id: String,
        message_id: String,
        action: PendingInputAction,
    },
    ArchiveListed {
        revision: u64,
        session_id: String,
        archived: bool,
    },
    RemoveListed {
        revision: u64,
        session_id: String,
    },
    ResolveDeletion {
        revision: u64,
        session_id: String,
        action: DeletionRecovery,
    },
    Pin {
        revision: u64,
        session_id: String,
        pinned: bool,
    },
    React {
        revision: u64,
        session_id: String,
        message_id: String,
        reaction: Reaction,
    },
    Answer(Answer),
    RecoverGuardrail {
        revision: u64,
        owner_session_id: String,
        request_id: String,
        action: GuardrailRecovery,
    },
    ReadModels {
        revision: u64,
        source: ModelSource,
    },
    RetrySend(String),
    ReadComposer {
        revision: u64,
        source: ModelSource,
    },
    AutoModel {
        revision: u64,
        session_id: String,
    },
    SwitchModel {
        revision: u64,
        session_id: String,
        choice: ModelChoice,
    },
    OpenDirectory {
        revision: u64,
        directory: String,
    },
    ManageSession {
        revision: u64,
        session_id: String,
        change: SessionManage,
    },
    FindFiles {
        revision: u64,
        source: ModelSource,
        query: String,
    },
    Files(crate::files::Command),
    OpenSibling {
        revision: u64,
        session_id: String,
        parent_id: Option<String>,
        forward: bool,
    },
    CheckForUpdates,
    AutomaticUpdates(bool),
    InstallDesktopUpdate(String),
    ReadWorkload {
        revision: u64,
        session: Option<String>,
    },
    ReadBackendSettings {
        revision: u64,
        source: ModelSource,
    },
    ChangeBackendSettings {
        revision: u64,
        source: ModelSource,
        change: BackendSettingsChange,
    },
    ReadSystem {
        revision: u64,
        source: ModelSource,
    },
    ReadService {
        revision: u64,
        source: ModelSource,
        service: Service,
        refresh: bool,
    },
    ChangeService {
        revision: u64,
        source: ModelSource,
        change: ServiceChange,
    },
    RefreshRemote {
        revision: u64,
        source: ModelSource,
        discard_pairing: bool,
    },
    ManageSystem {
        revision: u64,
        source: ModelSource,
        change: SystemChange,
    },
    ProjectPanel(bool),
    SelectProject(String),
    OpenProjectConversation(crate::project_home::Target),
    RefreshProjectHome,
    ToggleProjectBoard(ProjectBoardTarget),
    ReadProjectBoard(ProjectBoardTarget),
    RetryProjectBoard(ProjectBoardTarget),
    ChangeMember {
        revision: u64,
        change: MemberChange,
    },
    CreateProject {
        revision: u64,
        name: String,
        directory: String,
        outcome: Option<String>,
        master_session_id: Option<String>,
    },
    UpdateProject {
        revision: u64,
        project: String,
        name: Option<String>,
        master_session_id: Option<String>,
        members: Option<Vec<String>>,
        concurrency: Option<crate::application::Concurrency>,
        delegated_decisions: Option<crate::application::DelegatedDecisions>,
    },
    DeleteProject {
        revision: u64,
        project: String,
        name: String,
    },
    ControlProjectTasks {
        revision: u64,
        group_id: String,
        group_revision: u64,
        action: crate::project_home::controls::ProjectTaskAction,
    },
    RestoreProjectFromList(String),
    OpenProjectTeam {
        revision: u64,
        group_id: String,
        root_session_id: String,
    },
    OpenDotThread(String),
    RefreshDotThread,
    RefreshDotThreads,
    SearchDotThreads(String),
    PinDotThread {
        thread_id: String,
        pinned: bool,
    },
    ArchiveDotThread {
        thread_id: String,
        archived: bool,
    },
    SendDotThreadMessage {
        thread_id: String,
        text: String,
    },
    InterruptDotThread {
        thread_id: String,
        turn_id: String,
    },
    RespondDotThreadRequest {
        thread_id: String,
        request_id: String,
        decision: Option<String>,
        answers: Option<BTreeMap<String, Vec<String>>>,
    },
}

#[cfg(test)]
mod removal_tests {
    use super::*;

    #[test]
    fn session_manage_distinguishes_archive_remove_unarchive_and_permanent_delete() {
        assert_eq!(SessionManage::Archive.name(), "archive");
        assert_eq!(SessionManage::Unarchive.name(), "unarchive");
        assert_eq!(
            SessionManage::RemoveFromWorkspace.name(),
            "remove from workspace"
        );
        assert_eq!(SessionManage::Delete.name(), "delete");
        assert!(
            SessionManage::RemoveFromWorkspace
                .prompt()
                .contains("Removed")
        );
        assert!(
            SessionManage::Delete
                .prompt()
                .contains("Permanently delete")
        );
        assert_ne!(
            SessionManage::RemoveFromWorkspace.prompt(),
            SessionManage::Delete.prompt()
        );
        assert_ne!(
            SessionManage::RemoveFromWorkspace.prompt(),
            SessionManage::Archive.prompt()
        );
    }

    #[test]
    fn every_session_confirmation_says_what_happens() {
        for change in [
            SessionManage::Archive,
            SessionManage::Unarchive,
            SessionManage::Background,
            SessionManage::Defer,
            SessionManage::Daybreak(Some(Daybreak::Blue)),
            SessionManage::Daybreak(None),
            SessionManage::SaveAutonomyDefault {
                category: AutonomyCategory::Guardrails,
                mode: Autonomy::Auto,
                previous: Autonomy::Manual,
            },
        ] {
            let prompt = change.prompt();
            assert_ne!(prompt, format!("{}?", change.name()));
            assert!(prompt.contains("Session"), "{prompt}");
        }
        assert_eq!(
            SessionManage::Archive.prompt(),
            "Archive this Session? You find it under Archived and can restore it any time."
        );
    }
}
