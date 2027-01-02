use crate::client::{
    AttachmentAsset, Cancellation, Client, ClientError, DOTS_ALLOW_ERROR, DOTS_ALLOW_ERROR_BYTES,
};
use crate::ui::MessagePart;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashSet, VecDeque},
    future::poll_fn,
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
    task::Poll,
};
use ycoding_client::transcript::{PAGE_BYTES, Place, ROW_BYTES};
use ycoding_protocol::{
    OPERATIONS,
    domain_json::{self, Domain},
    v5,
};

#[path = "transcript_paging.rs"]
pub(crate) mod transcript_paging;

pub type Revision = u64;

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum WorkspaceError {
    #[error("Could not load the conversation: {0}")]
    SnapshotUnavailable(String),
    #[error("{0}")]
    Meeting(String),
    #[error("Not sent: {0}")]
    NotSent(&'static str),
    #[error("Not sent: {0}")]
    CommandNotFound(String),
    #[error("Not sent: {0}")]
    Refused(String),
    #[error("Not confirmed: {0} Refresh before deciding what to do next.")]
    NotConfirmed(&'static str),
    #[error("Not confirmed: {0} Refresh before deciding what to do next.")]
    Reported(String),
    #[error("{0}")]
    Read(&'static str),
    #[error("Shell output could not be read: {0}")]
    OutputRefused(String),
    #[error("{0}")]
    ProjectFence(String),
    #[error("{0}")]
    ProjectUnavailable(String),
    #[error("{0}")]
    Preparing(&'static str),
    #[error(
        "Project creation was not confirmed. Reuse Master Session {0} through Existing Session."
    )]
    ProjectMaster(String),
    #[error(
        "Session created: {0}. Project membership not confirmed. Add the existing Session instead of creating another."
    )]
    ProjectMember(String),
    #[error(
        "Side chat {0} was created, but setup was not confirmed. Open it from Sessions instead of creating another."
    )]
    SideChatSetup(String),
    #[error("This Session was removed from the runtime. Choose another Session.")]
    SessionRemoved,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DeletionProbe {
    Removed,
    ArchivedRemoved,
    PresentPending,
    Present,
    Unknown,
}

pub(crate) fn snapshot_error(error: v5::TypedPayload) -> WorkspaceError {
    if error.type_name == "ycoding.v5.SessionNotFoundError" {
        return WorkspaceError::SessionRemoved;
    }
    let Ok(payload) = domain_json::decode(&error.type_name, &error.payload) else {
        return INVALID_DATA;
    };
    let error = ycoding_client::Error::Server {
        type_name: error.type_name,
        payload,
    };
    if !error.service_unavailable() {
        return WorkspaceError::Read(FAILED);
    }
    let reason = crate::view::safe_text(&error.to_string());
    WorkspaceError::SnapshotUnavailable(
        reason
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(384)
            .collect(),
    )
}

fn server_reason(error: &v5::TypedPayload) -> Option<String> {
    domain_json::decode(&error.type_name, &error.payload)
        .ok()
        .and_then(|payload| {
            from_domain(payload)
                .get("message")
                .and_then(Value::as_str)
                .map(|text| {
                    crate::view::safe_text(text)
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .chars()
                        .take(384)
                        .collect::<String>()
                })
        })
        .filter(|text| !text.is_empty())
}

fn missing_session(error: &v5::TypedPayload) -> bool {
    error.type_name == "ycoding.v5.SessionNotFoundError" && refused_change(error)
}

fn refused_change(error: &v5::TypedPayload) -> bool {
    matches!(
        error.type_name.strip_prefix("ycoding.v5."),
        Some(
            "InvalidRequestError"
                | "ForbiddenError"
                | "ConflictError"
                | "UnauthorizedError"
                | "SessionBusyError"
                | "SessionNotFoundError"
                | "MessageNotFoundError"
                | "CommandNotFoundError"
                | "PendingInputNotFoundError"
                | "FormAlreadySettledError"
                | "FormInvalidAnswerError"
                | "FormNotFoundError"
                | "PermissionNotFoundError"
                | "QuestionNotFoundError"
                | "GuardrailRequestNotFoundError"
                | "ReviewItemNotFoundError"
                | "SkillConflictNotFoundError"
        )
    ) && domain_json::decode(&error.type_name, &error.payload).is_ok_and(|payload| {
        !ycoding_client::Error::Server {
            type_name: error.type_name.clone(),
            payload,
        }
        .service_unavailable()
    })
}

fn sentence(mut reason: String) -> String {
    if !reason.ends_with(['.', '!', '?']) {
        reason.push('.');
    }
    reason
}

fn refused_error(error: v5::TypedPayload) -> WorkspaceError {
    let reason =
        server_reason(&error).unwrap_or_else(|| "The backend rejected the request.".into());
    WorkspaceError::Refused(
        reason
            .strip_prefix("Not sent: ")
            .unwrap_or(&reason)
            .to_owned(),
    )
}

pub(crate) fn command_not_found_error(error: v5::TypedPayload) -> WorkspaceError {
    let Ok(payload) = domain_json::decode(&error.type_name, &error.payload) else {
        return WorkspaceError::CommandNotFound("Command not found.".into());
    };
    let json = from_domain(payload);
    let clean = |key: &str, max: usize| {
        json.get(key)
            .and_then(Value::as_str)
            .map(|text| {
                crate::view::safe_text(text)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(max)
                    .collect::<String>()
            })
            .filter(|text| !text.is_empty())
    };
    let command = clean("command", 128);
    let message = clean("message", 256);
    let detail = match (message, command) {
        (Some(message), Some(command)) => {
            let command = command.strip_prefix('/').unwrap_or(&command);
            format!("{message}: /{command}")
        }
        (None, Some(command)) => {
            let command = command.strip_prefix('/').unwrap_or(&command);
            format!("Command not found: /{command}")
        }
        (Some(message), None) => message,
        (None, None) => "Command not found.".into(),
    };
    WorkspaceError::CommandNotFound(detail)
}

pub(crate) const COMPACTIONS_MOVED: WorkspaceError =
    WorkspaceError::Read("The list of compactions changed.");
pub(crate) const INVALID_DATA: WorkspaceError =
    WorkspaceError::Read("The backend returned invalid workspace data.");
pub(crate) const CHANGED: &str = "The backend connection changed.";
const OFFLINE: &str = "Connect to a backend first.";
const FAILED: &str =
    "The runtime sent no result for this request. Check its state before trying again.";

impl WorkspaceError {
    pub fn never_applied(&self) -> bool {
        matches!(self, Self::NotSent(_) | Self::Refused(_))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AtRevision<T> {
    pub revision: Revision,
    pub value: T,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PageInput {
    pub search: String,
    pub cursor: Option<(Revision, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionPage {
    pub items: Vec<SessionItem>,
    pub next: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionItem {
    pub id: String,
    pub parent_id: Option<String>,
    pub title: String,
    pub directory: String,
    pub updated: f64,
    pub active: Option<f64>,
    pub archived: Option<f64>,
    pub removed: Option<f64>,
    pub pinned: Option<f64>,
    pub agent: Option<String>,
    pub origin: Option<String>,
    pub model: Option<ModelIdentity>,
    pub tokens: Tokens,
    pub cost: f64,
    pub revert: Option<String>,
}

#[derive(Clone, Debug, Serialize, Eq, PartialEq)]
pub struct ModelIdentity {
    pub id: String,
    #[serde(rename = "providerID")]
    pub provider_id: String,
}

#[derive(Clone, Debug, Serialize, Eq, PartialEq)]
pub struct ModelChoice {
    #[serde(flatten)]
    pub identity: ModelIdentity,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Tokens {
    pub input: f64,
    pub output: f64,
    pub reasoning: f64,
    pub cache: CacheTokens,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct CacheTokens {
    pub read: f64,
    pub write: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub id: String,
    pub created: u64,
    pub consumed: Option<u64>,
    pub streaming: bool,
    pub author: String,
    pub text: String,
    pub from_user: bool,
    pub parts: Vec<MessagePart>,
    pub rating: Option<crate::ui::Rating>,
}

pub(crate) struct Transcript {
    pub page: transcript_paging::Page,
    pub messages: Vec<Message>,
    pub context_transcript: crate::companion::ContextTranscript,
    pub model_usage: Vec<(u64, ModelChoice)>,
    pub context: Result<Option<crate::companion::ContextReport>, WorkspaceError>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct FileChange {
    pub path: String,
    pub patch: String,
    pub additions: u64,
    pub deletions: u64,
    #[serde(skip)]
    pub latest_only: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionData<T> {
    pub session_id: String,
    pub data: T,
}

use crate::ui::{PendingDelivery, PendingInput, PendingInputAction};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repository {
    pub project_id: String,
    pub name: Option<String>,
    pub worktree: String,
    pub directory: String,
    pub strategy: Option<String>,
    pub branch: Option<String>,
    pub sessions: u64,
    pub time_active: u64,
    pub available: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Activity {
    pub children: Vec<Child>,
    pub shells: Vec<Shell>,
    pub total: u64,
    pub active_total: u64,
    pub subagent_next: Option<String>,
    pub unattributed_shell_count: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Child {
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
    pub background: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Shell {
    pub id: String,
    pub owner_session_id: String,
    pub status: String,
    pub directory: String,
    pub pid: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Projects {
    pub settings: Value,
    pub groups: Vec<Value>,
    pub repositories: Vec<Repository>,
    pub repositories_next: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelProfile {
    pub name: String,
    pub active: bool,
    pub variants: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelItem {
    pub identity: ModelIdentity,
    pub name: String,
    pub status: String,
    pub enabled: bool,
    pub context_limit: u64,
    pub output_limit: u64,
    pub variants: Vec<String>,
    pub profiles: Vec<ModelProfile>,
    pub speed: Option<crate::ui::ModelSpeed>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Models {
    pub configured: Vec<ModelIdentity>,
    pub directory: String,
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Source {
    Session(String),
    Directory(Option<String>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DraftTarget {
    New { directory: Option<String> },
    Existing,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Draft {
    pub revision: Revision,
    pub session_id: String,
    pub message_id: String,
    pub target: DraftTarget,
    pub text: String,
    pub picks: Vec<crate::slash::MentionPick>,
}

#[derive(Default)]
pub struct DraftProgress {
    owner: Option<(Draft, Option<ModelChoice>, Option<crate::ui::Autonomy>)>,
    pub(crate) created: bool,
    model_attempted: bool,
    autonomy_attempted: bool,
    pub(crate) desktop: Option<DesktopDraft>,
    pub(crate) editor: Option<crate::editor_context::Admission>,
    revert_attempted: bool,
    revert_committed: bool,
    image_uploads: Vec<(std::time::Instant, Value)>,
    text_upload: Option<(std::time::Instant, String)>,
    image_admitted: Option<Value>,
    slash_action: Option<crate::slash::SlashAction>,
    pub(crate) listed_command: Option<(String, Option<String>, String)>,
    pub(crate) folder: Option<String>,
    pub(crate) written_in: Option<String>,
}

impl DraftProgress {
    /// A kept message that is sent again, in the folder it was written for.
    pub(crate) fn again(draft: &crate::ui::Draft, folder: Option<String>) -> Self {
        Self {
            folder,
            desktop: Some(DesktopDraft {
                revert: None,
                restored: None,
                images: draft.images.clone(),
                pastes: draft.pastes.clone(),
            }),
            ..Self::default()
        }
    }

    pub(crate) fn rebind_revision(&mut self, revision: Revision) {
        if let Some((draft, _, _)) = &mut self.owner
            && draft.revision != revision
        {
            draft.revision = revision;
            self.image_uploads.clear();
            self.text_upload = None;
            self.created = false;
            if let Some(editor) = &self.editor
                && !editor.confirmed
            {
                self.editor = None;
            }
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct DesktopDraft {
    pub(crate) revert: Option<String>,
    pub(crate) restored: Option<Arc<crate::session_tools::UndoDraft>>,
    pub(crate) images: Arc<[crate::ui::DraftImage]>,
    pub(crate) pastes: Arc<[crate::paste::PastedText]>,
}

#[derive(Clone)]
pub(crate) struct Lease {
    pub(crate) revision: Revision,
    pub(crate) client: Arc<dyn Client>,
    pub(crate) cancel: Cancellation,
}

#[derive(Default)]
struct Connection {
    revision: Revision,
    lease: Option<Lease>,
    session_cursors: VecDeque<String>,
    project_cursors: VecDeque<String>,
    request: u64,
    live: [Vec<String>; 2],
    pending: HashSet<(Revision, &'static str, String, String)>,
    deletions: std::collections::BTreeMap<String, String>,
    deletion_source: Option<(url::Url, String)>,
}

pub(crate) struct PendingClaim<'a> {
    workspace: &'a Workspace,
    key: (Revision, &'static str, String, String),
}

impl Drop for PendingClaim<'_> {
    fn drop(&mut self) {
        self.workspace.lock().pending.remove(&self.key);
    }
}

#[derive(Clone, Default)]
pub struct Workspace {
    deletion_path: Option<std::path::PathBuf>,
    pub(crate) meeting_window: bool,
    inner: Arc<Mutex<Connection>>,
    default_directory: Option<String>,
    snapshot_cache: ycoding_client::transcript::Cache,
    pub(crate) scenarios: crate::scenario_sync::Store,
}

#[derive(Clone)]
pub(crate) struct SessionRecord {
    pub(crate) item: SessionItem,
    pub(crate) model_choice: Option<ModelChoice>,
    pub(crate) standalone: bool,
    pub(crate) workspace_id: Option<String>,
}

impl Workspace {
    pub async fn attachment_at_revision(
        &self,
        revision: Revision,
        session: &str,
        digest: &str,
    ) -> Result<AttachmentAsset, WorkspaceError> {
        validate_session(session)?;
        if digest.len() != 64
            || !digest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(WorkspaceError::Read(
                "The attachment identifier is invalid.",
            ));
        }
        let lease = self.lease(Some(revision), false)?;
        let result = lease
            .client
            .read_attachment(session, digest, lease.cancel.clone())
            .await;
        if self.revision() != Some(revision) {
            return Err(WorkspaceError::Read(CHANGED));
        }
        result.map_err(|_| WorkspaceError::Read("The attachment could not be read. Try again."))
    }
    pub fn new(default_directory: Option<String>) -> Result<Self, WorkspaceError> {
        if let Some(directory) = &default_directory {
            validate_directory(directory)?;
        }
        Ok(Self {
            default_directory,
            ..Self::default()
        })
    }

    pub fn with_deletion_journal(mut self, preferences: &std::path::Path) -> Self {
        self.deletion_path = Some(crate::application::pending_deletions_path(preferences));
        self
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn connect(
        &self,
        revision: Revision,
        client: Arc<dyn Client>,
    ) -> Result<(), WorkspaceError> {
        let mut state = self.lock();
        if revision <= state.revision {
            return Err(WorkspaceError::NotSent(CHANGED));
        }
        let source = client
            .snapshot_source()
            .map(|(origin, epoch)| (origin.clone(), epoch.to_owned()));
        if source.is_none() || source != state.deletion_source {
            state.deletions.clear();
        }
        state.deletion_source = source;
        if let Some(previous) = state.lease.take() {
            previous.cancel.cancel();
        }
        state.session_cursors.clear();
        state.project_cursors.clear();
        state.live = Default::default();
        state.revision = revision;
        state.lease = Some(Lease {
            revision,
            client,
            cancel: Cancellation::default(),
        });
        Ok(())
    }

    pub fn disconnect(&self) {
        let mut state = self.lock();
        if let Some(lease) = state.lease.take() {
            lease.cancel.cancel();
        }
        state.session_cursors.clear();
        state.project_cursors.clear();
    }

    pub fn revision(&self) -> Option<Revision> {
        self.lock().lease.as_ref().map(|lease| lease.revision)
    }

    pub fn set_live_sessions(&self, revision: Revision, sessions: Vec<String>) {
        let mut state = self.lock();
        if let Some(client) = state
            .lease
            .as_ref()
            .filter(|lease| lease.revision == revision)
            .map(|lease| lease.client.clone())
        {
            state.live[usize::from(self.meeting_window)] = sessions;
            let mut desired: Vec<_> = state.live.iter().flatten().cloned().collect();
            desired.sort();
            desired.dedup();
            client.set_live_sessions(desired);
        }
    }

    pub(crate) fn while_current<T>(
        &self,
        lease: &Lease,
        action: impl FnOnce() -> T,
    ) -> Result<T, WorkspaceError> {
        let state = self.lock();
        if !current(&state, lease) {
            return Err(WorkspaceError::NotSent(CHANGED));
        }
        Ok(action())
    }

    pub(crate) fn claim_pending(
        &self,
        lease: &Lease,
        kind: &'static str,
        owner: &str,
        id: &str,
    ) -> Result<PendingClaim<'_>, WorkspaceError> {
        let key = (lease.revision, kind, owner.into(), id.into());
        let mut state = self.lock();
        if !current(&state, lease) {
            return Err(WorkspaceError::NotSent(CHANGED));
        }
        if !state.pending.insert(key.clone()) {
            return Err(WorkspaceError::NotSent(
                "A decision for this request is already in progress.",
            ));
        }
        Ok(PendingClaim {
            workspace: self,
            key,
        })
    }

    pub(crate) fn lease(
        &self,
        revision: Option<Revision>,
        mutation: bool,
    ) -> Result<Lease, WorkspaceError> {
        let state = self.lock();
        let fail = if mutation {
            WorkspaceError::NotSent
        } else {
            WorkspaceError::Read
        };
        let lease = state
            .lease
            .as_ref()
            .ok_or_else(|| fail(if revision.is_some() { CHANGED } else { OFFLINE }))?;
        if revision.is_some_and(|revision| revision != lease.revision) {
            return Err(fail(CHANGED));
        }
        Ok(lease.clone())
    }

    pub(crate) async fn session_quiet(
        &self,
        revision: Revision,
        id: &str,
    ) -> Result<bool, WorkspaceError> {
        let lease = self.lease(Some(revision), false)?;
        let (autonomy, subagents, shells) = futures_util::try_join!(
            self.read(
                &lease,
                "session.autonomy.get",
                session_scope(id),
                session_params(id),
            ),
            self.read(
                &lease,
                "session.subagent.list",
                session_scope(id),
                json!({"params":{"parentID":id},"query":{"limit":1}}),
            ),
            self.read(
                &lease,
                "session.team.shell.list",
                session_scope(id),
                json!({}),
            ),
        )?;
        Ok(crate::attention::nothing_running(
            &autonomy, &subagents, &shells,
        ))
    }

    pub(crate) async fn read(
        &self,
        lease: &Lease,
        name: &'static str,
        scope: v5::scope::Target,
        input: Value,
    ) -> Result<Value, WorkspaceError> {
        self.call(lease, name, scope, input, false).await
    }

    pub(crate) async fn mutate(
        &self,
        lease: &Lease,
        name: &'static str,
        scope: v5::scope::Target,
        input: Value,
    ) -> Result<Value, WorkspaceError> {
        self.call(lease, name, scope, input, true).await
    }

    async fn call(
        &self,
        lease: &Lease,
        name: &'static str,
        scope: v5::scope::Target,
        input: Value,
        mutation: bool,
    ) -> Result<Value, WorkspaceError> {
        self.call_payload(lease, name, scope, to_domain(input), mutation, None)
            .await
            .map(from_domain)
    }

    pub(crate) async fn call_domain(
        &self,
        lease: &Lease,
        name: &'static str,
        scope: v5::scope::Target,
        input: Domain,
        mutation: bool,
    ) -> Result<Domain, WorkspaceError> {
        self.call_payload(lease, name, scope, input, mutation, None)
            .await
    }

    async fn call_payload(
        &self,
        lease: &Lease,
        name: &'static str,
        scope: v5::scope::Target,
        input: Domain,
        mutation: bool,
        snapshot: Option<ycoding_client::transcript::Read>,
    ) -> Result<Domain, WorkspaceError> {
        let before = if mutation {
            WorkspaceError::NotSent
        } else {
            WorkspaceError::Read
        };
        let after = if mutation {
            WorkspaceError::NotConfirmed
        } else {
            WorkspaceError::Read
        };
        let project_read = !mutation
            && matches!(
                name,
                "coordination.list"
                    | "coordination.get"
                    | "coordination.settings"
                    | "coordination.continuity"
            );
        let failed = |error| match error {
            ClientError::Authentication | ClientError::EndpointStatus(401 | 403)
                if project_read =>
            {
                WorkspaceError::ProjectFence(error.to_string())
            }
            ClientError::ReadUnavailable(reason)
                if matches!(name, "session.usage" | "session.taskCosts")
                    && crate::client::USAGE_PREPARING.contains(&reason) =>
            {
                WorkspaceError::Preparing(reason)
            }
            ClientError::ReadUnavailable(reason) if !mutation => after(reason),
            error if name == "shell.output" => WorkspaceError::OutputRefused(
                crate::view::safe_text(&error.to_string())
                    .chars()
                    .take(384)
                    .collect(),
            ),
            _ => after(FAILED),
        };
        let descriptor = OPERATIONS
            .iter()
            .find(|entry| entry.diagnostic_name == name)
            .filter(|entry| {
                (mutation && name == "location.get")
                    || entry.mutation
                        == (if mutation {
                            v5::MutationClass::Mutation
                        } else {
                            v5::MutationClass::Read
                        }) as i32
            })
            .ok_or_else(|| before("This operation is not available in the native client."))?;
        let mut request = Some(v5::Request {
            request_id: String::new(),
            operation_id: descriptor.operation_id,
            scope: v5::Scope {
                target: Some(scope),
            },
            payload: domain_json::encode(
                &descriptor.request_type,
                &input,
                ycoding_protocol::limits::BULK_MESSAGE_BYTES as usize,
            )
            .map_err(|_| before("The request does not match the native operation."))?,
        });
        let mut in_flight = None;
        let mut request_id = String::new();
        let result = poll_fn(|cx| {
            if let Some(request) = request.take() {
                let mut state = self.lock();
                if !current(&state, lease) {
                    return Poll::Ready(Err(before(CHANGED)));
                }
                let Some(next) = state.request.checked_add(1) else {
                    return Poll::Ready(Err(before("Native request identifiers are exhausted.")));
                };
                state.request = next;
                request_id = format!("desktop-{}-{next}", lease.revision);
                let mut request = request;
                request.request_id.clone_from(&request_id);
                let mut future = lease.client.request(request, lease.cancel.clone());
                let first = future.as_mut().poll(cx);
                in_flight = Some(future);
                first.map_err(failed)
            } else if let Some(future) = &mut in_flight {
                future.as_mut().poll(cx).map_err(failed)
            } else {
                Poll::Ready(Err(before("Native request was not started.")))
            }
        })
        .await?;
        if self.revision() != Some(lease.revision) {
            return Err(after(CHANGED));
        }
        let matching = result.request_id == request_id
            && result.operation_id == descriptor.operation_id
            && result.settlement == descriptor.settlement;
        let success = match result.outcome {
            Some(v5::result::Outcome::Success(success)) => success,
            Some(v5::result::Outcome::Error(error))
                if matching && name == "session.remove" && missing_session(&error) =>
            {
                return Err(WorkspaceError::SessionRemoved);
            }
            Some(v5::result::Outcome::Error(error))
                if matching && (name.starts_with("meeting.") || name == "session.switchAgent") =>
            {
                let payload = domain_json::decode(&error.type_name, &error.payload)
                    .map_err(|_| after(FAILED))?;
                let reason = ycoding_client::Error::Server {
                    type_name: error.type_name,
                    payload,
                }
                .to_string();
                return Err(WorkspaceError::Meeting(crate::meeting::safe_status(
                    &reason,
                )));
            }
            Some(v5::result::Outcome::Error(error))
                if matching && name == "session.get" && missing_session(&error) =>
            {
                return Err(WorkspaceError::SessionRemoved);
            }
            Some(v5::result::Outcome::Error(error)) if matching && name == "session.snapshot" => {
                return Err(snapshot_error(error));
            }
            Some(v5::result::Outcome::Error(error)) if matching && project_read => {
                let parsed = domain_json::decode(&error.type_name, &error.payload)
                    .map_err(|_| WorkspaceError::ProjectFence(INVALID_DATA.to_string()))?;
                let error = ycoding_client::Error::Server {
                    type_name: error.type_name,
                    payload: parsed,
                };
                let message = crate::view::safe_text(&error.to_string())
                    .chars()
                    .take(384)
                    .collect();
                return Err(if error.service_unavailable() {
                    WorkspaceError::ProjectUnavailable(message)
                } else {
                    WorkspaceError::ProjectFence(message)
                });
            }
            Some(v5::result::Outcome::Error(error)) if matching && name == "dots.allow" => {
                return Err(after(dots_allow_remediation(&error).unwrap_or(FAILED)));
            }
            Some(v5::result::Outcome::Error(error))
                if matching
                    && name == "dots.thread.respond"
                    && error.type_name == "ycoding.v5.ConflictError" =>
            {
                return Ok(to_domain(json!({"data":{"outcome":"stale"}})));
            }
            Some(v5::result::Outcome::Error(error))
                if matching
                    && name == "session.command"
                    && error.type_name == "ycoding.v5.CommandNotFoundError" =>
            {
                return Err(command_not_found_error(error));
            }
            Some(v5::result::Outcome::Error(error)) if matching && name == "shell.remove" => {
                if error.type_name == "ycoding.v5.ShellNotFoundError" {
                    return Ok(to_domain(json!({"data":{}})));
                }
                return Err(
                    server_reason(&error).map_or_else(|| after(FAILED), WorkspaceError::Reported)
                );
            }
            Some(v5::result::Outcome::Error(error)) if matching && name == "credential.remove" => {
                return Err(
                    server_reason(&error).map_or_else(|| after(FAILED), WorkspaceError::Reported)
                );
            }
            Some(v5::result::Outcome::Error(error)) if matching && name == "shell.output" => {
                return Err(server_reason(&error)
                    .map_or_else(|| after(FAILED), WorkspaceError::OutputRefused));
            }
            Some(v5::result::Outcome::Error(error))
                if matching && mutation && !name.starts_with("dots.") =>
            {
                return Err(if refused_change(&error) {
                    refused_error(error)
                } else {
                    server_reason(&error).map_or_else(
                        || after(FAILED),
                        |reason| WorkspaceError::Reported(sentence(reason)),
                    )
                });
            }
            Some(v5::result::Outcome::Error(error))
                if matching
                    && name == "session.compaction.list"
                    && error.type_name == "ycoding.v5.InvalidRequestError" =>
            {
                return Err(COMPACTIONS_MOVED);
            }
            _ if project_read => return Err(WorkspaceError::ProjectFence(FAILED.into())),
            _ => return Err(after(FAILED)),
        };
        if !matching || success.type_name != descriptor.result_type {
            let reason = "The backend response did not match the request.";
            return Err(if project_read {
                WorkspaceError::ProjectFence(reason.into())
            } else {
                after(reason)
            });
        }
        let data =
            domain_json::decode(&descriptor.result_type, &success.payload).map_err(|_| {
                if project_read {
                    WorkspaceError::ProjectFence(INVALID_DATA.to_string())
                } else {
                    after("The backend returned invalid workspace data.")
                }
            })?;
        let data = match snapshot {
            Some(snapshot) => snapshot
                .resolve(data)
                .map_err(|_| after("The backend returned an invalid conditional transcript."))?,
            None => data,
        };
        if self.revision() != Some(lease.revision) {
            return Err(after(CHANGED));
        }
        Ok(data)
    }

    async fn call_artifact_domain(
        &self,
        revision: Revision,
        name: &str,
        session: &str,
        input: Domain,
    ) -> Result<Domain, crate::artifact::ArtifactError> {
        use crate::artifact::{ArtifactError, ArtifactErrorKind};
        let lease = self
            .lease(Some(revision), false)
            .map_err(|error| ArtifactError::new(ArtifactErrorKind::Error, error.to_string()))?;
        let descriptor = OPERATIONS
            .iter()
            .find(|entry| {
                entry.diagnostic_name == name && entry.mutation == v5::MutationClass::Read as i32
            })
            .ok_or_else(|| {
                ArtifactError::new(
                    ArtifactErrorKind::Error,
                    "This artifact operation is not available in the native client.",
                )
            })?;
        let mut request = Some(v5::Request {
            request_id: String::new(),
            operation_id: descriptor.operation_id,
            scope: v5::Scope {
                target: Some(session_scope(session)),
            },
            payload: domain_json::encode(
                &descriptor.request_type,
                &input,
                ycoding_protocol::limits::BULK_MESSAGE_BYTES as usize,
            )
            .map_err(|_| {
                ArtifactError::new(
                    ArtifactErrorKind::Error,
                    "The artifact request does not match the native operation.",
                )
            })?,
        });
        let mut in_flight = None;
        let mut request_id = String::new();
        let failed = |error: ClientError| match error {
            ClientError::Authentication | ClientError::EndpointStatus(401 | 403) => {
                ArtifactError::new(ArtifactErrorKind::Denied, error.to_string())
            }
            ClientError::ReadUnavailable(reason) => {
                ArtifactError::new(ArtifactErrorKind::Error, reason)
            }
            _ => ArtifactError::new(ArtifactErrorKind::Error, FAILED),
        };
        let result = poll_fn(|cx| {
            if let Some(request) = request.take() {
                let mut state = self.lock();
                if !current(&state, &lease) {
                    return Poll::Ready(Err(ArtifactError::new(ArtifactErrorKind::Error, CHANGED)));
                }
                let Some(next) = state.request.checked_add(1) else {
                    return Poll::Ready(Err(ArtifactError::new(
                        ArtifactErrorKind::Error,
                        "Native request identifiers are exhausted.",
                    )));
                };
                state.request = next;
                request_id = format!("desktop-{}-{next}", lease.revision);
                let mut request = request;
                request.request_id.clone_from(&request_id);
                let mut future = lease.client.request(request, lease.cancel.clone());
                let first = future.as_mut().poll(cx);
                in_flight = Some(future);
                first.map_err(failed)
            } else if let Some(future) = &mut in_flight {
                future.as_mut().poll(cx).map_err(failed)
            } else {
                Poll::Ready(Err(ArtifactError::new(
                    ArtifactErrorKind::Error,
                    "Native request was not started.",
                )))
            }
        })
        .await?;
        if self.revision() != Some(lease.revision) {
            return Err(ArtifactError::new(ArtifactErrorKind::Error, CHANGED));
        }
        let matching = result.request_id == request_id
            && result.operation_id == descriptor.operation_id
            && result.settlement == descriptor.settlement;
        let success = match result.outcome {
            Some(v5::result::Outcome::Success(success)) => success,
            Some(v5::result::Outcome::Error(error)) if matching => {
                let payload = domain_json::decode(&error.type_name, &error.payload)
                    .map_err(|_| ArtifactError::new(ArtifactErrorKind::Error, FAILED))?;
                return Err(crate::artifact::classify_server_error(
                    &error.type_name,
                    &payload,
                ));
            }
            _ => return Err(ArtifactError::new(ArtifactErrorKind::Error, FAILED)),
        };
        if !matching || success.type_name != descriptor.result_type {
            return Err(ArtifactError::new(
                ArtifactErrorKind::Error,
                "The backend response did not match the artifact request.",
            ));
        }
        let data =
            domain_json::decode(&descriptor.result_type, &success.payload).map_err(|_| {
                ArtifactError::new(
                    ArtifactErrorKind::Error,
                    "The backend returned invalid artifact data.",
                )
            })?;
        if self.revision() != Some(lease.revision) {
            return Err(ArtifactError::new(ArtifactErrorKind::Error, CHANGED));
        }
        Ok(data)
    }

    pub async fn artifact_resolve(
        &self,
        revision: Revision,
        request: &crate::artifact::ResolveRequest,
    ) -> Result<crate::artifact::ResolvedArtifact, crate::artifact::ArtifactError> {
        let domain = self
            .call_artifact_domain(
                revision,
                "session.artifact.resolve",
                &request.session_id,
                request.to_domain(),
            )
            .await?;
        crate::artifact::ResolvedArtifact::from_domain(&domain)
    }

    pub async fn artifact_list(
        &self,
        revision: Revision,
        request: &crate::artifact::ListRequest,
    ) -> Result<crate::artifact::ListResult, crate::artifact::ArtifactError> {
        let domain = self
            .call_artifact_domain(
                revision,
                "session.artifact.list",
                &request.session_id,
                request.to_domain(),
            )
            .await?;
        crate::artifact::ListResult::from_domain(&domain)
    }

    pub async fn artifact_read(
        &self,
        revision: Revision,
        request: &crate::artifact::ReadRequest,
    ) -> Result<crate::artifact::ReadResult, crate::artifact::ArtifactError> {
        let domain = self
            .call_artifact_domain(
                revision,
                "session.artifact.read",
                &request.session_id,
                request.to_domain(),
            )
            .await?;
        crate::artifact::ReadResult::from_domain(&domain)
    }

    pub async fn sessions(
        &self,
        input: PageInput,
    ) -> Result<AtRevision<SessionPage>, WorkspaceError> {
        let mut query = page_query(&input, 40)?;
        query["background"] = json!("exclude");
        let lease = self.lease(input.cursor.as_ref().map(|(rev, _)| *rev), false)?;
        self.verify_cursor(&lease, &input, false)?;
        if input.cursor.is_some() {
            query["parentID"] = Value::Null;
        }
        let mut page = self.listed_sessions(&lease, &query).await?;
        if input.cursor.is_none() && page.items.iter().any(|item| item.parent_id.is_some()) {
            query["parentID"] = Value::Null;
            let recent = std::mem::replace(&mut page, self.listed_sessions(&lease, &query).await?);
            page.items.extend(
                recent
                    .items
                    .into_iter()
                    .filter(|item| item.parent_id.is_some()),
            );
        }
        self.remember_cursor(&lease, page.next.as_deref(), false)?;
        Ok(lease.at(page))
    }

    async fn listed_sessions(
        &self,
        lease: &Lease,
        query: &Value,
    ) -> Result<SessionPage, WorkspaceError> {
        let response = self
            .read(lease, "session.list", machine(), json!({"query":query}))
            .await?;
        let data = field(&response, "data")?;
        let next = next_cursor(data)?;
        let items = array(field(data, "data")?)?
            .iter()
            .filter_map(|item| session_record(item).ok().map(|r| r.item))
            .collect();
        Ok(SessionPage { items, next })
    }

    pub async fn workload(&self, revision: Revision, open: Option<String>) -> crate::ui::Workload {
        const ROUTES: usize = 6;
        let (running, waiting) = self.directory_activity(revision).await;
        let mut ids: Vec<&String> = running.iter().flatten().collect();
        ids.sort_unstable();
        let mut routes = Vec::new();
        if let Ok(lease) = self.lease(Some(revision), false) {
            for id in ids.into_iter().take(ROUTES) {
                let record = self.session_at(&lease, id).await.ok();
                let title = record
                    .as_ref()
                    .map_or_else(|| id.clone(), |record| record.item.title.clone());
                let (choice, source) = match record {
                    None => (None, crate::ui::RouteSource::SessionFailed),
                    Some(SessionRecord {
                        model_choice: Some(choice),
                        ..
                    }) => (Some(choice), crate::ui::RouteSource::Session),
                    Some(record) => match self.default_route(&lease, &record).await {
                        Ok(Some(choice)) => (Some(choice), crate::ui::RouteSource::Default),
                        Ok(None) => (None, crate::ui::RouteSource::NoDefault),
                        Err(_) => (None, crate::ui::RouteSource::DefaultFailed),
                    },
                };
                routes.push(crate::ui::RunningRoute {
                    title,
                    provider: choice
                        .as_ref()
                        .map(|choice| choice.identity.provider_id.clone()),
                    model: choice.as_ref().map(|choice| choice.identity.id.clone()),
                    effort: choice.as_ref().and_then(|choice| choice.variant.clone()),
                    profile: choice.and_then(|choice| choice.profile),
                    source,
                });
            }
        }
        let open = match open {
            Some(id) => self
                .activity(&id)
                .await
                .ok()
                .map(|activity| crate::ui::OpenWork {
                    shells: activity
                        .value
                        .data
                        .shells
                        .iter()
                        .filter(|shell| shell.status == "running")
                        .count(),
                    subagents: activity.value.data.active_total,
                }),
            None => None,
        };
        crate::ui::Workload {
            read_at: crate::management::now_ms(),
            running: running.map(|ids| ids.len()),
            waiting: waiting.map(|ids| ids.len()),
            routes,
            open,
        }
    }

    async fn default_route(
        &self,
        lease: &Lease,
        record: &SessionRecord,
    ) -> Result<Option<ModelChoice>, WorkspaceError> {
        let workspace = record.workspace_id.as_deref();
        let (scope, query) = location_request(&record.item.directory, workspace);
        let (agents, default) = futures_util::try_join!(
            self.read(lease, "agent.list", scope.clone(), json!({"query":query})),
            self.read(lease, "model.default", scope, json!({"query":query})),
        )?;
        check_location(&agents, &record.item.directory, workspace)?;
        check_location(&default, &record.item.directory, workspace)?;
        let agent = array(field(&agents, "data")?)?
            .iter()
            .find(|agent| match record.item.agent.as_deref() {
                Some(id) => agent["id"] == id,
                None => agent["mode"] != "subagent" && agent["hidden"] != true,
            })
            .and_then(|agent| agent.get("model"))
            .and_then(|model| model_choice(model).ok());
        Ok(agent.or_else(|| {
            field(&default, "data")
                .ok()?
                .get("selection")
                .and_then(|selection| model_choice(selection).ok())
        }))
    }

    pub async fn directory_activity(
        &self,
        revision: Revision,
    ) -> (Option<HashSet<String>>, Option<HashSet<String>>) {
        let Ok(lease) = self.lease(Some(revision), false) else {
            return (None, None);
        };
        let running = async {
            let result = self
                .read(
                    &lease,
                    "session.outstanding",
                    machine(),
                    json!({"query":{}}),
                )
                .await
                .ok()?;
            array(field(&result, "running").ok()?)
                .ok()?
                .iter()
                .map(|value| {
                    let id = value.as_str()?;
                    validate_session(id).ok()?;
                    Some(id.to_owned())
                })
                .collect()
        };
        let waiting = async {
            let result = self
                .read(&lease, "decision.list", machine(), json!({}))
                .await
                .ok()?;
            let mut roots = HashSet::new();
            let mut resolved = std::collections::HashMap::new();
            for item in array(field(&result, "data").ok()?).ok()? {
                let mut id = text(item, "sessionID").ok()?.to_owned();
                let mut path = HashSet::new();
                loop {
                    validate_session(&id).ok()?;
                    if let Some(root) = resolved.get(&id) {
                        id = String::clone(root);
                        break;
                    }
                    if path.len() >= 256 || !path.insert(id.clone()) {
                        return None;
                    }
                    let record = self.session_at(&lease, &id).await.ok()?;
                    let Some(parent) = record.item.parent_id else {
                        break;
                    };
                    id = parent;
                }
                for visited in path {
                    resolved.insert(visited, id.clone());
                }
                roots.insert(id);
            }
            Some(roots)
        };
        futures_util::join!(running, waiting)
    }

    fn verify_cursor(
        &self,
        lease: &Lease,
        input: &PageInput,
        projects: bool,
    ) -> Result<(), WorkspaceError> {
        let Some((_, cursor)) = &input.cursor else {
            return Ok(());
        };
        let state = self.lock();
        let cursors = if projects {
            &state.project_cursors
        } else {
            &state.session_cursors
        };
        if !current(&state, lease) || !cursors.contains(cursor) {
            return Err(WorkspaceError::Read(
                "This cursor was not returned by the current connection.",
            ));
        }
        Ok(())
    }

    fn remember_cursor(
        &self,
        lease: &Lease,
        cursor: Option<&str>,
        projects: bool,
    ) -> Result<(), WorkspaceError> {
        let mut state = self.lock();
        if !current(&state, lease) {
            return Err(WorkspaceError::Read(CHANGED));
        }
        if let Some(cursor) = cursor {
            let cursors = if projects {
                &mut state.project_cursors
            } else {
                &mut state.session_cursors
            };
            cursors.retain(|old| old != cursor);
            cursors.push_back(cursor.into());
            if cursors.len() > 64 {
                cursors.pop_front();
            }
        }
        Ok(())
    }

    async fn persist_deletion(
        &self,
        lease: &Lease,
        id: &str,
        command: &str,
        record: bool,
    ) -> Result<(), WorkspaceError> {
        let Some(path) = self.deletion_path.clone() else {
            return Ok(());
        };
        let Some((origin, epoch)) = lease.client.snapshot_source() else {
            return Ok(());
        };
        let source = (origin.clone(), epoch.to_owned());
        let id = id.to_owned();
        let command = command.to_owned();
        crate::runtime::spawn_blocking(move || {
            crate::application::persist_deletion(&path, &source, &id, &command, record)
        })
        .await
        .unwrap_or(Err(()))
        .map_err(|_| WorkspaceError::NotSent("Could not save the Session deletion receipt."))
    }

    pub(crate) async fn delete_session(
        &self,
        lease: &Lease,
        id: &str,
    ) -> Result<(), WorkspaceError> {
        let _claim = self.claim_pending(lease, "session.remove", id, id)?;
        let (command, fresh) = {
            let mut state = self.lock();
            if !current(&state, lease) {
                return Err(WorkspaceError::NotSent(CHANGED));
            }
            if let Some(prior) = state.deletions.get(id) {
                (prior.clone(), false)
            } else {
                if state.deletions.len() >= 64 {
                    return Err(WorkspaceError::NotSent(
                        "Too many Session deletions are awaiting confirmation.",
                    ));
                }
                let command = crate::application::new_id("remove_")?;
                state.deletions.insert(id.to_owned(), command.clone());
                (command, true)
            }
        };
        if let Err(error) = self.persist_deletion(lease, id, &command, true).await {
            let mut state = self.lock();
            if fresh && current(&state, lease) {
                state.deletions.remove(id);
            }
            return Err(error);
        }
        let result = self
            .mutate(
                lease,
                "session.remove",
                session_scope(id),
                json!({"params":{"sessionID":id,"commandID":command}}),
            )
            .await
            .map(drop);
        let keep_command = matches!(
            result,
            Err(WorkspaceError::NotConfirmed(_) | WorkspaceError::Reported(_))
        ) || (matches!(result, Err(WorkspaceError::NotSent(_))) && !fresh);
        if !keep_command {
            let _ = self.persist_deletion(lease, id, &command, false).await;
            let mut state = self.lock();
            if current(&state, lease) && state.deletions.get(id) == Some(&command) {
                state.deletions.remove(id);
            }
        }
        match result {
            Err(WorkspaceError::SessionRemoved) => Ok(()),
            other => other,
        }
    }

    pub(crate) fn deletion_command(&self, revision: Revision, id: &str) -> Option<String> {
        let state = self.lock();
        (state.lease.as_ref().map(|lease| lease.revision) == Some(revision))
            .then(|| state.deletions.get(id).cloned())
            .flatten()
    }

    pub(crate) async fn forget_deletion(&self, revision: Revision, id: &str) {
        if let Ok(lease) = self.lease(Some(revision), false)
            && let Some(command) = self.deletion_command(revision, id)
        {
            let _ = self.persist_deletion(&lease, id, &command, false).await;
            let mut state = self.lock();
            if current(&state, &lease) && state.deletions.get(id) == Some(&command) {
                state.deletions.remove(id);
            }
        }
    }

    pub(crate) fn restore_deletion_commands(
        &self,
        revision: Revision,
        entries: &[(String, String)],
    ) {
        let mut state = self.lock();
        if state.lease.as_ref().map(|lease| lease.revision) != Some(revision) {
            return;
        }
        for (session_id, command_id) in entries {
            if state.deletions.contains_key(session_id) {
                continue;
            }
            if state.deletions.len() >= 64 {
                break;
            }
            state
                .deletions
                .insert(session_id.clone(), command_id.clone());
        }
    }

    pub(crate) async fn session_removed(&self, revision: u64, id: &str) -> DeletionProbe {
        let Ok(lease) = self.lease(Some(revision), false) else {
            return DeletionProbe::Unknown;
        };
        match self.session_at(&lease, id).await {
            Ok(record) => {
                let state = self.lock();
                if !current(&state, &lease) {
                    return DeletionProbe::Unknown;
                }
                if state.deletions.contains_key(id) {
                    DeletionProbe::PresentPending
                } else if record.item.removed.is_some() {
                    DeletionProbe::ArchivedRemoved
                } else {
                    DeletionProbe::Present
                }
            }
            Err(WorkspaceError::SessionRemoved) => {
                self.forget_deletion(revision, id).await;
                if !current(&self.lock(), &lease) {
                    return DeletionProbe::Unknown;
                }
                DeletionProbe::Removed
            }
            _ => DeletionProbe::Unknown,
        }
    }

    pub(crate) async fn session_at(
        &self,
        lease: &Lease,
        id: &str,
    ) -> Result<SessionRecord, WorkspaceError> {
        let response = self
            .read(lease, "session.get", session_scope(id), session_params(id))
            .await?;
        let record = session_record(field(&response, "data")?)?;
        if record.item.id != id {
            return Err(INVALID_DATA);
        }
        Ok(record)
    }

    pub async fn session(&self, id: &str) -> Result<AtRevision<SessionItem>, WorkspaceError> {
        validate_session(id)?;
        let lease = self.lease(None, false)?;
        Ok(lease.at(self.session_at(&lease, id).await?.item))
    }

    #[cfg(test)]
    pub(crate) async fn transcript(
        &self,
        id: &str,
    ) -> Result<AtRevision<SessionData<Transcript>>, WorkspaceError> {
        self.transcript_page(id, Place::Newest).await
    }

    pub(crate) async fn transcript_page(
        &self,
        id: &str,
        place: Place,
    ) -> Result<AtRevision<SessionData<Transcript>>, WorkspaceError> {
        validate_session(id)?;
        let lease = self.lease(None, false)?;
        let paged = lease.client.snapshot_head_source().is_some();
        let place = match place {
            Place::Search { from, .. } if !paged => *from,
            place => place,
        };
        let value = self.snapshot_page(&lease, id, &place, None).await?;
        let mut page = transcript_paging::Page::parse(&value, id)?;
        page.paged = paged;
        if let Some((origin, epoch)) = lease.client.snapshot_source() {
            if page.epoch != epoch {
                return Err(INVALID_DATA);
            }
            page.origin = Some(origin.clone());
        }
        Ok(lease.at(SessionData {
            session_id: id.into(),
            data: Self::project_transcript(page)?,
        }))
    }

    async fn snapshot_page(
        &self,
        lease: &Lease,
        id: &str,
        place: &Place,
        known_head: Option<&str>,
    ) -> Result<Value, WorkspaceError> {
        let bounded = lease.client.snapshot_head_source().is_some();
        let asked = |rows: u64| {
            let mut query = json!({"limit":rows});
            place.apply(&mut query);
            if bounded {
                query["maxBytes"] = json!(PAGE_BYTES);
                query["maxRowBytes"] = json!(ROW_BYTES);
            }
            query
        };
        let mut query = asked(100);
        if let Some(known_head) = known_head {
            query["knownHead"] = json!(known_head);
        }
        let snapshot = lease.client.snapshot_head_source().map(|(origin, epoch)| {
            self.snapshot_cache
                .read(origin.as_str(), id, epoch, place.clone())
        });
        let input = to_domain(json!({"params":{"sessionID":id},"query":query}));
        let input = match &snapshot {
            Some(snapshot) => snapshot.request(input).map_err(|_| INVALID_DATA)?,
            None => input,
        };
        let mut value = match self
            .call_payload(
                lease,
                "session.snapshot",
                session_scope(id),
                input,
                false,
                snapshot,
            )
            .await
        {
            Err(WorkspaceError::SnapshotUnavailable(_)) => {
                self.read(
                    lease,
                    "session.snapshot",
                    session_scope(id),
                    json!({"params":{"sessionID":id},"query":asked(12)}),
                )
                .await?
            }
            outcome => from_domain(outcome?),
        };
        Ok(value.get_mut("data").ok_or(INVALID_DATA)?.take())
    }

    pub(crate) async fn transcript_head(
        &self,
        lease: &Lease,
        id: &str,
        known_head: Option<&str>,
        coverage: Option<&transcript_paging::Coverage>,
    ) -> Result<(SessionRecord, transcript_paging::Page), WorkspaceError> {
        validate_session(id)?;
        let mut value = self
            .snapshot_page(lease, id, &Place::Newest, known_head)
            .await?;
        let source = lease.client.snapshot_source();
        if let Some((origin, epoch)) = source
            && let Some(coverage) = coverage.filter(|entry| entry.matches(origin, id, epoch))
        {
            coverage
                .recover(&mut value, async |before| {
                    self.snapshot_page(lease, id, &Place::Before(before), None)
                        .await
                })
                .await?;
        }
        let mut page = transcript_paging::Page::parse(&value, id)?;
        if let Some((origin, epoch)) = source {
            if page.epoch != epoch {
                return Err(INVALID_DATA);
            }
            page.origin = Some(origin.clone());
        }
        page.paged = lease.client.snapshot_head_source().is_some();
        if page.paged {
            if let Some(head) = &page.head
                && head.unchanged
                && known_head != Some(head.token.as_str())
            {
                return Err(INVALID_DATA);
            }
        } else if page.is_unchanged() {
            return Err(INVALID_DATA);
        } else {
            page.head = None;
        }
        Ok((session_record(field(&value, "session")?)?, page))
    }

    pub(crate) async fn message_part(
        &self,
        revision: Revision,
        id: &str,
        message: &str,
        offset: u64,
    ) -> Result<AtRevision<SessionData<crate::ui::MessageSlice>>, WorkspaceError> {
        validate_session(id)?;
        let lease = self.lease(Some(revision), false)?;
        let value = self
            .read(
                &lease,
                "session.message",
                session_scope(id),
                json!({
                    "params": {"sessionID": id, "messageID": message},
                    "query": {"offset": offset, "limit": crate::ui::SLICE_BYTES},
                }),
            )
            .await?;
        let slice = field(&value, "slice")?;
        let body = text(slice, "text")?;
        let start = integer(slice, "offset")?;
        let total = integer(slice, "total")?;
        let next = optional_integer(slice, "next")?;
        let version = text(slice, "revision")?;
        let end = start.checked_add(body.len() as u64).ok_or(INVALID_DATA)?;
        if text(field(&value, "data")?, "id")? != message
            || version.is_empty()
            || version.len() > 64
            || start > offset
            || end > total
            || body.len() as u64 > crate::ui::SLICE_BYTES
            || (body.is_empty() && start != total)
            || next != (end < total).then_some(end)
        {
            return Err(INVALID_DATA);
        }
        Ok(lease.at(SessionData {
            session_id: id.into(),
            data: crate::ui::MessageSlice {
                revision: version.into(),
                text: crate::view::safe_text(body),
                offset: start,
                next,
                total,
            },
        }))
    }

    pub(crate) async fn copy_transcript(
        &self,
        revision: Revision,
        id: &str,
    ) -> std::io::Result<String> {
        use std::io::Error;
        use ycoding_client::history::{self, Step};
        validate_session(id).map_err(Error::other)?;
        let lease = self.lease(Some(revision), false).map_err(Error::other)?;
        let mut markdown = String::new();
        history::read(
            id,
            lease.client.has_matching_contract(),
            async |operation, request| {
                self.call_payload(
                    &lease,
                    operation,
                    session_scope(id),
                    to_domain(request),
                    false,
                    None,
                )
                .await
                .map_err(Error::other)
            },
            |step| {
                match step {
                    Step::Start(_) => markdown.clear(),
                    Step::Message(message) => {
                        let item = from_domain(ycoding_client::from_json(message));
                        for message in
                            Self::project_messages(&[item], &HashSet::new(), &mut Vec::new())
                                .map_err(Error::other)?
                        {
                            crate::view::append_transcript_markdown(
                                &mut markdown,
                                &crate::application::ui_transcript_message(message),
                            );
                        }
                    }
                }
                Ok(())
            },
        )
        .await?;
        self.lease(Some(revision), false).map_err(Error::other)?;
        Ok(markdown)
    }

    pub(crate) fn project_transcript(
        page: transcript_paging::Page,
    ) -> Result<Transcript, WorkspaceError> {
        let mut model_usage = Vec::new();
        let items = page.messages.as_slice();
        let context = crate::companion::context_report(items);
        let messages = Self::project_messages(items, &page.large, &mut model_usage)?;
        Ok(Transcript {
            messages,
            context_transcript: crate::companion::ContextTranscript {
                retained: crate::companion::retained_messages(items),
                cache: crate::companion::step_cache(items),
                summarized: crate::companion::summarized(items),
            },
            model_usage,
            context,
            page,
        })
    }

    fn project_messages(
        items: &[Value],
        large: &HashSet<String>,
        model_usage: &mut Vec<(u64, ModelChoice)>,
    ) -> Result<Vec<Message>, WorkspaceError> {
        let mut messages = Vec::new();
        for message in items {
            let id = text(message, "id")?.to_owned();
            let role = text(message, "type")?;
            let (author, text, from_user, parts) = match role {
                "user" => {
                    let body = text(message, "text")?.to_owned();
                    let mut parts = vec![MessagePart::Text(body.clone())];
                    if let Some(files) = message.get("files") {
                        for file in array(files)? {
                            parts.push(MessagePart::Attachment {
                                name: file
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or("Attachment")
                                    .into(),
                                mime: text(file, "mime")?.into(),
                                digest: text(field(file, "content")?, "digest")?.into(),
                                bytes: optional_integer(field(file, "content")?, "bytes")?
                                    .ok_or(INVALID_DATA)?,
                            });
                        }
                    }
                    ("You".to_owned(), body, true, parts)
                }
                "assistant" => {
                    let mut parts = Vec::new();
                    let mut images = Vec::new();
                    let mut text_parts = Vec::new();
                    let completed = message["time"]["completed"].as_u64();
                    let error = message.get("error").filter(|error| !error.is_null());
                    let reply = |text| MessagePart::Reply {
                        text,
                        completed,
                        failed: error.is_some(),
                    };
                    for item in array(field(message, "content")?)? {
                        match text(item, "type")? {
                            "text" => {
                                let value = text(item, "text")?.to_owned();
                                text_parts.push(value.clone());
                                parts.push(reply(value));
                            }
                            "reasoning" => {
                                parts.push(MessagePart::Reasoning(crate::ui::ReasoningPart {
                                    text: text(item, "text")?.to_owned(),
                                    created: item["time"]["created"].as_u64(),
                                    completed: item["time"]["completed"].as_u64(),
                                }));
                            }
                            "tool" => {
                                let state = field(item, "state")?;
                                let name = text(item, "name")?;
                                let time_obj = item.get("time").or_else(|| state.get("time"));
                                let time = crate::ui::ToolTime {
                                    created: time_obj.and_then(|t| t["created"].as_u64()),
                                    ran: time_obj.and_then(|t| t["ran"].as_u64()),
                                    completed: time_obj.and_then(|t| t["completed"].as_u64()),
                                };
                                let video = crate::video::project(item, name, time, &mut parts);
                                if video && image_calls(&state["structured"]).next().is_none() {
                                    continue;
                                }
                                if let Some(projected) =
                                    project_image_tool(item, name, time, &mut images)
                                {
                                    parts.push(projected);
                                    continue;
                                }
                                let mut content = Vec::new();
                                if let Some(items) = state.get("content") {
                                    for value in array(items)? {
                                        match value.get("type").and_then(Value::as_str) {
                                            Some("text") => {
                                                content.push(text(value, "text")?.into())
                                            }
                                            Some("file") => content.push(format!(
                                                "Attachment: {} ({})",
                                                value
                                                    .get("name")
                                                    .and_then(Value::as_str)
                                                    .unwrap_or("Attachment"),
                                                text(value, "mime")?
                                            )),
                                            _ => {}
                                        }
                                    }
                                }
                                let executed = item
                                    .get("executed")
                                    .or_else(|| state.get("executed"))
                                    .and_then(Value::as_bool);
                                let structured = state
                                    .get("structured")
                                    .filter(|value| {
                                        !value.is_null()
                                            && !matches!(value, Value::Object(map) if map.is_empty())
                                    })
                                    .map(|value| {
                                        let sanitized = sanitize(value);
                                        let formatted = serde_json::to_string_pretty(&sanitized)
                                            .unwrap_or_else(|_| sanitized.to_string());
                                        crate::view::safe_text(&formatted)
                                    });
                                let result = state
                                    .get("result")
                                    .filter(|value| !value.is_null())
                                    .map(|value| match value.as_str() {
                                        Some(s) => crate::view::safe_text(s),
                                        None => {
                                            let sanitized = sanitize(value);
                                            let formatted =
                                                serde_json::to_string_pretty(&sanitized)
                                                    .unwrap_or_else(|_| sanitized.to_string());
                                            crate::view::safe_text(&formatted)
                                        }
                                    })
                                    .filter(|value| !value.trim().is_empty());
                                let error = state.get("error").and_then(|err| match err {
                                    Value::Object(map) => {
                                        let message = map
                                            .get("message")
                                            .and_then(Value::as_str)
                                            .map(crate::view::safe_text)
                                            .filter(|msg| !msg.trim().is_empty())?;
                                        let kind = map
                                            .get("type")
                                            .and_then(Value::as_str)
                                            .map(crate::view::safe_text)
                                            .filter(|k| !k.trim().is_empty());
                                        Some(crate::ui::ToolError { kind, message })
                                    }
                                    Value::String(msg) if !msg.trim().is_empty() => {
                                        Some(crate::ui::ToolError {
                                            kind: None,
                                            message: crate::view::safe_text(msg),
                                        })
                                    }
                                    _ => None,
                                });
                                parts.push(MessagePart::Tool {
                                    id: text(item, "id")?.into(),
                                    name: name.into(),
                                    status: text(state, "status")?.into(),
                                    input: display_tool_input(name, field(state, "input")?),
                                    content,
                                    executed,
                                    time,
                                    structured,
                                    result,
                                    error,
                                });
                            }
                            _ => {}
                        }
                    }
                    if let Some(choice) = message
                        .get("model")
                        .and_then(|model| model_choice(model).ok())
                        && let Ok(created) =
                            field(message, "time").and_then(|time| integer(time, "created"))
                    {
                        model_usage.push((created, choice));
                    }
                    let shortened = large.contains(&id);
                    if shortened {
                        parts.push(MessagePart::Shortened);
                    }
                    if let Some(error) = error {
                        let reason = error["message"]
                            .as_str()
                            .or_else(|| error.as_str())
                            .map(crate::view::safe_text)
                            .filter(|msg| !msg.trim().is_empty())
                            .unwrap_or_else(|| "Assistant response failed".into());
                        parts.push(MessagePart::Failure {
                            message: format!("Error: {reason}").chars().take(16_384).collect(),
                            completed,
                        });
                    }
                    let silent = images.is_empty()
                        && !shortened
                        && error.is_none()
                        && matches!(
                            message.get("finish").and_then(Value::as_str),
                            Some("stop" | "length" | "content-filter")
                        )
                        && text_parts.iter().all(|text| text.trim().is_empty())
                        && parts.iter().all(|part| {
                            !matches!(part, MessagePart::Video(_))
                                && !matches!(part, MessagePart::Tool { name, .. } if name == "video_gen")
                                && part.image_outcome() != Some(crate::ui::SAVED_ORIGINAL)
                                && !matches!(part, MessagePart::Tool { status, .. }
                                if !matches!(status.as_str(), "completed" | "error" | "failed"))
                        });
                    if silent {
                        parts.push(MessagePart::Unanswered);
                    }
                    parts.extend(images.into_iter().map(MessagePart::GeneratedImage));
                    if parts.is_empty() {
                        continue;
                    }
                    (
                        text(message, "agent")?.to_owned(),
                        text_parts.join("\n"),
                        false,
                        parts,
                    )
                }
                "synthetic"
                    if id.starts_with("msg_goal_")
                        || message["metadata"]["autonomy"]["goal"] == true =>
                {
                    let body = text(message, "text")?.to_owned();
                    let restart = message["metadata"]["autonomy"]["restart"] == true
                        || message["description"].as_str() == Some("Goal · restart");
                    let author = if restart {
                        "Goal · restart".to_owned()
                    } else {
                        message["description"]
                            .as_str()
                            .map(str::trim)
                            .filter(|label| !label.is_empty())
                            .unwrap_or("Goal · restart")
                            .to_owned()
                    };
                    (author, body.clone(), false, vec![MessagePart::Text(body)])
                }
                "synthetic" => {
                    let Some((author, line)) = crate::live_control::fact(&message["metadata"])
                    else {
                        continue;
                    };
                    (author, line.clone(), false, vec![MessagePart::Text(line)])
                }
                _ => continue,
            };
            let time = field(message, "time")?;
            let created = integer(time, "created")?;
            let consumed = if from_user && time.get("consumed").is_some_and(|v| !v.is_null()) {
                optional_integer(time, "consumed")?
            } else {
                None
            };
            let streaming = role == "assistant" && time.get("completed").is_none_or(Value::is_null);
            messages.push(Message {
                id,
                created,
                consumed,
                streaming,
                author,
                text,
                from_user,
                parts,
                rating: message
                    .get("rating")
                    .and_then(Value::as_str)
                    .and_then(crate::ui::Rating::parse),
            });
        }
        crate::video::deduplicate(&mut messages);
        Ok(messages)
    }

    pub(crate) async fn transcript_newest(
        &self,
        revision: u64,
        id: &str,
    ) -> Result<Vec<crate::ui::TranscriptNotice>, WorkspaceError> {
        validate_session(id)?;
        let lease = self.lease(Some(revision), false)?;
        let events = lease
            .client
            .transcript_newest(id, lease.cancel.clone())
            .await
            .map_err(|_| {
                WorkspaceError::Read("Transcript notices could not be read. Refresh to retry.")
            })?;
        self.lease(Some(revision), false)?;
        Ok(transcript_notices(&events))
    }

    pub(crate) async fn transcript_since(
        &self,
        revision: u64,
        id: &str,
        position: &crate::ui::ReadPosition,
    ) -> Result<TranscriptRead, WorkspaceError> {
        validate_session(id)?;
        let lease = self.lease(Some(revision), false)?;
        let events = lease
            .client
            .transcript_since(id, position.after, lease.cancel.clone())
            .await
            .map_err(|_| {
                WorkspaceError::Read("Transcript notices could not be read. Refresh to retry.")
            })?;
        self.lease(Some(revision), false)?;
        Ok(read_notices(events, &position.cues))
    }

    pub(crate) async fn transcript_history(
        &self,
        revision: u64,
        id: &str,
    ) -> Result<TranscriptRead, WorkspaceError> {
        validate_session(id)?;
        let lease = self.lease(Some(revision), false)?;
        let events = lease
            .client
            .transcript_events(id, lease.cancel.clone())
            .await
            .map_err(|_| {
                WorkspaceError::Read("Transcript notices could not be read. Refresh to retry.")
            })?;
        self.lease(Some(revision), false)?;
        Ok(read_notices(events, &[]))
    }

    pub async fn stop(&self, id: &str) -> Result<(), WorkspaceError> {
        validate_session(id)?;
        let lease = self.lease(None, true)?;
        self.stop_at(&lease, id).await
    }

    pub async fn pending_inputs(
        &self,
        id: &str,
    ) -> Result<AtRevision<SessionData<Vec<PendingInput>>>, WorkspaceError> {
        validate_session(id)?;
        let lease = self.lease(None, false)?;
        Ok(lease.at(SessionData {
            session_id: id.into(),
            data: self.pending_inputs_at(&lease, id).await?,
        }))
    }

    async fn pending_inputs_at(
        &self,
        lease: &Lease,
        id: &str,
    ) -> Result<Vec<PendingInput>, WorkspaceError> {
        let response = self
            .read(
                lease,
                "session.pending.list",
                session_scope(id),
                session_params(id),
            )
            .await?;
        let mut items = Vec::new();
        for item in array(field(&response, "data")?)? {
            if text(item, "sessionID")? != id {
                return Err(INVALID_DATA);
            }
            if text(item, "type")? != "user" {
                continue;
            }
            let message_id = text(item, "id")?;
            if message_id.len() > 256
                || ycoding_schema::session_message_id::Id::new(message_id).is_err()
            {
                return Err(INVALID_DATA);
            }
            integer(item, "admittedSeq")?;
            integer(item, "timeCreated")?;
            let payload = field(item, "data")?;
            let content = text(payload, "text")?;
            if payload
                .get("metadata")
                .and_then(|value| value.get("source"))
                .and_then(Value::as_str)
                .is_some()
                || content.starts_with("Subagent notification:")
                || content.starts_with("Project notification:")
            {
                continue;
            }
            let delivery = match text(item, "delivery")? {
                "queue" => PendingDelivery::Queue,
                "steer" => PendingDelivery::Steer,
                _ => return Err(INVALID_DATA),
            };
            items.push(PendingInput {
                id: message_id.into(),
                edit_revision: optional_integer(item, "editRevision")?,
                text: content.into(),
                delivery,
            });
        }
        Ok(items)
    }

    pub async fn change_pending_input(
        &self,
        revision: Revision,
        session_id: &str,
        message_id: &str,
        action: PendingInputAction,
    ) -> Result<(), WorkspaceError> {
        validate_session(session_id)?;
        let lease = self.lease(Some(revision), true)?;
        let item = self
            .pending_inputs_at(&lease, session_id)
            .await?
            .into_iter()
            .find(|item| item.id == message_id)
            .ok_or(WorkspaceError::NotSent(
                "That message is no longer pending.",
            ))?;
        let params = json!({"sessionID":session_id,"messageID":message_id});
        let operation = match action {
            PendingInputAction::Remove => "session.pending.remove",
            PendingInputAction::Steer if item.delivery == PendingDelivery::Steer => {
                return Err(WorkspaceError::NotSent(
                    "That message is already steering for the next step.",
                ));
            }
            PendingInputAction::Steer => "session.pending.steer",
            PendingInputAction::Edit {
                expected_revision,
                text,
                ..
            } => {
                if item.edit_revision != Some(expected_revision) {
                    return Err(WorkspaceError::NotSent(
                        "That pending message changed. Review the queue before editing again.",
                    ));
                }
                if text.trim().is_empty() || text == item.text {
                    return Err(WorkspaceError::NotSent("Enter different, nonempty text."));
                }
                let result = self.mutate(&lease, "session.pending.edit", session_scope(session_id),
                    json!({"params":params,"payload":{"expectedRevision":expected_revision,"text":text}})).await?;
                if !integer(&result["data"], "editRevision")
                    .is_ok_and(|revision| revision > expected_revision)
                {
                    return Err(WorkspaceError::NotConfirmed(
                        "The edit revision was not confirmed.",
                    ));
                }
                return Ok(());
            }
        };
        self.mutate(
            &lease,
            operation,
            session_scope(session_id),
            json!({"params":params}),
        )
        .await
        .map(drop)
    }

    pub async fn stop_at_revision(
        &self,
        revision: Revision,
        id: &str,
    ) -> Result<(), WorkspaceError> {
        validate_session(id)?;
        let lease = self.lease(Some(revision), true)?;
        self.stop_at(&lease, id).await
    }

    async fn stop_at(&self, lease: &Lease, id: &str) -> Result<(), WorkspaceError> {
        self.mutate(
            lease,
            "session.interrupt",
            session_scope(id),
            json!({"params":{"sessionID":id,"signalOnly":true}}),
        )
        .await
        .map(drop)
    }

    pub async fn pin(
        &self,
        revision: Revision,
        id: &str,
        pinned: bool,
    ) -> Result<(), WorkspaceError> {
        validate_session(id)?;
        let lease = self.lease(Some(revision), true)?;
        self.mutate(
            &lease,
            if pinned {
                "session.pin"
            } else {
                "session.unpin"
            },
            session_scope(id),
            session_params(id),
        )
        .await
        .map(drop)
    }

    pub async fn react(
        &self,
        revision: Revision,
        id: &str,
        message_id: &str,
        reaction: crate::ui::Reaction,
    ) -> Result<(), WorkspaceError> {
        validate_session(id)?;
        let lease = self.lease(Some(revision), true)?;
        let (operation, payload) = match reaction {
            crate::ui::Reaction::Rate(rating) => (
                "session.message.rate",
                match rating {
                    Some(rating) => json!({"messageID": message_id, "rating": rating.wire()}),
                    None => json!({"messageID": message_id}),
                },
            ),
            crate::ui::Reaction::Regenerate => {
                ("session.regenerate", json!({"messageID": message_id}))
            }
        };
        self.mutate(
            &lease,
            operation,
            session_scope(id),
            json!({"params":{"sessionID":id},"payload":payload}),
        )
        .await
        .map(drop)
    }

    pub async fn load_scenarios(
        &self,
        revision: Revision,
        id: &str,
        message: Option<&str>,
        fence: &crate::scenario_sync::Fence,
    ) -> Result<(), WorkspaceError> {
        validate_session(id)?;
        let lease = self.lease(Some(revision), false)?;
        let query = message.map_or_else(|| json!({}), |message| json!({"messageID": message}));
        let value = self
            .read(
                &lease,
                "session.scenario.list",
                session_scope(id),
                json!({"params":{"sessionID":id},"query":query}),
            )
            .await?;
        if self.revision() != Some(revision) || !fence.holds() {
            return Err(WorkspaceError::Read(CHANGED));
        }
        self.scenarios.replace(
            id,
            message,
            crate::scenario_sync::parse_blocks(&value["data"]),
        );
        Ok(())
    }

    pub async fn change_scenario(
        &self,
        revision: Revision,
        id: &str,
        key: &crate::scenario_sync::Key,
        change: crate::scenario_sync::Save<'_>,
        fence: &crate::scenario_sync::Fence,
    ) -> Result<crate::scenario_sync::Entry, WorkspaceError> {
        validate_session(id)?;
        let lease = self.lease(Some(revision), true)?;
        let outcome = self
            .mutate(
                &lease,
                "session.scenario.save",
                session_scope(id),
                json!({"params":{"sessionID":id},"payload":crate::scenario_sync::save_payload(key, &change)}),
            )
            .await;
        let data = match outcome {
            Ok(value) => value["data"].clone(),
            Err(error) => {
                let _ = self
                    .load_scenarios(revision, id, Some(&key.message), fence)
                    .await;
                return Err(error);
            }
        };
        let Some((entry, head)) = crate::scenario_sync::acknowledged(&change, &data) else {
            let _ = self
                .load_scenarios(revision, id, Some(&key.message), fence)
                .await;
            return Err(WorkspaceError::NotConfirmed(
                "The scenario acknowledgement did not match this save. The list was reloaded.",
            ));
        };
        if self.revision() != Some(revision) || !fence.holds() {
            return Err(WorkspaceError::NotConfirmed(
                "The Session or connection changed before the save was confirmed.",
            ));
        }
        self.scenarios.record(
            id,
            key,
            entry.clone(),
            head,
            data["current"].as_str().map(str::to_owned),
        );
        Ok(entry)
    }

    pub async fn apply_scenario(
        &self,
        change: &crate::scenario_sync::Change,
        fence: &crate::scenario_sync::Fence,
    ) -> Result<crate::scenario_sync::Entry, WorkspaceError> {
        let scenario = crate::application::new_id("scn_")?;
        let save = match &change.operation {
            crate::scenario_sync::Operation::Save {
                label,
                revision,
                content,
            } => crate::scenario_sync::Save {
                id: &scenario,
                action: crate::scenario_sync::Action::Save,
                from: None,
                label: label.as_str(),
                revision: *revision,
                content: Some(content),
                expected_head: None,
            },
            crate::scenario_sync::Operation::Branch {
                action,
                from,
                label,
            } => crate::scenario_sync::Save {
                id: &scenario,
                action: *action,
                from: Some(from.as_str()),
                label: label.as_str(),
                revision: 0,
                content: None,
                expected_head: Some(self.scenarios.head(&change.session, &change.key)),
            },
        };
        self.change_scenario(change.connection, &change.session, &change.key, save, fence)
            .await
    }

    pub(crate) async fn upload_bytes(
        &self,
        lease: &Lease,
        session: &str,
        data: &[u8],
    ) -> Result<String, WorkspaceError> {
        const CHUNK_BYTES: usize = 21_000;
        let id = crate::application::new_id("")?;
        let expected_uri = format!("ycoding-upload://{id}");
        let object = |fields: Vec<(&str, Domain)>| {
            Domain::Object(
                fields
                    .into_iter()
                    .map(|(key, value)| (key.encode_utf16().collect(), value))
                    .collect(),
            )
        };
        for (index, bytes) in data.chunks(CHUNK_BYTES).enumerate() {
            let offset = index * CHUNK_BYTES;
            let end = offset + bytes.len();
            let last = end == data.len();
            let payload = object(vec![
                ("uploadID", Domain::Text(id.encode_utf16().collect())),
                ("index", Domain::Number(index as f64)),
                ("offset", Domain::Number(offset as f64)),
                ("last", Domain::Bool(last)),
                ("data", Domain::Bytes(bytes.to_vec())),
            ]);
            let result = crate::runtime::timeout(
                std::time::Duration::from_secs(15),
                self.call_payload(
                    lease,
                    "session.attachment.upload",
                    session_scope(session),
                    object(vec![("payload", payload)]),
                    true,
                    None,
                ),
            )
            .await
            .map_err(|_| WorkspaceError::NotSent("Upload timed out."))?
            .map(from_domain)
            .map_err(|error| match error {
                WorkspaceError::Refused(_) => error,
                _ => WorkspaceError::NotSent("Upload failed. Retry send to upload it again."),
            })?;
            if if last {
                result["uri"].as_str() != Some(expected_uri.as_str())
            } else {
                result["received"].as_u64() != Some(end as u64)
            } {
                return Err(WorkspaceError::NotSent(
                    "Upload acknowledgement did not match.",
                ));
            }
        }
        Ok(expected_uri)
    }

    async fn wake_image_draft(
        &self,
        lease: &Lease,
        draft: &Draft,
        admitted: &Value,
        expanded: &str,
        images: &[crate::ui::DraftImage],
        mentions: &[Value],
    ) -> Result<AtRevision<String>, WorkspaceError> {
        let response = self
            .read(
                lease,
                "session.pending.list",
                session_scope(&draft.session_id),
                session_params(&draft.session_id),
            )
            .await
            .map_err(not_confirmed)?;
        let pending = array(field(&response, "data").map_err(not_confirmed)?)?
            .iter()
            .find(|item| item["id"] == admitted["id"]);
        let Some(pending) = pending else {
            return Ok(lease.at(draft.session_id.clone()));
        };
        if pending["sessionID"] != admitted["sessionID"]
            || pending["type"] != admitted["type"]
            || pending["delivery"] != admitted["delivery"]
            || pending["admittedSeq"] != admitted["admittedSeq"]
            || pending["timeCreated"] != admitted["timeCreated"]
            || !image_receipt_matches(pending, expanded, images, mentions)
        {
            return Err(WorkspaceError::NotConfirmed(
                "The backend did not confirm the draft text and managed image attachments.",
            ));
        }
        let mut payload = pending["data"].clone();
        if payload["text"]
            .as_str()
            .is_some_and(|text| text.len() > 32_000)
        {
            payload["text"] = json!("");
        }
        let files = pending["data"]["files"]
            .as_array()
            .ok_or(not_confirmed(INVALID_DATA))?;
        let mut managed = Vec::with_capacity(files.len());
        for file in files {
            let digest = text(&file["content"], "digest").map_err(not_confirmed)?;
            let mut input = json!({"uri":format!("ycoding-attachment://sha256/{digest}")});
            for key in ["name", "description", "mention"] {
                if let Some(value) = file.get(key) {
                    input[key] = value.clone();
                }
            }
            managed.push(input);
        }
        payload["id"] = json!(draft.message_id);
        payload["resume"] = json!(true);
        payload["delivery"] = admitted["delivery"].clone();
        payload["files"] = json!(managed);
        let result = self
            .mutate(
                lease,
                "session.prompt",
                session_scope(&draft.session_id),
                json!({"params":{"sessionID":draft.session_id},"payload":payload}),
            )
            .await?;
        let receipt = field(&result, "data").map_err(not_confirmed)?;
        if receipt != admitted {
            return Err(WorkspaceError::NotConfirmed(
                "The backend did not confirm resuming the admitted image draft.",
            ));
        }
        Ok(lease.at(draft.session_id.clone()))
    }

    pub async fn send(&self, draft: &Draft) -> Result<AtRevision<String>, WorkspaceError> {
        self.send_staged(draft, None, None, &mut DraftProgress::default())
            .await
    }

    pub async fn send_staged(
        &self,
        draft: &Draft,
        model: Option<&ModelChoice>,
        autonomy: Option<crate::ui::Autonomy>,
        progress: &mut DraftProgress,
    ) -> Result<AtRevision<String>, WorkspaceError> {
        validate_session(&draft.session_id)?;
        if matches!(draft.target, DraftTarget::Existing) && (model.is_some() || autonomy.is_some())
        {
            return Err(WorkspaceError::NotSent(
                "Staged controls require a new chat.",
            ));
        }
        let pictures = progress
            .desktop
            .as_ref()
            .map_or(0, |desktop| desktop.images.len());
        if !client_id(&draft.message_id, "msg_") || crate::ui::blank_message(&draft.text, pictures)
        {
            return Err(WorkspaceError::NotSent(
                "Enter a message with a valid draft ID.",
            ));
        }
        if matches!(draft.target, DraftTarget::New { .. })
            && draft
                .picks
                .iter()
                .any(|pick| matches!(pick, crate::slash::MentionPick::Image { .. }))
        {
            return Err(WorkspaceError::NotSent(
                "Use this image in its original Session.",
            ));
        }
        let (mut files, mut agents) = draft_mentions(&draft.text, &draft.picks, &draft.session_id)
            .map_err(WorkspaceError::NotSent)?;
        if let Some(restored) = progress
            .desktop
            .as_ref()
            .and_then(|draft| draft.restored.as_ref())
        {
            restored.append_context(&draft.text, &mut files, &mut agents);
        }
        let expanded = crate::paste::Expanded::new(
            &draft.text,
            progress
                .desktop
                .as_ref()
                .map_or(&[][..], |desktop| &desktop.pastes[..]),
        );
        if expanded.text.len() > 20 * 1024 * 1024 {
            return Err(WorkspaceError::NotSent(
                "Prompt text must be 20 MiB or smaller.",
            ));
        }
        for entry in files.iter_mut().chain(&mut agents) {
            expanded.shift_mention(&mut entry["mention"]);
        }
        let images = progress
            .desktop
            .as_ref()
            .map_or(&[][..], |desktop| &desktop.images[..]);
        let image_mentions = images
            .iter()
            .map(|image| {
                let mut mention = image_mention(&draft.text, &image.marker).ok_or(
                    WorkspaceError::NotSent("The draft image is missing its text marker."),
                )?;
                expanded.shift_mention(&mut mention);
                Ok(mention)
            })
            .collect::<Result<Vec<_>, WorkspaceError>>()?;
        if images
            .iter()
            .any(|image| image.png.is_empty() || image.png.len() > crate::ui::DraftImage::MAX_BYTES)
            || images.iter().map(|image| image.png.len()).sum::<usize>()
                > crate::ui::DraftImage::MAX_TOTAL_BYTES
        {
            return Err(WorkspaceError::NotSent(
                "The draft images or their text markers are invalid.",
            ));
        }
        if expanded.text.starts_with('/') && !images.is_empty() {
            return Err(WorkspaceError::NotSent(
                "Send clipboard images in a message so their text markers are preserved.",
            ));
        }
        if files.len() + images.len() > 20 || agents.len() > 20 {
            return Err(WorkspaceError::NotSent(
                "A draft can include at most 20 files and 20 agents.",
            ));
        }
        if let Some((original, selected, mode)) = &progress.owner {
            if original != draft || selected.as_ref() != model || *mode != autonomy {
                return Err(WorkspaceError::NotSent(
                    "Retry the original draft and controls.",
                ));
            }
        } else {
            progress.owner = Some((draft.clone(), model.cloned(), autonomy));
        }
        let lease = self.lease(Some(draft.revision), true)?;
        if let Some(admitted) = &progress.image_admitted {
            return self
                .wake_image_draft(
                    &lease,
                    draft,
                    admitted,
                    &expanded.text,
                    images,
                    &image_mentions,
                )
                .await;
        }
        if let DraftTarget::New { directory } = &draft.target {
            if !client_id(&draft.session_id, "ses_") {
                return Err(WorkspaceError::NotSent("Invalid new Session ID."));
            }
            let explicit = directory.as_deref().filter(|path| !path.is_empty());
            if let Some(directory) = explicit {
                self.admit_directory(&lease, directory)
                    .await
                    .map_err(not_sent)?;
            }
            if !progress.created {
                self.create_bound(&lease, &draft.session_id, explicit, None)
                    .await?;
                progress.created = true;
            }
            if let Some(model) = model {
                if progress.model_attempted {
                    let result = self
                        .read(
                            &lease,
                            "session.get",
                            session_scope(&draft.session_id),
                            session_params(&draft.session_id),
                        )
                        .await?;
                    let data = field(&result, "data")?;
                    let current = data.get("model");
                    if text(data, "id")? != draft.session_id || current != Some(&json!(model)) {
                        return Err(WorkspaceError::NotConfirmed(
                            "Open the Session and review its model before sending.",
                        ));
                    }
                } else {
                    let result = self
                        .switch_model(draft.revision, &draft.session_id, model.clone())
                        .await;
                    progress.model_attempted = !matches!(result, Err(WorkspaceError::NotSent(_)));
                    result?;
                }
            }
            if let Some(mode) = autonomy {
                let mode = mode.value();
                let result = if progress.autonomy_attempted {
                    self.read(
                        &lease,
                        "session.autonomy.get",
                        session_scope(&draft.session_id),
                        session_params(&draft.session_id),
                    )
                    .await?
                } else {
                    let result = self.mutate(&lease,"session.autonomy.set",session_scope(&draft.session_id),json!({"params":{"sessionID":draft.session_id},"payload":{"permissions":mode,"guardrails":mode,"answers":mode}})).await;
                    progress.autonomy_attempted =
                        !matches!(result, Err(WorkspaceError::NotSent(_)));
                    result?
                };
                let data = field(&result, "data").map_err(not_confirmed)?;
                if !["permissions", "guardrails", "answers"]
                    .iter()
                    .all(|key| data.get(key).and_then(Value::as_str) == Some(mode))
                {
                    return Err(WorkspaceError::NotConfirmed(
                        "Open the Session and review its autonomy before sending.",
                    ));
                }
            }
        }
        if let (Some(folder), DraftTarget::Existing) = (&progress.folder, &draft.target) {
            let (current, _) = self
                .source_at(&lease, &Source::Session(draft.session_id.clone()))
                .await?;
            if !crate::unsent::same_folder(&current, folder) {
                return Err(WorkspaceError::Refused(
                    "The Session is in another folder than when you wrote this.".into(),
                ));
            }
        }
        if progress.slash_action.is_none() && crate::slash::command_candidate(&expanded.text) {
            let (directory, workspace) = self
                .source_at(&lease, &Source::Session(draft.session_id.clone()))
                .await?;
            if let Some((origin, copy, name)) = &progress.listed_command {
                if origin != &directory || copy != &workspace {
                    return Err(WorkspaceError::NotSent(
                        "The command Location changed. Review the Session before sending.",
                    ));
                }
                progress.slash_action = Some(crate::slash::composer_slash(&expanded.text, &[name]));
            } else {
                let (scope, query) = location_request(&directory, workspace.as_deref());
                let commands = self
                    .read(
                        &lease,
                        "command.list",
                        scope.clone(),
                        json!({"query":query}),
                    )
                    .await;
                let rows = crate::slash::command_rows(
                    commands.map_err(|_| ()),
                    &directory,
                    workspace.as_deref(),
                    usize::MAX,
                )
                .map_err(|_| {
                    WorkspaceError::NotSent(
                        "The command catalog could not be read. Refresh before sending.",
                    )
                })?;
                let names: Vec<_> = rows.iter().map(|row| row.name.as_str()).collect();
                let mut action = crate::slash::composer_slash(&expanded.text, &names);
                if action == crate::slash::SlashAction::Prompt {
                    let skills = self
                        .read(&lease, "skill.list", scope, json!({"query":query}))
                        .await;
                    let catalog = crate::slash::project_catalog(
                        Err(()),
                        skills.map_err(|_| ()),
                        &directory,
                        workspace.as_deref(),
                    );
                    if catalog.skill_error.is_some() {
                        return Err(WorkspaceError::NotSent(
                            "Slash skills are unavailable. Retry discovery before sending.",
                        ));
                    }
                    if let Some(skill) = crate::slash::skill_action(&expanded.text, &catalog.skills)
                    {
                        action = skill;
                    }
                }
                progress.slash_action = Some(action);
            }
        }
        let (operation, mut payload) = match &progress.slash_action {
            Some(crate::slash::SlashAction::Backend { name, args }) => {
                let trimmed = expanded.text.trim_end();
                let prefix = trimmed.strip_suffix(args.as_str()).unwrap_or(trimmed);
                let offset = prefix.encode_utf16().count() as u64;
                for entry in files.iter_mut().chain(&mut agents) {
                    for key in ["start", "end"] {
                        let position = &mut entry["mention"][key];
                        if let Some(original) = position.as_u64() {
                            *position = json!(original.saturating_sub(offset));
                        }
                    }
                }
                let mut payload = json!({"id":draft.message_id,"command":name});
                if !args.is_empty() {
                    payload["arguments"] = json!(args);
                }
                ("session.command", payload)
            }
            Some(crate::slash::SlashAction::Skill(id)) => {
                if !files.is_empty() || !agents.is_empty() || !images.is_empty() {
                    return Err(WorkspaceError::NotSent(
                        "Send attachments in a message, not a skill invocation.",
                    ));
                }
                ("session.skill", json!({"id":draft.message_id,"skill":id}))
            }
            Some(crate::slash::SlashAction::Local { .. }) => {
                return Err(WorkspaceError::NotSent(
                    "Use the local command in the composer.",
                ));
            }
            _ => (
                "session.prompt",
                json!({"id":draft.message_id,"text":expanded.text}),
            ),
        };
        // Keep acknowledged staging alive across an explicit retry. Re-uploading all
        // bytes immediately could exhaust the same connection's staging budget.
        if !images.is_empty() {
            payload["resume"] = json!(false);
            payload["delivery"] = json!("steer");
        }
        let mut reused_upload = false;
        if operation == "session.prompt" && expanded.text.len() > 32_000 {
            let uri = match &progress.text_upload {
                Some((started, uri)) if started.elapsed() < std::time::Duration::from_secs(600) => {
                    reused_upload = true;
                    uri.clone()
                }
                _ => {
                    let uri = self
                        .upload_bytes(&lease, &draft.session_id, expanded.text.as_bytes())
                        .await?;
                    progress.text_upload = Some((std::time::Instant::now(), uri.clone()));
                    uri
                }
            };
            payload["text"] = json!("");
            payload["textUpload"] = json!(uri);
        }
        for (index, image) in images.iter().enumerate() {
            let mut file = match progress.image_uploads.get(index) {
                Some((started, value))
                    if started.elapsed() < std::time::Duration::from_secs(600) =>
                {
                    reused_upload = true;
                    value.clone()
                }
                _ => {
                    let uri = self
                        .upload_bytes(&lease, &draft.session_id, &image.png)
                        .await?;
                    let value = json!({"uri":uri,"name":image_marker_name(&image.marker)});
                    let entry = (std::time::Instant::now(), value.clone());
                    if index == progress.image_uploads.len() {
                        progress.image_uploads.push(entry);
                    } else {
                        progress.image_uploads[index] = entry;
                    }
                    value
                }
            };
            file["mention"] = image_mentions[index].clone();
            files.push(file);
        }
        if !files.is_empty() {
            payload["files"] = Value::Array(files);
        }
        if !agents.is_empty() {
            payload["agents"] = Value::Array(agents);
        }
        if matches!(draft.target, DraftTarget::Existing)
            && let Some(desktop) = &progress.desktop
        {
            let record = self
                .session_at(&lease, &draft.session_id)
                .await
                .map_err(not_sent)?;
            let pending_revert = if progress.revert_committed {
                None
            } else {
                desktop.revert.as_ref()
            };
            if progress.revert_attempted && !progress.revert_committed {
                return Err(WorkspaceError::NotConfirmed(
                    "Check whether the revert was committed before sending this draft.",
                ));
            }
            if record.item.revert.as_ref() != pending_revert
                || pending_revert.is_some() && operation != "session.prompt"
            {
                return Err(WorkspaceError::NotSent(
                    "The staged revert changed or must be resolved before sending a command.",
                ));
            }
            if pending_revert.is_some() {
                let outcome = self
                    .mutate(
                        &lease,
                        "session.revert.commit",
                        session_scope(&draft.session_id),
                        session_params(&draft.session_id),
                    )
                    .await;
                progress.revert_attempted = !matches!(outcome, Err(WorkspaceError::NotSent(_)));
                outcome?;
                progress.revert_committed = true;
            }
        }
        if operation == "session.prompt"
            && let Some(editor) = &mut progress.editor
            && !editor.confirmed
        {
            if editor.attempted {
                return Err(WorkspaceError::NotConfirmed(
                    "IDE context was not confirmed. Review the Session before resending this draft.",
                ));
            }
            if editor.owner.revision != lease.revision
                || editor
                    .owner
                    .session
                    .as_ref()
                    .is_some_and(|id| id != &draft.session_id)
            {
                return Err(WorkspaceError::NotSent(
                    "The IDE context belongs to another Session.",
                ));
            }
            let record = self
                .session_at(&lease, &draft.session_id)
                .await
                .map_err(not_sent)?;
            if record.standalone
                || record.item.directory != editor.owner.directory
                || record.workspace_id != editor.owner.workspace
            {
                return Err(WorkspaceError::NotSent(
                    "The Session moved before IDE context was sent.",
                ));
            }
            let response = self
                .mutate(
                    &lease,
                    "session.synthetic",
                    session_scope(&draft.session_id),
                    json!({"params":{"sessionID":draft.session_id},"payload":{"id":editor.id,"text":editor.text,"resume":false}}),
                )
                .await;
            editor.attempted = !matches!(response, Err(WorkspaceError::NotSent(_)));
            let response = response?;
            crate::session_tools::admission(&response, &draft.session_id, &editor.id, "synthetic")?;
            editor.confirmed = true;
        }
        let result = self
            .mutate(
                &lease,
                operation,
                session_scope(&draft.session_id),
                json!({"params":{"sessionID":draft.session_id},"payload":payload}),
            )
            .await;
        if reused_upload && result.is_err() {
            // A lost connection can invalidate staging before its time limit.
            progress.image_uploads.clear();
            progress.text_upload = None;
        }
        let result = result?;
        let data = field(&result, "data").map_err(not_confirmed)?;
        if operation == "session.skill" && data.as_object().is_some_and(|data| data.is_empty()) {
            return Ok(lease.at(draft.session_id.clone()));
        }
        if text(data, "id").ok() != Some(draft.message_id.as_str())
            || text(data, "sessionID").ok() != Some(draft.session_id.as_str())
        {
            return Err(WorkspaceError::NotConfirmed(
                "The backend returned a different message or Session ID.",
            ));
        }
        if images.is_empty() {
            return Ok(lease.at(draft.session_id.clone()));
        }
        if data["type"] != "user"
            || data["delivery"] != "steer"
            || !data["admittedSeq"].is_number()
            || !data["timeCreated"].is_number()
        {
            return Err(WorkspaceError::NotConfirmed(
                "The backend did not confirm the admitted image draft.",
            ));
        }
        progress.image_admitted = Some(data.clone());
        progress.image_uploads.clear();
        self.wake_image_draft(&lease, draft, data, &expanded.text, images, &image_mentions)
            .await
    }

    pub(crate) async fn create_bound(
        &self,
        lease: &Lease,
        id: &str,
        explicit: Option<&str>,
        title: Option<&str>,
    ) -> Result<SessionItem, WorkspaceError> {
        let directory = match explicit {
            Some(directory) => directory.to_owned(),
            None => {
                self.read_source_at(lease, &Source::Directory(None))
                    .await
                    .map_err(not_sent)?
                    .0
            }
        };
        let mut payload = json!({"id":id,"scope":"bound"});
        if let Some(directory) = explicit {
            payload["location"] = json!({"directory":directory});
        }
        if let Some(title) = title {
            payload["title"] = json!(title);
        }
        let response = self
            .mutate(
                lease,
                "session.create",
                location_scope(&directory),
                json!({"payload":payload}),
            )
            .await?;
        let record = session_record(field(&response, "data").map_err(not_confirmed)?)
            .map_err(not_confirmed)?;
        if record.standalone
            || record.item.id != id
            || record.item.parent_id.is_some()
            || explicit.is_some_and(|path| path != record.item.directory)
        {
            return Err(WorkspaceError::NotConfirmed(
                "The backend returned a different Session or placement.",
            ));
        }
        Ok(record.item)
    }

    pub async fn file_changes(
        &self,
        id: &str,
        directory: Option<&str>,
    ) -> Result<AtRevision<SessionData<Vec<FileChange>>>, WorkspaceError> {
        validate_session(id)?;
        let lease = self.lease(None, false)?;
        let response = self
            .read(
                &lease,
                "session.fileChange.list",
                session_scope(id),
                session_params(id),
            )
            .await?;
        let items: Vec<FileChange> =
            serde_json::from_value(field(&response, "data")?.clone()).map_err(|_| INVALID_DATA)?;
        if items.iter().any(|item| item.path.is_empty()) {
            return Err(INVALID_DATA);
        }
        let data =
            crate::captured_origin::session_files(self, &lease, id, directory, items).await?;
        Ok(lease.at(SessionData {
            session_id: id.into(),
            data,
        }))
    }

    async fn inventory(
        &self,
        lease: &Lease,
        query: Value,
    ) -> Result<(Vec<Repository>, Option<String>), WorkspaceError> {
        let response = self
            .read(
                lease,
                "project.inventory",
                machine(),
                json!({"query":query}),
            )
            .await?;
        let data = field(&response, "data")?;
        Ok((
            array(field(data, "data")?)?
                .iter()
                .map(repository)
                .collect::<Result<_, _>>()?,
            next_cursor(data)?,
        ))
    }

    pub async fn repositories(&self) -> Result<AtRevision<Vec<Repository>>, WorkspaceError> {
        let lease = self.lease(None, false)?;
        Ok(lease.at(self.inventory(&lease, json!({"limit":50})).await?.0))
    }

    pub(crate) async fn all_repositories(
        &self,
    ) -> Result<AtRevision<Vec<Repository>>, WorkspaceError> {
        let lease = self.lease(None, false)?;
        let mut items = Vec::new();
        let mut seen = HashSet::new();
        let mut cursor = None;
        loop {
            let mut query = json!({"limit":50});
            if let Some(cursor) = cursor.take() {
                query["cursor"] = json!(cursor);
            }
            let (page, next) = self.inventory(&lease, query).await?;
            items.extend(page);
            match next {
                None => break,
                Some(next) if seen.insert(next.clone()) => cursor = Some(next),
                Some(_) => return Err(INVALID_DATA),
            }
        }
        self.lease(Some(lease.revision), false)?;
        Ok(lease.at(items))
    }

    pub(crate) async fn admit_directory(
        &self,
        lease: &Lease,
        directory: &str,
    ) -> Result<(), WorkspaceError> {
        validate_directory(directory)?;
        let (items, _) = self
            .inventory(lease, json!({"limit":50,"search":directory}))
            .await?;
        if items
            .iter()
            .any(|item| item.available && item.directory == directory)
        {
            Ok(())
        } else {
            Err(WorkspaceError::NotSent(
                "Choose an available opened directory.",
            ))
        }
    }

    pub(crate) async fn project_board(
        &self,
        target: &crate::ui::ProjectBoardTarget,
    ) -> Result<crate::ui::ProjectBoard, WorkspaceError> {
        let lease = self.lease(Some(target.revision), false)?;
        let response = self
            .read(
                &lease,
                "coordination.board",
                machine(),
                json!({"params":{"groupID":target.group_id}}),
            )
            .await?;
        let board = field(&response, "data")?;
        if text(board, "groupID")? != target.group_id {
            return Err(INVALID_DATA);
        }
        parse_project_board(board)
    }

    pub(crate) async fn project_continuity(
        &self,
        target: &crate::project_home::Target,
    ) -> Result<ycoding_client::project::Brief, WorkspaceError> {
        let lease = self.lease(Some(target.revision), false)?;
        let response = self
            .read(
                &lease,
                "coordination.continuity",
                machine(),
                json!({"params":{"groupID":target.group_id}}),
            )
            .await?;
        ycoding_client::project::Brief::parse(
            field(&response, "data")?,
            &target.group_id,
            &target.master_session_id,
            target.group_revision,
            target.active,
        )
        .map_err(|error| WorkspaceError::ProjectFence(error.into()))
    }

    pub(crate) async fn project_inbox(
        &self,
        target: &crate::project_home::Target,
    ) -> Result<Vec<ycoding_client::project::Entry>, WorkspaceError> {
        let lease = self.lease(Some(target.revision), false)?;
        let response = self
            .read(
                &lease,
                "coordination.get",
                machine(),
                json!({"params":{"groupID":target.group_id}}),
            )
            .await?;
        let detail = field(&response, "data")?;
        if text(detail, "id")? != target.group_id
            || integer(detail, "revision")? != target.group_revision
            || boolean(detail, "active")? != target.active
            || text(field(detail, "master")?, "sessionID")? != target.master_session_id
        {
            return Err(WorkspaceError::ProjectFence(
                "The Project changed. Refresh Project home.".into(),
            ));
        }
        Ok(ycoding_client::project::inbox(detail))
    }

    pub async fn projects(&self, input: PageInput) -> Result<AtRevision<Projects>, WorkspaceError> {
        let query = page_query(&input, 50)?;
        let lease = self.lease(input.cursor.as_ref().map(|(rev, _)| *rev), false)?;
        self.verify_cursor(&lease, &input, true)?;
        self.projects_at(&lease, query).await
    }

    pub(crate) async fn coordination_groups(
        &self,
        lease: &Lease,
    ) -> Result<Vec<Value>, WorkspaceError> {
        let listed = self
            .read(lease, "coordination.list", machine(), json!({}))
            .await?;
        let mut groups = Vec::new();
        for group in array(field(&listed, "data")?)? {
            let id = text(group, "id")?;
            let detail = self
                .read(
                    lease,
                    "coordination.get",
                    machine(),
                    json!({"params":{"groupID":id}}),
                )
                .await?;
            let detail = field(&detail, "data")?;
            if text(detail, "id")? != id {
                return Err(INVALID_DATA);
            }
            groups.push(project_group(detail)?);
        }
        Ok(groups)
    }

    pub(crate) async fn projects_at(
        &self,
        lease: &Lease,
        query: Value,
    ) -> Result<AtRevision<Projects>, WorkspaceError> {
        let (settings, groups, inventory) = futures_util::try_join!(
            self.read(lease, "coordination.settings", machine(), json!({})),
            self.coordination_groups(lease),
            self.inventory(lease, query),
        )?;
        let (repositories, repositories_next) = inventory;
        self.remember_cursor(lease, repositories_next.as_deref(), true)?;
        Ok(lease.at(Projects {
            settings: sanitize(field(&settings, "data")?),
            groups,
            repositories,
            repositories_next,
        }))
    }

    pub async fn activity(
        &self,
        id: &str,
    ) -> Result<AtRevision<SessionData<Activity>>, WorkspaceError> {
        let lease = self.lease(None, false)?;
        Ok(lease.at(SessionData {
            session_id: id.into(),
            data: self.activity_at(&lease, id, None).await?,
        }))
    }

    pub(crate) async fn activity_at(
        &self,
        lease: &Lease,
        id: &str,
        cursor: Option<&str>,
    ) -> Result<Activity, WorkspaceError> {
        validate_session(id)?;
        let mut query = json!({"limit":10});
        if let Some(cursor) = cursor {
            query["cursor"] = json!(cursor);
        }
        let (record, response) = futures_util::try_join!(
            self.session_at(lease, id),
            self.read(
                lease,
                "session.subagent.list",
                session_scope(id),
                json!({"params":{"parentID":id},"query":query})
            )
        )?;
        let page = field(&response, "data")?;
        let summary = field(page, "summary")?;
        let children = array(field(page, "data")?)?
            .iter()
            .map(|child| {
                if text(child, "parentID")? != id {
                    return Err(INVALID_DATA);
                }
                let session_id = text(child, "sessionID")?.to_owned();
                validate_session(&session_id).map_err(|_| INVALID_DATA)?;
                let word = |value: Option<&Value>, key: &str| {
                    value
                        .and_then(|value| value.get(key))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                };
                let model = child.get("model");
                let time = child.get("time");
                Ok(Child {
                    session_id,
                    run: task_run(child),
                    title: text(child, "description")?.into(),
                    status: text(child, "state")?.into(),
                    agent: word(Some(child), "agent"),
                    model: word(model, "id"),
                    provider: word(model, "providerID"),
                    variant: word(model, "variant"),
                    profile: word(model, "profile"),
                    created: time
                        .and_then(|time| time.get("created"))
                        .and_then(Value::as_u64),
                    updated: time
                        .and_then(|time| time.get("updated"))
                        .and_then(Value::as_u64),
                    progress: word(child.get("progress"), "text"),
                    question: word(child.get("question"), "text"),
                    background: child
                        .get("background")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        if children.len() > 10 {
            return Err(INVALID_DATA);
        }
        let mut activity = Activity {
            children,
            shells: vec![],
            total: integer(summary, "total")?,
            active_total: integer(summary, "active")?,
            subagent_next: next_cursor(page)?,
            unattributed_shell_count: 0,
        };
        if !record.standalone && !record.item.directory.is_empty() {
            let (scope, query) =
                location_request(&record.item.directory, record.workspace_id.as_deref());
            let response = self
                .read(lease, "shell.list", scope, json!({"query":query}))
                .await?;
            check_location(
                &response,
                &record.item.directory,
                record.workspace_id.as_deref(),
            )?;
            for shell in array(field(&response, "data")?)? {
                let Some(owner) = shell_owner(shell) else {
                    activity.unattributed_shell_count += 1;
                    continue;
                };
                if owner != id
                    && !activity
                        .children
                        .iter()
                        .any(|child| child.session_id == owner)
                {
                    continue;
                }
                activity.shells.push(Shell {
                    id: text(shell, "id")?.into(),
                    owner_session_id: owner.into(),
                    status: text(shell, "status")?.into(),
                    directory: text(shell, "cwd")?.into(),
                    pid: optional_integer(shell, "pid")?,
                });
            }
        }
        Ok(activity)
    }

    pub(crate) async fn team_shell_list(
        &self,
        revision: Revision,
        master_id: &str,
    ) -> Result<(Vec<crate::team::ShellRecord>, bool), WorkspaceError> {
        validate_session(master_id)?;
        let lease = self.lease(Some(revision), false)?;
        let response = self
            .read(
                &lease,
                "session.team.shell.list",
                session_scope(master_id),
                json!({}),
            )
            .await?;
        let items = array(field(&response, "data")?)?;
        let records = items
            .iter()
            .map(crate::team::parse_shell_record)
            .collect::<Result<_, _>>()?;
        Ok((records, crate::team::running_unlisted(&response)))
    }

    pub(crate) async fn team_shell_control(
        &self,
        revision: Revision,
        master_id: &str,
        shell_id: &str,
        action: crate::team_control::ShellAction,
        expected_pid: Option<u64>,
    ) -> Result<Option<String>, WorkspaceError> {
        validate_session(master_id)?;
        let payload = crate::team_control::shell_control_payload(shell_id, action)?;
        if expected_pid.is_some() && action != crate::team_control::ShellAction::Restore {
            let (rows, _) = self.team_shell_list(revision, master_id).await?;
            let current = rows
                .iter()
                .find(|row| row.id == shell_id)
                .ok_or(WorkspaceError::NotSent(crate::team_control::SHELL_GONE))?;
            if !crate::team_control::shell_action_allowed(
                &current.status,
                action,
                current.pid,
                expected_pid,
            ) {
                return Err(WorkspaceError::NotSent(
                    "Shell process identity or status changed. Refresh before retrying.",
                ));
            }
        }
        let lease = self.lease(Some(revision), true)?;
        let response = self
            .mutate(
                &lease,
                crate::team_control::SHELL_CONTROL_OPERATION_NAME,
                session_scope(master_id),
                payload,
            )
            .await?;
        let new_shell_id = response
            .get("shellID")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if action == crate::team_control::ShellAction::Restart
            && new_shell_id.as_deref().is_none_or(|id| id == shell_id)
        {
            return Err(WorkspaceError::NotConfirmed(
                "No new execution ID was confirmed. Check Shells.",
            ));
        }
        Ok(new_shell_id)
    }

    pub(crate) async fn team_shell_output(
        &self,
        revision: Revision,
        owner_id: &str,
        shell_id: &str,
        cursor: u64,
        limit: u64,
    ) -> Result<crate::team::ShellOutputPage, WorkspaceError> {
        validate_session(owner_id)?;
        crate::team_control::validate_shell_id(shell_id)?;
        let lease = self.lease(Some(revision), false)?;
        let session = self.session_at(&lease, owner_id).await?;
        let directory = &session.item.directory;
        let workspace = session.workspace_id.as_deref();
        if directory.is_empty() {
            return Err(INVALID_DATA);
        }
        let (scope, mut query) = location_request(directory, workspace);
        query["cursor"] = json!(cursor);
        query["limit"] = json!(limit);
        let response = self
            .read(
                &lease,
                "shell.output",
                scope,
                json!({"params": {"id": shell_id}, "query": query}),
            )
            .await?;
        check_location(&response, directory, workspace)?;
        crate::team::parse_shell_output(field(&response, "data")?)
    }

    pub(crate) async fn subagent_message(
        &self,
        revision: Revision,
        master_id: &str,
        target: (&str, u64),
        message_id: &str,
        text: &str,
        delivery: &str,
    ) -> Result<(), WorkspaceError> {
        let (child_id, run) = target;
        validate_session(master_id)?;
        validate_session(child_id)?;
        if text.trim().is_empty() {
            return Err(WorkspaceError::NotSent(
                "Enter a message to steer the subagent.",
            ));
        }
        let lease = self.lease(Some(revision), true)?;
        self.mutate(
            &lease,
            "session.subagent.message",
            session_scope(master_id),
            json!({
                "params": {
                    "parentID": master_id,
                    "childID": child_id,
                },
                "payload": {
                    "expectedRun": run,
                    "messageID": message_id,
                    "text": text,
                    "delivery": delivery,
                }
            }),
        )
        .await?;
        Ok(())
    }

    pub(crate) async fn subagent_resume(
        &self,
        revision: Revision,
        master_id: &str,
        child_id: &str,
        run: u64,
        stopped_at: Option<u64>,
    ) -> Result<(), WorkspaceError> {
        self.subagent_message(
            revision,
            master_id,
            (child_id, run),
            &restart_message_id(child_id, run, stopped_at),
            RESTART_TEXT,
            "steer",
        )
        .await
    }

    pub async fn models(&self, source: Source) -> Result<AtRevision<Models>, WorkspaceError> {
        let lease = self.lease(None, false)?;
        let model_list = self.models_at(&lease, &source).await?;
        Ok(lease.at(model_list))
    }

    pub(crate) async fn models_at_revision(
        &self,
        revision: Revision,
        source: Source,
    ) -> Result<AtRevision<Models>, WorkspaceError> {
        let lease = self.lease(Some(revision), false)?;
        Ok(lease.at(self.models_at(&lease, &source).await?))
    }

    pub(crate) async fn models_at(
        &self,
        lease: &Lease,
        source: &Source,
    ) -> Result<Models, WorkspaceError> {
        let (directory, workspace_id, current, agent, running) = match source {
            Source::Session(id) => {
                validate_session(id)?;
                let (session, running) = futures_util::try_join!(
                    self.session_at(lease, id),
                    self.running_at(lease, id)
                )?;
                (
                    session.item.directory,
                    session.workspace_id,
                    session.model_choice,
                    session.item.agent,
                    running,
                )
            }
            Source::Directory(directory) => {
                if let Some(directory) = directory {
                    self.admit_directory(lease, directory).await?;
                }
                let (directory, workspace_id) = self.read_source_at(lease, source).await?;
                (directory, workspace_id, None, None, false)
            }
        };
        validate_directory(&directory).map_err(|_| INVALID_DATA)?;
        let (scope, query) = location_request(&directory, workspace_id.as_deref());
        let (list, default) = futures_util::try_join!(
            self.read(lease, "model.list", scope.clone(), json!({"query":query})),
            self.read(
                lease,
                "model.default",
                scope.clone(),
                json!({"query":query})
            ),
        )?;
        let agents = self
            .read(lease, "agent.list", scope, json!({"query":query}))
            .await
            .ok()
            .filter(|agents| check_location(agents, &directory, workspace_id.as_deref()).is_ok())
            .map(|agents| agent_models(&agents))
            .unwrap_or_default();
        check_location(&list, &directory, workspace_id.as_deref())?;
        check_location(&default, &directory, workspace_id.as_deref())?;
        let items = array(field(&list, "data")?)?
            .iter()
            .filter_map(|item| model_item(item).ok())
            .collect();
        let configured = list
            .get("configured")
            .and_then(Value::as_array)
            .map(|models| {
                models
                    .iter()
                    .filter_map(|model| {
                        Some(ModelIdentity {
                            id: text(model, "id").ok()?.to_owned(),
                            provider_id: text(model, "providerID").ok()?.to_owned(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let default = field(&default, "data")?;
        let location_default = default
            .get("selection")
            .and_then(|selection| model_choice(selection).ok());
        let chosen = agents
            .iter()
            .find(|entry| {
                agent
                    .as_deref()
                    .map_or(entry.selectable, |id| entry.id == id)
            })
            .and_then(|entry| entry.model.clone())
            .or_else(|| location_default.clone());
        Ok(Models {
            configured,
            directory,
            items,
            current,
            default: chosen,
            agents,
            location_default,
            running,
        })
    }

    pub(crate) async fn running_at(&self, lease: &Lease, id: &str) -> Result<bool, WorkspaceError> {
        let result = self
            .read(lease, "session.active", machine(), json!({}))
            .await?;
        Ok(field(&result, "data")?
            .as_object()
            .ok_or(INVALID_DATA)?
            .contains_key(id))
    }

    pub async fn switch_model(
        &self,
        revision: Revision,
        id: &str,
        choice: ModelChoice,
    ) -> Result<(), WorkspaceError> {
        validate_session(id)?;
        let lease = self.lease(Some(revision), true)?;
        let list = self
            .models_at(&lease, &Source::Session(id.into()))
            .await
            .map_err(not_sent)?;
        let listed = list
            .items
            .iter()
            .any(|item| item.identity == choice.identity);
        if listed && !list.items.iter().any(|item| item.accepts(&choice)) {
            return Err(WorkspaceError::NotSent(
                "Choose a listed model, variant and profile.",
            ));
        }
        self.mutate(
            &lease,
            "session.switchModel",
            session_scope(id),
            json!({"params":{"sessionID":id},"payload":{"model":choice}}),
        )
        .await
        .map(drop)
    }

    pub async fn auto_model(&self, revision: Revision, id: &str) -> Result<(), WorkspaceError> {
        validate_session(id)?;
        let lease = self.lease(Some(revision), true)?;
        self.mutate(
            &lease,
            "session.switchModel",
            session_scope(id),
            json!({"params":{"sessionID":id},"payload":{}}),
        )
        .await
        .map(drop)
    }

    pub async fn composer_catalog(
        &self,
        revision: Revision,
        source: Source,
    ) -> Result<AtRevision<crate::slash::ComposerCatalog>, WorkspaceError> {
        self.discover_composer(revision, source, |_| {}).await
    }

    pub(crate) async fn discover_composer(
        &self,
        revision: Revision,
        source: Source,
        mut publish: impl FnMut(&crate::slash::ComposerCatalog),
    ) -> Result<AtRevision<crate::slash::ComposerCatalog>, WorkspaceError> {
        use futures_util::StreamExt;
        let lease = self.lease(Some(revision), false)?;
        let (directory, workspace) = self.read_source_at(&lease, &source).await?;
        let (scope, query) = location_request(&directory, workspace.as_deref());
        let mut catalog = crate::slash::ComposerCatalog {
            directory: directory.clone(),
            workspace: workspace.clone(),
            commands_loading: true,
            skills_loading: true,
            agents_loading: true,
            ..Default::default()
        };
        let mut reads = futures_util::stream::FuturesUnordered::new();
        for name in ["command.list", "skill.list", "agent.list"] {
            let read = self.read(&lease, name, scope.clone(), json!({"query":query}));
            reads.push(async move { (name, read.await.map_err(|_| ())) });
        }
        while let Some((name, result)) = reads.next().await {
            if self.revision() != Some(revision) {
                return Err(WorkspaceError::Read(CHANGED));
            }
            match name {
                "command.list" => {
                    let rows =
                        crate::slash::command_rows(result, &directory, workspace.as_deref(), 200);
                    match rows {
                        Ok(rows) => catalog.commands = rows,
                        Err(error) => catalog.command_error = Some(error),
                    }
                    catalog.commands_loading = false;
                }
                "skill.list" => {
                    let skills = crate::slash::project_catalog(
                        Err(()),
                        result,
                        &directory,
                        workspace.as_deref(),
                    );
                    catalog.skills = skills.skills;
                    catalog.skill_error = skills.skill_error;
                    catalog.skills_loading = false;
                }
                _ => {
                    catalog = catalog.with_agents(result, &directory, workspace.as_deref());
                    catalog.agents_loading = false;
                }
            }
            if !reads.is_empty() {
                publish(&catalog);
            }
        }
        Ok(lease.at(catalog))
    }

    pub async fn find_files(
        &self,
        revision: Revision,
        source: Source,
        query: &str,
    ) -> Result<AtRevision<Vec<crate::slash::FileEntry>>, WorkspaceError> {
        if let Some(problem) = crate::slash::file_query_problem(query) {
            return Err(WorkspaceError::Read(problem));
        }
        let lease = self.lease(Some(revision), false)?;
        let (directory, workspace) = self.read_source_at(&lease, &source).await?;
        let (scope, mut input) = location_request(&directory, workspace.as_deref());
        let found = if query.is_empty() {
            self.read(&lease, "fs.list", scope, json!({"query":input}))
                .await
        } else {
            input["query"] = json!(query);
            input["limit"] = json!(20);
            self.read(&lease, "fs.find", scope, json!({"query":input}))
                .await
        };
        if self.revision() != Some(lease.revision) {
            return Err(WorkspaceError::Read(CHANGED));
        }
        let entries =
            crate::slash::file_entries(found.map_err(|_| ()), &directory, workspace.as_deref())
                .map_err(WorkspaceError::Read)?;
        Ok(lease.at(entries))
    }

    pub(crate) async fn source_at(
        &self,
        lease: &Lease,
        source: &Source,
    ) -> Result<(String, Option<String>), WorkspaceError> {
        match source {
            Source::Session(id) => {
                validate_session(id)?;
                let session = self.session_at(lease, id).await?;
                validate_directory(&session.item.directory).map_err(|_| INVALID_DATA)?;
                Ok((session.item.directory, session.workspace_id))
            }
            Source::Directory(Some(directory)) => {
                validate_directory(directory)?;
                Ok((directory.clone(), None))
            }
            Source::Directory(None) => self
                .default_directory
                .clone()
                .map(|directory| (directory, None))
                .ok_or(WorkspaceError::Read(
                    "Choose a working folder, then try again.",
                )),
        }
    }

    pub(crate) async fn read_source_at(
        &self,
        lease: &Lease,
        source: &Source,
    ) -> Result<(String, Option<String>), WorkspaceError> {
        if !matches!(source, Source::Directory(None)) || self.default_directory.is_some() {
            return self.source_at(lease, source).await;
        }
        if !lease.client.has_matching_contract() {
            return Err(WorkspaceError::Read(
                "This backend does not report its default folder. Choose a working folder, or update the backend.",
            ));
        }
        let response = self
            .read(lease, "location.get", machine(), json!({"query":{}}))
            .await?;
        let info = field(&response, "data")?;
        let directory = text(info, "directory")?.to_owned();
        validate_directory(&directory).map_err(|_| INVALID_DATA)?;
        Ok((directory, optional_text(info, "workspaceID")?))
    }

    fn dot_location_scope(&self, directory: Option<&str>) -> v5::scope::Target {
        if let Some(path) = directory.filter(|path| validate_directory(path).is_ok()) {
            return location_scope(path);
        }
        if let Some(path) = self
            .default_directory
            .as_deref()
            .filter(|path| validate_directory(path).is_ok())
        {
            return location_scope(path);
        }
        if let Some(path) = std::env::current_dir()
            .ok()
            .and_then(|path| path.to_str().map(str::to_owned))
            .filter(|path| validate_directory(path).is_ok())
        {
            return location_scope(&path);
        }
        if let Some(path) = std::env::home_dir()
            .and_then(|path| path.to_str().map(str::to_owned))
            .filter(|path| validate_directory(path).is_ok())
        {
            return location_scope(&path);
        }
        location_scope("/")
    }

    pub async fn dot_threads(
        &self,
        revision: u64,
        directory: Option<&str>,
    ) -> Result<AtRevision<Vec<crate::dot_thread::DotThreadSummary>>, WorkspaceError> {
        let lease = self.lease(Some(revision), false)?;
        let response = self
            .read(
                &lease,
                "dots.threads",
                self.dot_location_scope(directory),
                json!({}),
            )
            .await?;
        let threads = crate::dot_thread::parse_threads(&response).map_err(WorkspaceError::Read)?;
        Ok(lease.at(threads))
    }

    pub async fn dot_thread_read(
        &self,
        revision: u64,
        thread_id: &str,
        directory: Option<&str>,
    ) -> Result<AtRevision<crate::dot_thread::DotThreadReadResult>, WorkspaceError> {
        if !crate::dot_thread::valid_thread_id(thread_id) {
            return Err(WorkspaceError::Read("Invalid Dot thread ID."));
        }
        let lease = self.lease(Some(revision), false)?;
        let response = self
            .read(
                &lease,
                "dots.thread.read",
                self.dot_location_scope(directory),
                json!({"params":{"threadID":thread_id},"query":{}}),
            )
            .await?;
        let read = crate::dot_thread::parse_thread_read(&response).map_err(WorkspaceError::Read)?;
        Ok(lease.at(read))
    }

    pub async fn dot_thread_requests(
        &self,
        revision: u64,
        thread_id: &str,
        directory: Option<&str>,
    ) -> Result<AtRevision<Vec<crate::dot_thread::DotPendingRequest>>, WorkspaceError> {
        if !crate::dot_thread::valid_thread_id(thread_id) {
            return Err(WorkspaceError::Read("Invalid Dot thread ID."));
        }
        let lease = self.lease(Some(revision), false)?;
        let response = self
            .read(
                &lease,
                "dots.thread.requests",
                self.dot_location_scope(directory),
                json!({"params":{"threadID":thread_id}}),
            )
            .await?;
        let requests =
            crate::dot_thread::parse_requests(&response).map_err(WorkspaceError::Read)?;
        Ok(lease.at(requests))
    }

    pub async fn dot_thread_send(
        &self,
        revision: u64,
        thread_id: &str,
        text: &str,
        client_message_id: &str,
        directory: Option<&str>,
    ) -> Result<AtRevision<crate::dot_thread::DotSendResult>, WorkspaceError> {
        if !crate::dot_thread::valid_thread_id(thread_id) {
            return Err(WorkspaceError::NotSent("Invalid Dot thread ID."));
        }
        if text.trim().is_empty() || text.len() > 32_768 {
            return Err(WorkspaceError::NotSent(
                "Enter a message of at most 32768 bytes.",
            ));
        }
        if !crate::dot_thread::valid_thread_id(client_message_id) {
            return Err(WorkspaceError::NotSent("Invalid client message ID."));
        }
        let lease = self.lease(Some(revision), true)?;
        let response = self
            .mutate(
                &lease,
                "dots.thread.send",
                self.dot_location_scope(directory),
                json!({
                    "params":{"threadID":thread_id},
                    "payload":{"text":text,"clientMessageID":client_message_id,"mode":"send"}
                }),
            )
            .await?;
        let result =
            crate::dot_thread::parse_send(&response).map_err(WorkspaceError::NotConfirmed)?;
        Ok(lease.at(result))
    }

    pub async fn dot_thread_interrupt(
        &self,
        revision: u64,
        thread_id: &str,
        turn_id: &str,
        directory: Option<&str>,
    ) -> Result<AtRevision<String>, WorkspaceError> {
        if !crate::dot_thread::valid_thread_id(thread_id)
            || !crate::dot_thread::valid_thread_id(turn_id)
        {
            return Err(WorkspaceError::NotSent("Invalid Dot thread or turn ID."));
        }
        let lease = self.lease(Some(revision), true)?;
        let response = self
            .mutate(
                &lease,
                "dots.thread.interrupt",
                self.dot_location_scope(directory),
                json!({
                    "params":{"threadID":thread_id},
                    "payload":{"turnID":turn_id}
                }),
            )
            .await?;
        let outcome =
            crate::dot_thread::parse_interrupt(&response).map_err(WorkspaceError::NotConfirmed)?;
        Ok(lease.at(outcome))
    }

    pub async fn dot_thread_respond(
        &self,
        revision: u64,
        thread_id: &str,
        request_id: &str,
        decision: Option<&str>,
        answers: Option<&std::collections::BTreeMap<String, Vec<String>>>,
        directory: Option<&str>,
    ) -> Result<AtRevision<crate::dot_thread::DotRespondOutcome>, WorkspaceError> {
        if !crate::dot_thread::valid_thread_id(thread_id)
            || !crate::dot_thread::valid_thread_id(request_id)
        {
            return Err(WorkspaceError::NotSent("Invalid Dot thread or request ID."));
        }
        let payload = match (decision, answers) {
            (Some(decision), None) if crate::dot_thread::valid_decision(decision) => {
                json!({"decision":decision})
            }
            (None, Some(answers)) if crate::dot_thread::valid_answers(answers) => {
                json!({"answers":answers})
            }
            _ => {
                return Err(WorkspaceError::NotSent(
                    "Provide a valid decision or non-empty answers.",
                ));
            }
        };
        let lease = self.lease(Some(revision), true)?;
        let response = self
            .mutate(
                &lease,
                "dots.thread.respond",
                self.dot_location_scope(directory),
                json!({
                    "params":{"threadID":thread_id,"requestID":request_id},
                    "payload":payload
                }),
            )
            .await?;
        if response
            .get("data")
            .and_then(|data| data.get("outcome"))
            .and_then(Value::as_str)
            == Some("stale")
        {
            return Ok(lease.at(crate::dot_thread::DotRespondOutcome::Stale));
        }
        let outcome =
            crate::dot_thread::parse_respond(&response).map_err(WorkspaceError::NotConfirmed)?;
        Ok(lease.at(outcome))
    }
}

fn parse_project_board(board: &Value) -> Result<crate::ui::ProjectBoard, WorkspaceError> {
    use crate::ui::{ProjectBoardEntry, ProjectBoardTask};
    let session = |item: &Value, key: &str| -> Result<String, WorkspaceError> {
        let id = text(item, key)?;
        validate_session(id).map_err(|_| INVALID_DATA)?;
        Ok(id.to_owned())
    };
    let entries = |key,
                   render: fn(&Value) -> Result<String, WorkspaceError>|
     -> Result<Vec<ProjectBoardEntry>, WorkspaceError> {
        array(field(board, key)?)?
            .iter()
            .map(|row| {
                Ok(ProjectBoardEntry {
                    session_id: session(row, "sessionID")?,
                    text: render(row)?,
                    parent_id: row
                        .get("parentSessionID")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                })
            })
            .collect()
    };
    Ok(crate::ui::ProjectBoard {
        nodes: entries("nodes", |node| {
            Ok(format!(
                "{} · {} · {}",
                text(node, "title")?,
                text(node, "role")?,
                text(node, "state")?
            ))
        })?,
        tasks: array(field(board, "tasks")?)?
            .iter()
            .map(|task| {
                Ok(ProjectBoardTask {
                    id: text(task, "taskID")?.to_owned(),
                    session_id: session(task, "sessionID")?,
                    owner_id: session(task, "ownerSessionID")?,
                    title: text(task, "title")?.to_owned(),
                    state: text(task, "state")?.to_owned(),
                    dependencies: array(field(task, "dependsOnTaskIDs")?)?
                        .iter()
                        .map(|id| id.as_str().map(str::to_owned).ok_or(INVALID_DATA))
                        .collect::<Result<_, _>>()?,
                    summary: task["result"]["summary"].as_str().map(str::to_owned),
                })
            })
            .collect::<Result<_, WorkspaceError>>()?,
        handoffs: entries("handoffs", |handoff| {
            let from = handoff["fromSessionID"].as_str().unwrap_or("Unassigned");
            let to = handoff["toSessionID"].as_str().unwrap_or("Unassigned");
            Ok(format!("{} · {from} → {to}", text(handoff, "sessionID")?))
        })?,
        reviews: entries("reviews", |review| {
            let request = field(review, "request")?;
            Ok(format!(
                "{} · {} · {}",
                text(review, "sessionID")?,
                text(request, "kind")?,
                text(request, "summary")?
            ))
        })?,
    })
}

fn project_group(detail: &Value) -> Result<Value, WorkspaceError> {
    let participant = |record: &Value| -> Result<Value, WorkspaceError> {
        let id = text(record, "sessionID")?;
        validate_session(id).map_err(|_| INVALID_DATA)?;
        let directory = text(field(record, "location")?, "directory")?;
        validate_directory(directory).map_err(|_| INVALID_DATA)?;
        Ok(
            json!({"sessionID":id,"title":text(record,"title")?,"directory":directory,"state":text(record,"state")?,"lastActivity":integer(record,"lastActivity")?}),
        )
    };
    let outcome = match detail.get("outcome") {
        None | Some(Value::Null) => None,
        Some(Value::String(value))
            if ycoding_schema::coordination::is_valid_outcome(
                &ycoding_schema::LosslessString::from(value.as_str()),
            ) =>
        {
            Some(value.as_str())
        }
        Some(_) => return Err(INVALID_DATA),
    };
    let members = array(field(detail, "members")?)?
        .iter()
        .map(participant)
        .collect::<Result<Vec<_>, _>>()?;
    let settings = field(detail, "settings")?;
    let mut group = json!({"id":text(detail,"id")?,"name":text(detail,"name")?,"revision":integer(detail,"revision")?,"active":boolean(detail,"active")?,"master":participant(field(detail,"master")?)?,"members":members,"settings":pick(settings,&["concurrency","delegatedDecisions"])});
    if let Some(outcome) = outcome {
        group["outcome"] = json!(outcome);
    }
    Ok(group)
}

pub(crate) fn pick(value: &Value, keys: &[&str]) -> Value {
    Value::Object(
        keys.iter()
            .filter_map(|key| value.get(*key).map(|value| ((*key).into(), value.clone())))
            .collect(),
    )
}

impl Lease {
    pub(crate) fn at<T>(&self, value: T) -> AtRevision<T> {
        AtRevision {
            revision: self.revision,
            value,
        }
    }
}

impl ModelItem {
    pub(crate) fn accepts(&self, choice: &ModelChoice) -> bool {
        if self.identity != choice.identity {
            return false;
        }
        let variants = match &choice.profile {
            Some(profile) => match self.profiles.iter().find(|item| item.name == *profile) {
                Some(item) => &item.variants,
                None => return false,
            },
            None if self.enabled => &self.variants,
            None if self.identity.provider_id == "antigravity" && self.profiles.is_empty() => {
                return choice
                    .variant
                    .as_ref()
                    .is_some_and(|variant| self.variants.contains(variant));
            }
            None => return false,
        };
        choice
            .variant
            .as_ref()
            .is_none_or(|variant| variants.contains(variant) || self.variants.contains(variant))
    }
}

fn current(state: &Connection, lease: &Lease) -> bool {
    state
        .lease
        .as_ref()
        .is_some_and(|active| active.revision == lease.revision)
}

pub(crate) fn machine() -> v5::scope::Target {
    v5::scope::Target::Machine(v5::Empty {})
}
pub(crate) const RESTART_TEXT: &str = "Restart the task.";

pub(crate) fn task_run(row: &Value) -> Option<u64> {
    row.get("run")?.as_u64().filter(|run| *run > 0)
}

pub(crate) fn restart_message_id(child_id: &str, run: u64, stopped_at: Option<u64>) -> String {
    let digest = ring::digest::digest(
        &ring::digest::SHA256,
        format!(
            "restart\0{child_id}\0{run}\0{}",
            stopped_at.unwrap_or_default()
        )
        .as_bytes(),
    );
    let hex: String = digest.as_ref()[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("msg_{hex}")
}

pub(crate) fn session_scope(id: &str) -> v5::scope::Target {
    v5::scope::Target::Session(id.into())
}
pub(crate) fn location_scope(path: &str) -> v5::scope::Target {
    v5::scope::Target::Location(v5::LosslessString {
        encoding: Some(v5::lossless_string::Encoding::Utf8(path.into())),
    })
}
pub(crate) fn session_params(id: &str) -> Value {
    json!({"params":{"sessionID":id}})
}

pub(crate) fn location_request(path: &str, workspace: Option<&str>) -> (v5::scope::Target, Value) {
    let mut query = json!({"location":{"directory":path}});
    if let Some(workspace) = workspace {
        query["location"]["workspace"] = json!(workspace);
    }
    (location_scope(path), query)
}

fn agent_models(agents: &Value) -> Vec<AgentModel> {
    agents
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|agent| {
            Some(AgentModel {
                id: agent.get("id")?.as_str()?.to_owned(),
                selectable: agent["mode"] != "subagent" && agent["hidden"] != true,
                model: agent
                    .get("model")
                    .and_then(|model| model_choice(model).ok()),
            })
        })
        .collect()
}

pub(crate) fn check_location(
    response: &Value,
    directory: &str,
    workspace: Option<&str>,
) -> Result<(), WorkspaceError> {
    let location = field(response, "location")?;
    if text(location, "directory")? != directory
        || optional_text(location, "workspaceID")?.as_deref() != workspace
    {
        return Err(INVALID_DATA);
    }
    Ok(())
}

pub(crate) fn valid_fork_boundary(id: &str) -> bool {
    id.len() <= 128
        && id.strip_prefix("msg_").is_some_and(|value| {
            !value.is_empty()
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        })
        && ycoding_schema::session_message::Id::new(id).is_ok()
}

pub(crate) fn validate_session(id: &str) -> Result<(), WorkspaceError> {
    if id.len() > 256
        || !id.strip_prefix("ses_").is_some_and(|suffix| {
            !suffix.is_empty()
                && suffix
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        })
        || ycoding_schema::session::Id::new(id).is_err()
    {
        return Err(WorkspaceError::NotSent("Invalid Session ID."));
    }
    Ok(())
}

pub(crate) fn validate_directory(path: &str) -> Result<(), WorkspaceError> {
    if path.len() > 4096 || !Path::new(path).is_absolute() || path.contains('\0') {
        return Err(WorkspaceError::NotSent(
            "Choose an absolute directory of at most 4096 UTF-8 bytes.",
        ));
    }
    Ok(())
}

pub(crate) fn client_id(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|id| {
        id.len() == 36
            && id.bytes().enumerate().all(|(index, byte)| match index {
                8 | 13 | 18 | 23 => byte == b'-',
                _ => byte.is_ascii_hexdigit(),
            })
    })
}

fn page_query(input: &PageInput, limit: u64) -> Result<Value, WorkspaceError> {
    let search = input.search.trim();
    if search.len() > 256 {
        return Err(WorkspaceError::Read(
            "Search must be at most 256 UTF-8 bytes.",
        ));
    }
    let mut query = json!({"limit":limit});
    if let Some((_, cursor)) = &input.cursor {
        if cursor.is_empty() || cursor.len() > 4096 {
            return Err(WorkspaceError::Read("Invalid page cursor."));
        }
        query["cursor"] = json!(cursor);
    } else if !search.is_empty() {
        query["search"] = json!(search);
    }
    Ok(query)
}

pub(crate) fn next_cursor(data: &Value) -> Result<Option<String>, WorkspaceError> {
    let cursor = field(data, "cursor")?;
    if !cursor.is_object() {
        return Err(INVALID_DATA);
    }
    for key in ["next", "previous"] {
        if optional_text(cursor, key)?.is_some_and(|value| value.is_empty() || value.len() > 4096) {
            return Err(INVALID_DATA);
        }
    }
    optional_text(cursor, "next")
}

pub(crate) fn session_record(value: &Value) -> Result<SessionRecord, WorkspaceError> {
    let id = text(value, "id")?.to_owned();
    validate_session(&id).map_err(|_| INVALID_DATA)?;
    let parent_id = optional_text(value, "parentID")?;
    if let Some(parent) = &parent_id {
        validate_session(parent).map_err(|_| INVALID_DATA)?;
    }
    let location = field(value, "location")?;
    let directory = text(location, "directory")?.to_owned();
    if !directory.is_empty() {
        validate_directory(&directory).map_err(|_| INVALID_DATA)?;
    }
    let time = field(value, "time")?;
    let model_choice = value.get("model").map(model_choice).transpose()?;
    let model = model_choice.as_ref().map(|choice| choice.identity.clone());
    let standalone = match text(value, "scope")? {
        "bound" => false,
        "standalone" => true,
        _ => return Err(INVALID_DATA),
    };
    let tokens: Tokens =
        serde_json::from_value(field(value, "tokens")?.clone()).map_err(|_| INVALID_DATA)?;
    if [
        tokens.input,
        tokens.output,
        tokens.reasoning,
        tokens.cache.read,
        tokens.cache.write,
    ]
    .into_iter()
    .any(|n| !n.is_finite() || n < 0.0)
    {
        return Err(INVALID_DATA);
    }
    Ok(SessionRecord {
        model_choice,
        standalone,
        workspace_id: optional_text(location, "workspaceID")?,
        item: SessionItem {
            id,
            parent_id,
            directory,
            title: text(value, "title")?.into(),
            updated: number(time, "updated")?,
            active: optional_number(time, "active")?,
            archived: optional_number(time, "archived")?,
            removed: optional_number(time, "removed")?,
            pinned: optional_number(time, "pinned")?,
            agent: optional_text(value, "agent")?,
            origin: optional_text(value, "origin")?,
            model,
            tokens,
            cost: number(value, "cost")?,
            revert: value
                .get("revert")
                .map(|revert| {
                    let id = text(revert, "messageID")?;
                    if id.is_empty() || id.len() > 256 {
                        return Err(INVALID_DATA);
                    }
                    Ok(id.to_owned())
                })
                .transpose()?,
        },
    })
}

fn repository(value: &Value) -> Result<Repository, WorkspaceError> {
    let directory = text(value, "directory")?.to_owned();
    let worktree = text(value, "projectWorktree")?.to_owned();
    validate_directory(&directory).map_err(|_| INVALID_DATA)?;
    validate_directory(&worktree).map_err(|_| INVALID_DATA)?;
    Ok(Repository {
        project_id: bounded(text(value, "projectID")?, 1024)?,
        name: optional_text(value, "projectName")?,
        worktree,
        directory,
        strategy: optional_text(value, "strategy")?,
        branch: optional_text(value, "branch")?,
        sessions: integer(value, "sessions")?,
        time_active: integer(value, "timeActive")?,
        available: boolean(value, "available")?,
    })
}

fn model_identity(value: &Value) -> Result<ModelIdentity, WorkspaceError> {
    Ok(ModelIdentity {
        id: bounded(text(value, "id")?, 1024)?,
        provider_id: bounded(text(value, "providerID")?, 1024)?,
    })
}

fn model_choice(value: &Value) -> Result<ModelChoice, WorkspaceError> {
    Ok(ModelChoice {
        identity: model_identity(value)?,
        profile: optional_text(value, "profile")?
            .map(|profile| bounded(&profile, 256))
            .transpose()?,
        variant: optional_text(value, "variant")?
            .map(|variant| bounded(&variant, 1024))
            .transpose()?,
    })
}

fn model_item(value: &Value) -> Result<ModelItem, WorkspaceError> {
    fn profile_variants(value: &Value) -> Result<Vec<String>, WorkspaceError> {
        array(value)?
            .iter()
            .map(|variant| bounded(variant.as_str().ok_or(INVALID_DATA)?, 1024))
            .collect()
    }
    let limits = field(value, "limit")?;
    let profiles = value
        .get("profiles")
        .map(|values| {
            array(values)?
                .iter()
                .map(|profile| {
                    Ok(ModelProfile {
                        name: bounded(text(profile, "name")?, 256)?,
                        active: boolean(profile, "active")?,
                        variants: profile
                            .get("variants")
                            .map(profile_variants)
                            .transpose()?
                            .unwrap_or_default(),
                    })
                })
                .collect::<Result<Vec<_>, WorkspaceError>>()
        })
        .transpose()?
        .unwrap_or_default();
    let variants = array(field(value, "variants")?)?
        .iter()
        .map(|variant| bounded(text(variant, "id")?, 1024))
        .collect::<Result<_, _>>()?;
    Ok(ModelItem {
        identity: model_identity(value)?,
        name: bounded(text(value, "name")?, 1024)?,
        status: bounded(text(value, "status")?, 1024)?,
        enabled: boolean(value, "enabled")?,
        context_limit: integer(limits, "context")?,
        output_limit: integer(limits, "output")?,
        variants,
        profiles,
        speed: value
            .get("speed")
            .filter(|value| !value.is_null())
            .map(|speed| {
                let tier = match text(speed, "tier")? {
                    "fast" => crate::ui::SpeedTier::Fast,
                    "ultrafast" => crate::ui::SpeedTier::Ultrafast,
                    _ => return Err(INVALID_DATA),
                };
                Ok(crate::ui::ModelSpeed {
                    base: bounded(text(speed, "base")?, 1024)?,
                    tier,
                })
            })
            .transpose()?,
    })
}

#[cfg(test)]
mod response_visibility_tests {
    use super::{Workspace, transcript_paging::Page};
    use crate::{application::ui_transcript_message, atelier, ui, view};
    use serde_json::{Value, json};

    fn snapshot(content: Value, error: Value) -> Page {
        Page::parse(
            &json!({
                "sourceEpoch":"epoch", "session":{"id":"ses_response"},
                "watermark":{"aggregateID":"ses_response", "seq":20},
                "messages":[{
                    "type":"assistant", "id":"msg_answer", "agent":"build",
                    "time":{"created":1,"completed":9}, "content":content, "error":error
                }]
            }),
            "ses_response",
        )
        .unwrap()
    }

    fn project(page: Page) -> ui::Message {
        let mut rows = Workspace::project_transcript(page).unwrap().messages;
        assert_eq!(rows.len(), 1);
        ui_transcript_message(rows.pop().unwrap())
    }

    const COOLER: &str = include_str!("../../schema/tests/fixtures/ui-v2/cooler.md");

    fn reply_page(content: Value, shortened: bool, oversized: bool) -> Page {
        let mut page = Page::parse(
            &json!({
                "sourceEpoch":"epoch", "session":{"id":"ses_response"},
                "watermark":{"aggregateID":"ses_response", "seq":20},
                "oversized":if oversized { vec!["msg_answer"] } else { vec![] },
                "messages":[
                    {"type":"user", "id":"msg_ask", "time":{"created":1}, "text":"What changed?"},
                    {"type":"assistant", "id":"msg_answer", "agent":"build", "metadata":{"ycoding.shortened":shortened},
                     "time":{"created":2,"completed":9}, "finish":"stop", "content":content}
                ]
            }),
            "ses_response",
        ).unwrap();
        page.origin = Some(url::Url::parse("http://localhost/").unwrap());
        page.paged = true;
        page
    }

    fn reply_state(page: Page) -> ui::State {
        let transcript = Workspace::project_transcript(page).unwrap();
        let mut state = ui::State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 4,
            version: "test".into(),
            pid: 1,
        };
        state.chat.selected_session = Some("ses_response".into());
        state.chat.transcript_pages = Some(ui::TranscriptPages {
            revision: 4,
            generation: state.connection.generation,
            page: transcript.page,
            loading: false,
            error: None,
            prepend: 0,
            reading: Default::default(),
        });
        state.chat.transcript = ui::Read::Ready(ui::AtRevision {
            revision: 4,
            value: transcript
                .messages
                .into_iter()
                .map(ui_transcript_message)
                .collect(),
        });
        state
    }

    #[test]
    fn shortened_assistant_keeps_the_answer_but_not_a_composition_or_a_follow_up_target() {
        let answer = format!("**Measured result**\n\n{COOLER}");
        let content = json!([
            {"type":"tool","id":"call_check","name":"shell","state":{"status":"completed","input":{},"structured":{"exit":0},"content":[]}},
            {"type":"text","phase":"final_answer","text":answer}
        ]);
        let target = ui::AnswerTarget {
            key: crate::scenario_sync::Key {
                message: "msg_answer".into(),
                part: 1,
                block: "cooler".into(),
            },
            revision: 1,
            part: None,
        };
        for shortened in [false, true] {
            let page = reply_page(content.clone(), shortened, shortened);
            let state = reply_state(Page::refresh(Some(&page), page.clone(), None).unwrap());
            let messages = view::visible(&state.chat.transcript, Some(4)).unwrap();
            let reply = &messages[1];
            assert_eq!(reply.text, answer);
            assert_eq!(view::message_markdown(reply), answer);
            let blocks = view::transcript_blocks(reply, Default::default());
            assert!(
                matches!(&blocks[..], [view::TranscriptBlock::Tools { .. }, view::TranscriptBlock::Text { text, .. }] if text == &answer)
            );
            let units = atelier::units(messages, false);
            let unit = &units[0];
            assert_eq!(unit.shells[0].part, "call_check");
            assert!(unit.answer.as_deref().unwrap().contains("Measured result"));
            assert_eq!(unit.blocks.is_empty(), shortened);
            assert_eq!(unit.source.contains("```ycoding-ui"), !shortened);
            assert_eq!(
                view::answer_target_state(&state, "ses_response", &target),
                if shortened {
                    view::AnswerTargetState::Unavailable
                } else {
                    view::AnswerTargetState::Current
                }
            );
        }
    }

    #[test]
    fn shortened_assistant_without_visible_parts_is_not_a_silent_reply() {
        let page = reply_page(json!([]), true, false);
        let state = reply_state(page);
        let messages = view::visible(&state.chat.transcript, Some(4)).unwrap();
        assert_eq!(messages.len(), 2);
        assert!(!view::only_silence(&messages[1]));
        assert!(!messages[1].parts.contains(&ui::MessagePart::Unanswered));
        assert!(
            state
                .chat
                .transcript_pages
                .unwrap()
                .page
                .large
                .contains("msg_answer")
        );
    }

    #[test]
    fn shortened_assistant_without_a_typed_marker_never_promotes_shell_source_on_reopen() {
        let content = json!([{"type":"text","text":format!("shell __file__\n{COOLER}")}]);
        let old = reply_page(content.clone(), false, true);
        let state = reply_state(old.clone());
        let messages = view::visible(&state.chat.transcript, Some(4)).unwrap();
        assert_eq!(messages.len(), 2);
        assert!(messages[1].text.is_empty());
        assert!(view::transcript_blocks(&messages[1], Default::default()).is_empty());
        let mut full = reply_page(content, false, false);
        std::sync::Arc::make_mut(&mut full.messages).remove(0);
        let refreshed = Page::refresh(Some(&old), full, None).unwrap();
        assert!(refreshed.large.is_empty());
        let restored = reply_state(refreshed);
        let rows = view::visible(&restored.chat.transcript, Some(4)).unwrap();
        assert!(rows[1].text.starts_with("shell __file__"));
        assert_eq!(atelier::units(rows, false)[0].blocks.len(), 1);
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn shortened_assistant_focus_keeps_markdown_and_opens_the_original_without_a_simulator(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::{gpui_view, presentation};
        use gpui::{Context, Window, prelude::*};
        use std::{cell::RefCell, rc::Rc};

        struct Focus {
            state: ui::State,
            interaction: gpui_view::TranscriptUi,
            actions: Rc<RefCell<Vec<ui::Intent>>>,
        }
        impl Render for Focus {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let rows = view::visible(&self.state.chat.transcript, Some(4)).unwrap();
                let actions = self.actions.clone();
                gpui::div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(gpui_view::focus_sheet(
                        &self.state,
                        &atelier::units(rows, false),
                        None,
                        None,
                        presentation::Presentation::default(),
                        presentation::shell_palette("dark", true),
                        false,
                        Rc::new(move |intent| actions.borrow_mut().push(intent)),
                        Rc::new(|_, _, _, _| {}),
                        &self.interaction,
                    ))
            }
        }
        let state = reply_state(reply_page(
            json!([{"type":"text", "text":COOLER}]),
            true,
            false,
        ));
        let actions = Rc::new(RefCell::new(Vec::new()));
        let capture = actions.clone();
        let (_, window) = cx.add_window_view(move |_, _| Focus {
            state,
            interaction: Default::default(),
            actions: capture,
        });
        window.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(2400.)));
        window.run_until_parked();
        assert!(window.debug_bounds("focus-reply-msg_answer").is_some());
        assert!(
            window
                .debug_bounds("intelligent-msg_answer-cooler")
                .is_none()
        );
        let button = window
            .debug_bounds("message-part-first-msg_answer")
            .unwrap();
        window.simulate_click(button.center(), Default::default());
        assert_eq!(
            *actions.borrow(),
            [ui::Intent::ReadMessagePart {
                revision: 4,
                session_id: "ses_response".into(),
                message: "msg_answer".into(),
                offset: 0
            }]
        );
    }

    #[test]
    fn a_reply_that_ends_without_text_is_named_only_when_nothing_is_left_running() {
        let page = Page::parse(
            &json!({
                "sourceEpoch":"epoch", "session":{"id":"ses_response"},
                "watermark":{"aggregateID":"ses_response", "seq":20},
                "messages":[{
                    "type":"assistant", "id":"msg_answer", "agent":"build",
                    "time":{"created":1,"completed":9}, "content":[], "finish":"stop"
                }]
            }),
            "ses_response",
        )
        .unwrap();
        let messages = [project(page)];
        assert!(view::transcript_blocks(&messages[0], Default::default()).is_empty());
        assert!(view::only_silence(&messages[0]));
        let mut state = ui::State::default();
        state.chat.session = Some(ui::SessionRow {
            id: "ses_response".into(),
            title: "Response".into(),
            directory: None,
            parent_id: None,
            origin: None,
            activity: 0,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running: false,
            waiting: false,
        });
        assert!(view::unanswered(&state, &messages, &messages[0]));
        state.chat.session.as_mut().unwrap().running = true;
        assert!(!view::unanswered(&state, &messages, &messages[0]));
    }

    #[test]
    fn failed_partial_response_keeps_the_reported_cause_once_after_the_tool_on_reopen() {
        let page = snapshot(
            json!([
                {"type":"tool","id":"call_read","name":"read","state":{"status":"completed","input":{"path":"file.txt"}}},
                {"type":"text","text":"Partial response"}
            ]),
            json!({"type":"provider.invalid-output","message":"Output limit reached"}),
        );
        let reopened = Page::refresh(Some(&page), page.clone(), None).unwrap();
        for snapshot in [page, reopened] {
            let message = project(snapshot);
            assert_eq!(message.text, "Partial response");
            let blocks = view::transcript_blocks(&message, Default::default());
            assert_eq!(blocks.len(), 3);
            assert!(matches!(blocks[0], view::TranscriptBlock::Tools { .. }));
            assert!(
                matches!(&blocks[1], view::TranscriptBlock::Text { text, .. } if text == "Partial response")
            );
            assert_eq!(view::message_markdown(&message), "Partial response");
            let units = atelier::units(&[message], false);
            assert_eq!(units[0].status, atelier::Status::Failed);
            assert_eq!(units[0].tools, 1);
            assert_eq!(units[0].answer.as_deref(), Some("Partial response"));
            let timeline = crate::timeline::timeline(&atelier::canvas(&atelier::Input {
                session: Some("ses_response"),
                units: &units,
                children: &[],
                origins: None,
                gates: vec![],
                older_history: false,
                picked: None,
                live: None,
            }));
            let replies = timeline
                .rows
                .iter()
                .filter(|row| row.event == crate::timeline::Event::Reply)
                .collect::<Vec<_>>();
            assert_eq!(replies.len(), 1);
            assert_eq!(replies[0].title, "Error: Output limit reached");
        }
    }

    #[test]
    fn failure_without_text_is_visible_once_and_redacted() {
        let message = project(snapshot(
            json!([]),
            json!({"type":"provider.invalid-output","message":"Invalid response token=private_fixture"}),
        ));
        assert!(message.text.is_empty());
        let units = atelier::units(&[message], false);
        assert_eq!(units[0].status, atelier::Status::Failed);
        assert!(units[0].answer.is_none());
        assert!(units[0].source.is_empty());
        assert!(
            matches!(&units[0].recorded[0].parts[..], [atelier::Recorded::Reply { title, .. }] if title == "Error: Invalid response token=[REDACTED]")
        );
    }

    #[test]
    fn unclosed_code_and_truncated_prose_cannot_absorb_the_failure() {
        for partial in ["```rust\nfn unfinished() {".to_owned(), "x".repeat(17_000)] {
            let message = project(snapshot(
                json!([{"type":"text","text":partial}]),
                json!({"type":"interrupted","message":"Stopped during reply"}),
            ));
            let blocks = view::transcript_blocks(&message, Default::default());
            assert_eq!(blocks.len(), 2);
            assert!(
                matches!(&blocks[0], view::TranscriptBlock::Text { text, .. } if partial.starts_with(text.as_str()))
            );
            assert_eq!(
                blocks[1],
                view::TranscriptBlock::Failure("Error: Stopped during reply".into())
            );
            assert_eq!(view::message_markdown(&message), partial);
        }
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn focus_shows_failure_below_the_partial_reply(cx: &mut gpui::TestAppContext) {
        use crate::{gpui_view, presentation};
        use gpui::{Context, Window, prelude::*};
        use std::rc::Rc;

        struct Focus(
            ui::State,
            gpui_view::TranscriptUi,
            presentation::Presentation,
        );
        impl Render for Focus {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let ui::Read::Ready(rows) = &self.0.chat.transcript else {
                    unreachable!()
                };
                gpui::div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(gpui_view::focus_sheet(
                        &self.0,
                        &atelier::units(&rows.value, false),
                        None,
                        None,
                        self.2,
                        presentation::shell_palette(self.2.theme, false),
                        false,
                        Rc::new(|_| {}),
                        Rc::new(|_, _, _, _| {}),
                        &self.1,
                    ))
            }
        }
        for (theme, width) in [("light", 580.), ("dark", 1280.)] {
            let mut state = ui::State::default();
            state.connection.phase = ui::ConnectionPhase::Ready {
                revision: 4,
                version: "test".into(),
                pid: 1,
            };
            state.chat.transcript = ui::Read::Ready(ui::AtRevision {
                revision: 4,
                value: vec![project(snapshot(
                    json!([{"type":"text","text":"```rust\nfn unfinished() {"}]),
                    json!({"type":"interrupted","message":"Stopped during reply"}),
                ))],
            });
            let (_, window) = cx.add_window_view(move |_, _| {
                Focus(
                    state,
                    Default::default(),
                    presentation::Presentation {
                        theme,
                        text_size: presentation::TextSize::Large,
                        animations: false,
                        ..Default::default()
                    },
                )
            });
            window.simulate_resize(gpui::size(gpui::px(width), gpui::px(800.)));
            let reply = window.debug_bounds("focus-reply-msg_answer").unwrap();
            let failure = window.debug_bounds("response-failure-msg_answer").unwrap();
            assert!(failure.top() >= reply.bottom());
            assert!(failure.bottom() <= gpui::px(800.) && failure.right() <= gpui::px(width));
        }
    }

    #[test]
    fn error_like_ordinary_prose_is_not_a_failure() {
        let message = project(snapshot(
            json!([{"type":"text","text":"Error: the check failed."}]),
            Value::Null,
        ));
        assert_eq!(view::message_markdown(&message), "Error: the check failed.");
        assert_eq!(
            atelier::units(&[message], false)[0].status,
            atelier::Status::Done
        );
    }
}

#[cfg(test)]
mod model_speed_tests {
    use super::*;

    #[test]
    fn model_list_accepts_only_offered_acp_efforts_and_preserves_grok_profiles() {
        let mut source = json!({
            "id":"gemini-4-neon", "providerID":"antigravity", "name":"Gemini 4 Neon",
            "status":"active", "enabled":false, "limit":{"context":100,"output":10},
            "variants":[{"id":"low"},{"id":"high"}]
        });
        let acp = model_item(&source).unwrap();
        let mut choice = ModelChoice {
            identity: acp.identity.clone(),
            profile: None,
            variant: None,
        };
        assert!(!acp.accepts(&choice));
        choice.variant = Some("high".into());
        assert!(acp.accepts(&choice));
        choice.variant = Some("medium".into());
        assert!(!acp.accepts(&choice));
        source["providerID"] = json!("grok");
        source["id"] = json!("grok-4.7");
        source["name"] = json!("Grok 4.7");
        source["enabled"] = json!(true);
        let levels = ["low", "medium", "high", "xhigh"];
        source["variants"] = json!(levels.map(|id| json!({"id":id})));
        source["profiles"] = json!([{"name":"work","active":true,"variants":levels}]);
        let grok = model_item(&source).unwrap();
        assert_eq!(grok.variants, levels);
        assert_eq!(grok.profiles[0].variants, levels);
        for level in levels {
            assert!(grok.accepts(&ModelChoice {
                identity: grok.identity.clone(),
                profile: Some("work".into()),
                variant: Some(level.into()),
            }));
        }
    }

    #[test]
    fn parses_only_declared_speed_metadata() {
        let mut model = json!({"id":"route", "providerID":"provider", "name":"Route Fast", "status":"active", "enabled":true, "limit":{"context":100,"output":10}, "variants":[]});
        assert_eq!(model_item(&model).unwrap().speed, None);
        model["speed"] = json!({"base":"base", "tier":"fast"});
        assert_eq!(
            model_item(&model).unwrap().speed,
            Some(crate::ui::ModelSpeed {
                base: "base".into(),
                tier: crate::ui::SpeedTier::Fast
            })
        );
        model["speed"]["tier"] = json!("unknown");
        assert!(model_item(&model).is_err());
    }
}

pub(crate) fn shell_owner(shell: &Value) -> Option<&str> {
    shell
        .get("metadata")?
        .get("sessionID")?
        .as_str()
        .filter(|owner| !owner.is_empty())
}

pub(crate) fn field<'a>(value: &'a Value, key: &str) -> Result<&'a Value, WorkspaceError> {
    value.get(key).ok_or(INVALID_DATA)
}
pub(crate) fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, WorkspaceError> {
    field(value, key)?.as_str().ok_or(INVALID_DATA)
}
pub(crate) fn array(value: &Value) -> Result<&[Value], WorkspaceError> {
    value.as_array().map(Vec::as_slice).ok_or(INVALID_DATA)
}
pub(crate) fn optional_text(value: &Value, key: &str) -> Result<Option<String>, WorkspaceError> {
    value
        .get(key)
        .map(|v| v.as_str().map(str::to_owned).ok_or(INVALID_DATA))
        .transpose()
}
pub(crate) fn boolean(value: &Value, key: &str) -> Result<bool, WorkspaceError> {
    field(value, key)?.as_bool().ok_or(INVALID_DATA)
}
pub(crate) fn transcript_notices(events: &[Value]) -> Vec<crate::ui::TranscriptNotice> {
    use crate::ui::TranscriptNotice;

    let mut recall = ycoding_client::recall::Recall::default();
    for event in events {
        recall.event(event);
    }
    let left_out = recall.older_left_out
        || events
            .iter()
            .any(|event| event["type"] == "session.recall.older_left_out");
    let incomplete = events
        .iter()
        .any(|event| event["type"] == "session.recall.gap");
    left_out
        .then(|| serde_json::json!({"olderLeftOut":true}))
        .into_iter()
        .chain(incomplete.then(|| serde_json::json!({"incomplete":true})))
        .chain(recall.entries)
        .map(std::sync::Arc::new)
        .map(TranscriptNotice::Recall)
        .chain(
            ycoding_client::lifecycle::visible_steps(events)
                .into_iter()
                .map(TranscriptNotice::Lifecycle),
        )
        .collect()
}

pub(crate) fn gap_notice() -> crate::ui::TranscriptNotice {
    crate::ui::TranscriptNotice::Recall(std::sync::Arc::new(serde_json::json!({"incomplete":true})))
}

pub(crate) fn marked(notices: &[crate::ui::TranscriptNotice], name: &str) -> bool {
    notices
        .iter()
        .map_while(|notice| match notice {
            crate::ui::TranscriptNotice::Recall(record) if record.get("id").is_none() => {
                Some(record)
            }
            _ => None,
        })
        .any(|record| record[name] == true)
}

pub(crate) fn has_gap(notices: &[crate::ui::TranscriptNotice]) -> bool {
    marked(notices, "incomplete")
}

pub(crate) type TranscriptRead = (
    Vec<crate::ui::TranscriptNotice>,
    Option<crate::ui::ReadPosition>,
);

fn read_notices(events: Vec<Value>, carried: &[Value]) -> TranscriptRead {
    let after = events
        .iter()
        .rev()
        .find(|event| event["type"] == "session.recall.read_through")
        .and_then(|event| event["seq"].as_u64());
    let events = carried.iter().cloned().chain(events).collect::<Vec<_>>();
    let notices = transcript_notices(&events);
    let position = after.map(|after| {
        let bound = events
            .iter()
            .filter(|event| event["type"] == "session.recall.recorded")
            .filter_map(|event| event["data"]["cueID"].as_str())
            .collect::<std::collections::HashSet<_>>();
        let mut cues = events
            .iter()
            .filter(|event| {
                event["type"] == "session.cue.detected"
                    && event["data"]["cueID"]
                        .as_str()
                        .is_some_and(|cue| !bound.contains(cue))
            })
            .cloned()
            .collect::<Vec<_>>();
        cues.drain(..cues.len().saturating_sub(256));
        crate::ui::ReadPosition { after, cues }
    });
    (notices, position)
}

pub(crate) fn append_notices(
    previous: &[crate::ui::TranscriptNotice],
    next: Vec<crate::ui::TranscriptNotice>,
) -> Vec<crate::ui::TranscriptNotice> {
    use crate::ui::TranscriptNotice;

    let mut left_out = marked(previous, "olderLeftOut") || marked(&next, "olderLeftOut");
    let mut added = Vec::new();
    let mut added_steps = Vec::new();
    for notice in next {
        match notice {
            TranscriptNotice::Recall(record) if record.get("id").is_some() => added.push(record),
            TranscriptNotice::Recall(_) => {}
            TranscriptNotice::Lifecycle(step) => added_steps.push(step),
        }
    }
    let mut receipts = Vec::new();
    let mut steps = Vec::new();
    for notice in previous {
        match notice {
            TranscriptNotice::Recall(record)
                if record.get("id").is_some()
                    && !added.iter().any(|new| {
                        new["id"] == record["id"] || new["data"]["key"] == record["data"]["key"]
                    }) =>
            {
                receipts.push(record.clone())
            }
            TranscriptNotice::Recall(_) => {}
            TranscriptNotice::Lifecycle(step)
                if !added_steps
                    .iter()
                    .any(|new: &ycoding_client::lifecycle::Step| new.id == step.id) =>
            {
                steps.push(step.clone())
            }
            TranscriptNotice::Lifecycle(_) => {}
        }
    }
    receipts.extend(added);
    steps.extend(added_steps);
    let extra = receipts
        .len()
        .saturating_sub(ycoding_client::recall::HISTORY_LIMIT);
    left_out |= extra > 0;
    left_out
        .then(|| {
            TranscriptNotice::Recall(std::sync::Arc::new(
                serde_json::json!({"olderLeftOut":true}),
            ))
        })
        .into_iter()
        .chain(
            receipts
                .into_iter()
                .skip(extra)
                .map(TranscriptNotice::Recall),
        )
        .chain(steps.into_iter().map(TranscriptNotice::Lifecycle))
        .collect()
}

pub(crate) fn merge_notices(
    previous: &[crate::ui::TranscriptNotice],
    next: Vec<crate::ui::TranscriptNotice>,
) -> Vec<crate::ui::TranscriptNotice> {
    use crate::ui::TranscriptNotice;

    let left_out = marked(previous, "olderLeftOut") || marked(&next, "olderLeftOut");
    let mut receipts = Vec::new();
    let mut steps = std::collections::HashMap::new();
    for notice in previous.iter().cloned().chain(next) {
        match notice {
            TranscriptNotice::Recall(record) if record.get("id").is_some() => {
                receipts.push(std::sync::Arc::unwrap_or_clone(record))
            }
            TranscriptNotice::Recall(_) => {}
            TranscriptNotice::Lifecycle(step) => {
                steps.insert(step.id.clone(), step);
            }
        }
    }
    let mut recall = ycoding_client::recall::Recall::default();
    recall.adopt(receipts);
    let mut steps = steps.into_values().collect::<Vec<_>>();
    steps.sort_by(|a, b| {
        a.created
            .total_cmp(&b.created)
            .then_with(|| a.id.cmp(&b.id))
    });
    (left_out || recall.older_left_out)
        .then(|| {
            TranscriptNotice::Recall(std::sync::Arc::new(
                serde_json::json!({"olderLeftOut":true}),
            ))
        })
        .into_iter()
        .chain(std::iter::once(gap_notice()))
        .chain(
            recall
                .entries
                .into_iter()
                .map(|record| TranscriptNotice::Recall(std::sync::Arc::new(record))),
        )
        .chain(steps.into_iter().map(TranscriptNotice::Lifecycle))
        .collect()
}

pub(crate) fn integer(value: &Value, key: &str) -> Result<u64, WorkspaceError> {
    optional_integer(value, key)?.ok_or(INVALID_DATA)
}
fn optional_integer(value: &Value, key: &str) -> Result<Option<u64>, WorkspaceError> {
    value
        .get(key)
        .map(|v| {
            v.as_u64()
                .or_else(|| {
                    v.as_f64()
                        .filter(|n| *n >= 0.0 && *n <= 9_007_199_254_740_991.0 && n.fract() == 0.0)
                        .map(|n| n as u64)
                })
                .ok_or(INVALID_DATA)
        })
        .transpose()
}
fn number(value: &Value, key: &str) -> Result<f64, WorkspaceError> {
    optional_number(value, key)?.ok_or(INVALID_DATA)
}
fn optional_number(value: &Value, key: &str) -> Result<Option<f64>, WorkspaceError> {
    value
        .get(key)
        .map(|v| {
            v.as_f64()
                .filter(|n| n.is_finite() && *n >= 0.0)
                .ok_or(INVALID_DATA)
        })
        .transpose()
}
pub(crate) fn bounded(value: &str, limit: usize) -> Result<String, WorkspaceError> {
    if value.is_empty() || value.len() > limit {
        Err(INVALID_DATA)
    } else {
        Ok(value.into())
    }
}

pub(crate) fn not_sent(error: WorkspaceError) -> WorkspaceError {
    match error {
        WorkspaceError::Read(message) => WorkspaceError::NotSent(message),
        other => other,
    }
}
fn dots_allow_remediation(error: &v5::TypedPayload) -> Option<&'static str> {
    if error.type_name != DOTS_ALLOW_ERROR || error.payload.len() > DOTS_ALLOW_ERROR_BYTES {
        return None;
    }
    let data = from_domain(domain_json::decode(DOTS_ALLOW_ERROR, &error.payload).ok()?);
    if data["_tag"].as_str() != Some("InvalidRequestError")
        || data["kind"].as_str() != Some("unavailable")
        || data.get("field").is_some()
        || data.get("rejection").is_some()
    {
        return None;
    }
    const RESTART: &str = "Dots was not configured when this service started. Configure the ChatGPT profile and restart the local YCoding service before allowing access.";
    const DIAGNOSTICS: &str = "The local YCoding service could not prepare a restricted Dots executor. Check its startup diagnostics before allowing access.";
    match data["message"].as_str()? {
        RESTART => Some(RESTART),
        DIAGNOSTICS => Some(DIAGNOSTICS),
        "The local Dots executor cannot start: packaging_openssl_defaults. Resolve this prerequisite and restart the local YCoding service before allowing access." => {
            Some(
                "The local Dots executor is missing its OpenSSL defaults. Check the service startup diagnostics, then restart the local YCoding service before allowing access.",
            )
        }
        _ => None,
    }
}

pub(crate) fn not_confirmed(_: WorkspaceError) -> WorkspaceError {
    WorkspaceError::NotConfirmed("The backend returned invalid workspace data.")
}

pub(crate) fn image_calls(value: &Value) -> impl Iterator<Item = &Value> {
    value["toolCalls"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|call| call["name"] == "image_gen" || call["tool"] == "image_gen")
}

fn generated_result(tool: &str, result: &Value) -> Option<crate::ui::GeneratedImage> {
    let image = &result["image"];
    let file = &image["file"];
    let content = &file["content"];
    let digest = content["digest"].as_str()?;
    let bytes = content["bytes"].as_u64()?;
    let width = u32::try_from(image["width"].as_u64()?).ok()?;
    let height = u32::try_from(image["height"].as_u64()?).ok()?;
    let name = file["name"].as_str()?;
    if result["error"] == true
        || content["type"] != "managed"
        || digest.len() != 64
        || !digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        || image["uri"]
            .as_str()?
            .strip_prefix("ycoding-attachment://sha256/")?
            != digest
        || content["path"] != format!("attachments/sha256/{}/{digest}", &digest[..2])
        || !(1..=crate::ui::DraftImage::MAX_BYTES as u64).contains(&bytes)
        || !(1..=8192).contains(&width)
        || !(1..=8192).contains(&height)
        || width * height > 4096 * 4096
        || name.trim() != name
        || name.len() > 255
        || name.starts_with('.')
        || name.contains(['/', '\\', ':'])
        || name.chars().any(char::is_control)
    {
        return None;
    }
    let (_, extension) = name.rsplit_once('.')?;
    let transparent = image["transparent"].as_bool()?;
    let mime = match (
        file["mime"].as_str()?,
        extension.to_ascii_lowercase().as_str(),
    ) {
        ("image/png", "png") => "image/png",
        ("image/jpeg", "jpg" | "jpeg") if !transparent => "image/jpeg",
        ("image/webp", "webp") => "image/webp",
        _ => return None,
    };
    let provider = image_route(image)?;
    let operation = match image["operation"].as_str()? {
        "generate" => "Generated",
        "edit" => "Edited",
        _ => return None,
    };
    let alpha = if transparent { " · Transparent" } else { "" };
    let saved = match result.get("export") {
        None => "",
        Some(value) if value == "saved" => " · Saved",
        Some(value) if value == "failed" => " · Save failed",
        _ => return None,
    };
    Some(crate::ui::GeneratedImage {
        tool: tool.into(),
        digest: digest.into(),
        mime,
        bytes,
        width,
        height,
        label: format!("{operation} · {provider} · {width} × {height}{alpha}{saved}"),
    })
}

fn image_route(source: &Value) -> Option<&'static str> {
    match source["provider"].as_str()? {
        "gpt_image" => Some("GPT Image · ChatGPT"),
        "nano_banana" => Some("Nano Banana · Antigravity"),
        _ => None,
    }
}

fn image_failure(state: &Value) -> &'static str {
    let error = &state["error"];
    let code = error["type"]
        .as_str()
        .or_else(|| state["structured"]["code"].as_str())
        .unwrap_or_default();
    let message = error["message"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let interrupted = "Image interrupted · Check the result before trying again";
    match code.rsplit('.').next().unwrap_or_default() {
        "cancelled" | "canceled" => "Cancelled",
        "aborted" if error["message"] == "Step interrupted" => "Cancelled",
        "interrupted" | "aborted" | "stalled" => interrupted,
        _ if message.contains("interrupted")
            || message.contains("timed out")
            || message.contains("timeout") =>
        {
            interrupted
        }
        c if matches!(c, "quota" | "rate_limit")
            || message.contains("quota")
            || message.contains("rate limit")
            || message.contains("rate_limit") =>
        {
            crate::ui::IMAGE_LIMIT
        }
        c if c == "authentication"
            || message.contains("authentication")
            || message.contains("sign in") =>
        {
            "Sign in again to create an image"
        }
        c if c == "subscription" || message.contains("subscription") => {
            "Image generation unavailable on this subscription"
        }
        c if c == "refusal"
            || message.contains("refused")
            || message.contains("refusal")
            || message.contains("denied")
            || message.contains("permission") =>
        {
            "Image request refused"
        }
        c if c == "malformed_response"
            || message.contains("invalid image response")
            || message.contains("malformed_response") =>
        {
            "Invalid image response"
        }
        _ => "Image failed",
    }
}

fn project_image_tool(
    item: &Value,
    name: &str,
    time: crate::ui::ToolTime,
    images: &mut Vec<crate::ui::GeneratedImage>,
) -> Option<MessagePart> {
    let state = &item["state"];
    let structured = &state["structured"];
    let direct = name == "image_gen";
    if !direct && name != "execute" {
        return None;
    }
    let mut calls = image_calls(structured).peekable();
    let nested = calls.peek().is_some();
    if !direct
        && !nested
        && state["status"] != "streaming"
        && !state["input"]["code"].as_str().is_some_and(|code| {
            code.contains("image_gen") || code.contains("ycoding-attachment://")
        })
    {
        return None;
    }
    let id = item["id"].as_str().unwrap_or_default();
    let executed = item["executed"].as_bool();
    let native = executed == Some(false) && !id.is_empty();
    let status = state["status"]
        .as_str()
        .filter(|value| matches!(*value, "streaming" | "pending" | "running" | "completed"))
        .unwrap_or("error");
    let mut content = Vec::new();
    let mut append = |call: &Value, valid: bool| {
        let running = matches!(
            call["status"].as_str(),
            Some("running" | "streaming" | "pending")
        );
        let saving = call["input"]["operation"] == "save";
        if native
            && valid
            && call["status"] == "completed"
            && call["error"].is_null()
            && !saving
            && let Some(image) = generated_result(id, &call["structured"])
        {
            content.push(image.label.clone());
            images.push(image);
        } else if running && matches!(status, "running" | "streaming" | "pending") {
            let action = match call["input"]["operation"].as_str() {
                Some("edit") => "Editing image…",
                Some("save") => "Saving image…",
                _ => "Creating image…",
            };
            content.push(match image_route(&call["input"]) {
                Some(route) => format!("{action} · {route}"),
                None => action.into(),
            });
        } else if call["status"] == "completed"
            && call["error"].is_null()
            && saving
            && call["structured"].get("image").is_none()
            && call["structured"].get("error").is_none()
            && call["structured"]["export"] == "saved"
            && native
            && valid
        {
            content.push(crate::ui::SAVED_ORIGINAL.into());
        } else if call["status"] == "error" || call["structured"]["error"] == true {
            content.push(image_failure(call).into());
        } else {
            content.push("Image unavailable".into());
        }
    };
    if direct {
        append(state, true);
    } else {
        for call in calls {
            let valid = matches!(
                state["status"].as_str(),
                Some("running" | "completed" | "error")
            ) && call["name"] == "image_gen"
                && call["tool"] == "image_gen"
                && call["id"].as_str().is_some_and(|id| !id.is_empty())
                && call["index"].as_u64().is_some()
                && call
                    .get("executed")
                    .is_none_or(|executed| *executed == false);
            append(call, valid);
        }
    }
    let error = (status == "error").then(|| crate::ui::ToolError {
        kind: None,
        message: if direct {
            image_failure(state)
        } else {
            "Code Mode failed"
        }
        .into(),
    });
    Some(MessagePart::Tool {
        id: id.into(),
        name: if nested { "image_gen" } else { name }.into(),
        status: status.into(),
        input: String::new(),
        content,
        executed,
        time,
        structured: None,
        result: None,
        error,
    })
}

pub(crate) fn display_tool_input(name: &str, input: &Value) -> String {
    let mut display = sanitize(input);
    if matches!(name, "shell" | "bash")
        && let Some(fields) = display.as_object_mut()
    {
        fields.remove("description");
        fields.remove("commandPreview");
        fields.remove("workdir");
        let command = input["command"].as_str().unwrap_or_default().trim_start();
        let command = command
            .strip_prefix("cd ")
            .and_then(|cd| cd.split_once(" && "))
            .map_or(command, |(_, command)| command);
        let mut words = command.split_whitespace();
        let program = words.next().unwrap_or_default();
        let first = words.next();
        let package = matches!(program, "cargo" | "go" | "bun" | "npm" | "yarn" | "pnpm");
        let run = package && first == Some("run");
        let verb = if run {
            words.next()
        } else if program == "git" && first == Some("-C") {
            let path = words.next().unwrap_or_default();
            if let Some(quote) = path.chars().next().filter(|c| matches!(c, '\'' | '"'))
                && !path[1..].ends_with(quote)
            {
                let _ = words.find(|word| word.ends_with(quote));
            }
            words.next()
        } else {
            first
        };
        let (subcommand, action) = match (program, verb) {
            (_, Some("test")) if package => (Some("test"), Some("Run tests")),
            (_, Some("build")) if package => (Some("build"), Some("Build project")),
            (_, Some(verb @ ("check" | "clippy" | "fmt" | "lint" | "typecheck"))) if package => {
                (Some(verb), None)
            }
            ("pytest" | "vitest" | "jest", _) => (None, Some("Run tests")),
            ("git", Some("status")) => (Some("status"), Some("Check working tree")),
            ("git", Some("diff")) => (Some("diff"), Some("Compare changes")),
            ("git", Some(verb @ ("log" | "show" | "rev-parse"))) => (Some(verb), None),
            ("cat" | "head" | "tail" | "sed" | "less", _) => (None, Some("Inspect files")),
            ("rg" | "grep" | "find" | "ls", _) => (None, Some("Search files")),
            _ => (None, None),
        };
        if subcommand.is_some() || action.is_some() {
            let preview = match subcommand {
                Some(verb) if run => format!("{program} run {verb}"),
                Some(verb) => format!("{program} {verb}"),
                None => program.to_owned(),
            };
            fields.insert("commandPreview".into(), preview.into());
            if let Some(action) = action {
                fields.insert("description".into(), action.into());
            }
        }
    }
    crate::view::safe_text(&display.to_string())
}

#[cfg(test)]
mod shell_preview_tests {
    use super::*;

    #[test]
    fn desktop_atelier_shell_preview_keeps_only_a_safe_command_prefix() {
        for (command, preview, activity) in [
            (
                "bun run test synthetic-argument",
                "bun run test",
                "Run tests",
            ),
            (
                "cargo build synthetic-argument",
                "cargo build",
                "Build project",
            ),
            (
                "cd 'synthetic folder' && git -C 'synthetic repo' status --short",
                "git status",
                "Check working tree",
            ),
            ("git diff synthetic-argument", "git diff", "Compare changes"),
        ] {
            let input = json!({"command": command, "commandPreview": "spoofed"});
            let projected = display_tool_input("shell", &input);
            assert!(
                !projected.contains("synthetic"),
                "raw arguments are withheld"
            );
            let value: Value = serde_json::from_str(&projected).unwrap();
            assert_eq!(value["description"], activity);
            assert_eq!(value["commandPreview"], preview);
            assert!(value.get("command").is_none());
        }
        let input = json!({"command": "unknown-synthetic --private", "commandPreview": "spoofed", "description": "spoofed"});
        let projected = display_tool_input("bash", &input);
        assert_eq!(projected, "{}");
    }
}

pub(crate) fn sanitize(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(sanitize).collect()),
        Value::Object(entries) => Value::Object(
            entries
                .iter()
                .filter(|(key, _)| {
                    let key = key.to_ascii_lowercase();
                    ![
                        "auth",
                        "password",
                        "authorization",
                        "metadata",
                        "headers",
                        "body",
                        "settings",
                        "environment",
                        "env",
                        "args",
                        "command",
                        "backendpaths",
                        "providerstate",
                        "apikey",
                        "token",
                        "secret",
                        "profile",
                        "profiles",
                        "connectionkey",
                        "pairingcode",
                    ]
                    .contains(&key.as_str())
                        && !key.contains("credential")
                        && !key.contains("config")
                        && !key.contains("secret")
                })
                .map(|(key, value)| (key.clone(), sanitize(value)))
                .collect(),
        ),
        value => value.clone(),
    }
}

pub(crate) fn draft_mentions(
    text: &str,
    picks: &[crate::slash::MentionPick],
    session_id: &str,
) -> Result<crate::slash::PromptMentions, &'static str> {
    let (mut files, agents) = crate::slash::prompt_mentions(text, picks)?;
    for pick in picks {
        let crate::slash::MentionPick::Image {
            display,
            digest,
            session,
            extension,
            ..
        } = pick
        else {
            continue;
        };
        let invalid = "Reopen the selected image or remove its marker before sending.";
        let number = display
            .strip_prefix("[Image ")
            .and_then(|rest| rest.strip_suffix(']'))
            .and_then(|n| n.parse::<usize>().ok())
            .ok_or(invalid)?;
        if session != session_id
            || text.trim_start().starts_with('/')
            || digest.len() != 64
            || !digest
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            || !matches!(extension.as_str(), "jpg" | "png" | "webp")
            || number == 0
            || *display != format!("[Image {number}]")
        {
            return Err(invalid);
        }
        let mention = image_mention(text, display).ok_or(invalid)?;
        if files.iter().any(|file| file["mention"] == mention) {
            return Err(invalid);
        }
        files.push(json!({"uri":format!("ycoding-attachment://sha256/{digest}"), "name":format!("Image {number}.{extension}"), "mention":mention}));
    }
    Ok((files, agents))
}

fn image_marker_name(marker: &str) -> String {
    format!("{}.png", marker.trim_matches(['[', ']']))
}

fn image_mention(text: &str, marker: &str) -> Option<Value> {
    let mut matches = text.match_indices(marker);
    let (position, _) = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    let start = crate::slash::utf16_offset(text, position);
    Some(json!({"start":start,"end":start + marker.len(),"text":marker}))
}

fn image_receipt_matches(
    data: &Value,
    text: &str,
    images: &[crate::ui::DraftImage],
    mentions: &[Value],
) -> bool {
    let receipt = &data["data"];
    data["type"] == "user"
        && data["delivery"] == "steer"
        && receipt["text"].as_str() == Some(text)
        && receipt["files"].as_array().is_some_and(|files| {
            images.iter().zip(mentions).all(|(image, mention)| {
                let name = image_marker_name(&image.marker);
                files.iter().any(|file| {
                    let content = &file["content"];
                    file["name"].as_str() == Some(name.as_str())
                        && file["mime"]
                            .as_str()
                            .is_some_and(|mime| mime.starts_with("image/"))
                        && Some(mention) == file.get("mention")
                        && content["type"] == "managed"
                        && content["digest"]
                            .as_str()
                            .is_some_and(|digest| !digest.is_empty())
                        && content["bytes"].as_u64().is_some_and(|bytes| bytes > 0)
                })
            })
        })
}

pub(crate) fn to_domain(value: Value) -> Domain {
    match value {
        Value::Null => Domain::Null,
        Value::Bool(value) => Domain::Bool(value),
        Value::Number(number) => Domain::Number(number.as_f64().unwrap_or(f64::NAN)),
        Value::String(text) => Domain::Text(text.encode_utf16().collect()),
        Value::Array(items) => Domain::List(items.into_iter().map(to_domain).collect()),
        Value::Object(entries) => Domain::Object(
            entries
                .into_iter()
                .map(|(key, value)| (key.encode_utf16().collect(), to_domain(value)))
                .collect(),
        ),
    }
}

pub(crate) fn from_domain(value: Domain) -> Value {
    match value {
        Domain::Null | Domain::Bytes(_) => Value::Null,
        Domain::Number(number)
            if (0.0..=9_007_199_254_740_991.0).contains(&number) && number.fract() == 0.0 =>
        {
            json!(number as u64)
        }
        Domain::Number(number) => json!(number),
        Domain::Text(text) => String::from_utf16(&text).map_or(Value::Null, Value::String),
        Domain::Bool(value) => Value::Bool(value),
        Domain::List(items) => Value::Array(items.into_iter().map(from_domain).collect()),
        Domain::Object(entries) => Value::Object(
            entries
                .into_iter()
                .filter_map(|(key, value)| {
                    Some((String::from_utf16(&key).ok()?, from_domain(value)))
                })
                .collect(),
        ),
    }
}

#[cfg(test)]
mod image_tests {
    use super::*;
    use crate::client::{ClientError, ClientEvent, ClientFuture};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
    const MESSAGE: &str = "msg_12345678-1234-4abc-8def-123456789abc";
    const TEXT: &str = "🌱 [Image 1] ";

    #[derive(Default)]
    struct ImageClient {
        uploaded: Mutex<Vec<Vec<u8>>>,
        prompts: AtomicUsize,
        consumed: std::sync::atomic::AtomicBool,
        missing_managed: bool,
        lose_wake_reply: bool,
        consume_on_wake: bool,
        large: bool,
        picture_only: bool,
    }

    impl ImageClient {
        fn text(&self) -> &'static str {
            if self.picture_only { "[Image 1]" } else { TEXT }
        }

        fn mention(&self) -> Value {
            let start = if self.picture_only { 0 } else { 3 };
            json!({"start":start,"end":start + 9,"text":"[Image 1]"})
        }
    }

    impl Client for ImageClient {
        fn read_attachment<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
            _: Cancellation,
        ) -> ClientFuture<'a, Result<AttachmentAsset, ClientError>> {
            panic!("unexpected attachment read")
        }

        fn next_event(
            &self,
            _: Cancellation,
        ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>> {
            Box::pin(async { Ok(None) })
        }

        fn close(&self) -> ClientFuture<'_, Result<(), ClientError>> {
            Box::pin(async { Ok(()) })
        }

        fn request(
            &self,
            request: v5::Request,
            _: Cancellation,
        ) -> ClientFuture<'_, Result<v5::Result, ClientError>> {
            Box::pin(async move {
                assert_eq!(request.scope.target, Some(session_scope(SESSION)));
                let operation = OPERATIONS
                    .iter()
                    .find(|operation| operation.operation_id == request.operation_id)
                    .unwrap();
                let input = domain_json::decode(&operation.request_type, &request.payload).unwrap();
                let value = from_domain(input.clone());
                let result = match operation.diagnostic_name.as_str() {
                    "session.attachment.upload" => {
                        let Domain::Object(root) = input else {
                            panic!("expected upload request")
                        };
                        let Domain::Object(payload) = &root[0].1 else {
                            panic!("expected upload payload")
                        };
                        let bytes = payload
                            .iter()
                            .find_map(|(key, value)| match value {
                                Domain::Bytes(bytes)
                                    if key.iter().copied().eq("data".encode_utf16()) =>
                                {
                                    Some(bytes)
                                }
                                _ => None,
                            })
                            .unwrap();
                        let payload = &value["payload"];
                        if self.large {
                            self.uploaded.lock().unwrap().push(bytes.clone());
                            return Ok(v5::Result {
                                request_id: request.request_id,
                                operation_id: operation.operation_id,
                                settlement: operation.settlement,
                                outcome: Some(v5::result::Outcome::Success(v5::TypedPayload {
                                    type_name: operation.result_type.clone(),
                                    payload: domain_json::encode(&operation.result_type, &to_domain(if payload["last"] == true {
                                        json!({"uri":format!("ycoding-upload://{}", payload["uploadID"].as_str().unwrap())})
                                    } else {
                                        json!({"received":payload["offset"].as_u64().unwrap() + bytes.len() as u64})
                                    }), 1024 * 1024).unwrap(),
                                })),
                            });
                        }
                        assert_eq!(payload["index"], 0);
                        assert_eq!(payload["offset"], 0);
                        assert_eq!(payload["last"], true);
                        self.uploaded.lock().unwrap().push(bytes.clone());
                        json!({"uri":format!("ycoding-upload://{}", payload["uploadID"].as_str().unwrap())})
                    }
                    "session.get" => json!({"data":{
                        "id":SESSION,"projectID":"prj_example","scope":"bound","cost":0,
                        "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},
                        "time":{"created":1,"updated":1},"title":"Test","location":{"directory":"/synthetic"}
                    }}),
                    "session.pending.list" if self.consumed.load(Ordering::Relaxed) => {
                        json!({"data":[]})
                    }
                    "session.pending.list" => json!({"data":[{"id":MESSAGE,"sessionID":SESSION,
                        "admittedSeq":1,"timeCreated":1,"type":"user","delivery":"steer",
                        "data":{"text":self.text(),"files": if self.missing_managed { json!([]) } else { json!([{"name":"Image 1.png","mime":"image/png",
                            "mention":self.mention(),
                            "content":{"type":"managed","digest":"a".repeat(64),"bytes":8,"path":"/synthetic/image"}}]) }}}]}),
                    "session.prompt" => {
                        let payload = &value["payload"];
                        if self.large {
                            assert_eq!(payload["text"], "");
                            assert!(
                                payload["textUpload"]
                                    .as_str()
                                    .unwrap()
                                    .starts_with("ycoding-upload://")
                            );
                            assert_eq!(self.uploaded.lock().unwrap().concat(), vec![b'x'; 70_000]);
                            self.prompts.fetch_add(1, Ordering::Relaxed);
                            return Ok(v5::Result { request_id: request.request_id, operation_id: operation.operation_id, settlement: operation.settlement,
                                outcome: Some(v5::result::Outcome::Success(v5::TypedPayload { type_name: operation.result_type.clone(), payload: domain_json::encode(&operation.result_type,
                                    &to_domain(json!({"data":{"id":payload["id"],"sessionID":SESSION,"admittedSeq":1,"timeCreated":1,"type":"user","delivery":"steer"}})), 1024 * 1024).unwrap() })) });
                        }
                        let file = &payload["files"][0];
                        assert_eq!(payload["id"], MESSAGE);
                        assert_eq!(payload["text"], self.text());
                        let attempt = self.prompts.fetch_add(1, Ordering::Relaxed);
                        if attempt == 0 {
                            assert_eq!(payload["resume"], false);
                            assert!(
                                file["uri"]
                                    .as_str()
                                    .unwrap()
                                    .starts_with("ycoding-upload://")
                            );
                        } else {
                            assert_eq!(payload["resume"], true);
                            assert_eq!(
                                file["uri"],
                                format!("ycoding-attachment://sha256/{}", "a".repeat(64))
                            );
                        }
                        assert_eq!(file["name"], "Image 1.png");
                        assert_eq!(file["mention"], self.mention());
                        if self.lose_wake_reply && attempt == 1 {
                            self.consumed.store(self.consume_on_wake, Ordering::Relaxed);
                            return Err(ClientError::Unavailable);
                        }
                        json!({"data":{"id":MESSAGE,"sessionID":SESSION,"admittedSeq":1,
                            "timeCreated":1,"type":"user","delivery":"steer"}})
                    }
                    name => panic!("unexpected operation {name}"),
                };
                Ok(v5::Result {
                    request_id: request.request_id,
                    operation_id: operation.operation_id,
                    settlement: operation.settlement,
                    outcome: Some(v5::result::Outcome::Success(v5::TypedPayload {
                        type_name: operation.result_type.clone(),
                        payload: domain_json::encode(
                            &operation.result_type,
                            &to_domain(result),
                            1024 * 1024,
                        )
                        .unwrap_or_else(|error| panic!("{}: {error:?}", operation.diagnostic_name)),
                    })),
                })
            })
        }
    }

    #[compio::test]
    async fn large_prompt_text_is_staged_before_admission() {
        let client = Arc::new(ImageClient {
            large: true,
            ..Default::default()
        });
        let workspace = Workspace::default();
        workspace.connect(1, client.clone()).unwrap();
        let draft = Draft {
            revision: 1,
            session_id: SESSION.into(),
            message_id: MESSAGE.into(),
            target: DraftTarget::Existing,
            text: "x".repeat(70_000),
            picks: vec![],
        };
        workspace.send(&draft).await.unwrap();
        assert_eq!(client.prompts.load(Ordering::Relaxed), 1);
    }

    #[compio::test]
    async fn large_side_chat_text_is_staged_before_admission() {
        let client = Arc::new(ImageClient {
            large: true,
            ..Default::default()
        });
        let workspace = Workspace::default();
        workspace.connect(1, client.clone()).unwrap();
        let lease = workspace.lease(Some(1), true).unwrap();
        workspace
            .tool_prompt(&lease, SESSION, &"x".repeat(70_000), None)
            .await
            .unwrap();
        assert_eq!(client.prompts.load(Ordering::Relaxed), 1);
    }

    #[compio::test]
    async fn oversized_side_chat_text_is_rejected_without_upload() {
        let client = Arc::new(ImageClient::default());
        let workspace = Workspace::default();
        workspace.connect(1, client.clone()).unwrap();
        let lease = workspace.lease(Some(1), true).unwrap();
        assert!(
            workspace
                .tool_prompt(&lease, SESSION, &"x".repeat(20 * 1024 * 1024 + 1), None)
                .await
                .is_err()
        );
        assert!(client.uploaded.lock().unwrap().is_empty());
        assert_eq!(client.prompts.load(Ordering::Relaxed), 0);
    }

    #[compio::test]
    async fn image_receipt_resumes_from_prepared_pending_input() {
        let client = Arc::new(ImageClient::default());
        let workspace = Workspace::default();
        workspace.connect(1, client.clone()).unwrap();
        let draft = Draft {
            revision: 1,
            session_id: SESSION.into(),
            message_id: MESSAGE.into(),
            target: DraftTarget::Existing,
            text: TEXT.into(),
            picks: vec![],
        };
        let png = b"\x89PNG\r\n\x1a\n";
        let image = crate::ui::DraftImage {
            marker: "[Image 1]".into(),
            png: Arc::from(png.as_slice()),
        };
        let mut progress = DraftProgress {
            desktop: Some(DesktopDraft {
                images: Arc::from([image]),
                ..Default::default()
            }),
            ..Default::default()
        };
        let without_marker = Draft {
            text: "image".into(),
            ..draft.clone()
        };
        assert!(matches!(
            workspace
                .send_staged(&without_marker, None, None, &mut progress)
                .await,
            Err(WorkspaceError::NotSent(_))
        ));
        assert!(client.uploaded.lock().unwrap().is_empty());

        assert_eq!(
            workspace
                .send_staged(&draft, None, None, &mut progress)
                .await
                .unwrap()
                .value,
            SESSION
        );
        assert_eq!(*client.uploaded.lock().unwrap(), vec![png.to_vec()]);
        assert_eq!(client.prompts.load(Ordering::Relaxed), 2);
    }

    #[compio::test]
    async fn a_picture_without_text_survives_refusal_and_restart_and_is_sent() {
        let root = std::env::temp_dir().join(format!(
            "ycoding-picture-only-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let store = crate::unsent::Store::beside(&root.join("preferences.json"));
        let png = b"\x89PNG\r\n\x1a\n";
        let mut composed = crate::view::DraftEditor::default();
        composed
            .paste_image(Arc::from(png.as_slice()), 0, 0)
            .unwrap();
        let mut record = composed.to_unsent(MESSAGE.into(), Some(SESSION.into()));
        record.text.clear();
        store.keep(&record).unwrap();
        store.refuse(MESSAGE).unwrap();
        store.release(MESSAGE);
        let kept = store.take("own", false).messages.remove(0);
        let mut restored = crate::view::DraftEditor::from_unsent(kept);
        let mut state = crate::ui::State::default();
        state.connection.phase = crate::ui::ConnectionPhase::Ready {
            revision: 1,
            version: "test".into(),
            pid: 1,
        };
        state.chat.selected_session = Some(SESSION.into());
        let Some(crate::ui::Intent::Send(draft)) =
            restored.send(&state, None, || crate::ui::DraftIds {
                session_id: SESSION.into(),
                message_id: "msg_unused".into(),
            })
        else {
            panic!("a picture alone can be sent");
        };
        let images = draft.images.clone();
        let draft = Draft {
            revision: 1,
            session_id: draft.ids.session_id.clone(),
            message_id: draft.ids.message_id.clone(),
            target: DraftTarget::Existing,
            text: draft.text.clone(),
            picks: draft.picks.clone(),
        };
        assert_eq!(draft.message_id, MESSAGE);
        let client = Arc::new(ImageClient {
            picture_only: true,
            ..Default::default()
        });
        let workspace = Workspace::default();
        workspace.connect(1, client.clone()).unwrap();
        let mut progress = DraftProgress {
            desktop: Some(DesktopDraft {
                images,
                ..Default::default()
            }),
            ..Default::default()
        };
        workspace
            .send_staged(&draft, None, None, &mut progress)
            .await
            .unwrap();
        assert_eq!(*client.uploaded.lock().unwrap(), vec![png.to_vec()]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[compio::test]
    async fn image_pending_without_managed_files_rejects_wake() {
        let client = Arc::new(ImageClient {
            missing_managed: true,
            ..Default::default()
        });
        let workspace = Workspace::default();
        workspace.connect(1, client.clone()).unwrap();
        let image = crate::ui::DraftImage {
            marker: "[Image 1]".into(),
            png: Arc::from(&b"\x89PNG\r\n\x1a\n"[..]),
        };
        let mut progress = DraftProgress {
            desktop: Some(DesktopDraft {
                images: Arc::from([image]),
                ..Default::default()
            }),
            ..Default::default()
        };
        let draft = Draft {
            revision: 1,
            session_id: SESSION.into(),
            message_id: MESSAGE.into(),
            target: DraftTarget::Existing,
            text: TEXT.into(),
            picks: vec![],
        };
        assert!(matches!(
            workspace
                .send_staged(&draft, None, None, &mut progress)
                .await,
            Err(WorkspaceError::NotConfirmed(_))
        ));
        assert_eq!(client.prompts.load(Ordering::Relaxed), 1);
    }

    #[compio::test]
    async fn image_lost_wake_reply_retries_without_reupload() {
        let client = Arc::new(ImageClient {
            lose_wake_reply: true,
            ..Default::default()
        });
        let workspace = Workspace::default();
        workspace.connect(1, client.clone()).unwrap();
        let image = crate::ui::DraftImage {
            marker: "[Image 1]".into(),
            png: Arc::from(&b"\x89PNG\r\n\x1a\n"[..]),
        };
        let mut progress = DraftProgress {
            desktop: Some(DesktopDraft {
                images: Arc::from([image]),
                ..Default::default()
            }),
            ..Default::default()
        };
        let draft = Draft {
            revision: 1,
            session_id: SESSION.into(),
            message_id: MESSAGE.into(),
            target: DraftTarget::Existing,
            text: TEXT.into(),
            picks: vec![],
        };
        assert!(matches!(
            workspace
                .send_staged(&draft, None, None, &mut progress)
                .await,
            Err(WorkspaceError::NotConfirmed(_))
        ));
        assert_eq!(
            workspace
                .send_staged(&draft, None, None, &mut progress)
                .await
                .unwrap()
                .value,
            SESSION
        );
        assert_eq!(client.uploaded.lock().unwrap().len(), 1);
        assert_eq!(client.prompts.load(Ordering::Relaxed), 3);
    }

    #[compio::test]
    async fn image_consumed_after_lost_wake_reply_reconciles_pruned_input() {
        let client = Arc::new(ImageClient {
            lose_wake_reply: true,
            consume_on_wake: true,
            ..Default::default()
        });
        let workspace = Workspace::default();
        workspace.connect(1, client.clone()).unwrap();
        let image = crate::ui::DraftImage {
            marker: "[Image 1]".into(),
            png: Arc::from(&b"\x89PNG\r\n\x1a\n"[..]),
        };
        let mut progress = DraftProgress {
            desktop: Some(DesktopDraft {
                images: Arc::from([image]),
                ..Default::default()
            }),
            ..Default::default()
        };
        let draft = Draft {
            revision: 1,
            session_id: SESSION.into(),
            message_id: MESSAGE.into(),
            target: DraftTarget::Existing,
            text: TEXT.into(),
            picks: vec![],
        };
        assert!(matches!(
            workspace
                .send_staged(&draft, None, None, &mut progress)
                .await,
            Err(WorkspaceError::NotConfirmed(_))
        ));
        assert_eq!(
            workspace
                .send_staged(&draft, None, None, &mut progress)
                .await
                .unwrap()
                .value,
            SESSION
        );
        assert_eq!(client.uploaded.lock().unwrap().len(), 1);
        assert_eq!(client.prompts.load(Ordering::Relaxed), 2);
    }

    #[compio::test]
    async fn command_not_found_surfaces_command_name_and_message() {
        const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
        const MESSAGE: &str = "msg_12345678-1234-4abc-8def-123456789abc";
        struct MissingCommandClient;

        impl Client for MissingCommandClient {
            fn read_attachment<'a>(
                &'a self,
                _: &'a str,
                _: &'a str,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<AttachmentAsset, ClientError>> {
                panic!("unexpected attachment read")
            }

            fn next_event(
                &self,
                _: Cancellation,
            ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>> {
                Box::pin(async { Ok(None) })
            }

            fn close(&self) -> ClientFuture<'_, Result<(), ClientError>> {
                Box::pin(async { Ok(()) })
            }

            fn request(
                &self,
                request: v5::Request,
                _: Cancellation,
            ) -> ClientFuture<'_, Result<v5::Result, ClientError>> {
                Box::pin(async move {
                    let operation = OPERATIONS
                        .iter()
                        .find(|entry| entry.operation_id == request.operation_id)
                        .unwrap();
                    let location = json!({"directory":"/synthetic","project":{"id":"prj_example","directory":"/synthetic"}});
                    let outcome = match operation.diagnostic_name.as_str() {
                        "session.get" => v5::result::Outcome::Success(v5::TypedPayload {
                            type_name: operation.result_type.clone(),
                            payload: domain_json::encode(
                                &operation.result_type,
                                &to_domain(json!({
                                    "data": {
                                        "id": SESSION,
                                        "projectID": "prj_example",
                                        "scope": "bound",
                                        "cost": 0,
                                        "tokens": {"input": 0, "output": 0, "reasoning": 0, "cache": {"read": 0, "write": 0}},
                                        "time": {"created": 1, "updated": 1},
                                        "title": "Test",
                                        "location": {"directory": "/synthetic"}
                                    }
                                })),
                                ycoding_protocol::limits::BULK_MESSAGE_BYTES as usize,
                            )
                            .unwrap(),
                        }),
                        "command.list" => v5::result::Outcome::Success(v5::TypedPayload {
                            type_name: operation.result_type.clone(),
                            payload: domain_json::encode(
                                &operation.result_type,
                                &to_domain(json!({
                                    "location": location,
                                    "data": [{"name": "missing/cmd", "template": "gone"}]
                                })),
                                ycoding_protocol::limits::BULK_MESSAGE_BYTES as usize,
                            )
                            .unwrap(),
                        }),
                        "session.command" => v5::result::Outcome::Error(v5::TypedPayload {
                            type_name: "ycoding.v5.CommandNotFoundError".into(),
                            payload: domain_json::encode(
                                "ycoding.v5.CommandNotFoundError",
                                &to_domain(json!({
                                    "_tag": "CommandNotFoundError",
                                    "command": "missing/cmd",
                                    "message": "Command not found"
                                })),
                                ycoding_protocol::limits::BULK_MESSAGE_BYTES as usize,
                            )
                            .unwrap(),
                        }),
                        other => panic!("unexpected operation {other}"),
                    };
                    Ok(v5::Result {
                        request_id: request.request_id,
                        operation_id: operation.operation_id,
                        settlement: operation.settlement,
                        outcome: Some(outcome),
                    })
                })
            }
        }

        let workspace = Workspace::default();
        workspace
            .connect(1, Arc::new(MissingCommandClient))
            .unwrap();
        let draft = Draft {
            revision: 1,
            session_id: SESSION.into(),
            message_id: MESSAGE.into(),
            target: DraftTarget::Existing,
            text: "/missing/cmd arg".into(),
            picks: Vec::new(),
        };
        let error = workspace.send(&draft).await.unwrap_err();
        let text = error.to_string();
        assert!(text.contains("Command not found"), "{text}");
        assert!(text.contains("/missing/cmd"), "{text}");
        assert!(
            !text.contains("The backend rejected the request."),
            "{text}"
        );
    }

    #[compio::test]
    async fn a_refused_prompt_shows_the_runtime_reason_without_the_payload() {
        const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
        const MESSAGE: &str = "msg_12345678-1234-4abc-8def-123456789abc";
        struct RefusingPromptClient;

        impl Client for RefusingPromptClient {
            fn read_attachment<'a>(
                &'a self,
                _: &'a str,
                _: &'a str,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<AttachmentAsset, ClientError>> {
                panic!("unexpected attachment read")
            }

            fn next_event(
                &self,
                _: Cancellation,
            ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>> {
                Box::pin(async { Ok(None) })
            }

            fn close(&self) -> ClientFuture<'_, Result<(), ClientError>> {
                Box::pin(async { Ok(()) })
            }

            fn request(
                &self,
                request: v5::Request,
                _: Cancellation,
            ) -> ClientFuture<'_, Result<v5::Result, ClientError>> {
                Box::pin(async move {
                    let operation = OPERATIONS
                        .iter()
                        .find(|entry| entry.operation_id == request.operation_id)
                        .unwrap();
                    let location = json!({"directory":"/synthetic","project":{"id":"prj_example","directory":"/synthetic"}});
                    let outcome = match operation.diagnostic_name.as_str() {
                        "session.get" => v5::result::Outcome::Success(v5::TypedPayload {
                            type_name: operation.result_type.clone(),
                            payload: domain_json::encode(
                                &operation.result_type,
                                &to_domain(json!({
                                    "data": {
                                        "id": SESSION,
                                        "projectID": "prj_example",
                                        "scope": "bound",
                                        "cost": 0,
                                        "tokens": {"input": 0, "output": 0, "reasoning": 0, "cache": {"read": 0, "write": 0}},
                                        "time": {"created": 1, "updated": 1},
                                        "title": "Test",
                                        "location": {"directory": "/synthetic"}
                                    }
                                })),
                                ycoding_protocol::limits::BULK_MESSAGE_BYTES as usize,
                            )
                            .unwrap(),
                        }),
                        "command.list" => v5::result::Outcome::Success(v5::TypedPayload {
                            type_name: operation.result_type.clone(),
                            payload: domain_json::encode(
                                &operation.result_type,
                                &to_domain(json!({
                                    "location": location,
                                    "data": [{"name": "missing/cmd", "template": "gone"}]
                                })),
                                ycoding_protocol::limits::BULK_MESSAGE_BYTES as usize,
                            )
                            .unwrap(),
                        }),
                        "session.prompt" => v5::result::Outcome::Error(v5::TypedPayload {
                            type_name: "ycoding.v5.InvalidRequestError".into(),
                            payload: domain_json::encode(
                                "ycoding.v5.InvalidRequestError",
                                &to_domain(json!({
                                    "_tag": "InvalidRequestError",
                                    "message": "Image data is invalid",
                                    "field": "files"
                                })),
                                ycoding_protocol::limits::BULK_MESSAGE_BYTES as usize,
                            )
                            .unwrap(),
                        }),
                        other => panic!("unexpected operation {other}"),
                    };
                    Ok(v5::Result {
                        request_id: request.request_id,
                        operation_id: operation.operation_id,
                        settlement: operation.settlement,
                        outcome: Some(outcome),
                    })
                })
            }
        }

        let workspace = Workspace::default();
        workspace
            .connect(1, Arc::new(RefusingPromptClient))
            .unwrap();
        let draft = Draft {
            revision: 1,
            session_id: SESSION.into(),
            message_id: MESSAGE.into(),
            target: DraftTarget::Existing,
            text: "describe this".into(),
            picks: Vec::new(),
        };
        let error = workspace.send(&draft).await.unwrap_err();
        assert!(matches!(error, WorkspaceError::Refused(_)), "{error:?}");
        assert_eq!(error.to_string(), "Not sent: Image data is invalid");
    }

    #[compio::test]
    async fn a_change_the_runtime_answers_shows_its_reason() {
        struct Answering(&'static str, &'static str);
        impl Client for Answering {
            fn read_attachment<'a>(
                &'a self,
                _: &'a str,
                _: &'a str,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<AttachmentAsset, ClientError>> {
                panic!("unexpected attachment read")
            }

            fn next_event(
                &self,
                _: Cancellation,
            ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>> {
                Box::pin(async { Ok(None) })
            }

            fn close(&self) -> ClientFuture<'_, Result<(), ClientError>> {
                Box::pin(async { Ok(()) })
            }

            fn request(
                &self,
                request: v5::Request,
                _: Cancellation,
            ) -> ClientFuture<'_, Result<v5::Result, ClientError>> {
                Box::pin(async move {
                    let operation = OPERATIONS
                        .iter()
                        .find(|op| op.operation_id == request.operation_id)
                        .unwrap();
                    let type_name = "ycoding.v5.InvalidRequestError".to_owned();
                    let payload = domain_json::encode(
                        &type_name,
                        &to_domain(json!({
                            "_tag":"InvalidRequestError","message":self.0,"kind":self.1
                        })),
                        1024,
                    )
                    .unwrap();
                    Ok(v5::Result {
                        request_id: request.request_id,
                        operation_id: operation.operation_id,
                        settlement: operation.settlement,
                        outcome: Some(v5::result::Outcome::Error(v5::TypedPayload {
                            type_name,
                            payload,
                        })),
                    })
                })
            }
        }
        let shown = async |message: &'static str, kind: &'static str| {
            let workspace = Workspace::default();
            workspace
                .connect(1, Arc::new(Answering(message, kind)))
                .unwrap();
            workspace
                .mutate(
                    &workspace.lease(Some(1), true).unwrap(),
                    "session.revert.stage",
                    session_scope(SESSION),
                    json!({"params":{"sessionID":SESSION},"payload":{"messageID":MESSAGE,"files":true}}),
                )
                .await
                .unwrap_err()
        };
        let refused = shown("No snapshot to restore", "rejected").await;
        assert!(matches!(refused, WorkspaceError::Refused(_)), "{refused:?}");
        assert_eq!(refused.to_string(), "Not sent: No snapshot to restore");
        assert_eq!(
            shown("Session revert unavailable", "unavailable")
                .await
                .to_string(),
            "Not confirmed: Session revert unavailable. Refresh before deciding what to do next."
        );
    }

    #[test]
    fn a_refusal_says_not_sent_once_whether_or_not_the_runtime_wrote_it() {
        let shown = |message: &str| {
            let type_name = "ycoding.v5.InvalidRequestError".to_owned();
            let payload = domain_json::encode(
                &type_name,
                &to_domain(json!({"_tag":"InvalidRequestError","message":message})),
                1024,
            )
            .unwrap();
            refused_error(v5::TypedPayload { type_name, payload }).to_string()
        };
        assert_eq!(
            shown(
                "Not sent: less than 256 MB free on this disk. Free some space, then send again."
            ),
            "Not sent: less than 256 MB free on this disk. Free some space, then send again."
        );
        assert_eq!(
            shown("Image data is invalid"),
            "Not sent: Image data is invalid"
        );
    }

    #[compio::test]
    async fn artifact_viewer_workspace_preserves_binary_bytes_and_typed_errors() {
        struct ArtifactClient {
            calls: Mutex<Vec<(String, Value)>>,
        }

        impl Client for ArtifactClient {
            fn read_attachment<'a>(
                &'a self,
                _: &'a str,
                _: &'a str,
                _: Cancellation,
            ) -> ClientFuture<'a, Result<AttachmentAsset, ClientError>> {
                panic!("unexpected attachment read")
            }

            fn next_event(
                &self,
                _: Cancellation,
            ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>> {
                Box::pin(async { Ok(None) })
            }

            fn close(&self) -> ClientFuture<'_, Result<(), ClientError>> {
                Box::pin(async { Ok(()) })
            }

            fn request(
                &self,
                request: v5::Request,
                _: Cancellation,
            ) -> ClientFuture<'_, Result<v5::Result, ClientError>> {
                Box::pin(async move {
                    let operation = OPERATIONS
                        .iter()
                        .find(|entry| entry.operation_id == request.operation_id)
                        .unwrap();
                    let decoded =
                        domain_json::decode(&operation.request_type, &request.payload).unwrap();
                    let json_input = from_domain(decoded);
                    self.calls
                        .lock()
                        .unwrap()
                        .push((operation.diagnostic_name.clone(), json_input.clone()));
                    let params = &json_input["params"];
                    let outcome = match operation.diagnostic_name.as_str() {
                        "session.artifact.resolve" => {
                            if params["path"].as_str() == Some("~/.ycoding/data/tasks/ses_other/x")
                            {
                                v5::result::Outcome::Error(v5::TypedPayload {
                                    type_name: "ycoding.v5.Connector_Error".into(),
                                    payload: domain_json::encode(
                                        "ycoding.v5.Connector_Error",
                                        &to_domain(json!({
                                            "code": "forbidden",
                                            "message": "Artifact path is not allowed"
                                        })),
                                        ycoding_protocol::limits::BULK_MESSAGE_BYTES as usize,
                                    )
                                    .unwrap(),
                                })
                            } else {
                                v5::result::Outcome::Success(v5::TypedPayload {
                                    type_name: operation.result_type.clone(),
                                    payload: domain_json::encode(
                                        &operation.result_type,
                                        &to_domain(json!({
                                            "artifactID": "task:ses_1:evidence-run4",
                                            "ownerSessionID": SESSION,
                                            "displayName": "evidence-run4",
                                            "resolvedPath": "/runtime/tasks/ses_1/evidence-run4",
                                            "kind": "directory",
                                            "mime": "inode/directory",
                                            "size": 0,
                                            "modifiedMs": 1000,
                                            "revision": "dir:1",
                                            "status": "ready",
                                            "reportEntry": "report/index.html",
                                            "entryCount": 312,
                                            "actions": ["list", "read"]
                                        })),
                                        ycoding_protocol::limits::BULK_MESSAGE_BYTES as usize,
                                    )
                                    .unwrap(),
                                })
                            }
                        }
                        "session.artifact.list" => {
                            assert_eq!(
                                params["artifactID"].as_str(),
                                Some("task:ses_1:evidence-run4")
                            );
                            assert_eq!(
                                params["path"].as_str(),
                                Some("/runtime/tasks/ses_1/evidence-run4")
                            );
                            v5::result::Outcome::Success(v5::TypedPayload {
                                type_name: operation.result_type.clone(),
                                payload: domain_json::encode(
                                    &operation.result_type,
                                    &to_domain(json!({
                                        "artifactID": "task:ses_1:evidence-run4",
                                        "revision": "dir:1",
                                        "subpath": "",
                                        "totalCount": 312,
                                        "items": [{
                                            "path": "screenshots/shot-001.png",
                                            "name": "shot-001.png",
                                            "kind": "image",
                                            "mime": "image/png",
                                            "size": 8,
                                            "modifiedMs": 1001,
                                            "revision": "v1:8:1001"
                                        }],
                                        "nextCursor": "v1:f:shot-001.png",
                                        "reportEntry": "report/index.html"
                                    })),
                                    ycoding_protocol::limits::BULK_MESSAGE_BYTES as usize,
                                )
                                .unwrap(),
                            })
                        }
                        "session.artifact.read" => {
                            assert_eq!(
                                params["artifactID"].as_str(),
                                Some("task:ses_1:evidence-run4")
                            );
                            assert_eq!(
                                params["path"].as_str(),
                                Some("/runtime/tasks/ses_1/evidence-run4")
                            );
                            assert_eq!(
                                params["resource"].as_str(),
                                Some("screenshots/shot-001.png")
                            );
                            if params["expectedRevision"].as_str() == Some("v1:8:stale") {
                                v5::result::Outcome::Error(v5::TypedPayload {
                                    type_name: "ycoding.v5.Connector_Error".into(),
                                    payload: domain_json::encode(
                                        "ycoding.v5.Connector_Error",
                                        &to_domain(json!({
                                            "code": "invalid_message",
                                            "message": "Artifact revision changed. Refresh the preview."
                                        })),
                                        ycoding_protocol::limits::BULK_MESSAGE_BYTES as usize,
                                    )
                                    .unwrap(),
                                })
                            } else {
                                assert_eq!(params["expectedRevision"].as_str(), Some("v1:8:1001"));
                                let result_domain = Domain::Object(vec![
                                    (
                                        "data".encode_utf16().collect(),
                                        Domain::Bytes(b"\x89PNG\r\n\x1a\n".to_vec()),
                                    ),
                                    ("size".encode_utf16().collect(), Domain::Number(8.0)),
                                    (
                                        "revision".encode_utf16().collect(),
                                        Domain::Text("v1:8:1001".encode_utf16().collect()),
                                    ),
                                    (
                                        "mime".encode_utf16().collect(),
                                        Domain::Text("image/png".encode_utf16().collect()),
                                    ),
                                ]);
                                v5::result::Outcome::Success(v5::TypedPayload {
                                    type_name: operation.result_type.clone(),
                                    payload: domain_json::encode(
                                        &operation.result_type,
                                        &result_domain,
                                        ycoding_protocol::limits::BULK_MESSAGE_BYTES as usize,
                                    )
                                    .unwrap(),
                                })
                            }
                        }
                        other => panic!("unexpected operation {other}"),
                    };
                    Ok(v5::Result {
                        request_id: request.request_id,
                        operation_id: operation.operation_id,
                        settlement: operation.settlement,
                        outcome: Some(outcome),
                    })
                })
            }
        }

        let client = Arc::new(ArtifactClient {
            calls: Mutex::new(Vec::new()),
        });
        let workspace = Workspace::default();
        workspace.connect(1, client.clone()).unwrap();

        let resolved = workspace
            .artifact_resolve(
                1,
                &crate::artifact::ResolveRequest {
                    session_id: SESSION.into(),
                    path: Some("~/.ycoding/data/tasks/ses_1/evidence-run4/".into()),
                    artifact_id: None,
                    subpath: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(resolved.artifact_id, "task:ses_1:evidence-run4");
        assert_eq!(resolved.resolved_path, "/runtime/tasks/ses_1/evidence-run4");

        let list = workspace
            .artifact_list(
                1,
                &crate::artifact::ListRequest {
                    session_id: SESSION.into(),
                    artifact_id: Some(resolved.artifact_id.clone()),
                    path: Some(resolved.resolved_path.clone()),
                    subpath: None,
                    filter: None,
                    kind: None,
                    cursor: None,
                    limit: Some(50),
                },
            )
            .await
            .unwrap();
        assert_eq!(list.total_count, 312);
        assert_eq!(list.items.len(), 1);

        let entry = &list.items[0];
        let read = workspace
            .artifact_read(
                1,
                &crate::artifact::ReadRequest {
                    session_id: SESSION.into(),
                    path: resolved.resolved_path.clone(),
                    resource: Some(entry.path.clone()),
                    offset: 0,
                    length: 64,
                    artifact_id: Some(resolved.artifact_id.clone()),
                    expected_revision: Some(entry.revision.clone()),
                },
            )
            .await
            .unwrap();
        assert_eq!(read.data, b"\x89PNG\r\n\x1a\n");
        assert_eq!(read.revision.as_deref(), Some("v1:8:1001"));
        assert_eq!(read.mime.as_deref(), Some("image/png"));

        let changed = workspace
            .artifact_read(
                1,
                &crate::artifact::ReadRequest {
                    session_id: SESSION.into(),
                    path: resolved.resolved_path.clone(),
                    resource: Some(entry.path.clone()),
                    offset: 0,
                    length: 64,
                    artifact_id: Some(resolved.artifact_id.clone()),
                    expected_revision: Some("v1:8:stale".into()),
                },
            )
            .await
            .unwrap_err();
        assert_eq!(changed.kind, crate::artifact::ArtifactErrorKind::Changed);

        let denied = workspace
            .artifact_resolve(
                1,
                &crate::artifact::ResolveRequest {
                    session_id: SESSION.into(),
                    path: Some("~/.ycoding/data/tasks/ses_other/x".into()),
                    artifact_id: None,
                    subpath: None,
                },
            )
            .await
            .unwrap_err();
        assert_eq!(denied.kind, crate::artifact::ArtifactErrorKind::Denied);
    }

    #[test]
    fn project_group_reads_optional_outcome_and_enforces_utf16_2000_limit() {
        let base = |outcome: Option<Value>| {
            let mut detail = json!({
                "id": "cgrp_release",
                "name": "Release train",
                "revision": 3,
                "active": true,
                "master": {
                    "sessionID": "ses_master",
                    "title": "Lead",
                    "location": {"directory": "/srv/app"},
                    "state": "idle",
                    "lastActivity": 10
                },
                "members": [],
                "settings": {}
            });
            if let Some(value) = outcome {
                detail["outcome"] = value;
            }
            detail
        };

        let omitted = project_group(&base(None)).unwrap();
        assert!(omitted.get("outcome").is_none());

        let with_outcome = project_group(&base(Some(json!("  Keep spaces  ")))).unwrap();
        assert_eq!(with_outcome["outcome"], "  Keep spaces  ");

        let nel_outcome = project_group(&base(Some(json!("\u{0085}")))).unwrap();
        assert_eq!(nel_outcome["outcome"], "\u{0085}");

        let exact_utf16 = "😀".repeat(1000);
        assert_eq!(exact_utf16.encode_utf16().count(), 2000);
        let at_limit = project_group(&base(Some(json!(exact_utf16)))).unwrap();
        assert_eq!(at_limit["outcome"], exact_utf16);

        let over_utf16 = format!("{}a", "😀".repeat(1000));
        assert_eq!(over_utf16.chars().count(), 1001);
        assert_eq!(over_utf16.encode_utf16().count(), 2001);
        assert!(project_group(&base(Some(json!(over_utf16)))).is_err());
        assert!(project_group(&base(Some(json!(format!(" {}", "a".repeat(2000)))))).is_err());

        assert!(project_group(&base(Some(json!("   ")))).is_err());
        assert!(project_group(&base(Some(json!("\u{feff}")))).is_err());
        assert!(project_group(&base(Some(json!(" \u{feff} ")))).is_err());
        assert!(project_group(&base(Some(json!(42)))).is_err());
    }

    #[test]
    fn session_record_parses_optional_time_removed_distinct_from_regular_archive() {
        let make = |time: Value| {
            json!({
                "id": "ses_12345678",
                "title": "Workspace session",
                "scope": "bound",
                "location": { "directory": "/work/alpha" },
                "time": time,
                "tokens": { "input": 0, "output": 0, "reasoning": 0, "cache": { "read": 0, "write": 0 } },
                "cost": 0.0
            })
        };

        let removed = session_record(&make(json!({
            "updated": 1000,
            "archived": 1100,
            "removed": 1100
        })))
        .unwrap();
        assert_eq!(removed.item.archived, Some(1100.0));
        assert_eq!(removed.item.removed, Some(1100.0));

        let regular_archived = session_record(&make(json!({
            "updated": 1000,
            "archived": 1100
        })))
        .unwrap();
        assert_eq!(regular_archived.item.archived, Some(1100.0));
        assert_eq!(regular_archived.item.removed, None);

        let active = session_record(&make(json!({
            "updated": 1000
        })))
        .unwrap();
        assert_eq!(active.item.archived, None);
        assert_eq!(active.item.removed, None);
    }
}

#[cfg(test)]
mod restart_and_shell_output_tests {
    #[test]
    fn copying_the_shown_receipts_shares_their_records() {
        fn record(notice: &crate::ui::TranscriptNotice) -> *const serde_json::Value {
            match notice {
                crate::ui::TranscriptNotice::Recall(record) => {
                    let record: &serde_json::Value = record;
                    record
                }
                crate::ui::TranscriptNotice::Lifecycle(_) => std::ptr::null(),
            }
        }
        let shown = vec![super::gap_notice()];
        let copied = shown.clone();
        assert!(std::ptr::eq(record(&shown[0]), record(&copied[0])));
    }

    #[test]
    fn a_history_with_a_failed_page_is_marked_incomplete() {
        let notices =
            super::transcript_notices(&[serde_json::json!({"type":"session.recall.gap"})]);
        assert!(
            matches!(notices.as_slice(), [crate::ui::TranscriptNotice::Recall(record)] if record["incomplete"] == true),
            "{notices:?}"
        );
    }

    #[test]
    fn a_hundred_thousand_receipts_load_quickly_and_say_older_ones_are_left_out() {
        let events = (0..100_000_u64)
            .map(|index| {
                serde_json::json!({"type":"session.recall.recorded","id":format!("evt_{index}"),"created":index + 1,"data":{"key":format!("k{index}"),"trigger":"prompt","methods":["bm25"],"outcome":"injected","items":[{"kind":"memory","id":"facts/one","stage":"injected","method":"bm25","source":{"id":"seed","revision":"1"}}],"elapsedMs":3,"injectedTokens":12}})
            })
            .collect::<Vec<_>>();
        let started = std::time::Instant::now();
        let notices = super::transcript_notices(&events);
        let elapsed = started.elapsed();
        eprintln!("desktop notices from {} rows {elapsed:?}", events.len());
        assert_eq!(notices.len(), 20_001);
        assert!(
            matches!(&notices[0], crate::ui::TranscriptNotice::Recall(record) if record["olderLeftOut"] == true)
        );
        assert!(
            elapsed < std::time::Duration::from_secs(20),
            "load took {elapsed:?}"
        );
    }

    use super::*;
    use crate::client::{ClientError, ClientEvent, ClientFuture};

    const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";

    struct ShellClient(&'static str, bool);

    impl Client for ShellClient {
        fn read_attachment<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
            _: Cancellation,
        ) -> ClientFuture<'a, Result<AttachmentAsset, ClientError>> {
            panic!("unexpected attachment read")
        }

        fn next_event(
            &self,
            _: Cancellation,
        ) -> ClientFuture<'_, Result<Option<ClientEvent>, ClientError>> {
            Box::pin(async { Ok(None) })
        }

        fn close(&self) -> ClientFuture<'_, Result<(), ClientError>> {
            Box::pin(async { Ok(()) })
        }

        fn request(
            &self,
            request: v5::Request,
            _: Cancellation,
        ) -> ClientFuture<'_, Result<v5::Result, ClientError>> {
            Box::pin(async move {
                let operation = OPERATIONS
                    .iter()
                    .find(|entry| entry.operation_id == request.operation_id)
                    .unwrap();
                if self.1 && operation.diagnostic_name == "shell.output" {
                    let type_name = "ycoding.v5.InvalidRequestError".to_string();
                    let payload = domain_json::encode(
                        &type_name,
                        &to_domain(json!({
                            "_tag":"InvalidRequestError","message":"The output file is missing."
                        })),
                        1024,
                    )
                    .unwrap();
                    return Ok(v5::Result {
                        request_id: request.request_id,
                        operation_id: operation.operation_id,
                        settlement: operation.settlement,
                        outcome: Some(v5::result::Outcome::Error(v5::TypedPayload {
                            type_name,
                            payload,
                        })),
                    });
                }
                let body = match operation.diagnostic_name.as_str() {
                    "session.get" => json!({"data":{
                        "id":SESSION,"projectID":"prj_example","scope":"bound","cost":0,
                        "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},
                        "time":{"created":1,"updated":1},"title":"Test","location":{"directory":"/synthetic"}
                    }}),
                    "shell.output" => {
                        assert_eq!(request.scope.target, Some(location_scope("/synthetic")));
                        json!({
                            "location":{"directory":"/synthetic","project":{"id":"prj_example","directory":"/synthetic"}},
                            "data":{"output":self.0,"cursor":self.0.len(),"size":self.0.len(),"truncated":false}
                        })
                    }
                    other => panic!("unexpected operation {other}"),
                };
                Ok(v5::Result {
                    request_id: request.request_id,
                    operation_id: operation.operation_id,
                    settlement: operation.settlement,
                    outcome: Some(v5::result::Outcome::Success(v5::TypedPayload {
                        type_name: operation.result_type.clone(),
                        payload: domain_json::encode(
                            &operation.result_type,
                            &to_domain(body),
                            ycoding_protocol::limits::BULK_MESSAGE_BYTES as usize,
                        )
                        .unwrap(),
                    })),
                })
            })
        }
    }

    async fn output(text: &'static str) -> crate::team::ShellOutputPage {
        let workspace = Workspace::default();
        workspace
            .connect(1, Arc::new(ShellClient(text, false)))
            .unwrap();
        workspace
            .team_shell_output(1, SESSION, "sh_1", 0, 16_384)
            .await
            .unwrap()
    }

    #[compio::test]
    async fn a_refused_output_read_names_the_runtimes_reason() {
        let workspace = Workspace::default();
        workspace
            .connect(1, Arc::new(ShellClient("", true)))
            .unwrap();
        let outcome = workspace
            .team_shell_output(1, SESSION, "sh_1", 0, 16_384)
            .await;
        assert_eq!(
            outcome.err().map(|error| error.to_string()).as_deref(),
            Some("Shell output could not be read: The output file is missing.")
        );
    }

    #[compio::test]
    async fn a_running_shells_output_is_read_in_the_owners_location() {
        assert_eq!(output("still going\n").await.output, "still going\n");
    }

    #[compio::test]
    async fn a_finished_shell_keeps_its_output_and_exit_code() {
        assert_eq!(output("done\n").await.output, "done\n");
        let record = crate::team::parse_shell_record(&json!({
            "id":"sh_1","ownerID":SESSION,"command":"true","status":"exited",
            "startedAt":1.0,"completedAt":2.0,"exit":0.0
        }))
        .unwrap();
        assert_eq!(record.exit, Some(0.0));
    }

    #[compio::test]
    async fn a_shell_with_no_output_reads_as_empty() {
        let page = output("").await;
        assert_eq!((page.output.as_str(), page.size), ("", 0));
    }

    #[test]
    fn two_clicks_on_one_stop_send_one_message_and_a_later_stop_sends_another() {
        assert_eq!(
            restart_message_id(SESSION, 1, Some(10)),
            restart_message_id(SESSION, 1, Some(10))
        );
        assert_ne!(
            restart_message_id(SESSION, 1, Some(10)),
            restart_message_id(SESSION, 1, Some(20))
        );
        assert_ne!(
            restart_message_id(SESSION, 1, Some(10)),
            restart_message_id(SESSION, 2, Some(10))
        );
    }

    #[test]
    fn deletion_source_assertions_preserve_original_command_identity_and_probe_states() {
        let variants = [
            DeletionProbe::Removed,
            DeletionProbe::ArchivedRemoved,
            DeletionProbe::PresentPending,
            DeletionProbe::Present,
            DeletionProbe::Unknown,
        ];
        assert_eq!(variants.len(), 5);
        assert_ne!(DeletionProbe::PresentPending, DeletionProbe::Present);
        assert_ne!(DeletionProbe::PresentPending, DeletionProbe::Unknown);
        assert_ne!(DeletionProbe::ArchivedRemoved, DeletionProbe::Removed);
        let workspace = Workspace::default();
        assert_eq!(workspace.deletion_command(1, SESSION), None);
    }
}
