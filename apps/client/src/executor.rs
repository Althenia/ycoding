pub mod codex;
mod native;

pub use crate::Domain as Payload;
use crate::wire::field;
pub use native::{NativeEvents, NativeExecutor};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{fmt, future::Future, sync::Arc};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workspace {
    pub directory: String,
    pub id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Model {
    pub provider: String,
    pub id: String,
    pub variant: Option<String>,
    pub profile: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptDelivery {
    Continue,
    Queue,
    AdmitOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionRead {
    Info,
    Messages,
    PendingInputs,
    FileChanges,
    Permissions,
    Guardrails,
    Questions,
    Forms,
    Reviews,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecisionTarget {
    Permission { id: String },
    Guardrail { id: String },
    Question { id: String },
    Form { id: String },
    Review { id: String },
    SubagentQuestion { child_id: String, id: String },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Decision {
    AllowOnce,
    Reject,
    Answers(Vec<Vec<String>>),
    Form(Value),
    Review(Value),
    SubagentAnswer {
        text: Option<String>,
        data: Option<Value>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Operation {
    DiscoverWorkspaces {
        cursor: Option<String>,
        limit: Option<u32>,
        search: Option<String>,
    },
    ListSessions {
        directory: Option<String>,
        project: Option<String>,
        parent: Option<String>,
        cursor: Option<String>,
        limit: Option<u32>,
        search: Option<String>,
        oldest_first: bool,
    },
    CreateSession {
        id: Option<String>,
        workspace: Workspace,
        title: Option<String>,
        model: Option<Model>,
    },
    ReadSession {
        session_id: String,
        read: SessionRead,
    },
    ResumeSession {
        session_id: String,
        before: Option<String>,
        limit: Option<u32>,
    },
    ListModels {
        workspace: Workspace,
    },
    SelectModel {
        session_id: String,
        model: Model,
    },
    Prompt {
        session_id: String,
        input_id: String,
        text: String,
        delivery: PromptDelivery,
    },
    EditPending {
        session_id: String,
        input_id: String,
        expected_revision: u64,
        text: String,
    },
    SteerPending {
        session_id: String,
        input_id: String,
    },
    InterruptSession {
        session_id: String,
    },
    ReadOutput {
        workspace: Workspace,
        command_id: String,
        cursor: Option<u64>,
        limit: Option<u32>,
    },
    ReadArtifact {
        session_id: String,
        digest: String,
    },
    Decide {
        session_id: String,
        target: DecisionTarget,
        decision: Decision,
    },
    ListSubagents {
        parent_id: String,
        cursor: Option<String>,
        limit: Option<u32>,
    },
    LaunchSubagent {
        parent_id: String,
        assistant_message_id: String,
        tool_call_id: String,
        agent: String,
        description: String,
        prompt: String,
        model: Option<Model>,
    },
    MessageSubagent {
        parent_id: String,
        child_id: String,
        input_id: String,
        text: String,
        queue: bool,
    },
    CancelSubagent {
        parent_id: String,
        child_id: String,
    },
    ResumeSubagent {
        parent_id: String,
        child_id: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Settlement {
    Observed,
    Acknowledged,
    Admitted,
}

#[derive(PartialEq)]
pub struct Reply {
    pub settlement: Settlement,
    pub value: Payload,
    pub checkpoint: Option<Checkpoint>,
}

impl Reply {
    pub fn data(&self) -> &Payload {
        field(&self.value, "data").unwrap_or(&self.value)
    }

    pub fn file_changes(&self) -> Result<Vec<EventDetail>, Error> {
        native::file_changes(self.data())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("unsupported executor behavior: {0}")]
    Unsupported(&'static str),
    #[error("invalid executor request: {0}")]
    InvalidRequest(&'static str),
    #[error("request belongs to a different connection generation; it was not sent")]
    StaleConnection,
    #[error("a fresh session snapshot is required: {0}")]
    ResyncRequired(&'static str),
    #[error("invalid executor response: {0}")]
    InvalidResponse(&'static str),
    #[error("request deadline elapsed without settlement; reconcile before resubmitting")]
    DeadlineUnknown,
    #[error("authentication refused")]
    Authentication,
    #[error("the request was not sent: {0}")]
    Unsent(String),
    #[error("the request was sent but no settlement was received")]
    Unknown,
    #[error("the backend rejected the operation: {kind}", kind = .0.kind)]
    Refused(Refusal),
    #[error("the backend connection failed: {0}")]
    Connection(String),
}

impl Error {
    pub fn outcome_unknown(&self) -> bool {
        matches!(self, Self::Unknown | Self::DeadlineUnknown)
    }
}

pub struct Refusal {
    pub kind: String,
    pub payload: Payload,
}

impl fmt::Debug for Refusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Refusal")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Default)]
pub struct Fence(Arc<()>);

impl PartialEq for Fence {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Fence {}

pub trait Backend {
    type Events: EventStream;

    fn fence(&self) -> Result<Fence, Error>;
    fn source_epoch(&self, fence: &Fence) -> Result<&str, Error>;
    fn execute(
        &self,
        fence: &Fence,
        operation: Operation,
    ) -> impl Future<Output = Result<Reply, Error>> + Send;
    fn replay(
        &self,
        fence: &Fence,
        session_id: &str,
        checkpoint: Option<&Checkpoint>,
        follow: bool,
    ) -> impl Future<Output = Result<Self::Events, Error>> + Send;
    fn transient(
        &self,
        fence: &Fence,
        session_id: &str,
    ) -> impl Future<Output = Result<Self::Events, Error>> + Send;
}

pub trait EventStream {
    fn checkpoint(&self) -> Option<&Checkpoint>;
    fn next(&mut self) -> impl Future<Output = Result<Option<Event>, Error>> + Send;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Checkpoint {
    pub session_id: String,
    pub source_epoch: String,
    pub after: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    Connected,
    Synced,
    Input,
    Execution,
    Message,
    MessageDelta,
    Command,
    Output,
    Diff,
    Decision,
    Subagent,
    Error,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandUpdate {
    pub id: String,
    pub command: Option<String>,
    pub output: Option<String>,
    pub exit: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventDetail {
    Command(CommandUpdate),
    FileChange {
        path: String,
        patch: String,
        additions: u64,
        deletions: u64,
    },
}

pub struct Event {
    pub kind: EventKind,
    pub name: String,
    pub session_id: String,
    pub turn_id: Option<String>,
    pub item_id: Option<String>,
    pub payload: Payload,
    pub detail: Option<EventDetail>,
    pub checkpoint: Option<Checkpoint>,
}
