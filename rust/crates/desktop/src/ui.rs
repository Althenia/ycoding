use std::{collections::BTreeMap, sync::Arc};

pub trait Application {
    fn submit(&self, intent: Intent) -> Result<(), &'static str>;
    fn snapshot(&self) -> Arc<State>;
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

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub connection: Connection,
    pub settings: Settings,
    pub page: Page,
    pub sessions: Read<AtRevision<SessionPage>>,
    pub chat: Chat,
    pub workspace: Read<AtRevision<Vec<DisplayRow>>>,
    pub models: Read<AtRevision<ModelCatalog>>,
    pub opened_directory: Option<AtRevision<Directory>>,
    pub send: Option<SendResult>,
    pub notice: Option<String>,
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
    pub pinned: bool,
    pub running: bool,
    pub waiting: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Chat {
    pub session: Option<SessionRow>,
    pub transcript: Read<AtRevision<Vec<Message>>>,
    pub requests: Read<AtRevision<Vec<PendingRequest>>>,
    pub files: Read<AtRevision<Vec<DisplayRow>>>,
    pub directories: Read<AtRevision<Vec<Directory>>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Directory {
    pub path: String,
    pub name: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ModelSource {
    Session(String),
    Directory(Option<String>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModelIdentity {
    pub id: String,
    pub provider_id: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModelProfile {
    pub name: String,
    pub variants: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModelItem {
    pub identity: ModelIdentity,
    pub name: String,
    pub enabled: bool,
    pub variants: Vec<String>,
    pub profiles: Vec<ModelProfile>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModelCatalog {
    pub source: ModelSource,
    pub items: Vec<ModelItem>,
    pub current: Option<ModelIdentity>,
    pub default: Option<ModelIdentity>,
    pub running: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModelChoice {
    pub identity: ModelIdentity,
    pub profile: Option<String>,
    pub variant: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Message {
    pub id: String,
    pub author: String,
    pub text: String,
    pub from_user: bool,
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
}

#[derive(Clone, Debug, PartialEq)]
pub enum RequestKind {
    Permission { allow_always: bool },
    Guardrail { allow_always: bool },
    Form(Vec<FormField>),
    Question(Vec<Question>),
    Review(ReviewKind),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ReviewKind {
    Permission { allow_always: bool },
    Guardrail { allow_always: bool },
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
    pub owner_session_id: String,
    pub request_id: String,
    pub decision: Decision,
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DraftTarget {
    New { directory: Option<String> },
    Existing,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Draft {
    pub revision: u64,
    pub attempt: u64,
    pub ids: DraftIds,
    pub target: DraftTarget,
    pub text: String,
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

#[derive(Clone, Debug, PartialEq)]
pub enum Intent {
    Connect(Selection),
    RetryConnection,
    Disconnect,
    Show(Page),
    FindSessions(String),
    MoreSessions {
        revision: u64,
        cursor: String,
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
    Pin {
        revision: u64,
        session_id: String,
        pinned: bool,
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
    SwitchModel {
        revision: u64,
        session_id: String,
        choice: ModelChoice,
    },
    OpenDirectory {
        revision: u64,
        directory: String,
    },
}
