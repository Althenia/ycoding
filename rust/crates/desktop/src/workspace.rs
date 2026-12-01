use crate::client::{AttachmentAsset, Cancellation, Client};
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
use ycoding_protocol::{
    OPERATIONS,
    domain_json::{self, Domain},
    v5,
};

pub type Revision = u64;

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum WorkspaceError {
    #[error("Not sent: {0}")]
    NotSent(&'static str),
    #[error("Not confirmed: {0} Refresh before deciding what to do next.")]
    NotConfirmed(&'static str),
    #[error("{0}")]
    Read(&'static str),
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
}

pub(crate) const INVALID_DATA: WorkspaceError =
    WorkspaceError::Read("The backend returned invalid workspace data.");
pub(crate) const CHANGED: &str = "The backend connection changed.";
const OFFLINE: &str = "Connect to a backend first.";
const FAILED: &str = "The backend did not confirm the operation.";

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
    pub pinned: Option<f64>,
    pub agent: Option<String>,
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
    pub author: String,
    pub text: String,
    pub from_user: bool,
    pub parts: Vec<MessagePart>,
}

pub(crate) struct Transcript {
    pub messages: Vec<Message>,
    pub context: Result<Option<crate::companion::ContextReport>, WorkspaceError>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct FileChange {
    pub path: String,
    pub patch: String,
    pub additions: u64,
    pub deletions: u64,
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

#[derive(Clone, Debug, PartialEq)]
pub struct Usage {
    pub summary: Value,
    pub total: Value,
    pub rows: Vec<Value>,
    pub row_count: u64,
    pub has_more_models: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelProfile {
    pub name: String,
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
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Models {
    pub directory: String,
    pub items: Vec<ModelItem>,
    pub current: Option<ModelIdentity>,
    pub default: Option<ModelItem>,
    pub running: bool,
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
    created: bool,
    model_attempted: bool,
    autonomy_attempted: bool,
    pub(crate) desktop: Option<DesktopDraft>,
    revert_attempted: bool,
    revert_committed: bool,
}

#[derive(Debug, Default)]
pub(crate) struct DesktopDraft {
    pub(crate) revert: Option<String>,
    pub(crate) restored: Option<Arc<crate::session_tools::UndoDraft>>,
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
    pending: HashSet<(Revision, &'static str, String, String)>,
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
    inner: Arc<Mutex<Connection>>,
    default_directory: Option<String>,
}

#[derive(Clone)]
pub(crate) struct SessionRecord {
    pub(crate) item: SessionItem,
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
        if let Some(previous) = state.lease.take() {
            previous.cancel.cancel();
        }
        state.session_cursors.clear();
        state.project_cursors.clear();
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
                &to_domain(input),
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
                first.map_err(|_| after(FAILED))
            } else if let Some(future) = &mut in_flight {
                future.as_mut().poll(cx).map_err(|_| after(FAILED))
            } else {
                Poll::Ready(Err(before("Native request was not started.")))
            }
        })
        .await?;
        if self.revision() != Some(lease.revision) {
            return Err(after(CHANGED));
        }
        let Some(v5::result::Outcome::Success(success)) = result.outcome else {
            return Err(after(FAILED));
        };
        if result.request_id != request_id
            || result.operation_id != descriptor.operation_id
            || result.settlement != descriptor.settlement
            || success.type_name != descriptor.result_type
        {
            return Err(after("The backend response did not match the request."));
        }
        let data = domain_json::decode(&descriptor.result_type, &success.payload)
            .map_err(|_| after("The backend returned invalid workspace data."))?;
        let data = from_domain(data);
        if self.revision() != Some(lease.revision) {
            return Err(after(CHANGED));
        }
        Ok(data)
    }

    pub async fn sessions(
        &self,
        input: PageInput,
    ) -> Result<AtRevision<SessionPage>, WorkspaceError> {
        let mut query = page_query(&input, 40)?;
        query["background"] = json!("exclude");
        let lease = self.lease(input.cursor.as_ref().map(|(rev, _)| *rev), false)?;
        self.verify_cursor(&lease, &input, false)?;
        let response = self
            .read(&lease, "session.list", machine(), json!({"query":query}))
            .await?;
        let data = field(&response, "data")?;
        let next = next_cursor(data)?;
        let items = array(field(data, "data")?)?
            .iter()
            .filter_map(|item| session_record(item).ok().map(|r| r.item))
            .collect();
        self.remember_cursor(&lease, next.as_deref(), false)?;
        Ok(lease.at(SessionPage { items, next }))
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
        tokio::join!(running, waiting)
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

    pub(crate) async fn transcript(
        &self,
        id: &str,
    ) -> Result<AtRevision<SessionData<Transcript>>, WorkspaceError> {
        validate_session(id)?;
        let lease = self.lease(None, false)?;
        let value = self
            .read(
                &lease,
                "session.messages",
                session_scope(id),
                session_params(id),
            )
            .await?;
        let mut messages = Vec::new();
        let items = array(field(field(&value, "data")?, "data")?)?;
        let context = crate::companion::context_report(items);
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
                    let mut text_parts = Vec::new();
                    for item in array(field(message, "content")?)? {
                        match text(item, "type")? {
                            "text" => {
                                let value = text(item, "text")?.to_owned();
                                text_parts.push(value.clone());
                                parts.push(MessagePart::Text(value));
                            }
                            "reasoning" => {
                                parts.push(MessagePart::Reasoning(text(item, "text")?.into()))
                            }
                            "tool" => {
                                let state = field(item, "state")?;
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
                                if let Some(message) = state
                                    .get("error")
                                    .and_then(|error| error.get("message"))
                                    .and_then(Value::as_str)
                                {
                                    content.push(message.into());
                                }
                                parts.push(MessagePart::Tool {
                                    id: text(item, "id")?.into(),
                                    name: text(item, "name")?.into(),
                                    status: text(state, "status")?.into(),
                                    input: crate::view::safe_text(
                                        &sanitize(field(state, "input")?).to_string(),
                                    ),
                                    content,
                                });
                            }
                            _ => {}
                        }
                    }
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
                _ => continue,
            };
            messages.push(Message {
                id,
                created: integer(field(message, "time")?, "created")?,
                author,
                text,
                from_user,
                parts,
            });
        }
        Ok(lease.at(SessionData {
            session_id: id.into(),
            data: Transcript { messages, context },
        }))
    }

    pub(crate) async fn transcript_history(
        &self,
        revision: u64,
        id: &str,
    ) -> Result<Vec<crate::ui::TranscriptNotice>, WorkspaceError> {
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
        Ok(transcript_notices(&events))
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
        if !self
            .pending_inputs_at(&lease, session_id)
            .await?
            .iter()
            .any(|item| item.id == message_id)
        {
            return Err(WorkspaceError::NotSent(
                "That message is no longer pending.",
            ));
        }
        self.mutate(
            &lease,
            match action {
                PendingInputAction::Remove => "session.pending.remove",
                PendingInputAction::Steer => "session.pending.steer",
            },
            session_scope(session_id),
            json!({"params":{"sessionID":session_id,"messageID":message_id}}),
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
            session_params(id),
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
        if !client_id(&draft.message_id, "msg_") || draft.text.trim().is_empty() {
            return Err(WorkspaceError::NotSent(
                "Enter a message with a valid draft ID.",
            ));
        }
        let (mut files, mut agents) = crate::slash::prompt_mentions(&draft.text, &draft.picks)
            .map_err(WorkspaceError::NotSent)?;
        if let Some(restored) = progress
            .desktop
            .as_ref()
            .and_then(|draft| draft.restored.as_ref())
        {
            restored.append_context(&draft.text, &mut files, &mut agents);
        }
        if files.len() > 20 || agents.len() > 20 {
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
        let command = if draft.text.starts_with('/') {
            let catalog = self
                .composer_catalog(draft.revision, Source::Session(draft.session_id.clone()))
                .await?;
            if catalog.value.command_error.is_some() {
                return Err(WorkspaceError::NotSent(
                    "The command catalog could not be read. Refresh before sending.",
                ));
            }
            let names: Vec<&str> = catalog
                .value
                .commands
                .iter()
                .map(|entry| entry.name.as_str())
                .collect();
            match crate::slash::composer_slash(&draft.text, &names) {
                crate::slash::SlashAction::Backend { name, args } => Some((name, args)),
                _ => None,
            }
        } else {
            None
        };
        let (operation, mut payload) = match command {
            Some((name, args)) => {
                let mut payload = json!({"id":draft.message_id,"command":name});
                if !args.is_empty() {
                    payload["arguments"] = json!(args);
                }
                ("session.command", payload)
            }
            None => (
                "session.prompt",
                json!({"id":draft.message_id,"text":draft.text}),
            ),
        };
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
        let result = self
            .mutate(
                &lease,
                operation,
                session_scope(&draft.session_id),
                json!({"params":{"sessionID":draft.session_id},"payload":payload}),
            )
            .await?;
        let data = field(&result, "data").map_err(not_confirmed)?;
        if text(data, "id").ok() != Some(draft.message_id.as_str())
            || text(data, "sessionID").ok() != Some(draft.session_id.as_str())
        {
            return Err(WorkspaceError::NotConfirmed(
                "The backend returned a different message or Session ID.",
            ));
        }
        Ok(lease.at(draft.session_id.clone()))
    }

    pub(crate) async fn create_bound(
        &self,
        lease: &Lease,
        id: &str,
        explicit: Option<&str>,
        title: Option<&str>,
    ) -> Result<SessionItem, WorkspaceError> {
        let directory =
            explicit
                .or(self.default_directory.as_deref())
                .ok_or(WorkspaceError::NotSent(
                    "Choose an opened directory for New chat.",
                ))?;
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
                location_scope(directory),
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
        Ok(lease.at(SessionData {
            session_id: id.into(),
            data: items,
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

    pub async fn projects(&self, input: PageInput) -> Result<AtRevision<Projects>, WorkspaceError> {
        let query = page_query(&input, 50)?;
        let lease = self.lease(input.cursor.as_ref().map(|(rev, _)| *rev), false)?;
        self.verify_cursor(&lease, &input, true)?;
        self.projects_at(&lease, query).await
    }

    pub(crate) async fn projects_at(
        &self,
        lease: &Lease,
        query: Value,
    ) -> Result<AtRevision<Projects>, WorkspaceError> {
        let (settings, listed, inventory) = tokio::try_join!(
            self.read(lease, "coordination.settings", machine(), json!({})),
            self.read(lease, "coordination.list", machine(), json!({})),
            self.inventory(lease, query),
        )?;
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
        let (record, response) = tokio::try_join!(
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

    pub async fn usage(&self) -> Result<AtRevision<Usage>, WorkspaceError> {
        let lease = self.lease(None, false)?;
        let (summary, report) = tokio::try_join!(
            self.read(&lease, "usage.get", machine(), json!({})),
            self.read(
                &lease,
                "usage.report",
                machine(),
                json!({"query":{"group":"model","sort":"cost","order":"desc","limit":25}})
            ),
        )?;
        let report = field(&report, "data")?;
        let rows = array(field(report, "rows")?)?;
        if rows.len() > 25 {
            return Err(INVALID_DATA);
        }
        let data = Usage {
            summary: sanitize(field(&summary, "data")?),
            total: sanitize(field(report, "total")?),
            rows: rows.iter().map(sanitize).collect(),
            row_count: integer(report, "rowCount")?,
            has_more_models: optional_integer(report, "nextOffset")?.is_some(),
        };
        Ok(lease.at(data))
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
        let (directory, workspace_id, current, running) = match source {
            Source::Session(id) => {
                validate_session(id)?;
                let (session, running) =
                    tokio::try_join!(self.session_at(lease, id), self.running_at(lease, id))?;
                (
                    session.item.directory,
                    session.workspace_id,
                    session.item.model,
                    running,
                )
            }
            Source::Directory(directory) => {
                if let Some(directory) = directory {
                    self.admit_directory(lease, directory).await?;
                }
                (
                    directory
                        .clone()
                        .or_else(|| self.default_directory.clone())
                        .ok_or(WorkspaceError::Read(
                            "Choose an opened directory to list models.",
                        ))?,
                    None,
                    None,
                    false,
                )
            }
        };
        validate_directory(&directory).map_err(|_| INVALID_DATA)?;
        let (scope, query) = location_request(&directory, workspace_id.as_deref());
        let (list, default) = tokio::try_join!(
            self.read(lease, "model.list", scope.clone(), json!({"query":query})),
            self.read(lease, "model.default", scope, json!({"query":query})),
        )?;
        check_location(&list, &directory, workspace_id.as_deref())?;
        check_location(&default, &directory, workspace_id.as_deref())?;
        let items = array(field(&list, "data")?)?
            .iter()
            .filter_map(|item| model_item(item).ok())
            .collect();
        let default = field(&default, "data")?;
        Ok(Models {
            directory,
            items,
            current,
            default: model_item(default).ok(),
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
        if list.running {
            return Err(WorkspaceError::NotSent(
                "Stop the chat before switching models.",
            ));
        }
        if !list.items.iter().any(|item| item.accepts(&choice)) {
            return Err(WorkspaceError::NotSent(
                "Choose a listed model, variant and profile.",
            ));
        }
        if self.running_at(&lease, id).await.map_err(not_sent)? {
            return Err(WorkspaceError::NotSent(
                "Stop the chat before switching models.",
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

    pub async fn composer_catalog(
        &self,
        revision: Revision,
        source: Source,
    ) -> Result<AtRevision<crate::slash::ComposerCatalog>, WorkspaceError> {
        let lease = self.lease(Some(revision), false)?;
        let (directory, workspace) = self.source_at(&lease, &source).await?;
        let (scope, query) = location_request(&directory, workspace.as_deref());
        let (commands, skills, agents) = tokio::join!(
            self.read(
                &lease,
                "command.list",
                scope.clone(),
                json!({"query":query.clone()})
            ),
            self.read(
                &lease,
                "skill.list",
                scope.clone(),
                json!({"query":query.clone()})
            ),
            self.read(&lease, "agent.list", scope, json!({"query":query}))
        );
        if self.revision() != Some(lease.revision) {
            return Err(WorkspaceError::Read(CHANGED));
        }
        Ok(lease.at(crate::slash::project_catalog(
            commands.map_err(|_| ()),
            skills.map_err(|_| ()),
            &directory,
            workspace.as_deref(),
        )
        .with_agents(agents.map_err(|_| ()), &directory, workspace.as_deref())))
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
        let (directory, workspace) = self.source_at(&lease, &source).await?;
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
                .ok_or(WorkspaceError::Read("Choose a directory first.")),
        }
    }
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
    let members = array(field(detail, "members")?)?
        .iter()
        .map(participant)
        .collect::<Result<Vec<_>, _>>()?;
    let settings = field(detail, "settings")?;
    Ok(
        json!({"id":text(detail,"id")?,"name":text(detail,"name")?,"revision":integer(detail,"revision")?,"active":boolean(detail,"active")?,"master":participant(field(detail,"master")?)?,"members":members,"settings":pick(settings,&["concurrency","delegatedDecisions"])}),
    )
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

fn next_cursor(data: &Value) -> Result<Option<String>, WorkspaceError> {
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
    let model = value.get("model").map(model_identity).transpose()?;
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
            pinned: optional_number(time, "pinned")?,
            agent: optional_text(value, "agent")?,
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
                    let _ = boolean(profile, "active")?;
                    Ok(ModelProfile {
                        name: bounded(text(profile, "name")?, 256)?,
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
    })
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
    recall
        .entries
        .into_iter()
        .map(TranscriptNotice::Recall)
        .chain(
            ycoding_client::lifecycle::visible_steps(events)
                .into_iter()
                .map(TranscriptNotice::Lifecycle),
        )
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
pub(crate) fn not_confirmed(_: WorkspaceError) -> WorkspaceError {
    WorkspaceError::NotConfirmed("The backend returned invalid workspace data.")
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

fn to_domain(value: Value) -> Domain {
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

fn from_domain(value: Domain) -> Value {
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
