use crate::feed::{EventFeed, Feed};
use crate::palette::Command;
use crate::{
    decision::{self, Call},
    launch::{Selection, Target, random_hex},
    shell,
    terminal::{self, Editor, Key},
    transcript::{Event, PAGE, Transcript},
    ui::Terminal,
    view, wire,
};
use compio::time::{interval, sleep, timeout};
use futures_util::{
    FutureExt as _, StreamExt as _,
    future::{AbortHandle, Aborted, Either, abortable},
    select,
    stream::FuturesUnordered,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    future::Future,
    io,
    ops::Range,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use ycoding_client::{Client, Error, Location, Scope};

mod member_execution;

struct JoinSet<T> {
    tasks: FuturesUnordered<compio::runtime::JoinHandle<Result<T, Aborted>>>,
}

impl<T: 'static> JoinSet<T> {
    fn new() -> Self {
        Self {
            tasks: FuturesUnordered::new(),
        }
    }

    fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    fn spawn<F>(&mut self, future: F) -> AbortHandle
    where
        F: Future<Output = T> + 'static,
    {
        let (future, handle) = abortable(future);
        self.tasks.push(compio::runtime::spawn(future));
        handle
    }

    fn spawn_blocking<F>(&mut self, f: F) -> AbortHandle
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send,
    {
        self.spawn(async move {
            compio::runtime::spawn_blocking(f)
                .await
                .expect("blocking task failed")
        })
    }

    async fn join_next(&mut self) -> Option<Result<T, compio::runtime::JoinError>> {
        match self.tasks.next().await? {
            Ok(Ok(value)) => Some(Ok(value)),
            Ok(Err(_)) => Some(Err(compio::runtime::JoinError::Cancelled)),
            Err(error) => Some(Err(error)),
        }
    }
}

const RECONNECT: Duration = Duration::from_millis(100);
const MAX_RECONNECT_BACKOFF: Duration = Duration::from_millis(600);
const UPLOAD_RECONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const EVENT_LIMIT: usize = 1024;
const APPROVAL_CATEGORIES: [&str; 3] = ["permissions", "guardrails", "answers"];

type AttentionInitial = see::sync::Receiver<Option<Result<Value, String>>>;

struct PointerPress {
    start: (usize, usize),
    last: (usize, usize),
    size: (usize, usize),
    moved: bool,
    target: PointerTarget,
}

#[derive(Clone, Copy)]
enum TimelineStep {
    By(isize),
    Header(bool),
}

enum PointerTarget {
    Draft(view::ComposerArea, crate::composer_editor::PointerSelection),
    Text(Range<usize>, Range<usize>),
    Transcript { multi: bool },
    None,
}

const MULTI_CLICK: Duration = Duration::from_millis(450);

struct EditorSelectionIdentity {
    location: Location,
    session: Option<String>,
    selection: Value,
}

impl EditorSelectionIdentity {
    fn new(app: &App, selection: &Value) -> Self {
        Self {
            location: app.location.clone(),
            session: app.id.clone(),
            selection: json!({
                "filePath": selection["filePath"],
                "ranges": selection["ranges"],
            }),
        }
    }

    fn matches(&self, app: &App, selection: &Value) -> bool {
        self.location == app.location
            && self.session == app.id
            && same_editor_selection(&self.selection, selection)
    }
}

fn same_editor_selection(left: &Value, right: &Value) -> bool {
    left["filePath"] == right["filePath"] && left["ranges"] == right["ranges"]
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum ListNotice {
    Sessions,
    Shells,
}

pub(crate) struct App {
    pub location: Location,
    pub id: Option<String>,
    pub transcript: Transcript,
    snapshot_cache: ycoding_client::transcript::Cache,
    pub(crate) session_preview: Option<Value>,
    pub(crate) transcript_layout: std::cell::RefCell<view::TranscriptCache>,
    pub(crate) presentation_time: Option<u64>,
    quit_confirmation: Option<(Instant, bool)>,
    pub recall: crate::recall::Recall,
    editor_selection: Option<Value>,
    dismissed_editor_selection: Option<EditorSelectionIdentity>,
    pub editor_sent: bool,
    editor_uncertain: Option<EditorSelectionIdentity>,
    editor_loading: bool,
    editor_connected: bool,
    pub draft: Editor,
    prediction: crate::prediction::State,
    prompt_history: Option<String>,
    history_draft: Option<Editor>,
    pub text_selection: Option<crate::text_selection::Selection>,
    pointer: Option<PointerPress>,
    clicks: Option<(Instant, (usize, usize), u8)>,
    pub(crate) hover: Option<(usize, usize)>,
    pub(crate) message_menu: Option<crate::message_menu::Menu>,
    pending_edit: Option<(String, String, String)>,
    remote_runtime: bool,
    pub system_light: bool,
    pub modal: Modal,
    pub(crate) text_dialog_scroll: usize,
    frontend_package_cache: Option<std::path::PathBuf>,
    frontend_manifests: Vec<crate::frontend_extensions::Manifest>,
    frontend_route: Option<(usize, usize)>,
    pub online: bool,
    reconnect_overlay_at: Option<Instant>,
    pub fresh: bool,
    pub(crate) session_sync_error: Option<String>,
    pub notice: String,
    pub danger: bool,
    list_notices: BTreeMap<ListNotice, String>,
    pub paging: bool,
    pub list: Vec<Value>,
    pub autonomy: Value,
    pub home_autonomy: Value,
    pub autonomy_defaults: Value,
    autonomy_defaults_revision: u64,
    setup_autonomy: BTreeMap<String, VecDeque<Value>>,
    pub models: Vec<Value>,
    model_dialog_serial: u64,
    model_dialog_source: Option<(String, Location, Option<String>)>,
    model_dialog_return: Option<Box<Modal>>,
    pub providers: Vec<Value>,
    pub agents: Vec<Value>,
    pub commands: Vec<Value>,
    pub skill_catalog: Vec<Value>,
    pub branch: Option<String>,
    pub cost_ease: std::cell::Cell<Option<(f64, f64, u64)>>,
    pub subagents: usize,
    pub mcp: Vec<Value>,
    pub todos: Vec<Value>,
    pub rail: crate::rail::State,
    pub(crate) rail_swarm: Option<crate::board::RailSwarm>,
    rail_blockers: crate::board::BlockedHistory,
    pub slash: Option<usize>,
    pub(crate) completion: Option<crate::completion::State>,
    completion_serial: u64,
    completion_job: Option<AbortHandle>,
    pub diagnostics: Option<Value>,
    diagnostics_revision: u64,
    antigravity_context_live: bool,
    pub usage: Option<Value>,
    pub usage_tree: Option<Value>,
    pub preferred_models: BTreeMap<Option<String>, Value>,
    pub preferred_agents: BTreeMap<Option<String>, String>,
    pub catalog: crate::target::Catalog,
    pub terminals: Vec<Value>,
    pub shells: Vec<shell::Shell>,
    pub shell_list_error: Option<String>,
    pub shell_notice: String,
    pub shell_serial: u64,
    pub shell_sync: shell::ShellSync,
    attachment_serial: u64,
    clipboard_serial: u64,
    clipboard_pending: bool,
    pub(crate) clipboard_notice: Option<(String, bool)>,
    pub(crate) pictures: crate::pictures::Pictures,
    scroll_remainder: f64,
    terminal_focused: bool,
    attention_player: crate::attention::Player,
    attention: crate::attention::Sessions,
    attention_initial: BTreeMap<(String, u64), AttentionInitial>,
    scroll_last: Option<Instant>,
    scroll_intervals: std::collections::VecDeque<f64>,
    pub changes: Vec<Value>,
    pub expanded_changes: BTreeSet<crate::terminal::Hit>,
    activity_focus: Option<crate::terminal::Hit>,
    pub child_answer: Editor,
    child_answer_owner: Option<ChildAnswerOwner>,
    child_answer_completed: Option<(String, crate::composer::ChildTarget)>,
    child_answer_revision: u64,
    pub(crate) child_answer_offset: usize,
    pub(crate) child_answer_notice: String,
    pub changes_status: String,
    pub pending_target: Option<String>,
    pub decisions: Vec<decision::Pending>,
    pub(crate) forms_fresh: bool,
    pub(crate) forms_error: Option<String>,
    decision_order: BTreeMap<decision::Identity, u64>,
    decision_arrivals: u64,
    pub decision_draft: Option<DecisionDraft>,
    suppress_decision_enter_repeat: bool,
    pub(crate) collapsed_decision: Option<decision::Identity>,
    review_drafts: BTreeMap<decision::Identity, DecisionDraft>,
    pub receipt: Option<Submission>,
    pub(crate) outbox: VecDeque<Submission>,
    sent_receipts: Vec<Submission>,
    upload: Option<PendingUpload>,
    upload_attempt: u64,
    parked_uploads: BTreeMap<String, (PendingUpload, Submission, String)>,
    parked_outboxes: BTreeMap<String, VecDeque<Submission>>,
    receipt_refreshed: bool,
    pub(crate) send_error: Option<String>,
    send_retry_at: Option<Instant>,
    send_retries: u32,
    pending_create_id: Option<String>,
    pending_create_retry_at: Option<Instant>,
    pending_create_retries: u32,
    pub leader: Option<Instant>,
    pub updates: crate::updates::Updates,
    pub settings: crate::settings::Settings,
    pub keymap: crate::keymap::Keymap,
    pub services: crate::services::State,
    epoch: String,
    busy: Option<Mutation>,
    switching_model: Option<Value>,
    model_failures: BTreeMap<String, (Value, String)>,
    auto_prompt: Option<(String, String, Prompt)>,
    home_copy_prompt: Option<(u64, Prompt)>,
    uncertain: BTreeSet<Identity>,
    autonomy_writes: BTreeMap<Identity, AutonomyFence>,
    read_autonomy_defaults: bool,
    saved: BTreeMap<String, Editor>,
    saved_composers: BTreeMap<String, (crate::composer::State, crate::sheet::View)>,
    saved_previews: BTreeMap<String, Value>,
    views: Views,
    selection: Selection,
    pub actions: crate::actions::State,
    pub composer: crate::composer::State,
    pub drafting: crate::drafting::State,
    pub history: crate::history::State,
    pub navigation: crate::navigate::State,
    pub find: crate::find::State,
    pub skills: crate::skills::State,
    pub browse: crate::browse::State,
    pub(crate) inline_projects: Option<Box<crate::projects::Projects>>,
    inline_project_epoch: u64,
    pub switcher: crate::switcher::State,
    pub dot_thread: Option<crate::dot_thread::State>,
    pub meeting: crate::meeting::State,
    pub voice: crate::voice::Voice,
    pub(crate) sheets: crate::sheet::State,
    hot_press: Option<crate::atelier::Intent>,
    hot_dragged: bool,
    pub(crate) home_focus: Option<usize>,
    pub(crate) home_intro: crate::intro::Intro,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ProjectReads {
    route: bool,
    attention: bool,
}

#[derive(Default)]
pub(crate) enum Modal {
    #[default]
    None,
    Commands(crate::dialog::Select),
    Scrap,
    Agents(crate::dialog::Select),
    Mcp(crate::mcp::Dialog),
    Approval(usize),
    Models {
        selected: usize,
        filter: Editor,
        stage: crate::model::Stage,
    },
    Terminals(usize),
    Shells(usize),
    ShellOutput {
        shell: shell::Shell,
        text: String,
        ansi: shell::EscapeState,
        cursor: u64,
        back: usize,
    },
    Changes {
        selected: usize,
        detail: Option<usize>,
    },
    Sessions(crate::dialog::Select),
    DotThreads(crate::dialog::Select),
    Decisions(usize),
    Decision,
    Pending(usize),
    Help,
    MemberExecution {
        master: Arc<str>,
        rows: Option<Vec<String>>,
    },
    Update(crate::confirm::Confirm),
    Context(usize),
    SessionMemory(crate::session_memory::Memory),
    Attachments(usize),
    AttachmentLoading(u64),
    Image(crate::pictures::Preview),
    Chrome(usize),
    Voice,
    Projects(Box<crate::projects::Projects>),
    Swarm(crate::swarm::Page),
    Meeting,
    Workspaces(Box<crate::workspaces::Workspaces>),
    Usage(Box<crate::usage::Usage>),
    Service(Box<crate::services::Dialog>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DecisionState {
    Active,
    Submitting,
    Syncing,
    StaleLocationForm,
    Uncertain,
    Settled,
}

pub(crate) struct DecisionDraft {
    pub request: decision::Pending,
    pub answer: Editor,
    pub selected: Option<usize>,
    pub scroll: usize,
    pub structured: Option<decision::Structured>,
    feedback: Option<(String, bool)>,
}

impl DecisionDraft {
    fn new(request: decision::Pending) -> Self {
        Self {
            structured: request.structured(),
            feedback: None,
            request,
            answer: Editor::default(),
            selected: None,
            scroll: 0,
        }
    }

    fn control(&self) -> io::Result<Call> {
        let selected = self
            .selected
            .ok_or_else(|| io::Error::other("Choose an action with Tab before confirming"))?;
        let answer = if self.request.actions.get(selected) == Some(&"Reply") {
            match &self.structured {
                Some(structured) => structured.answer()?,
                None => self.answer.text().clone(),
            }
        } else {
            String::new()
        };
        self.request.control(selected, &answer)
    }

    fn matches(&self, pending: &decision::Pending) -> bool {
        self.request.identity == pending.identity
            && self.request.location == pending.location
            && self.request.same_content(pending)
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Identity {
    Decision(decision::Identity),
    ChildAnswer(crate::composer::ChildTarget),
    Pending(String, String),
    Create(String),
    Interrupt(String),
    KillShell(String, String),
    Agent(String, String),
    Autonomy(String, String),
    AutonomyDefault(&'static str, &'static str),
}

fn is_location_form_decision(identity: &Identity) -> bool {
    matches!(identity, Identity::Decision(id) if id.kind == decision::Kind::Form && id.owner_session().is_none())
}

struct AutonomyFence {
    source_epoch: String,
    revision: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Delivery {
    Steer,
    Queue,
}

impl Delivery {
    fn as_str(self) -> &'static str {
        match self {
            Self::Steer => "steer",
            Self::Queue => "queue",
        }
    }
}

#[derive(Clone)]
struct Prompt {
    text: String,
    editor: Editor,
    delivery: Delivery,
    command: Option<(String, String)>,
    skill: Option<String>,
    files: Arc<[crate::clipboard::File]>,
    mentions: Vec<Value>,
    uploaded: Vec<Value>,
    agents: Vec<Value>,
    skills: Vec<Value>,
    stage_files: bool,
    stage_text: bool,
    text_upload: Option<String>,
    editor_done: bool,
}

impl Prompt {
    fn fits_admission(&self, session: &str) -> bool {
        if self.stage_text && self.text.len() > 20 * 1024 * 1024 {
            return false;
        }
        let mut prompt = self.clone();
        if prompt.stage_text {
            prompt.text_upload =
                Some("ycoding-upload://00000000-0000-4000-8000-000000000000".into());
        }
        if prompt.stage_files {
            prompt.uploaded.extend(prompt.files.iter().zip(&prompt.mentions).map(|(file, mention)| {
                json!({"uri":"ycoding-upload://00000000-0000-4000-8000-000000000000","name":file.name,"mention":mention})
            }));
        }
        let call = Submission {
            id: "msg_00000000-0000-4000-8000-000000000000".into(),
            prompt,
            state: SendState::Admitting,
            epoch: String::new(),
            admitted: None,
        }
        .admission(session);
        ycoding_protocol::OPERATIONS
            .iter()
            .find(|op| op.diagnostic_name == call.operation)
            .is_some_and(|op| {
                ycoding_protocol::domain_json::encode(
                    &op.request_type,
                    &wire::encode(call.request),
                    ycoding_protocol::limits::INLINE_BODY_BYTES as usize,
                )
                .is_ok()
            })
    }

    fn from_draft(
        draft: &Editor,
        delivery: Delivery,
        commands: &[Value],
        skills: &[Value],
    ) -> Option<Self> {
        let draft_text = draft.text();
        let text = draft_text.trim();
        if text.is_empty() {
            return None;
        }
        let files = draft.attachments();
        let command = text
            .strip_prefix('/')
            .and_then(|rest| rest.split_once(char::is_whitespace).or(Some((rest, ""))))
            .filter(|(name, _)| !name.is_empty())
            .filter(|(name, _)| draft.permits_command(name))
            .filter(|(name, _)| {
                commands
                    .iter()
                    .any(|command| wire::field(command, "name") == Some(*name))
            })
            .map(|(name, args)| (name.to_owned(), args.trim_start().to_owned()));
        let skill = if command.is_none() && !draft.pasted && files.is_empty() {
            text.strip_prefix('/')
                .and_then(|rest| rest.split_whitespace().next())
                .filter(|name| {
                    skills.iter().any(|skill| {
                        skill["slash"] == true && wire::field(skill, "id") == Some(*name)
                    })
                })
                .map(str::to_owned)
        } else {
            None
        };
        let mentions = draft.attachment_mentions();
        let agents = draft.completed_agents();
        let skills =
            crate::completion::skill_metadata(&draft_text, skills, draft.completed_skills());
        let mut uploaded = draft.references();
        let stage_files = !files.is_empty()
            && match crate::attachment::inline(&draft_text, &uploaded, &files, &mentions) {
                Some(inline) => {
                    uploaded.extend(inline);
                    false
                }
                None => true,
            };
        let mut prompt = Self {
            text: draft_text,
            editor: draft.clone(),
            delivery,
            command,
            skill,
            files: files.into(),
            mentions,
            uploaded,
            agents,
            skills,
            stage_files,
            stage_text: false,
            text_upload: None,
            editor_done: false,
        };
        if prompt.command.is_none()
            && prompt.skill.is_none()
            && !prompt.fits_admission("ses_00000000000000000000000000")
        {
            prompt.stage_text = true;
        }
        Some(prompt)
    }
}

pub(crate) struct Submission {
    pub id: String,
    prompt: Prompt,
    pub state: SendState,
    epoch: String,
    admitted: Option<Value>,
}

struct PendingUpload {
    session: String,
    location: Location,
    restarted: bool,
    job: Option<AbortHandle>,
}

const SEND_RETRY_BASE: Duration = Duration::from_millis(250);
const SEND_RETRY_MAX: Duration = Duration::from_secs(3);

fn send_retry_backoff(retries: u32) -> Duration {
    let shift = retries.min(4);
    (SEND_RETRY_BASE * (1u32 << shift)).min(SEND_RETRY_MAX)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SendState {
    Queued,
    Uploading,
    AwaitingUploadReconnect(Instant),
    Admitting,
    NeedWake,
    Waking,
    Sent,
    Uncertain,
    Rejected,
}

impl Submission {
    pub(crate) fn delivery(&self) -> Delivery {
        self.prompt.delivery
    }

    pub(crate) fn is_sending(&self) -> bool {
        self.state != SendState::Sent
    }

    pub fn text(&self) -> &str {
        self.admitted
            .as_ref()
            .and_then(|item| item["data"]["text"].as_str())
            .unwrap_or(&self.prompt.text)
    }

    pub(crate) fn files(&self) -> Vec<Value> {
        if let Some(files) = self
            .admitted
            .as_ref()
            .and_then(|item| item["data"]["files"].as_array())
        {
            return files.clone();
        }
        self.prompt
            .files
            .iter()
            .zip(&self.prompt.mentions)
            .map(|(file, mention)| json!({"name":file.name,"mime":file.mime,"mention":mention}))
            .collect()
    }

    pub(crate) fn skills(&self) -> &[Value] {
        &self.prompt.skills
    }

    fn matches_user_message(&self, message: &Value) -> bool {
        message["type"] == "user"
            && self
                .admitted
                .as_ref()
                .and_then(|value| value["data"]["text"].as_str())
                .or_else(|| {
                    (self.prompt.command.is_none() && self.prompt.skill.is_none())
                        .then_some(self.prompt.text.as_str())
                })
                .map_or(self.admitted.is_some(), |expected| {
                    message["text"].as_str() == Some(expected)
                })
            && self.matches_files(message)
    }

    fn accept_promoted(&mut self, message: &Value) -> bool {
        if !self.matches_user_message(message) {
            return false;
        }
        let Some(text) = message["text"].as_str() else {
            return false;
        };
        let mut data = json!({"text": text});
        if let Some(files) = message.get("files")
            && !files.is_null()
        {
            data["files"] = files.clone();
        }
        if let Some(admitted) = self.admitted.as_mut() {
            admitted["data"] = data;
        }
        self.state = SendState::Sent;
        true
    }

    fn matches_files(&self, data: &Value) -> bool {
        if self.prompt.command.is_some() {
            if let Some(admitted) = &self.admitted
                && admitted["data"].is_object()
            {
                return admitted["data"]["files"] == data["files"];
            }
            let expected = self.command_files();
            let actual = data["files"].as_array().map_or(&[][..], Vec::as_slice);
            return actual.len() == expected.len()
                && actual.iter().zip(expected).all(|(actual, expected)| {
                    actual["name"] == expected["name"]
                        && (actual["mention"].is_null()
                            || actual["mention"]["text"] == expected["mention"]["text"])
                        && actual["content"]["type"] == "managed"
                        && actual["content"]["bytes"].as_u64().is_some()
                });
        }
        if self.prompt.files.is_empty() {
            return true;
        }
        if let Some(admitted) = &self.admitted
            && admitted["data"].is_object()
        {
            return admitted["data"]["files"] == data["files"];
        }
        let references = self.prompt.editor.references().len();
        data["files"].as_array().is_some_and(|files| {
            files.len() == references + self.prompt.files.len()
                && files[references..]
                    .iter()
                    .zip(self.prompt.files.iter().zip(&self.prompt.mentions))
                    .all(|(actual, (expected, mention))| {
                        actual["name"].as_str() == Some(expected.name.as_str())
                            && actual["mention"] == *mention
                            && actual["content"]["type"] == "managed"
                            && actual["content"]["bytes"].as_u64().is_some()
                    })
        })
    }

    fn command_files(&self) -> Vec<&Value> {
        let mut files = self.prompt.uploaded.iter().collect::<Vec<_>>();
        files.sort_by_key(|file| file["mention"]["start"].as_u64().unwrap_or(u64::MAX));
        files
    }

    fn admission(&self, session: &str) -> Call {
        let mut payload =
            json!({"id":self.id,"resume":false,"delivery":self.prompt.delivery.as_str()});
        let operation = if let Some(skill) = &self.prompt.skill {
            payload = json!({"id":self.id,"skill":skill});
            "session.skill"
        } else if let Some((name, args)) = &self.prompt.command {
            payload["command"] = json!(name);
            payload["arguments"] = json!(args);
            let offset = self.prompt.text.trim_end().len() - args.len();
            let offset = self.prompt.text[..offset].encode_utf16().count() as u64;
            let files = self.command_files();
            if !files.is_empty() {
                payload["files"] = json!(
                    files
                        .into_iter()
                        .map(|file| {
                            let mut file = file.clone();
                            for key in ["start", "end"] {
                                if let Some(position) = file["mention"][key].as_u64() {
                                    file["mention"][key] = json!(position.saturating_sub(offset));
                                }
                            }
                            file
                        })
                        .collect::<Vec<_>>()
                );
            }
            "session.command"
        } else {
            payload["text"] = json!(if self.prompt.stage_text {
                ""
            } else {
                &self.prompt.text
            });
            if let Some(upload) = &self.prompt.text_upload {
                payload["textUpload"] = json!(upload);
            }
            if !self.prompt.uploaded.is_empty() {
                payload["files"] = json!(self.prompt.uploaded);
            }
            if !self.prompt.agents.is_empty() {
                payload["agents"] = json!(self.prompt.agents);
            }
            if !self.prompt.skills.is_empty() {
                payload["metadata"] = json!({"skills":self.prompt.skills});
            }
            "session.prompt"
        };
        session_call(operation, session, payload)
    }

    fn accept(&mut self, session: &str, result: Value) -> bool {
        if self.prompt.skill.is_some() {
            if result["data"]
                .as_object()
                .is_some_and(|data| data.is_empty())
            {
                self.state = SendState::Sent;
                return true;
            }
            self.state = SendState::Uncertain;
            return false;
        }
        let item = &result["data"];
        if wire::field(item, "id") != Some(self.id.as_str())
            || wire::field(item, "sessionID") != Some(session)
            || item["type"] != "user"
            || item["delivery"].as_str() != Some(self.prompt.delivery.as_str())
            || !item["admittedSeq"].is_number()
            || !item["timeCreated"].is_number()
            || self.admitted.as_ref().is_some_and(|admitted| {
                admitted["admittedSeq"].is_number()
                    && (admitted["admittedSeq"] != item["admittedSeq"]
                        || admitted["timeCreated"] != item["timeCreated"])
            })
        {
            self.state = SendState::Uncertain;
            return false;
        }
        if self
            .admitted
            .as_ref()
            .is_none_or(|admitted| admitted["data"].is_null())
        {
            self.admitted = Some(item.clone());
        }
        self.state = SendState::NeedWake;
        true
    }

    fn accept_pending(&mut self, session: &str, item: &Value) -> bool {
        if wire::field(item, "id") != Some(self.id.as_str())
            || wire::field(item, "sessionID") != Some(session)
            || item["type"] != "user"
            || item["delivery"].as_str() != Some(self.prompt.delivery.as_str())
            || !item["data"]["text"].is_string()
            || (self.prompt.command.is_none()
                && item["data"]["text"].as_str() != Some(self.prompt.text.as_str()))
            || !self.matches_files(&item["data"])
            || item["data"]["files"].as_array().is_some_and(|files| {
                files
                    .iter()
                    .any(|file| file["content"]["digest"].as_str().is_none())
            })
        {
            self.state = SendState::Uncertain;
            return false;
        }
        self.admitted = Some(item.clone());
        self.state = SendState::NeedWake;
        true
    }

    fn wake(&self, session: &str, epoch: &str) -> Option<Call> {
        if self.state != SendState::NeedWake || self.epoch != epoch {
            return None;
        }
        let canonical = &self.admitted.as_ref()?["data"];
        if !canonical["text"].is_string() {
            return None;
        }
        let mut payload = canonical.clone();
        if let Some(files) = canonical["files"].as_array() {
            let files: Option<Vec<Value>> = files
                .iter()
                .map(|file| {
                    let digest = file["content"]["digest"].as_str()?;
                    let mut input = json!({"uri":format!("ycoding-attachment://sha256/{digest}")});
                    for key in ["name", "description", "mention"] {
                        if !file[key].is_null() {
                            input[key] = file[key].clone();
                        }
                    }
                    Some(input)
                })
                .collect();
            payload["files"] = json!(files?);
        }
        payload["id"] = json!(self.id);
        payload["resume"] = json!(true);
        payload["delivery"] = json!(self.prompt.delivery.as_str());
        Some(session_call("session.prompt", session, payload))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ChildAnswerOwner {
    epoch: String,
    session: String,
    question: crate::composer::ChildQuestion,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Mutation {
    Create(Identity),
    SwitchModel,
    Admitted,
    EditorContext(Value),
    Woken,
    Control(Identity, &'static str),
    ChildAnswer {
        owner: ChildAnswerOwner,
        revision: u64,
        text: String,
    },
}

enum Settlement {
    Unsent,
    Rejected(String),
    Unknown,
}

impl Settlement {
    fn description(&self) -> &str {
        match self {
            Self::Unsent => "was not sent",
            Self::Rejected(_) => "was refused",
            Self::Unknown => "was not confirmed and will not be retried",
        }
    }
}

enum Reply {
    FrontendManifest(u64, Location, Option<crate::frontend_extensions::Manifest>),
    SyncSnapshot(u64, io::Result<(Value, Option<usize>)>),
    SyncAutonomy(u64, io::Result<Value>),
    SyncControls(u64, io::Result<SessionControls>),
    Decisions(u64, decision::Kind, io::Result<Vec<decision::Pending>>),
    Forms(u64, io::Result<Vec<decision::Pending>>),
    Older(u64, String, io::Result<Value>),
    List(u64, io::Result<Vec<Value>>),
    Changes(u64, io::Result<Vec<Value>>),
    Autonomy(u64, String, io::Result<Value>),
    AutonomyDefaults(u64, io::Result<Value>),
    Models(u64, io::Result<crate::model::ProviderCatalog>),
    ProviderModels(u64, u64, io::Result<crate::model::ProviderCatalog>),
    Terminals(u64, io::Result<Vec<Value>>),
    Shells(u64, io::Result<Vec<shell::Shell>>),
    Output(u64, u64, io::Result<shell::Output>),
    VerifyKill(u64, u64, shell::Shell, io::Result<Value>),
    Write(u64, Mutation, Option<Location>, Result<Value, Settlement>),
    Chrome(u64, Chrome),
    Completion(
        Location,
        u64,
        (
            Result<Vec<crate::completion::Entry>, String>,
            Vec<crate::completion::Entry>,
        ),
    ),
    Accounting(
        u64,
        String,
        u64,
        Option<Value>,
        Option<Value>,
        Option<Value>,
    ),
    ProjectBrief(u64, Result<ycoding_client::project::Brief, String>),
    RailSwarm(u64, String, String, String, Result<Value, String>),
    Recall(u64, String, io::Result<crate::recall::Recall>),
    Editor(String, Result<Option<Value>, String>),
    Link(io::Result<crate::services::OpenLinkOutcome>),
    EditorSent(u64, String, String, Value, Box<Prompt>, io::Result<Value>),
    EditorSocketClosed,
    Attention(
        String,
        String,
        String,
        String,
        Value,
        u64,
        io::Result<Value>,
    ),
    AttentionInitial,
    AttentionProjects(u64, Result<crate::projects::Snapshot, String>),
    AttentionSettled(String, String, u64, bool, io::Result<Value>),
    AttentionFailure(String, String, u64, Value, io::Result<Value>),
    MemberExecution(Arc<str>, Result<Vec<String>, String>),
    ProjectWrite(crate::projects::Write, Result<Option<String>, String>),
    InlineProjectWrite(
        u64,
        String,
        String,
        crate::projects::Write,
        Result<Option<String>, String>,
    ),
    Inventory(u64, bool, Result<InventoryPage, String>),
    Recent(u64, String, Result<Vec<String>, String>),
    Act(u64, String, crate::actions::Op, Result<Value, String>),
    Composer(u64, crate::composer::Outcome),
    Drafting(crate::drafting::Outcome),
    Usage(crate::usage::Response),
    Mcp(u64, Result<Vec<Value>, String>),
    McpToggle(u64, String, Result<(), String>),
    Service(crate::services::Response),
    History(crate::history::Done),
    Todos(u64, String, io::Result<Value>),
    WorkspaceWrite(
        crate::workspaces::Write,
        String,
        String,
        Result<(), crate::workspaces::WriteError>,
    ),
    Navigate(u64, crate::navigate::Outcome),
    System(crate::system::Outcome),
    RenderTelemetry,
    Skills(u64, crate::skills::Outcome),
    Switcher(u64, crate::switcher::Outcome),
    DotThread(crate::dot_thread::Outcome),
    Meeting(crate::meeting::Outcome),
    Integrations(u64, io::Result<Value>),
    Attachment(String, String, u64, io::Result<Vec<u8>>),
    Picture(String, String, io::Result<Vec<u8>>),
    Clipboard(
        u64,
        String,
        Option<String>,
        io::Result<crate::clipboard::Content>,
    ),
    ClipboardText(io::Result<Option<String>>),
    Uploaded(u64, io::Result<Vec<Value>>),
}

type InventoryPage = (Vec<crate::workspaces::Entry>, Option<String>);

struct Chrome {
    branch: Option<Option<String>>,
    agents: Option<Vec<Value>>,
    catalog: io::Result<crate::model::ProviderCatalog>,
    commands: Option<Vec<Value>>,
    skills: Option<Vec<Value>>,
    default: Option<Value>,
}

async fn chrome(client: &Client, location: &Location) -> Chrome {
    let list = |operation: &'static str| {
        let client = client.clone();
        let location = location.clone();
        async move {
            wire::read(
                &client,
                operation,
                Scope::Location(location),
                json!({"query":{}}),
            )
            .await
            .ok()
        }
    };
    let (branch, agents, catalog, default, commands, skills) = futures_util::join!(
        list("vcs.branch"),
        list("agent.list"),
        crate::model::refresh_provider_catalog(client, location),
        list("model.default"),
        list("command.list"),
        list("skill.list"),
    );
    let items = |value: Option<Value>| {
        value.and_then(|mut value| value["data"].as_array_mut().map(std::mem::take))
    };
    Chrome {
        branch: branch.map(|value| wire::field(&value["data"], "current").map(str::to_owned)),
        agents: items(agents),
        catalog,
        commands: items(commands),
        skills: items(skills),
        default: default.map(|mut value| value["data"]["selection"].take()),
    }
}

async fn accounting(client: &Client, session_gen: u64, id: String, revision: u64) -> Reply {
    let read = |operation: &'static str, query: Option<Value>| {
        let client = client.clone();
        let id = id.clone();
        async move {
            let mut input = json!({"params":{"sessionID":id}});
            if let Some(query) = query {
                input["query"] = query;
            }
            wire::read(&client, operation, Scope::Session(id.clone()), input)
                .await
                .ok()
                .map(|mut value| value["data"].take())
        }
    };
    let (diagnostics, usage, tree) = futures_util::join!(
        read("session.diagnostics", None),
        read("session.usage", Some(json!({"scope":"session"}))),
        read("session.usage", Some(json!({"scope":"subtree"})))
    );
    Reply::Accounting(
        session_gen,
        id,
        revision,
        diagnostics,
        usage.filter(Value::is_object),
        tree.filter(Value::is_object),
    )
}

struct SessionControls {
    pending: Vec<Value>,
    running: bool,
}

/// Recently visited Sessions whose last view is shown again while a switch back synchronizes.
const VIEW_CACHE: usize = 8;

struct SessionView {
    id: String,
    location: Location,
    epoch: String,
    transcript: Transcript,
    layout: view::TranscriptCache,
    autonomy: Value,
    todos: Vec<Value>,
    shells: Vec<shell::Shell>,
    subagents: usize,
}

/// Least recently visited first; bounded by `VIEW_CACHE`.
#[derive(Default)]
struct Views(VecDeque<SessionView>);

impl Views {
    fn park(&mut self, view: SessionView) {
        self.0.retain(|cached| cached.id != view.id);
        if self.0.len() == VIEW_CACHE {
            self.0.pop_front();
        }
        self.0.push_back(view);
    }

    fn take(&mut self, id: &str, location: &Location, epoch: &str) -> Option<SessionView> {
        let index = self.0.iter().position(|view| view.id == id)?;
        self.0
            .remove(index)
            .filter(|view| view.location == *location && view.epoch == epoch)
    }

    fn clear(&mut self) {
        self.0.clear();
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.0.len()
    }
}

fn is_ephemeral_delta(event: &Value) -> bool {
    event.get("durable").is_none()
        && matches!(
            wire::field(event, "type"),
            Some(
                "session.text.delta"
                    | "session.reasoning.delta"
                    | "session.tool.input.delta"
                    | "session.tool.progress"
            )
        )
}

#[derive(Default)]
struct Backlog {
    events: Vec<Value>,
    durable: usize,
    deltas: usize,
    gap: bool,
}

impl Backlog {
    fn hold(&mut self, event: Value) {
        if self.gap {
            return;
        }
        if is_ephemeral_delta(&event) {
            if self.deltas < EVENT_LIMIT {
                self.deltas += 1;
                self.events.push(event);
            }
            return;
        }
        if self.durable >= EVENT_LIMIT {
            self.gap();
            return;
        }
        self.durable += 1;
        self.events.push(event);
    }

    fn gap(&mut self) {
        self.events.clear();
        self.durable = 0;
        self.deltas = 0;
        self.gap = true;
    }

    fn release(&mut self) -> Option<Vec<Value>> {
        let events = std::mem::take(&mut self.events);
        self.durable = 0;
        self.deltas = 0;
        (!std::mem::take(&mut self.gap)).then_some(events)
    }
}

#[derive(Default)]
struct SessionSync {
    serial: u64,
    snapshot: bool,
    autonomy: Option<io::Result<Value>>,
    controls: Option<io::Result<SessionControls>>,
}

impl SessionSync {
    fn accepts(sync: &mut Option<Self>, serial: u64) -> Option<&mut Self> {
        sync.as_mut().filter(|sync| sync.serial == serial)
    }

    fn ready_autonomy(&self) -> Option<&Value> {
        if !self.snapshot {
            return None;
        }
        self.autonomy.as_ref()?.as_ref().ok()
    }

    fn settlement(&mut self) -> Option<io::Result<(Value, SessionControls)>> {
        if !self.snapshot {
            return None;
        }
        self.controls.as_ref()?;
        let autonomy = self.autonomy.take()?;
        let controls = self.controls.take()?;
        Some(autonomy.and_then(|autonomy| controls.map(|controls| (autonomy, controls))))
    }
}

#[derive(Default)]
struct DecisionRead {
    active: bool,
    invalidated: bool,
    result: Option<Result<(), String>>,
}

impl DecisionRead {
    fn start(&mut self) -> bool {
        if self.active || self.result.is_some() {
            return false;
        }
        self.active = true;
        self.invalidated = false;
        true
    }

    fn invalidate(&mut self) {
        self.result = None;
        self.invalidated = true;
    }

    fn settle<T>(&mut self, result: io::Result<T>) -> Option<T> {
        self.active = false;
        if self.invalidated {
            return None;
        }
        self.result = Some(result.as_ref().map(|_| ()).map_err(ToString::to_string));
        result.ok()
    }

    fn retry_failed(&mut self) {
        if matches!(self.result, Some(Err(_))) {
            self.invalidate();
        }
    }
}

enum Action {
    None,
    Quit,
    Switch(String),
    List,
    Models,
    Autonomy,
    Terminals,
    Inspect(String),
    Shells,
    Output,
    VerifyKill,
    Changes,
    Older,
    Refresh,
    RefreshForms,
    Create(Option<Prompt>),
    Send(#[cfg_attr(not(test), allow(dead_code))] Prompt),
    RetrySend,
    Control(Identity, Call, &'static str),
    Projects,
    MemberExecution(Arc<str>, &'static str),
    ProjectWrite(crate::projects::Write),
    InlineProjectWrite(crate::projects::Write),
    Workspaces(crate::workspaces::Load),
    WorkspaceWrite(crate::workspaces::Write, String, String),
    Home(String),
    Landing,
    Act(crate::actions::Op),
    Composer(crate::composer::Op),
    Drafting(crate::drafting::Op),
    Editor,
    Usage(Vec<crate::usage::Request>),
    Mcp,
    McpToggle(String, &'static str),
    Copy(String),
    OpenUrl(String),
    Attachment(String, u64),
    Clipboard,
    ClipboardText,
    Service(Vec<crate::services::Request>),
    AntigravityLogin,
    History(crate::history::Op),
    Clip(crate::history::Clip),
    Navigate(crate::navigate::Op),
    System(crate::system::Op),
    Skills(crate::skills::Op),
    Manage(crate::switcher::Op),
    DotThread(crate::dot_thread::Op),
    Integrations,
    StartVoice,
    Suspend,
}

pub(crate) fn selection_copy_key(key: &Key, macos: bool) -> bool {
    matches!(key, Key::Ctrl('c') | Key::CtrlCPress)
        || matches!(key, Key::Chord(name, mods) if name == "c" && (mods.ctrl || (macos && (mods.command || mods.alt))))
}

pub(crate) fn context_estimate_prefix(diagnostics: &Value) -> &'static str {
    if diagnostics["model"]["providerID"] == "anthropic"
        && diagnostics["cache"]["mechanism"] == "provider-reported"
    {
        "~"
    } else {
        ""
    }
}

pub(crate) fn antigravity_context_conflicts(diagnostics: &Value, model: &Value) -> bool {
    diagnostics["model"]["providerID"] == "antigravity"
        && model.is_object()
        && ["providerID", "id", "variant", "profile"]
            .iter()
            .any(|key| model[*key] != diagnostics["model"][*key])
}

enum OutboxDispatch {
    None,
    CreateSession,
    AdmitHead(String),
    Wake(Call),
    Sync,
}

impl App {
    fn accounting_event(&mut self, event: &Value) -> bool {
        let data = &event["data"];
        if wire::field(data, "sessionID") != self.id.as_deref() || self.id.is_none() {
            return false;
        }
        let antigravity = self
            .diagnostics
            .as_ref()
            .is_some_and(|value| value["model"]["providerID"] == "antigravity");
        let kind = wire::field(event, "type");
        if kind == Some("session.diagnostics.updated") {
            self.diagnostics_revision = self.diagnostics_revision.wrapping_add(1);
            self.diagnostics = Some(data["diagnostics"].clone()).filter(Value::is_object);
            self.antigravity_context_live =
                data["diagnostics"]["model"]["providerID"] == "antigravity";
            return false;
        }
        if kind == Some("session.usage.updated") {
            if self.transcript.info.is_object() {
                self.transcript.info["cost"] = data["cost"].clone();
                self.transcript.info["tokens"] = data["tokens"].clone();
            }
            return true;
        }
        let clear = match kind {
            Some("session.step.ended" | "session.step.failed") => {
                event["metadata"]["ycoding.contextUsed"].as_u64().is_none()
            }
            Some(
                "session.revert.staged"
                | "session.revert.cleared"
                | "session.revert.committed"
                | "session.compaction.ended",
            ) => true,
            Some("session.model.selected" | "session.step.rerouted")
                if self
                    .diagnostics
                    .as_ref()
                    .is_some_and(|value| antigravity_context_conflicts(value, &data["model"])) =>
            {
                true
            }
            _ => return false,
        };
        self.diagnostics_revision = self.diagnostics_revision.wrapping_add(1);
        self.antigravity_context_live = false;
        if antigravity && clear {
            self.diagnostics = None;
        }
        !matches!(
            kind,
            Some("session.model.selected" | "session.step.rerouted")
        )
    }

    fn accept_accounting(
        &mut self,
        revision: u64,
        diagnostics: Option<Value>,
        usage: Option<Value>,
        tree: Option<Value>,
    ) {
        if revision == self.diagnostics_revision
            && !self.antigravity_context_live
            && let Some(diagnostics) = diagnostics
        {
            self.diagnostics = Some(diagnostics).filter(Value::is_object);
        }
        if let Some(usage) = usage.filter(Value::is_object) {
            self.usage = Some(usage);
        }
        if let Some(tree) = tree.filter(Value::is_object) {
            self.usage_tree = Some(tree)
                .filter(|tree| matches!(tree["scope"].as_str(), Some("family" | "subtree")));
        }
    }

    pub(crate) fn usage_summary(&self) -> Option<&Value> {
        self.usage
            .as_ref()
            .filter(|value| {
                value.is_object() && (value["scope"].is_null() || value["scope"] == "session")
            })
            .or_else(|| {
                self.diagnostics
                    .as_ref()
                    .map(|value| &value["requests"])
                    .filter(|value| {
                        value.is_object()
                            && (value["scope"].is_null() || value["scope"] == "session")
                    })
            })
    }

    pub(crate) fn backend_epoch(&self) -> &str {
        &self.epoch
    }

    pub(crate) fn child_answer_submitted(&self) -> bool {
        self.answer_question()
            .is_some_and(|question| self.child_answer_done(&question.target))
    }

    pub(crate) fn child_answer_done(&self, target: &crate::composer::ChildTarget) -> bool {
        self.child_answer_completed
            .as_ref()
            .is_some_and(|(epoch, done)| *epoch == self.epoch && done == target)
    }

    pub(crate) fn refresh_child_answer(&mut self) {
        if self
            .child_answer_completed
            .as_ref()
            .is_some_and(|(epoch, target)| {
                *epoch != self.epoch
                    || crate::composer::child_question(self, &target.parent, &target.child)
                        .is_none_or(|question| question.target != *target)
            })
        {
            self.child_answer_completed = None;
        }
    }

    pub(crate) fn child_answer_blocked(&self) -> bool {
        self.decisions
            .iter()
            .any(|item| item.blocks_prompt() || item.location.is_some())
    }

    pub(crate) fn answer_question(&self) -> Option<crate::composer::ChildQuestion> {
        if self.child_answer_blocked() || crate::composer::visible(self).is_some() {
            return None;
        }
        self.child_answer_owner
            .as_ref()
            .map(|owner| owner.question.clone())
            .or_else(|| crate::composer::worker_question(self))
    }

    pub(crate) fn inline_child_answer(&self) -> bool {
        self.child_answer_owner
            .as_ref()
            .is_some_and(|owner| owner.session == owner.question.target.parent)
    }

    pub(crate) fn child_answer_stale(&self) -> bool {
        self.child_answer_owner
            .as_ref()
            .is_some_and(|owner| !self.current_child_answer(owner))
    }

    fn current_child_answer(&self, owner: &ChildAnswerOwner) -> bool {
        let target = &owner.question.target;
        self.id.as_ref() == Some(&owner.session)
            && self.epoch == owner.epoch
            && crate::composer::child_question(self, &target.parent, &target.child)
                .is_some_and(|question| question.target == *target)
    }

    pub(crate) fn reconcile_child_answers(&mut self) {
        let Some(page) = &self.composer.page else {
            return;
        };
        self.uncertain.retain(|identity| match identity {
            Identity::ChildAnswer(target) => {
                target.parent != page.parent
                    || !page
                        .tasks
                        .iter()
                        .any(|task| wire::field(task, "sessionID") == Some(target.child.as_str()))
            }
            _ => true,
        });
    }

    fn clear_child_answer(&mut self) {
        self.child_answer_owner = None;
        self.child_answer.clear();
        self.child_answer_revision += 1;
        self.child_answer_offset = 0;
        self.child_answer_notice.clear();
    }

    fn activate_child_answer(&mut self, question: crate::composer::ChildQuestion) {
        let Some(session) = self.id.clone() else {
            return;
        };
        self.clear_child_answer();
        self.child_answer_owner = Some(ChildAnswerOwner {
            epoch: self.epoch.clone(),
            session,
            question,
        });
    }

    fn open_child_answer(&mut self, target: &crate::composer::ChildTarget) -> Action {
        if !self.child_answer_blocked()
            && self.id.as_ref() == Some(&target.parent)
            && let Some(question) =
                crate::composer::child_question(self, &target.parent, &target.child)
            && question.target == *target
            && !self.child_answer_done(target)
        {
            self.activate_child_answer(question);
            self.composer.tab = None;
            self.slash = None;
            self.activity_focus = None;
            self.leader = None;
        }
        Action::None
    }

    fn edit_child_answer(&mut self, key: &Key, size: (usize, usize)) -> Option<Action> {
        use crate::composer_editor::DraftEdit;

        if self.child_answer_blocked() && self.child_answer_owner.is_some() && *key == Key::Enter {
            self.review_oldest();
            return Some(Action::None);
        }
        let question = self.answer_question()?;
        let closes = self.child_answer_owner.is_some() && *key == Key::Escape;
        if closes {
            self.leader = None;
            self.clear_child_answer();
            return Some(Action::None);
        }
        if matches!(key, Key::PageUp | Key::PageDown) {
            let (rows, total) = view::child_question_viewport(self, size, &question);
            let max = total.saturating_sub(rows);
            self.child_answer_offset = if *key == Key::PageUp {
                self.child_answer_offset.min(max).saturating_sub(rows)
            } else {
                self.child_answer_offset.saturating_add(rows).min(max)
            };
            return Some(Action::None);
        }
        if self
            .leader
            .is_some_and(|when| when.elapsed() > self.settings.leader_timeout())
        {
            self.leader = None;
        }
        let uses_leader = self.keymap.child_answer_uses_leader();
        if uses_leader && self.keymap.leader(key) {
            self.leader = Some(Instant::now());
            return Some(Action::None);
        }
        let leader = uses_leader && self.leader.is_some();
        let commands = self.keymap.commands(leader, key);
        let newline = commands.contains(&"input_newline");
        let submit =
            !newline && (commands.contains(&"input_submit") || commands.contains(&"prompt_submit"));
        let editor_action = [
            ("input_undo", DraftEdit::Undo),
            ("input_redo", DraftEdit::Redo),
            ("input_word_forward", DraftEdit::Forward),
            ("input_word_backward", DraftEdit::Backward),
            ("input_delete_word_forward", DraftEdit::DeleteForward),
        ]
        .into_iter()
        .find_map(|(name, edit)| commands.contains(&name).then_some(edit));
        let bound = newline || submit || editor_action.is_some();
        if leader && !bound && !self.inline_child_answer() {
            return None;
        }
        if leader {
            self.leader = None;
            if !bound {
                return Some(Action::None);
            }
        }
        if !bound
            && !matches!(
                key,
                Key::Enter
                    | Key::Char(_)
                    | Key::Paste(_)
                    | Key::Backspace
                    | Key::Delete
                    | Key::Newline
                    | Key::Left
                    | Key::Right
                    | Key::Home
                    | Key::End
                    | Key::Up
                    | Key::Down
                    | Key::Ctrl('a' | 'b' | 'e' | 'f' | 'k' | 'u' | 'w')
            )
        {
            return (self.inline_child_answer() && !matches!(key, Key::Click { .. }))
                .then_some(Action::None);
        }
        if self.child_answer_submitted() && (submit || self.child_answer_owner.is_none()) {
            return Some(Action::None);
        }
        if self.child_answer_owner.is_none() {
            self.activate_child_answer(question);
        }
        if !submit {
            let before = self.child_answer.text();
            if newline {
                self.child_answer.edit(Key::Newline);
            } else if let Some(edit) = editor_action {
                self.child_answer.edit_bound(edit);
            } else if !matches!(key, Key::Enter | Key::Newline) {
                self.child_answer.edit(key.clone());
            }
            if self.child_answer.text() != before {
                self.child_answer_revision += 1;
            }
            return Some(Action::None);
        }
        let text = self.child_answer.text();
        if text.trim().is_empty() || self.child_answer_stale() {
            return Some(Action::None);
        }
        let target = self.child_answer_owner.as_ref()?.question.target.clone();
        Some(Action::Control(
            Identity::ChildAnswer(target.clone()),
            Call {
                operation: "session.subagent.answer",
                scope: Scope::Session(target.parent.clone()),
                request: json!({"params":{"parentID":target.parent,"childID":target.child,"questionID":target.question},"payload":{"text":text}}),
            },
            "Answer",
        ))
    }

    fn settle_child_answer(
        &mut self,
        owner: &ChildAnswerOwner,
        revision: u64,
        text: &str,
        result: Result<Value, Settlement>,
    ) -> bool {
        if !matches!(
            &self.busy,
            Some(Mutation::ChildAnswer { owner: sent_owner, revision: sent_revision, text: sent_text })
                if sent_owner == owner && *sent_revision == revision && sent_text == text
        ) || self.epoch != owner.epoch
            || self.id.as_ref() != Some(&owner.session)
        {
            return false;
        }
        self.busy = None;
        if matches!(result, Err(Settlement::Unknown)) {
            self.uncertain
                .insert(Identity::ChildAnswer(owner.question.target.clone()));
            crate::composer::invalidate(self);
        }
        let current = self.current_child_answer(owner);
        if result.is_ok() {
            crate::composer::invalidate(self);
            if current {
                self.child_answer_completed =
                    Some((owner.epoch.clone(), owner.question.target.clone()));
            }
        }
        if self.child_answer_owner.as_ref() != Some(owner) || !current {
            return result.is_ok();
        }
        let edited = self.child_answer_revision != revision;
        match result {
            Ok(_) => {
                if self.child_answer.text() != text {
                    self.child_answer_notice = "Answer accepted · later edits retained".into();
                } else {
                    self.clear_child_answer();
                }
                self.status("Answer accepted", false);
                true
            }
            Err(_) if edited => false,
            Err(error) => {
                self.child_answer_notice = match &error {
                    Settlement::Rejected(message) => terminal::safe(message),
                    _ => format!("Answer {}", error.description()),
                };
                self.status(self.child_answer_notice.clone(), true);
                true
            }
        }
    }

    fn paste_content(&mut self, content: crate::clipboard::Content) {
        match content {
            crate::clipboard::Content::Files(files) => self.draft.attach(files),
            crate::clipboard::Content::Text(text) => {
                self.draft.paste(text, self.settings.paste_summary())
            }
            crate::clipboard::Content::Empty => {}
        }
        self.sync_slash(true);
    }

    fn clipboard_settled(
        &mut self,
        epoch: &str,
        id: &Option<String>,
        result: io::Result<crate::clipboard::Content>,
    ) {
        if self.epoch != epoch || &self.id != id {
            return;
        }
        self.clipboard_pending = false;
        self.clipboard_notice = None;
        match result {
            Ok(content) => self.paste_content(content),
            Err(error) => {
                self.clipboard_notice = Some((format!("Clipboard read failed: {error}"), true))
            }
        }
    }

    fn clipboard_binding(&self, commands: &[&str]) -> bool {
        commands.contains(&"input_paste") && self.draft_focused()
    }

    fn draft_focused(&self) -> bool {
        self.rail.menu.is_none()
            && !self.rail.sessions.as_ref().is_some_and(|s| s.focused)
            && matches!(self.modal, Modal::None)
            && (self.id.is_none()
                || self.sheets.view == crate::sheet::View::Focus
                || self.sheets.composing)
            && self.activity_focus.is_none()
            && !crate::find::engaged(self)
            && !crate::composer::worker(self)
            && crate::composer::visible(self).is_none()
    }

    fn read_clipboard(&mut self) -> Action {
        if self.clipboard_pending {
            return Action::None;
        }
        self.clipboard_serial = self.clipboard_serial.wrapping_add(1);
        self.clipboard_pending = true;
        self.clipboard_notice = Some(("Reading clipboard… · Esc cancel".into(), false));
        Action::Clipboard
    }

    fn begin_submission(&mut self, mut submission: Submission, release_draft: bool) {
        self.receipt_refreshed = false;
        self.send_error = None;
        self.send_retry_at = None;
        self.send_retries = 0;
        if release_draft
            && self.draft.text() == submission.prompt.text
            && self.draft.attachments() == *submission.prompt.files
            && self.draft.references() == submission.prompt.editor.references()
        {
            self.draft.clear();
            self.prompt_history = None;
            self.history_draft = None;
        }
        self.upload = None;
        if (submission.prompt.stage_files || submission.prompt.stage_text)
            && let Some(session) = self.id.clone()
        {
            submission.state = SendState::Uploading;
            self.upload_attempt = self.upload_attempt.wrapping_add(1);
            self.upload = Some(PendingUpload {
                session,
                location: self.location.clone(),
                restarted: false,
                job: None,
            });
        }
        self.receipt = Some(submission);
        self.busy = Some(Mutation::Admitted);
    }

    pub(crate) fn local_submissions(&self) -> impl Iterator<Item = &Submission> {
        self.sent_receipts
            .iter()
            .chain(self.receipt.iter())
            .chain(self.outbox.iter())
    }

    pub(crate) fn has_local_submissions(&self) -> bool {
        !self.sent_receipts.is_empty() || self.receipt.is_some() || !self.outbox.is_empty()
    }

    pub(crate) fn has_unsent_submissions(&self) -> bool {
        self.receipt.as_ref().is_some_and(Submission::is_sending) || !self.outbox.is_empty()
    }

    pub(crate) fn submission(&self, id: &str) -> Option<&Submission> {
        self.local_submissions().find(|item| item.id == id)
    }

    pub(crate) fn is_submission_sending(&self, id: &str) -> bool {
        self.submission(id).is_some_and(Submission::is_sending)
    }

    fn schedule_send_retry(&mut self, now: Instant) {
        let delay = send_retry_backoff(self.send_retries);
        self.send_retries = self.send_retries.saturating_add(1);
        self.send_retry_at = Some(now + delay);
    }

    fn enqueue_submission(&mut self, submission: Submission) {
        if self.draft.text() == submission.prompt.text
            && self.draft.attachments() == *submission.prompt.files
            && self.draft.references() == submission.prompt.editor.references()
        {
            self.draft.clear();
            self.prompt_history = None;
            self.history_draft = None;
        }
        if self.receipt.is_none() {
            self.receipt = Some(submission);
            self.send_retry_at = None;
            self.send_retries = 0;
        } else if self
            .receipt
            .as_ref()
            .is_some_and(|receipt| receipt.state == SendState::Sent)
            && self.outbox.is_empty()
        {
            if let Some(sent) = self.receipt.take()
                && self.transcript.find(&sent.id).is_none()
                && self.transcript.pending(&sent.id).is_none()
            {
                self.sent_receipts.push(sent);
            }
            self.receipt = Some(submission);
            self.send_retry_at = None;
            self.send_retries = 0;
        } else {
            self.outbox.push_back(submission);
        }
    }

    fn promote_outbox(&mut self) {
        self.sent_receipts.retain(|item| {
            self.transcript.find(&item.id).is_none() && self.transcript.pending(&item.id).is_none()
        });
        if self.receipt.is_none() {
            if let Some(next) = self.outbox.pop_front() {
                self.receipt = Some(next);
                self.receipt_refreshed = false;
                self.send_error = None;
                self.send_retry_at = None;
                self.send_retries = 0;
            }
        } else if self
            .receipt
            .as_ref()
            .is_some_and(|receipt| receipt.state == SendState::Sent)
            && !self.outbox.is_empty()
        {
            if let Some(sent) = self.receipt.take()
                && self.transcript.find(&sent.id).is_none()
                && self.transcript.pending(&sent.id).is_none()
            {
                self.sent_receipts.push(sent);
            }
            self.receipt = self.outbox.pop_front();
            self.receipt_refreshed = false;
            self.send_error = None;
            self.send_retry_at = None;
            self.send_retries = 0;
        }
    }

    fn park_outbox(&mut self) {
        self.settle_model_switch(Err(Settlement::Unknown));
        let Some(session) = self.id.clone() else {
            return;
        };
        self.park_upload();
        let mut queue = VecDeque::new();
        if let Some(mut receipt) = self.receipt.take()
            && receipt.state != SendState::Sent
        {
            if matches!(receipt.state, SendState::Admitting | SendState::Waking) {
                receipt.state = SendState::Uncertain;
            }
            queue.push_back(receipt);
        }
        queue.append(&mut self.outbox);
        if !queue.is_empty() {
            self.parked_outboxes.insert(session, queue);
        }
    }

    fn restore_outbox(&mut self, id: &str) {
        if let Some(mut queue) = self.parked_outboxes.remove(id) {
            if self.receipt.is_none() {
                self.receipt = queue.pop_front();
            }
            self.outbox.extend(queue);
            self.send_retry_at = None;
            self.send_retries = 0;
        }
    }

    fn prepare_retry_head(&mut self, now: Instant) -> OutboxDispatch {
        self.promote_outbox();
        if !self.can_write() {
            return OutboxDispatch::None;
        }
        if self.id.is_none() {
            if self.has_unsent_submissions()
                && crate::target::is_ready(self)
                && self.pending_create_retry_at.is_none_or(|at| now >= at)
            {
                return OutboxDispatch::CreateSession;
            }
            return OutboxDispatch::None;
        }
        if self.has_blocking_decision() || self.transcript.info["time"]["archived"].is_number() {
            return OutboxDispatch::None;
        }
        let Some(session) = self.id.clone() else {
            return OutboxDispatch::None;
        };
        let Some(state) = self.receipt.as_ref().map(|r| r.state) else {
            return OutboxDispatch::None;
        };
        match state {
            SendState::Queued => {
                if self.model_switch_problem().is_some()
                    || self.send_retry_at.is_some_and(|at| now < at)
                {
                    return OutboxDispatch::None;
                }
                OutboxDispatch::AdmitHead(session)
            }
            SendState::NeedWake => {
                if self.send_retry_at.is_some_and(|at| now < at) {
                    return OutboxDispatch::None;
                }
                if let Some(receipt) = self.receipt.as_mut() {
                    if let Some(call) = receipt.wake(&session, &self.epoch) {
                        receipt.state = SendState::Waking;
                        self.busy = Some(Mutation::Woken);
                        return OutboxDispatch::Wake(call);
                    }
                    if receipt
                        .admitted
                        .as_ref()
                        .is_some_and(|admitted| admitted["data"].is_null())
                    {
                        return OutboxDispatch::Sync;
                    }
                }
                OutboxDispatch::None
            }
            SendState::Uncertain => {
                if self.upload.is_some() {
                    return OutboxDispatch::None;
                }
                if !self.receipt_refreshed {
                    return OutboxDispatch::Sync;
                }
                if self.send_retry_at.is_some_and(|at| now < at) {
                    return OutboxDispatch::None;
                }
                let can_retry = self.retry_allowed()
                    || self.receipt.as_ref().is_some_and(|receipt| {
                        receipt.prompt.skill.is_some()
                            && self.transcript.find(&receipt.id).is_none()
                    });
                if !can_retry {
                    return OutboxDispatch::None;
                }
                let Some(receipt) = self.receipt.as_mut() else {
                    return OutboxDispatch::None;
                };
                receipt.epoch = self.epoch.clone();
                self.send_error = None;
                self.send_retry_at = None;
                if receipt.admitted.is_some() {
                    receipt.state = SendState::NeedWake;
                    if let Some(call) = receipt.wake(&session, &self.epoch) {
                        receipt.state = SendState::Waking;
                        self.busy = Some(Mutation::Woken);
                        return OutboxDispatch::Wake(call);
                    }
                    OutboxDispatch::None
                } else {
                    if receipt.prompt.stage_files {
                        receipt.prompt.uploaded = receipt.prompt.editor.references();
                    }
                    if receipt.prompt.stage_text {
                        receipt.prompt.text_upload = None;
                    }
                    receipt.state = SendState::Queued;
                    OutboxDispatch::AdmitHead(session)
                }
            }
            SendState::Rejected => {
                if self.send_retry_at.is_none_or(|at| now < at) {
                    return OutboxDispatch::None;
                }
                if self.upload.as_ref().is_some_and(|upload| {
                    self.id.as_ref() != Some(&upload.session) || self.location != upload.location
                }) {
                    return OutboxDispatch::None;
                }
                let Some(receipt) = self.receipt.as_mut() else {
                    return OutboxDispatch::None;
                };
                receipt.epoch = self.epoch.clone();
                self.send_error = None;
                self.send_retry_at = None;
                if receipt.admitted.is_some() {
                    receipt.state = SendState::NeedWake;
                    if let Some(call) = receipt.wake(&session, &self.epoch) {
                        receipt.state = SendState::Waking;
                        self.busy = Some(Mutation::Woken);
                        return OutboxDispatch::Wake(call);
                    }
                    OutboxDispatch::None
                } else {
                    if receipt.prompt.stage_files {
                        receipt.prompt.uploaded = receipt.prompt.editor.references();
                    }
                    if receipt.prompt.stage_text {
                        receipt.prompt.text_upload = None;
                    }
                    receipt.state = SendState::Queued;
                    OutboxDispatch::AdmitHead(session)
                }
            }
            SendState::Uploading
            | SendState::AwaitingUploadReconnect(_)
            | SendState::Admitting
            | SendState::Waking
            | SendState::Sent => OutboxDispatch::None,
        }
    }

    fn current_upload(&self, attempt: u64) -> bool {
        self.online
            && self.upload_attempt == attempt
            && self.busy == Some(Mutation::Admitted)
            && self.upload.as_ref().is_some_and(|upload| {
                self.id.as_ref() == Some(&upload.session) && self.location == upload.location
            })
            && self.receipt.as_ref().is_some_and(|receipt| {
                receipt.state == SendState::Uploading && receipt.epoch == self.epoch
            })
    }

    fn upload_failed(&mut self, reason: impl Into<String>) {
        if let Some(receipt) = &mut self.receipt {
            if receipt.state == SendState::Uploading {
                self.busy = None;
            }
            receipt.state = SendState::Rejected;
            self.send_error = Some(reason.into());
            self.schedule_send_retry(Instant::now());
        }
    }

    fn upload_disconnected(&mut self, now: Instant) {
        let Some(upload) = &mut self.upload else {
            return;
        };
        if let Some(job) = upload.job.take() {
            job.abort();
        }
        let Some(receipt) = &mut self.receipt else {
            return;
        };
        if receipt.state != SendState::Uploading {
            return;
        }
        if upload.restarted {
            self.upload_failed(
                "Connection lost again while uploading attachments; prompt was not sent",
            );
        } else {
            receipt.state = SendState::AwaitingUploadReconnect(now + UPLOAD_RECONNECT_TIMEOUT);
        }
    }

    fn expire_upload_reconnect(&mut self, now: Instant) {
        if self.receipt.as_ref().is_some_and(|receipt| {
            matches!(receipt.state, SendState::AwaitingUploadReconnect(until) if now >= until)
        }) {
            self.upload_failed("Could not reconnect in time to upload attachments; prompt was not sent");
        }
    }

    fn resume_upload(&mut self) -> bool {
        self.expire_upload_reconnect(Instant::now());
        let (Some(upload), Some(receipt)) = (&self.upload, &self.receipt) else {
            return false;
        };
        if !matches!(receipt.state, SendState::AwaitingUploadReconnect(_)) || !self.can_write() {
            return false;
        }
        if receipt.epoch != self.epoch
            || self.id.as_ref() != Some(&upload.session)
            || self.location != upload.location
        {
            self.upload_failed("The connection target changed; prompt was not sent");
            return false;
        }
        if self.transcript.info["time"]["archived"].is_number() {
            self.upload_failed("This Session is archived; prompt was not sent");
            return false;
        }
        if !self.forms_fresh || self.has_blocking_decision() {
            return false;
        }
        let upload = self.upload.as_mut().expect("upload awaiting reconnect");
        let receipt = self
            .receipt
            .as_mut()
            .expect("upload receipt awaiting reconnect");
        upload.restarted = true;
        receipt.state = SendState::Uploading;
        self.upload_attempt = self.upload_attempt.wrapping_add(1);
        self.busy = Some(Mutation::Admitted);
        true
    }

    fn upload_settled(&mut self, attempt: u64, result: io::Result<Vec<Value>>) -> Option<Call> {
        if !self.current_upload(attempt) {
            return None;
        }
        self.upload.as_mut()?.job = None;
        let submission = self.receipt.as_mut()?;
        match result {
            Ok(mut files) => {
                let expected = if submission.prompt.stage_files {
                    submission.prompt.files.len()
                } else {
                    0
                } + usize::from(submission.prompt.stage_text);
                if files.len() != expected {
                    self.upload_failed("Attachment upload was not confirmed");
                    return None;
                }
                if submission.prompt.stage_text {
                    submission.prompt.text_upload = files
                        .pop()
                        .and_then(|file| file["uri"].as_str().map(str::to_owned));
                    if submission.prompt.text_upload.is_none() {
                        self.upload_failed("Text upload was not confirmed");
                        return None;
                    }
                }
                for (file, mention) in files.iter_mut().zip(&submission.prompt.mentions) {
                    file["mention"] = mention.clone();
                }
                submission.prompt.uploaded.extend(files);
                submission.state = SendState::Admitting;
                let upload = self.upload.take()?;
                Some(submission.admission(&upload.session))
            }
            Err(error) => {
                self.upload_failed(format!("Attachment upload failed: {error}"));
                None
            }
        }
    }

    fn act(&mut self, next: crate::actions::Next) -> Action {
        match next {
            crate::actions::Next::None => Action::None,
            crate::actions::Next::Act(op) => Action::Act(op),
            crate::actions::Next::Autonomy => Action::Autonomy,
            crate::actions::Next::Older => Action::Older,
            crate::actions::Next::Create => Action::Create(None),
        }
    }

    fn history(&mut self, next: crate::history::Next) -> Action {
        match next {
            crate::history::Next::None => Action::None,
            crate::history::Next::Op(op) => Action::History(op),
            crate::history::Next::Clip(clip) => Action::Clip(clip),
            crate::history::Next::Act(next) => self.act(next),
        }
    }

    #[cfg(test)]
    pub(crate) fn edit_history(
        &mut self,
        key: Key,
        size: (usize, usize),
    ) -> Option<crate::history::Op> {
        match self.edit(key, size) {
            Action::History(op) => Some(op),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn probe(&mut self, key: Key, size: (usize, usize)) -> &'static str {
        match self.edit(key, size) {
            Action::None => "none",
            Action::Clip(_) => "clip",
            Action::Older => "older",
            Action::System(_) => "system",
            Action::Skills(_) => "skills",
            Action::Suspend => "suspend",
            Action::Projects => "projects",
            Action::AntigravityLogin => "antigravity login",
            Action::StartVoice => "voice start",
            _ => "other",
        }
    }

    #[cfg(test)]
    pub(crate) fn navigate_key(
        &mut self,
        key: Key,
        size: (usize, usize),
    ) -> Option<crate::navigate::Op> {
        match self.edit(key, size) {
            Action::Navigate(op) => Some(op),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn press(&mut self, key: Key, size: (usize, usize)) -> Option<crate::actions::Op> {
        match self.edit(key, size) {
            Action::Act(op) => Some(op),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn drafting_key(
        &mut self,
        key: Key,
        size: (usize, usize),
    ) -> Option<crate::drafting::Op> {
        match self.edit(key, size) {
            Action::Drafting(op) => Some(op),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn react(
        &mut self,
        key: Key,
        size: (usize, usize),
    ) -> Option<crate::composer::Next> {
        use crate::composer::Next;
        match self.edit(key, size) {
            Action::None => Some(Next::None),
            Action::Switch(id) => Some(Next::Switch(id)),
            Action::Composer(op) => Some(Next::Op(op)),
            Action::Drafting(op) => Some(Next::Draft(op)),
            Action::Shells => Some(Next::Shells),
            Action::Output => match &self.modal {
                Modal::ShellOutput { shell, .. } => Some(Next::Output(shell.id.clone())),
                _ => None,
            },
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn usage(
        &mut self,
        key: Key,
        size: (usize, usize),
    ) -> Option<Vec<crate::usage::Request>> {
        match self.edit(key, size) {
            Action::Usage(requests) => Some(requests),
            _ => None,
        }
    }

    pub(crate) fn new(location: Location, selection: Selection) -> Self {
        let id = match &selection {
            Selection::Exact(id) => Some(id.clone()),
            _ => None,
        };
        Self {
            location,
            id,
            transcript: Transcript::default(),
            snapshot_cache: Default::default(),
            session_preview: None,
            transcript_layout: std::cell::RefCell::default(),
            presentation_time: None,
            quit_confirmation: None,
            recall: crate::recall::Recall::default(),
            editor_selection: None,
            dismissed_editor_selection: None,
            editor_sent: false,
            editor_uncertain: None,
            editor_loading: false,
            editor_connected: false,
            draft: Editor::tracked(),
            prediction: crate::prediction::State::default(),
            prompt_history: None,
            history_draft: None,
            text_selection: None,
            pointer: None,
            clicks: None,
            hover: None,
            message_menu: None,
            pending_edit: None,
            remote_runtime: false,
            system_light: crate::theme::system_light(std::env::var("COLORFGBG").ok().as_deref()),
            modal: Modal::None,
            text_dialog_scroll: 0,
            frontend_package_cache: None,
            frontend_manifests: Vec::new(),
            frontend_route: None,
            online: false,
            reconnect_overlay_at: None,
            fresh: false,
            session_sync_error: None,
            notice: "Connecting".into(),
            danger: false,
            list_notices: BTreeMap::new(),
            paging: false,
            list: Vec::new(),
            autonomy: Value::Null,
            home_autonomy: json!({"permissions":"manual","guardrails":"manual","answers":"manual"}),
            autonomy_defaults: Value::Null,
            autonomy_defaults_revision: 0,
            setup_autonomy: BTreeMap::new(),
            models: Vec::new(),
            model_dialog_serial: 0,
            model_dialog_source: None,
            model_dialog_return: None,
            providers: Vec::new(),
            agents: Vec::new(),
            commands: Vec::new(),
            skill_catalog: Vec::new(),
            branch: None,
            cost_ease: std::cell::Cell::new(None),
            subagents: 0,
            mcp: Vec::new(),
            todos: Vec::new(),
            rail: crate::rail::State::default(),
            rail_swarm: None,
            rail_blockers: crate::board::BlockedHistory::default(),
            slash: None,
            completion: None,
            completion_serial: 0,
            completion_job: None,
            diagnostics: None,
            diagnostics_revision: 0,
            antigravity_context_live: false,
            usage: None,
            usage_tree: None,
            preferred_models: BTreeMap::new(),
            preferred_agents: BTreeMap::new(),
            catalog: crate::target::Catalog::default(),
            terminals: Vec::new(),
            shells: Vec::new(),
            shell_list_error: None,
            shell_notice: String::new(),
            shell_serial: 0,
            shell_sync: shell::ShellSync::default(),
            attachment_serial: 0,
            clipboard_serial: 0,
            clipboard_pending: false,
            clipboard_notice: None,
            pictures: crate::pictures::Pictures::default(),
            scroll_remainder: 0.0,
            terminal_focused: false,
            attention_player: crate::attention::Player::default(),
            attention: crate::attention::Sessions::default(),
            attention_initial: BTreeMap::new(),
            scroll_last: None,
            scroll_intervals: std::collections::VecDeque::new(),
            changes: Vec::new(),
            expanded_changes: BTreeSet::new(),
            activity_focus: None,
            child_answer: Editor::tracked(),
            child_answer_owner: None,
            child_answer_completed: None,
            child_answer_revision: 0,
            child_answer_offset: 0,
            child_answer_notice: String::new(),
            changes_status: String::new(),
            pending_target: None,
            decisions: Vec::new(),
            forms_fresh: false,
            forms_error: None,
            decision_order: BTreeMap::new(),
            decision_arrivals: 0,
            decision_draft: None,
            suppress_decision_enter_repeat: false,
            collapsed_decision: None,
            review_drafts: BTreeMap::new(),
            receipt: None,
            outbox: VecDeque::new(),
            sent_receipts: Vec::new(),
            upload: None,
            upload_attempt: 0,
            parked_uploads: BTreeMap::new(),
            parked_outboxes: BTreeMap::new(),
            receipt_refreshed: false,
            send_error: None,
            send_retry_at: None,
            send_retries: 0,
            pending_create_id: None,
            pending_create_retry_at: None,
            pending_create_retries: 0,
            leader: None,
            updates: crate::updates::Updates::default(),
            settings: crate::settings::Settings::default(),
            keymap: crate::keymap::Keymap::default(),
            services: crate::services::State::default(),
            epoch: String::new(),
            busy: None,
            switching_model: None,
            model_failures: BTreeMap::new(),
            auto_prompt: None,
            home_copy_prompt: None,
            uncertain: BTreeSet::new(),
            autonomy_writes: BTreeMap::new(),
            read_autonomy_defaults: false,
            saved: BTreeMap::new(),
            saved_composers: BTreeMap::new(),
            saved_previews: BTreeMap::new(),
            views: Views::default(),
            selection,
            actions: crate::actions::State::default(),
            composer: crate::composer::State::default(),
            drafting: crate::drafting::State::default(),
            history: crate::history::State::default(),
            navigation: crate::navigate::State::load(),
            find: crate::find::State::default(),
            skills: crate::skills::State::default(),
            browse: crate::browse::State::default(),
            inline_projects: None,
            inline_project_epoch: 0,
            switcher: crate::switcher::State::default(),
            dot_thread: None,
            meeting: crate::meeting::State::default(),
            voice: crate::voice::Voice::default(),
            sheets: crate::sheet::State::default(),
            hot_press: None,
            hot_dragged: false,
            home_focus: None,
            home_intro: crate::intro::Intro::default(),
        }
    }

    pub(crate) fn apply_settings(&mut self, settings: crate::settings::Settings) {
        self.rail.hidden = settings.sidebar_hidden();
        self.keymap = crate::keymap::Keymap::new(settings.keybinds());
        self.settings = settings;
    }

    pub fn approval(&self) -> &Value {
        if self.id.is_some() {
            &self.autonomy
        } else {
            &self.home_autonomy
        }
    }

    fn change_approval(&mut self, change: Value) -> Action {
        if let Some(id) = &self.id {
            let identity = Identity::Autonomy(id.clone(), change.to_string());
            return Action::Control(
                identity,
                session_call("session.autonomy.set", id, change),
                "Autonomy",
            );
        }
        if let Some(fields) = change.as_object() {
            for (key, value) in fields {
                self.home_autonomy[key] = value.clone();
            }
        }
        Action::None
    }

    fn change_approval_default(&mut self, row: usize, reset: bool) -> Action {
        if !self.can_write() {
            self.status("Waiting for fresh state; default retained", false);
            return Action::None;
        }
        let category = APPROVAL_CATEGORIES[row];
        let mode = match (reset, self.approval()[category].as_str()) {
            (true, _) | (false, Some("manual")) => "manual",
            (false, Some("approve_for_me")) => "approve_for_me",
            (false, Some("auto")) => "auto",
            _ => return Action::None,
        };
        self.autonomy_defaults_revision = self.autonomy_defaults_revision.wrapping_add(1);
        Action::Control(
            Identity::AutonomyDefault(category, mode),
            Call {
                operation: "autonomyDefaults.set",
                scope: Scope::Machine,
                request: json!({"payload": {(category): mode}}),
            },
            "Autonomy default",
        )
    }

    fn open_approval(&mut self) -> Action {
        self.modal = Modal::Approval(0);
        Action::Autonomy
    }

    fn open_models(&mut self) -> Action {
        self.return_to_models();
        Action::Models
    }

    pub(crate) fn return_to_models(&mut self) {
        self.modal = Modal::Models {
            selected: 0,
            filter: Editor::default(),
            stage: crate::model::Stage::List,
        };
    }

    pub(crate) fn model_origin_current(&self, serial: u64) -> bool {
        self.model_dialog_serial == serial
            && self
                .model_dialog_source
                .as_ref()
                .is_some_and(|(epoch, location, session)| {
                    epoch == &self.epoch && location == &self.location && session == &self.id
                })
    }

    pub(crate) fn cancel_model_integration(&mut self, serial: u64) {
        if self.model_origin_current(serial)
            && let Some(model) = self.model_dialog_return.take()
        {
            self.modal = *model;
        }
    }

    pub(crate) fn resume_provider_models(&mut self, integration: String, serial: u64) {
        if !self.model_origin_current(serial) {
            return;
        }
        self.model_dialog_return = None;
        self.return_to_models();
        if let Modal::Models { stage, .. } = &mut self.modal {
            *stage = crate::model::Stage::Provider {
                integration,
                serial,
                loading: true,
            };
        }
    }

    fn apply_provider_models(
        &mut self,
        serial: u64,
        result: io::Result<crate::model::ProviderCatalog>,
    ) {
        if crate::model::pending_provider(&self.modal) != Some(serial)
            || !self.model_origin_current(serial)
        {
            return;
        }
        match result {
            Ok(data) => {
                self.models = data.models;
                self.providers = data.providers;
                if let Modal::Models {
                    stage:
                        crate::model::Stage::Provider {
                            integration,
                            loading,
                            ..
                        },
                    ..
                } = &mut self.modal
                {
                    if crate::model::provider_for_integration(
                        &self.providers,
                        &self.models,
                        integration,
                    )
                    .is_some()
                    {
                        *loading = false;
                    } else {
                        self.return_to_models();
                        self.status(
                            "No model provider was reported for the connected integration",
                            false,
                        );
                    }
                }
            }
            Err(_) => {
                self.modal = Modal::None;
                self.status(
                    "Could not refresh models for the connected integration",
                    true,
                );
            }
        }
    }

    fn connect_from_models(&mut self) -> Action {
        self.model_dialog_serial = self.model_dialog_serial.wrapping_add(1);
        self.model_dialog_source =
            Some((self.epoch.clone(), self.location.clone(), self.id.clone()));
        self.model_dialog_return = Some(Box::new(std::mem::take(&mut self.modal)));
        let action = self.run(Command::Connect);
        if let Modal::Service(dialog) = &mut self.modal
            && let crate::services::Dialog::Connect(connect) = dialog.as_mut()
        {
            connect.model_origin = Some(self.model_dialog_serial);
        }
        action
    }

    pub(crate) fn selectable_agents(&self) -> Vec<&Value> {
        self.agents
            .iter()
            .filter(|agent| {
                agent["mode"] != "subagent"
                    && agent["hidden"] != true
                    && wire::field(agent, "id") != Some("btw")
            })
            .collect()
    }

    pub(crate) fn session_info(&self) -> &Value {
        if self.transcript.info.is_object() {
            &self.transcript.info
        } else {
            self.session_preview.as_ref().unwrap_or(&Value::Null)
        }
    }

    pub(crate) fn current_agent(&self) -> Option<String> {
        self.preferred_agents
            .get(&self.id)
            .cloned()
            .or_else(|| view::resolved_session_agent(self).map(str::to_owned))
            .or_else(|| {
                self.selectable_agents()
                    .first()
                    .and_then(|agent| wire::field(agent, "id"))
                    .map(str::to_owned)
            })
    }

    pub(crate) fn agent_options(&self) -> Vec<crate::dialog::SelectOption> {
        let current = self.current_agent();
        self.selectable_agents()
            .into_iter()
            .filter_map(|agent| {
                let id = wire::field(agent, "id")?;
                Some(crate::dialog::SelectOption {
                    title: id.to_owned(),
                    description: wire::field(agent, "description").map(str::to_owned),
                    category: String::new(),
                    keywords: String::new(),
                    footer: String::new(),
                    current: current.as_deref() == Some(id),
                })
            })
            .collect()
    }

    fn open_agents(&mut self) -> Action {
        let current = self
            .agent_options()
            .iter()
            .position(|option| option.current);
        self.modal = Modal::Agents(crate::dialog::Select {
            selected: current.unwrap_or_default(),
            ..crate::dialog::Select::default()
        });
        Action::None
    }

    fn choose_agent(&mut self, id: String) {
        if self.id.is_some() && wire::field(&self.transcript.info, "agent") == Some(id.as_str()) {
            self.preferred_agents.remove(&self.id);
        } else {
            self.preferred_agents.insert(self.id.clone(), id);
        }
    }

    fn cycle_agent(&mut self, forward: bool) -> Action {
        let ids = self
            .selectable_agents()
            .into_iter()
            .filter_map(|agent| wire::field(agent, "id").map(str::to_owned))
            .collect::<Vec<_>>();
        if ids.is_empty() {
            return Action::None;
        }
        let at = self
            .current_agent()
            .and_then(|current| ids.iter().position(|id| *id == current))
            .unwrap_or_default();
        let next = if forward {
            (at + 1) % ids.len()
        } else {
            (at + ids.len() - 1) % ids.len()
        };
        self.choose_agent(ids[next].clone());
        Action::None
    }

    fn status(&mut self, text: impl Into<String>, danger: bool) {
        self.notice = text.into();
        self.danger = danger;
        self.list_notices.clear();
    }

    fn list_failed(&mut self, source: ListNotice, error: io::Error) {
        self.notice = error.to_string();
        self.danger = true;
        self.list_notices.insert(source, self.notice.clone());
    }

    fn list_recovered(&mut self, source: ListNotice) {
        if self.list_notices.remove(&source).is_some() {
            self.notice = self
                .list_notices
                .values()
                .next()
                .cloned()
                .unwrap_or_default();
            self.danger = !self.list_notices.is_empty();
        }
    }

    fn settle_sessions(&mut self, result: io::Result<Vec<Value>>) {
        match result {
            Ok(items) => {
                self.list_recovered(ListNotice::Sessions);
                crate::switcher::reload(self, items);
            }
            Err(error) => self.list_failed(ListNotice::Sessions, error),
        }
    }

    fn changes_result(&mut self, result: io::Result<Vec<Value>>) {
        match result {
            Ok(groups) => {
                if let Modal::Changes { selected, detail } = &mut self.modal {
                    let old = self.changes.get(*selected);
                    let index = old.and_then(|old| {
                        groups.iter().position(|item| {
                            item["path"] == old["path"]
                                && item["placementMessageID"] == old["placementMessageID"]
                        })
                    });
                    if let (Some(old), Some(index), Some(offset)) = (old, index, detail.as_mut())
                        && old["files"] != groups[index]["files"]
                    {
                        *offset = 0;
                    }
                    *selected = index.unwrap_or(0);
                    if index.is_none() {
                        *detail = None;
                    }
                }
                self.changes = groups;
                self.changes_status.clear();
            }
            Err(error) => {
                self.changes_status = format!("Captured changes unavailable · {error}");
            }
        }
    }

    pub(crate) fn offered_editor_selection(&self) -> Option<&Value> {
        if !self.settings.editor_context() {
            return None;
        }
        self.editor_selection.as_ref().filter(|selection| {
            !self
                .dismissed_editor_selection
                .as_ref()
                .is_some_and(|dismissed| dismissed.matches(self, selection))
        })
    }

    pub(crate) fn can_clear_editor_selection(&self) -> bool {
        self.busy.is_none() && self.offered_editor_selection().is_some()
    }

    fn clear_editor_selection(&mut self) {
        if self.busy.is_none()
            && let Some(selection) = self.offered_editor_selection()
        {
            let identity = EditorSelectionIdentity::new(self, selection);
            if self
                .editor_uncertain
                .as_ref()
                .is_some_and(|uncertain| uncertain.matches(self, selection))
            {
                self.editor_uncertain = None;
            }
            self.dismissed_editor_selection = Some(identity);
        }
    }

    fn editor_selection_uncertain(&self) -> bool {
        self.offered_editor_selection().is_some_and(|selection| {
            self.editor_uncertain
                .as_ref()
                .is_some_and(|uncertain| uncertain.matches(self, selection))
        })
    }

    fn update_editor_selection(&mut self, selection: Option<Value>) {
        let unchanged = match (&self.editor_selection, &selection) {
            (Some(previous), Some(selection)) => same_editor_selection(previous, selection),
            (None, None) => true,
            _ => false,
        };
        self.editor_selection = selection;
        if !unchanged {
            self.editor_sent = false;
        }
    }

    pub(crate) fn switch(&mut self, id: String) {
        self.open_session(id, false);
    }

    fn open_session(&mut self, id: String, created: bool) {
        let conversation = matches!(self.modal, Modal::Meeting)
            || matches!(&self.modal, Modal::Projects(projects)
            if projects.view == crate::project_views::View::Home
                && projects.project_ref().is_some_and(|project| project.master.session == id));
        self.dot_thread = None;
        if self.id.as_ref() == Some(&id) {
            self.modal = Modal::None;
            if conversation {
                self.switch_view(crate::sheet::View::Focus);
            }
            return;
        }
        self.voice.reset();
        let carry_landing = self.id.is_none()
            && self.has_local_submissions()
            && (self.pending_create_id.as_deref() == Some(id.as_str())
                || self
                    .auto_prompt
                    .as_ref()
                    .is_some_and(|(_, target, _)| target == &id));
        let carried = if carry_landing {
            Some((
                self.receipt.take(),
                std::mem::take(&mut self.outbox),
                std::mem::take(&mut self.sent_receipts),
            ))
        } else {
            self.park_outbox();
            None
        };
        self.draft.reset_edit_history();
        let warm_composer = crate::composer::warm_family(&self.composer, &id);
        if let Some(previous) = self.id.replace(id.clone()) {
            if self.composer.tab == Some(crate::composer::Tab::Subagents) {
                self.composer.tab = None;
            }
            if self.transcript.info.is_object() {
                self.saved_previews
                    .insert(previous.clone(), self.transcript.info.clone());
            } else if let Some(preview) = self.session_preview.take() {
                self.saved_previews.insert(previous.clone(), preview);
            }
            self.saved.insert(
                previous.clone(),
                std::mem::replace(&mut self.draft, Editor::tracked()),
            );
            self.park_view(previous);
        }
        let saved = self.saved_composers.remove(&id);
        let chosen = created || saved.is_some();
        let (composer, view) = saved.unwrap_or_default();
        self.composer = composer;
        if let Some((page, cache)) = warm_composer {
            crate::composer::seed_warm(&mut self.composer, page, cache);
        }
        crate::composer::invalidate(self);
        if let Some(draft) = self.saved.remove(&id) {
            self.draft = draft;
        }
        self.reset();
        self.sheets.view = if conversation {
            crate::sheet::View::Focus
        } else {
            view
        };
        self.sheets.chosen = chosen || conversation;
        self.restore_view(&id);
        if let Some(active) = self
            .composer
            .page
            .as_ref()
            .filter(|page| page.parent == id)
            .and_then(|page| page.summary["active"].as_u64())
        {
            self.subagents = active as usize;
        }
        if let Some((receipt, outbox, sent_receipts)) = carried {
            self.receipt = receipt;
            self.outbox = outbox;
            self.sent_receipts = sent_receipts;
        } else {
            self.restore_outbox(&id);
        }
        self.selection = Selection::Exact(id);
    }

    fn bind_location(&mut self, location: Location) {
        if self.location == location {
            return;
        }
        self.voice.reset();
        self.retire_location_forms();
        crate::meeting::reset(self);
        self.location = location;
        self.branch = None;
        self.list.clear();
        self.catalog = crate::target::Catalog::default();
        self.agents.clear();
        self.models.clear();
        self.providers.clear();
        self.commands.clear();
        self.skill_catalog.clear();
        self.mcp.clear();
    }

    #[cfg(test)]
    fn home(&mut self, directory: String) {
        self.bind_location(Location {
            directory,
            workspace_id: None,
        });
        self.landing();
    }

    fn landing(&mut self) {
        self.dot_thread = None;
        self.voice.reset();
        self.park_outbox();
        self.draft.reset_edit_history();
        if let Some(previous) = self.id.take() {
            if self.transcript.info.is_object() {
                self.saved_previews
                    .insert(previous.clone(), self.transcript.info.clone());
            } else if let Some(preview) = self.session_preview.take() {
                self.saved_previews.insert(previous.clone(), preview);
            }
            self.saved.insert(
                previous.clone(),
                std::mem::replace(&mut self.draft, Editor::tracked()),
            );
            self.park_view(previous);
        }
        self.reset();
        self.selection = Selection::Home;
    }

    /// Keeps the last view of the Session being left so a switch back shows it at once while
    /// the normal snapshot and control reads reconcile it.
    fn park_view(&mut self, id: String) {
        self.saved_composers.insert(
            id.clone(),
            (std::mem::take(&mut self.composer), self.sheets.view),
        );
        if wire::field(&self.transcript.info, "id") != Some(id.as_str()) {
            return;
        }
        let Some(location) = session_location(&self.transcript.info) else {
            return;
        };
        let mut transcript = std::mem::take(&mut self.transcript);
        transcript.park();
        self.views.park(SessionView {
            id,
            location,
            epoch: self.epoch.clone(),
            transcript,
            layout: self.transcript_layout.take(),
            autonomy: std::mem::take(&mut self.autonomy),
            todos: std::mem::take(&mut self.todos),
            shells: std::mem::take(&mut self.shells),
            subagents: self.subagents,
        });
    }

    fn restore_view(&mut self, id: &str) {
        let Some(view) = self.views.take(id, &self.location, &self.epoch) else {
            return;
        };
        self.transcript = view.transcript;
        *self.transcript_layout.get_mut() = view.layout;
        self.autonomy = view.autonomy;
        self.todos = view.todos;
        self.shells = view.shells;
        self.subagents = view.subagents;
    }

    fn park_upload(&mut self) {
        let Some(mut upload) = self.upload.take() else {
            return;
        };
        if let Some(job) = upload.job.take() {
            job.abort();
        }
        if let Some(mut receipt) = self.receipt.take() {
            if receipt.state == SendState::Uploading {
                self.busy = None;
            }
            if receipt.state != SendState::Uncertain {
                receipt.state = SendState::Rejected;
            }
            let error = self.send_error.take().unwrap_or_else(|| {
                "Left the Session before attachments finished uploading; prompt was not sent".into()
            });
            self.parked_uploads
                .insert(upload.session.clone(), (upload, receipt, error));
        }
    }

    fn project_event(&mut self, event: &Value) -> ProjectReads {
        let kind = wire::field(event, "type").unwrap_or_default();
        if kind == "session.task.updated"
            && let Some(parent) = wire::field(&event["data"], "parentID")
            && crate::composer::parent(self).as_deref() == Some(parent)
        {
            self.composer.dirty = true;
        }
        if kind == "coordination.subagent.request.blocked" {
            if self.rail_blockers.remember(event)
                && let Some(swarm) = &mut self.rail_swarm
            {
                self.rail_blockers.restore(swarm);
            }
        } else if let Some(swarm) = &mut self.rail_swarm {
            swarm.event(event);
        }
        let refresh = crate::projects::refreshes(kind);
        let route = match &mut self.modal {
            Modal::Projects(state) => {
                state.observe(event);
                if kind.starts_with("coordination.") || kind == "server.connected" {
                    state.invalidate_home();
                }
                let due = refresh && !state.scheduled;
                state.scheduled |= due;
                due
            }
            _ => false,
        };
        let attention = match &mut self.inline_projects {
            Some(state) => {
                state.observe(event);
                refresh
            }
            None => kind.starts_with("coordination.") || kind == "server.connected",
        };
        ProjectReads { route, attention }
    }

    fn apply_inline_projects(&mut self, snapshot: &crate::projects::Snapshot) {
        let current = self.id.clone().and_then(|session| {
            snapshot
                .projects
                .iter()
                .find(|project| project.role(&session).is_some())
                .map(|project| (session, project))
        });
        crate::browse::settle_owner(
            self,
            current
                .as_ref()
                .map(|(session, project)| crate::browse::Owner {
                    session: session.clone(),
                    project: project.id.clone(),
                }),
        );
        let Some((owner, project)) = current else {
            if self.inline_projects.take().is_some() {
                self.inline_project_epoch = self.inline_project_epoch.wrapping_add(1);
            }
            if self.composer.tab == Some(crate::composer::Tab::Projects) {
                self.composer.tab = Some(crate::composer::Tab::Subagents);
            }
            return;
        };
        let now = epoch_millis();
        let same = self.inline_projects.as_ref().is_some_and(|old| {
            old.current.as_deref() == Some(&owner)
                && old.project_ref().is_some_and(|old| old.id == project.id)
        });
        if !same {
            self.inline_project_epoch = self.inline_project_epoch.wrapping_add(1);
            self.inline_projects = Some(Box::new(crate::projects::Projects::new(
                Some(owner.clone()),
                now,
            )));
        }
        let Some(state) = &mut self.inline_projects else {
            return;
        };
        let selected = state
            .pane
            .as_ref()
            .zip(state.project_ref())
            .and_then(|(pane, old)| {
                old.roster()
                    .nth(pane.index)
                    .map(|(_, member)| member.session.clone())
            });
        if state.project_ref().is_some_and(|old| {
            old.role(&owner) != project.role(&owner)
                || old
                    .roster()
                    .map(|(_, member)| &member.session)
                    .ne(project.roster().map(|(_, member)| &member.session))
        }) {
            state.confirm = None;
        }
        state.apply(
            Ok(crate::projects::Snapshot {
                projects: vec![project.clone()],
                global: snapshot.global.clone(),
                roots: snapshot.roots.clone(),
            }),
            now,
        );
        state.open_members(crate::project_members::Mode::Members);
        if let Some(pane) = &mut state.pane {
            pane.index = selected
                .as_deref()
                .and_then(|selected| {
                    project
                        .roster()
                        .position(|(_, member)| member.session == selected)
                })
                .or_else(|| {
                    project
                        .roster()
                        .position(|(_, member)| member.session == owner)
                })
                .unwrap_or(0);
        }
    }

    pub(crate) fn frontend_manifests(&self) -> &[crate::frontend_extensions::Manifest] {
        if self.online {
            &self.frontend_manifests
        } else {
            &[]
        }
    }

    fn accept_frontend_manifest(
        &mut self,
        location: &Location,
        manifest: crate::frontend_extensions::Manifest,
    ) {
        if self.online
            && &self.location == location
            && !self
                .frontend_manifests
                .iter()
                .any(|entry| entry.id == manifest.id)
        {
            self.frontend_manifests.push(manifest);
        }
    }

    pub(crate) fn frontend_route(&self) -> Option<&crate::frontend_extensions::Route> {
        if !matches!(self.modal, Modal::None) || crate::actions::engaged(self) {
            return None;
        }
        let (package, route) = self.frontend_route?;
        self.frontend_manifests().get(package)?.routes.get(route)
    }

    fn reset(&mut self) {
        crate::actions::creation_failed(self);
        self.services.clear_browser_start_cancel();
        self.drafting.creating = false;
        self.frontend_route = None;
        self.home_intro = crate::intro::Intro::default();
        self.home_copy_prompt = None;
        crate::drafting::clear_home_copy(self);
        crate::drafting::cancel_copy(self);
        crate::drafting::cancel_removal(self);
        self.prediction.clear();
        self.prompt_history = None;
        self.history_draft = None;
        self.completion = None;
        if let Some(job) = self.completion_job.take() {
            job.abort();
        }
        self.rail_swarm = None;
        self.inline_projects = None;
        crate::browse::settle_owner(self, None);
        self.recall = crate::recall::Recall::default();
        self.autonomy = Value::Null;
        self.todos.clear();
        self.terminals.clear();
        self.shells.clear();
        self.shell_sync.invalidate();
        self.shell_list_error = None;
        self.shell_notice.clear();
        self.changes.clear();
        self.expanded_changes.clear();
        self.activity_focus = None;
        self.clear_child_answer();
        self.child_answer_completed = None;
        self.changes_status.clear();
        self.transcript = Transcript::default();
        self.rail = crate::rail::State {
            hidden: self.settings.sidebar_hidden(),
            ..Default::default()
        };
        self.sheets = crate::sheet::State::default();
        self.find = crate::find::State::default();
        self.session_preview = None;
        self.diagnostics = None;
        self.diagnostics_revision = self.diagnostics_revision.wrapping_add(1);
        self.antigravity_context_live = false;
        self.usage = None;
        self.usage_tree = None;
        self.pending_target = None;
        self.modal = Modal::None;
        self.decisions.retain(|request| request.location.is_some());
        self.decision_order
            .retain(|id, _| self.decisions.iter().any(|request| request.identity == *id));
        self.decision_draft = None;
        self.collapsed_decision = None;
        self.review_drafts.clear();
        self.receipt = None;
        self.outbox.clear();
        self.sent_receipts.clear();
        self.send_error = None;
        self.send_retry_at = None;
        self.send_retries = 0;
        self.pending_create_id = None;
        self.pending_create_retry_at = None;
        self.pending_create_retries = 0;
        self.clipboard_pending = false;
        self.clipboard_notice = None;
        self.paging = false;
        self.fresh = false;
        self.session_sync_error = None;
        self.pointer = None;
        self.text_selection = None;
        self.subagents = 0;
    }

    pub(crate) fn reconnect_overlay_age(&self, now: Instant) -> Option<Duration> {
        if self.online
            || self.has_local_submissions()
            || (self.id.is_some()
                && !matches!(
                    self.modal,
                    Modal::ShellOutput { .. }
                        | Modal::Projects(_)
                        | Modal::Swarm(_)
                        | Modal::Usage(_)
                        | Modal::Context(_)
                        | Modal::Workspaces(_)
                ))
        {
            return None;
        }
        now.checked_duration_since(self.reconnect_overlay_at?)
    }

    fn observe_event(&mut self, event: &Value) {
        match wire::field(event, "type") {
            Some("session.task.updated") => self.composer.dirty = true,
            Some("shell.created" | "shell.exited" | "shell.deleted") => self.shell_sync.mark(),
            _ => {}
        }
    }

    fn due_shells(&mut self) -> Option<(String, u64)> {
        if !self.fresh {
            return None;
        }
        let id = self.id.clone()?;
        self.shell_sync.due().map(|generation| (id, generation))
    }

    fn settle_shells(&mut self, generation: u64, result: io::Result<Vec<shell::Shell>>) {
        if !self.shell_sync.settle(generation) {
            return;
        }
        let picker = matches!(self.modal, Modal::Shells(_));
        let tab = matches!(self.modal, Modal::None)
            && crate::composer::visible(self) == Some(crate::composer::Tab::Shell);
        self.shell_list_error = result.as_ref().err().map(ToString::to_string);
        match result {
            Ok(shells) => {
                self.list_recovered(ListNotice::Shells);
                self.shells = shells;
                if picker {
                    self.shell_notice.clear();
                }
            }
            Err(error) if picker || tab => {
                self.shells.clear();
                if picker {
                    self.shell_notice = format!("{error} · r retry");
                }
                if self.list_notices.contains_key(&ListNotice::Shells) {
                    self.list_failed(ListNotice::Shells, error);
                }
            }
            Err(error) => self.list_failed(ListNotice::Shells, error),
        }
    }

    fn resubscribed(&mut self) {
        self.fresh = false;
        self.shell_sync.invalidate();
        self.receipt_refreshed = false;
        self.transcript.reset_execution_observation();
        self.composer.dirty = true;
        if let Some(swarm) = &mut self.rail_swarm {
            swarm.invalidate();
        }
    }

    fn disconnected(&mut self, reason: &str) {
        if let Modal::Projects(state) = &mut self.modal {
            state.home = Default::default();
            state.error = Some(reason.to_owned());
        }
        if let Modal::MemberExecution { rows, .. } = &mut self.modal
            && rows.is_none()
        {
            *rows = Some(vec![format!(
                "{reason}. Member execution outcome unknown; not retried."
            )]);
        }
        self.voice.disconnect();
        crate::actions::goal_disconnected(self);
        self.services.clear_browser_start_cancel();
        crate::services::dots_disconnected(self);
        crate::dot_thread::disconnected(self);
        self.meeting.disconnected();
        crate::switcher::disconnected(self);
        self.drafting.creating = false;
        self.frontend_manifests.clear();
        self.frontend_route = None;
        self.home_copy_prompt = None;
        crate::drafting::cancel_copy(self);
        crate::drafting::cancel_removal(self);
        self.prediction.clear();
        self.autonomy_defaults = Value::Null;
        self.autonomy_defaults_revision = self.autonomy_defaults_revision.wrapping_add(1);
        self.online = false;
        let retry_deadline = Instant::now() + Duration::from_secs(1);
        self.reconnect_overlay_at = Some(
            self.reconnect_overlay_at
                .map_or(retry_deadline, |pending| pending.min(retry_deadline)),
        );
        self.fresh = false;
        self.receipt_refreshed = false;
        self.forms_fresh = false;
        self.transcript.reset_execution_observation();
        self.paging = false;
        self.pointer = None;
        self.text_selection = None;
        self.clipboard_pending = false;
        self.clipboard_notice = None;
        let operation = self.busy.take();
        self.settle_model_switch(Err(Settlement::Unknown));
        self.upload_disconnected(Instant::now());
        self.send_retry_at = None;
        self.pending_create_retry_at = None;
        if let Some(submission) = &mut self.receipt {
            match submission.state {
                SendState::Admitting | SendState::Waking => submission.state = SendState::Uncertain,
                _ => {}
            }
        }
        if let Some(Mutation::Create(identity)) = operation {
            crate::actions::creation_failed(self);
            if self.pending_create_id.is_none() {
                self.uncertain.insert(identity);
                self.auto_prompt = None;
            }
        } else if let Some(Mutation::Control(identity, _)) = operation {
            let preserve_for_outbox =
                self.has_unsent_submissions() && matches!(identity, Identity::Agent(..));
            if !preserve_for_outbox {
                self.mark_autonomy_uncertain(&identity);
                self.uncertain.insert(identity);
                self.auto_prompt = None;
            }
        } else if let Some(Mutation::EditorContext(selection)) = operation {
            if !self.has_unsent_submissions() {
                self.editor_uncertain = Some(EditorSelectionIdentity::new(self, &selection));
            }
        } else if let Some(Mutation::ChildAnswer { owner, .. }) = operation {
            self.uncertain
                .insert(Identity::ChildAnswer(owner.question.target));
            crate::composer::invalidate(self);
        }
        self.status(reason, true);
    }

    pub(crate) fn session_directory(&self) -> &str {
        wire::field(&self.transcript.info["location"], "directory")
            .unwrap_or(&self.location.directory)
    }

    pub(crate) fn can_write(&self) -> bool {
        self.can_review() && self.switching_model.is_none()
    }

    pub(crate) fn can_review(&self) -> bool {
        self.online && self.fresh && self.busy.is_none()
    }

    fn review_delete_target(&self, id: &decision::Identity) -> Option<&decision::Pending> {
        if !self.can_review()
            || crate::composer::visible(self) != Some(crate::composer::Tab::Review)
        {
            return None;
        }
        self.decisions
            .iter()
            .find(|request| request.is_review() && request.identity == *id)
    }

    fn control_ready(&self, identity: &Identity, call: &decision::Call) -> bool {
        match identity {
            Identity::Decision(id) => {
                self.online
                    && self.busy.is_none()
                    && (self.decision_draft.as_ref().is_some_and(|draft| {
                        draft.request.identity == *id
                            && self.decision_state(draft) == DecisionState::Active
                            && draft.control().as_ref().ok() == Some(call)
                    }) || self
                        .review_delete_target(id)
                        .and_then(|request| request.delete_review().ok())
                        .as_ref()
                        == Some(call))
            }
            _ => self.can_write(),
        }
    }

    pub(crate) fn presentation_time(&self) -> u64 {
        self.presentation_time.unwrap_or_else(epoch_millis)
    }

    /// The hour of the local clock at the presentation time. Tests read the evening so rendered
    /// fixtures do not depend on the machine's clock or zone.
    pub(crate) fn local_hour(&self) -> u64 {
        #[cfg(test)]
        return 18;
        #[cfg(not(test))]
        {
            let ms = self.presentation_time() as i64;
            crate::intro::hour_at(ms, crate::fork::local_offset(ms))
        }
    }

    pub(crate) fn project_membership_read(&self) -> bool {
        self.attention.masters.is_some()
    }

    fn swarm_key(&mut self, key: &Key, size: (usize, usize)) -> Action {
        let key = match *key {
            Key::Click { row, col } => match crate::atelier::page_row(row, size, 0) {
                Some(row) => Key::Click { row, col },
                None => return Action::None,
            },
            ref key => key.clone(),
        };
        let size = crate::atelier::page_body(size, 0);
        let Modal::Swarm(mut page) = std::mem::replace(&mut self.modal, Modal::None) else {
            return Action::None;
        };
        match page.key(self, &key, size) {
            crate::swarm::Outcome::Close => return Action::None,
            crate::swarm::Outcome::Open(id) => {
                self.modal = Modal::Swarm(page);
                return Action::Switch(id);
            }
            crate::swarm::Outcome::Retry => {
                if let Some(swarm) = &mut self.rail_swarm {
                    swarm.dirty = true;
                }
            }
            crate::swarm::Outcome::None => {}
        }
        self.modal = Modal::Swarm(page);
        Action::None
    }

    fn prediction_eligible(&self) -> bool {
        self.id.is_some()
            && self.online
            && self.fresh
            && self.draft.text().is_empty()
            && !self.clipboard_pending
            && self.busy.is_none()
            && self.auto_prompt.is_none()
            && self
                .receipt
                .as_ref()
                .is_none_or(|receipt| receipt.state == SendState::Sent)
            && matches!(self.modal, Modal::None)
            && self.slash.is_none()
            && !self.inline_child_answer()
            && !crate::composer::blocked(self)
            && crate::composer::visible(self).is_none()
            && !crate::find::engaged(self)
            && !crate::actions::engaged(self)
            && !crate::history::engaged(self)
            && !crate::navigate::engaged(self)
            && !crate::skills::engaged(self)
            && !crate::drafting::dialog_open(self)
    }

    pub(crate) fn prediction_text(&self) -> Option<&str> {
        if !self.prediction_eligible() {
            return None;
        }
        self.prediction.offer(self.id.as_deref()?)
    }

    pub(crate) fn prediction_shortcut(&self) -> String {
        self.keymap
            .prediction_hint(crate::composer::project_member_step(self, &Key::Right).is_some())
    }

    fn accept_prediction(&mut self, size: (usize, usize)) -> bool {
        if size.0 < 4 || size.1 < 4 {
            return false;
        }
        let Some(text) = self.prediction_text().map(str::to_owned) else {
            return false;
        };
        self.dismiss_prediction();
        self.draft.insert(&text);
        true
    }

    fn dismiss_prediction(&mut self) {
        if let Some(session) = self.id.as_deref()
            && let Some(source) = self.prediction.source(session).map(str::to_owned)
        {
            self.prediction.dismiss(session.to_owned(), source);
        }
    }

    fn prediction_event(&mut self, event: &Value) {
        let data = &event["data"];
        if self.id.as_deref() != wire::field(data, "sessionID") {
            return;
        }
        if wire::field(event, "type") == Some("session.prediction.updated")
            && self.online
            && self.fresh
            && let Some(session) = self.id.as_deref()
            && let Some(source) = wire::field(data, "sourceMessageID")
            && let Some(text) = data.get("text").and_then(Value::as_str)
        {
            self.prediction
                .ingest(session.to_owned(), source.to_owned(), text);
        }
    }

    fn edit(&mut self, key: Key, dimensions: (usize, usize)) -> Action {
        match key {
            Key::PasteEvent if matches!(self.modal, Modal::Voice) => return Action::None,
            Key::PasteEvent if self.draft_focused() => return self.read_clipboard(),
            Key::PasteEvent => return Action::ClipboardText,
            Key::Paste(ref text) if !text.is_empty() && self.clipboard_pending => {
                return Action::None;
            }
            _ => {}
        }
        let had_draft = !self.draft.text().is_empty();
        let action = self.edit_at(key, dimensions, Instant::now());
        if self.completion.is_some() {
            self.sync_slash(false);
        }
        if had_draft || !self.draft.text().is_empty() {
            self.dismiss_prediction();
        }
        if matches!(action, Action::None) {
            self.dock_live_decision();
        }
        action
    }

    fn edit_at(&mut self, key: Key, dimensions: (usize, usize), now: Instant) -> Action {
        let key = match key {
            Key::Repeat(_) if matches!(self.modal, Modal::Voice) => return Action::None,
            Key::Repeat(key)
                if matches!(self.modal, Modal::Meeting)
                    && matches!(
                        self.keymap.select_in_scope(false, &key),
                        Some(crate::keymap::SelectAction::Submit)
                    ) =>
            {
                return Action::None;
            }
            Key::Repeat(key)
                if *key == Key::Enter
                    && (self.suppress_decision_enter_repeat
                        || matches!(self.modal, Modal::Decision)) =>
            {
                self.suppress_decision_enter_repeat = true;
                return Action::None;
            }
            Key::Repeat(key)
                if matches!(self.modal, Modal::None)
                    && self
                        .keymap
                        .commands(self.leader.is_some(), &key)
                        .contains(&"session_interrupt") =>
            {
                return Action::None;
            }
            Key::Repeat(key) => *key,
            Key::Enter => {
                self.suppress_decision_enter_repeat = matches!(self.modal, Modal::Decision);
                Key::Enter
            }
            key => key,
        };
        if self.id.is_some()
            && self.sheets.view != crate::sheet::View::Board
            && !self.pointer_overlays()
            && !crate::find::engaged(self)
            && let Some(action) = self.panel_key(&key, dimensions)
        {
            return action;
        }
        if self.id.is_some()
            && matches!(self.modal, Modal::None)
            && self.completion.is_none()
            && self.slash.is_none()
            && let Some(action) = self.view_key(&key)
        {
            return action;
        }
        if self.id.is_none()
            && matches!(self.modal, Modal::None)
            && self.leader.is_none()
            && self.completion.is_none()
            && self.slash.is_none()
            && let Some(action) = self.home_key(&key, dimensions)
        {
            return action;
        }
        if matches!(
            key,
            Key::MouseDown { .. } | Key::MouseDrag { .. } | Key::Click { .. } | Key::Wheel { .. }
        ) && let Some(action) = self.pointer_hotspot(&key, dimensions)
        {
            return action;
        }
        if self.id.is_some()
            && matches!(self.modal, Modal::None)
            && self.leader.is_none()
            && self.completion.is_none()
            && self.slash.is_none()
            && let Some(action) = self.sheet_key(&key, dimensions)
        {
            return action;
        }
        if key == Key::Enter
            && matches!(self.modal, Modal::None)
            && self.leader.is_none()
            && self.completion.is_none()
            && self.draft.text().trim().is_empty()
            && crate::composer::visible(self).is_none()
            && let Some(request) = self.collapsed_request().cloned()
        {
            self.collapsed_decision = None;
            self.open_decision(request);
            return Action::None;
        }
        let deliberate = key == Key::CtrlCPress;
        let key = if deliberate { Key::Ctrl('c') } else { key };
        let control_c = key == Key::Ctrl('c');
        let action = self.edit_intent_at(key, dimensions, now);
        if control_c && matches!(action, Action::Quit) {
            return self.confirm_ctrl_c(now, deliberate);
        }
        self.quit_confirmation = None;
        action
    }

    fn confirm_ctrl_c(&mut self, now: Instant, deliberate: bool) -> Action {
        if deliberate
            && self
                .quit_confirmation
                .is_some_and(|(deadline, armed)| armed && now < deadline)
        {
            self.quit_confirmation = None;
            return Action::Quit;
        }
        self.quit_confirmation = Some((now + Duration::from_secs(2), deliberate));
        Action::None
    }

    pub(crate) fn quit_hint(&self, now: Instant) -> Option<&'static str> {
        let (deadline, deliberate) = self.quit_confirmation?;
        (now < deadline).then_some(if deliberate {
            "Press Ctrl+C again to exit"
        } else if self.reconnect_overlay_age(now).is_some() {
            "Press Ctrl+D to exit this terminal"
        } else {
            "Use /exit to quit in this terminal"
        })
    }

    fn pointer_down(
        &mut self,
        size: (usize, usize),
        (row, col): (usize, usize),
        dock: Option<view::DecisionDock>,
        now: Instant,
    ) -> PointerTarget {
        self.text_selection = None;
        let dialog = !matches!(self.modal, Modal::None)
            || crate::actions::engaged(self)
            || crate::drafting::engaged(self)
            || crate::history::engaged(self)
            || crate::navigate::engaged(self)
            || crate::skills::engaged(self);
        if !dialog && self.id.is_some() && self.sheets.view != crate::sheet::View::Focus {
            if self.slash.is_some()
                || self.completion.is_some()
                || crate::composer::visible(self).is_some()
                || view::collapsed_decision_at(self, size, row)
                || view::attachment_tray_hit(self, size, row, col).is_some()
            {
                return PointerTarget::None;
            }
            self.sheets.composing = view::composer_area(self, size)
                .and_then(|area| area.hit(row, col))
                .is_some();
            if !self.sheets.composing {
                return PointerTarget::None;
            }
        }
        if !dialog
            && let Some(area) = view::composer_area(self, size)
            && let Some((relative_row, relative_col)) = area.hit(row, col)
            && let Some(pointer) =
                self.draft
                    .capture_pointer(relative_row, relative_col, area.width, area.viewport)
        {
            self.activity_focus = None;
            self.draft.clear_selection();
            return PointerTarget::Draft(area, pointer);
        }
        let docked = dock.is_some();
        let (rows, columns, chrome) = if let Some(dock) = dock {
            (dock.top..dock.top + dock.height, 0..dock.width, false)
        } else if dialog {
            (0..size.1, 0..size.0, false)
        } else if let Some((rows, columns)) = view::chrome_selection_plane(self, size, row, col) {
            (rows, columns, true)
        } else if let Some(point) = view::transcript_point(self, size, (row, col), false) {
            return self.transcript_down(size, (row, col), point, now);
        } else {
            let top = crate::atelier::session_header_rows(self, size.1);
            (
                top..top + view::chat_rows(self, size),
                view::transcript_columns(self, size),
                false,
            )
        };
        if !rows.contains(&row) || !columns.contains(&col) {
            return PointerTarget::None;
        }
        let frame = view::frame(self, size);
        self.text_selection = Some(if chrome {
            crate::text_selection::Selection::chrome(frame, row, col, columns.clone())
        } else {
            let mut selection =
                crate::text_selection::Selection::within(frame, row, col, dialog, columns.clone());
            selection.bounded = docked;
            selection
        });
        PointerTarget::Text(rows, columns)
    }

    fn transcript_down(
        &mut self,
        size: (usize, usize),
        at: (usize, usize),
        point: crate::text_selection::Point,
        now: Instant,
    ) -> PointerTarget {
        let count = match self.clicks {
            Some((last, position, count))
                if position == at && now.saturating_duration_since(last) <= MULTI_CLICK =>
            {
                count % 3 + 1
            }
            _ => 1,
        };
        self.clicks = Some((now, at, count));
        let columns = view::transcript_columns(self, size);
        let span = match count {
            2 => view::transcript_line(self, size, &point)
                .and_then(|line| {
                    crate::text_selection::word_bounds(&line, size.0, point.col, &columns)
                })
                .map(|range| {
                    (
                        crate::text_selection::Point {
                            col: range.start,
                            ..point.clone()
                        },
                        crate::text_selection::Point {
                            col: range.end - 1,
                            ..point.clone()
                        },
                    )
                }),
            3 => view::transcript_paragraph(self, size, &point),
            _ => None,
        };
        let frame = terminal::Frame {
            width: size.0,
            lines: Vec::new(),
            cursor: None,
        };
        let mut selection =
            crate::text_selection::Selection::transcript(frame, at, columns, point, size);
        if let Some((anchor, head)) = span {
            selection.span(anchor, head);
        }
        self.text_selection = Some(selection);
        PointerTarget::Transcript { multi: count > 1 }
    }

    pub(crate) fn selection_text(&self, size: (usize, usize)) -> String {
        match &self.text_selection {
            Some(selection) => match &selection.transcript {
                Some(anchors) => view::transcript_text(self, size, anchors).unwrap_or_default(),
                None => selection.text(),
            },
            None => String::new(),
        }
    }

    pub(crate) fn drag_tick(&mut self, size: (usize, usize)) -> bool {
        let Some(press) = &self.pointer else {
            return false;
        };
        if !matches!(press.target, PointerTarget::Transcript { .. })
            || press.size != size
            || !press.moved
        {
            return false;
        }
        let (row, col) = press.last;
        let Some(viewport) = view::transcript_viewport(self, size) else {
            return false;
        };
        let up = row < viewport.top;
        let before = self.transcript.anchor.clone();
        if up || row >= viewport.top + viewport.rows {
            view::scroll(self, size, up, Some(1));
        }
        if let Some(point) = view::transcript_point(self, size, (row, col), true)
            && let Some(selection) = &mut self.text_selection
            && selection
                .transcript
                .as_ref()
                .is_some_and(|anchors| anchors.head != point)
        {
            selection.extend(point);
            return true;
        }
        before != self.transcript.anchor
    }

    fn message_menu_at(
        &self,
        size: (usize, usize),
        row: usize,
        col: usize,
        context: crate::message_menu::Context,
    ) -> Option<crate::message_menu::Menu> {
        let point = view::transcript_point(self, size, (row, col), false)?;
        let available = !crate::message_menu::items(self, &point.id, &context).is_empty();
        available.then_some(crate::message_menu::Menu {
            id: point.id,
            at: (row, col),
            selected: 0,
            context,
        })
    }

    fn focused_message_menu(&self, size: (usize, usize)) -> Option<crate::message_menu::Menu> {
        let column = view::transcript_viewport(self, size)?.columns.start + 2;
        let visible = view::visible_messages(self, size);
        let menu = |(id, row): &(String, usize)| {
            let context =
                crate::message_menu::Context::message(&view::rendered_message(self, size, id));
            (!crate::message_menu::items(self, id, &context).is_empty()).then(|| {
                crate::message_menu::Menu {
                    id: id.clone(),
                    at: (*row, column),
                    selected: 0,
                    context,
                }
            })
        };
        self.navigation
            .aligned
            .as_ref()
            .and_then(|aligned| visible.iter().find(|(id, _)| id == aligned))
            .and_then(menu)
            .or_else(|| visible.iter().rev().find_map(menu))
    }

    fn open_message_menu(&mut self, menu: Option<crate::message_menu::Menu>, size: (usize, usize)) {
        self.close_message_menu();
        if menu.is_none() {
            return;
        }
        self.message_menu = menu;
        self.announce_message_menu(size);
    }

    fn close_message_menu(&mut self) {
        self.message_menu = None;
        if self.notice.starts_with(crate::message_menu::NOTICE) {
            self.status("", false);
        }
    }

    fn announce_message_menu(&mut self, size: (usize, usize)) {
        let (Some(placed), Some(menu)) = (
            crate::message_menu::place(self, size),
            self.message_menu.as_ref(),
        ) else {
            return;
        };
        let text = format!(
            "{}{} ({} of {}) · ↑↓ choose · Enter run · Esc close",
            crate::message_menu::NOTICE,
            placed.items[placed.selected].describe(&menu.context),
            placed.selected + 1,
            placed.items.len()
        );
        self.status(text, false);
    }

    fn message_menu_key(&mut self, key: &Key, size: (usize, usize)) -> Option<Action> {
        let Some(placed) = crate::message_menu::place(self, size) else {
            self.close_message_menu();
            return None;
        };
        let last = placed.items.len() - 1;
        let select = |app: &mut Self, index: usize| {
            if let Some(menu) = &mut app.message_menu {
                menu.selected = index;
            }
            app.announce_message_menu(size);
            Some(Action::None)
        };
        match key {
            Key::Escape => {
                self.close_message_menu();
                Some(Action::None)
            }
            Key::Up => select(self, placed.selected.saturating_sub(1)),
            Key::Down => select(self, (placed.selected + 1).min(last)),
            Key::Home => select(self, 0),
            Key::End => select(self, last),
            Key::Enter => Some(self.message_menu_run(placed.items[placed.selected])),
            Key::MouseDown { row, col } if placed.item_at(*row, *col).is_some() => {
                self.pointer = None;
                Some(Action::None)
            }
            Key::Click { row, col } if placed.item_at(*row, *col).is_some() => {
                self.pointer = None;
                let (_, item) = placed.item_at(*row, *col)?;
                Some(self.message_menu_run(item))
            }
            Key::MouseMove { .. } | Key::Focus(_) | Key::ThemeMode(_) => None,
            _ => {
                self.close_message_menu();
                None
            }
        }
    }

    fn message_menu_run(&mut self, item: crate::message_menu::Item) -> Action {
        use crate::message_menu::Item;
        let Some(menu) = self.message_menu.clone() else {
            return Action::None;
        };
        self.close_message_menu();
        let context = &menu.context;
        match item {
            Item::Copy => {
                return crate::message_menu::content(self, &menu.id)
                    .map_or(Action::None, Action::Copy);
            }
            Item::OpenLink(index) => {
                return context
                    .links
                    .get(index)
                    .map_or(Action::None, |url| Action::OpenUrl(url.clone()));
            }
            Item::CopyLink(index) => {
                return context
                    .links
                    .get(index)
                    .map_or(Action::None, |url| Action::Copy(url.clone()));
            }
            Item::CopyTable(index) => {
                return context
                    .tables
                    .get(index)
                    .and_then(|table| {
                        crate::message::transcript_table(
                            &self.transcript.messages,
                            &table.message,
                            &table.part,
                            table.index,
                        )
                    })
                    .map_or(Action::None, |(_, markdown)| {
                        Action::Clip(crate::history::Clip {
                            text: markdown,
                            success: Some("Table copied as Markdown"),
                            failure: "Could not copy the table",
                        })
                    });
            }
            Item::Preview(index) => {
                if let Some((picture, name)) = context.pictures.get(index) {
                    crate::image_view::open_picture(self, picture.clone(), name);
                }
                return Action::None;
            }
            Item::Undo | Item::Edit => {}
        }
        let Some(session) = self.id.clone() else {
            return Action::None;
        };
        if !crate::message_menu::withdrawable(self, &menu.id) {
            self.status(
                "The message was already dispatched; nothing was withdrawn",
                true,
            );
            return Action::None;
        }
        self.pending_edit = (item == Item::Edit)
            .then(|| crate::message_menu::content(self, &menu.id))
            .flatten()
            .map(|text| (session.clone(), menu.id.clone(), text));
        Action::Control(
            Identity::Pending(session.clone(), menu.id.clone()),
            Call {
                operation: "session.pending.remove",
                scope: Scope::Session(session.clone()),
                request: json!({"params":{"sessionID":session,"messageID":menu.id}}),
            },
            if item == Item::Edit {
                "Edit queued message"
            } else {
                "Withdraw queued message"
            },
        )
    }

    fn settle_pending_edit(&mut self, identity: &Identity, accepted: bool) {
        let Identity::Pending(session, id) = identity else {
            return;
        };
        if !self
            .pending_edit
            .as_ref()
            .is_some_and(|(edit_session, edit_id, _)| edit_session == session && edit_id == id)
        {
            return;
        }
        let Some((_, _, text)) = self.pending_edit.take() else {
            return;
        };
        if !accepted || self.id.as_deref() != Some(session.as_str()) {
            return;
        }
        let draft = self.draft.text();
        let next = if draft.is_empty() {
            text
        } else {
            format!("{draft}\n\n{text}")
        };
        self.draft.replace(&next);
    }

    fn pointer_move(&mut self, press: &PointerPress, row: usize, col: usize, released: bool) {
        match &press.target {
            PointerTarget::Draft(area, pointer) => {
                let (row, col) = area.endpoint(row, col);
                self.draft.select_pointer(pointer, row, col, released);
            }
            PointerTarget::Text(rows, cols) => {
                if let Some(selection) = &mut self.text_selection {
                    let (row, col) = if row < rows.start {
                        (rows.start, cols.start)
                    } else if row >= rows.end {
                        (rows.end - 1, cols.end - 1)
                    } else {
                        (row, col.clamp(cols.start, cols.end - 1))
                    };
                    selection.update(row, col);
                }
            }
            PointerTarget::Transcript { .. } => {
                if let Some(point) = view::transcript_point(self, press.size, (row, col), true)
                    && let Some(selection) = &mut self.text_selection
                {
                    selection.extend(point);
                }
            }
            PointerTarget::None => {}
        }
    }

    fn edit_intent_at(&mut self, key: Key, dimensions: (usize, usize), now: Instant) -> Action {
        if self.frontend_route().is_some() {
            return match key {
                Key::Escape => {
                    self.frontend_route = None;
                    Action::None
                }
                Key::Ctrl('c') => Action::Quit,
                _ => Action::None,
            };
        }
        if matches!(self.modal, Modal::Scrap) {
            return if key == Key::Escape {
                self.modal = Modal::None;
                Action::Landing
            } else {
                Action::None
            };
        }
        let key = if key.is_newline_stroke()
            && (!matches!(self.modal, Modal::None)
                || self.activity_focus.is_some()
                || crate::actions::engaged(self)
                || crate::drafting::engaged(self)
                || crate::history::engaged(self)
                || crate::navigate::engaged(self)
                || crate::skills::engaged(self)
                || (crate::find::engaged(self) && self.slash.is_none()))
        {
            key.semantic_newline()
        } else {
            key
        };
        if matches!(self.modal, Modal::None)
            && self.activity_focus.is_some()
            && !crate::actions::engaged(self)
            && !crate::drafting::engaged(self)
            && !crate::history::engaged(self)
            && !crate::navigate::engaged(self)
            && !crate::skills::engaged(self)
            && crate::composer::visible(self).is_none()
        {
            if matches!(key, Key::Enter | Key::Char(' ')) {
                let hit = self.activity_focus.clone().unwrap();
                if !self.expanded_changes.remove(&hit) {
                    self.expanded_changes.insert(hit);
                }
                return Action::None;
            }
            if matches!(key, Key::Escape) {
                self.activity_focus = None;
                return Action::None;
            }
            if matches!(
                key,
                Key::Char(_) | Key::Paste(_) | Key::Backspace | Key::Delete | Key::Newline
            ) {
                return Action::None;
            }
        }
        if !self.settings.mouse()
            && matches!(
                key,
                Key::Wheel { .. }
                    | Key::Click { .. }
                    | Key::MouseDown { .. }
                    | Key::MenuClick { .. }
                    | Key::MouseDrag { .. }
                    | Key::MouseMove { .. }
            )
        {
            return Action::None;
        }
        if self.message_menu.is_some()
            && let Some(action) = self.message_menu_key(&key, dimensions)
        {
            return action;
        }
        if matches!(self.modal, Modal::Meeting) && !matches!(key, Key::Focus(_) | Key::ThemeMode(_))
        {
            return match crate::meeting::key(self, key, dimensions) {
                crate::meeting::Next::None => Action::None,
                crate::meeting::Next::Chat(id) => Action::Switch(id),
                crate::meeting::Next::Workspaces => self.run(Command::Workspaces),
            };
        }
        if let Key::MouseMove { row, col }
        | Key::MouseDown { row, col }
        | Key::MouseDrag { row, col } = key
        {
            self.hover = Some((row, col));
        }
        if let Key::MouseMove { row, col } = key {
            if let Some((index, _)) = crate::message_menu::place(self, dimensions)
                .and_then(|placed| placed.item_at(row, col))
                && let Some(menu) = &mut self.message_menu
                && menu.selected != index
            {
                menu.selected = index;
                self.announce_message_menu(dimensions);
            }
            return Action::None;
        }
        if let Key::MenuClick { row, col } = key {
            self.pointer = None;
            self.text_selection = None;
            let menu = view::frame(self, dimensions)
                .lines
                .get(row)
                .map(|line| crate::message_menu::Context::row(line, col))
                .and_then(|context| self.message_menu_at(dimensions, row, col, context));
            self.open_message_menu(menu, dimensions);
            return Action::None;
        }
        let dock = matches!(key, Key::MouseDown { .. } | Key::Click { .. })
            .then(|| view::decision_dock(self, dimensions))
            .flatten();
        match key {
            Key::Focus(focused) => {
                self.terminal_focused = focused;
                if !focused {
                    self.pointer = None;
                    self.hover = None;
                    self.attention.available();
                }
                return Action::None;
            }
            Key::ThemeMode(light) => {
                self.system_light = light;
                return Action::None;
            }
            Key::MouseDown { row, col } => {
                self.pointer = Some(PointerPress {
                    start: (row, col),
                    last: (row, col),
                    size: dimensions,
                    moved: false,
                    target: self.pointer_down(dimensions, (row, col), dock, now),
                });
                return Action::None;
            }
            Key::MouseDrag { row, col } | Key::Click { row, col } => {
                let released = matches!(key, Key::Click { .. });
                if let Some(mut press) = self.pointer.take() {
                    press.moved |= !released || press.start != (row, col);
                    press.last = (row, col);
                    if press.size != dimensions {
                        self.text_selection = None;
                        return Action::None;
                    }
                    if press.moved {
                        self.pointer_move(&press, row, col, released);
                    }
                    if !released {
                        self.pointer = Some(press);
                        return Action::None;
                    }
                    if press.moved {
                        if self.settings.copy_on_select()
                            && let Some(selection) = &self.text_selection
                            && selection.dialog
                            && selection.dragging
                            && let text = selection.text()
                            && !text.is_empty()
                        {
                            self.text_selection = None;
                            return Action::Copy(text);
                        }
                        return Action::None;
                    }
                    if matches!(press.target, PointerTarget::Transcript { multi: true }) {
                        return Action::None;
                    }
                }
                if !released {
                    return Action::None;
                }
                self.text_selection = None;
            }
            ref copy
                if selection_copy_key(copy, cfg!(target_os = "macos"))
                    && self
                        .text_selection
                        .as_ref()
                        .is_some_and(|selection| selection.dragging) =>
            {
                let text = self.selection_text(dimensions);
                self.text_selection = None;
                if !text.is_empty() {
                    return Action::Copy(text);
                }
            }
            _ => {}
        }
        self.pointer = None;
        if self.text_selection.is_some() && key.stroke().is_some() {
            self.text_selection = None;
            if matches!(key, Key::Escape) {
                return Action::None;
            }
        }
        if crate::actions::engaged(self) {
            if self.exits(&key) {
                return Action::Quit;
            }
            let next = crate::actions::key(self, key, dimensions);
            if let Some(op) = crate::switcher::renamed(self, &next) {
                return Action::Manage(op);
            }
            return self.act(next);
        }
        if crate::drafting::engaged(self) {
            if key == Key::Ctrl('c') {
                return Action::Quit;
            }
            let next = crate::drafting::key(self, key, dimensions);
            return self.drafted(next);
        }
        if crate::history::engaged(self) {
            if key == Key::Ctrl('c') {
                return Action::Quit;
            }
            let next = crate::history::key(self, key, dimensions);
            return self.history(next);
        }
        if crate::navigate::engaged(self) {
            if self.exits(&key) {
                return Action::Quit;
            }
            crate::navigate::key(self, key, dimensions);
            return Action::None;
        }
        if crate::skills::engaged(self) {
            if key == Key::Ctrl('c') {
                return Action::Quit;
            }
            return crate::skills::key(self, key, dimensions).map_or(Action::None, Action::Skills);
        }
        if matches!(self.modal, Modal::None)
            && !crate::find::engaged(self)
            && let Some(action) = self.edit_child_answer(&key, dimensions)
        {
            return action;
        }
        let bounded = if matches!(self.modal, Modal::Decision)
            && !matches!(key, Key::Wheel { .. } | Key::Click { .. })
        {
            None
        } else {
            view::legacy_dialog_geometry(self, dimensions)
        };
        let key = match (bounded, key) {
            (Some((x, y, width, height)), Key::Wheel { up, row, col }) => {
                if !(x..x + width).contains(&col) || !(y..y + height).contains(&row) {
                    return Action::None;
                }
                match (&self.modal, up) {
                    (Modal::Decision, true) => Key::PageUp,
                    (Modal::Decision, false) => Key::PageDown,
                    (_, true) => Key::Up,
                    (_, false) => Key::Down,
                }
            }
            (Some((x, y, width, height)), Key::Click { row, col }) => {
                let outside = !(x..x + width).contains(&col) || !(y..y + height).contains(&row);
                if outside && dock.is_some() {
                    return Action::None;
                }
                if outside || view::legacy_dialog_close_hit(self, dimensions, row, col) {
                    Key::Escape
                } else if matches!(self.modal, Modal::Decision)
                    && self
                        .decision_draft
                        .as_ref()
                        .is_some_and(|draft| self.decision_editable(draft))
                    && let Some(index) =
                        crate::review_dialog::layout(self, dimensions).action_at(row, col)
                {
                    if let Some(draft) = self.decision_draft.as_mut() {
                        draft.selected = Some(index);
                        draft.feedback = None;
                    }
                    return Action::None;
                } else if matches!(self.modal, Modal::Decision)
                    && self
                        .decision_draft
                        .as_ref()
                        .is_some_and(|draft| self.decision_editable(draft))
                    && let Some(choice) =
                        crate::review_dialog::choice_at(self, dimensions, row, col)
                {
                    if let Some(draft) = self.decision_draft.as_mut()
                        && let Some(structured) = draft.structured.as_mut()
                    {
                        structured.pick(choice);
                        draft.feedback = None;
                    }
                    return Action::None;
                } else if let Some(index) = view::legacy_dialog_index(self, dimensions, row, col) {
                    match &mut self.modal {
                        Modal::Decision => {
                            if self
                                .decision_draft
                                .as_ref()
                                .is_some_and(|draft| self.decision_editable(draft))
                                && let Some(draft) = self.decision_draft.as_mut()
                            {
                                draft.selected = Some(index);
                                draft.feedback = None;
                            }
                            return Action::None;
                        }
                        Modal::Approval(selected) => {
                            *selected = index;
                            return Action::None;
                        }
                        Modal::Pending(selected) => {
                            *selected = index;
                            self.pending_target = self
                                .transcript
                                .pending
                                .get(index)
                                .and_then(|item| wire::field(item, "id"))
                                .map(str::to_owned);
                            return Action::None;
                        }
                        Modal::Terminals(selected)
                        | Modal::Attachments(selected)
                        | Modal::Shells(selected)
                        | Modal::Decisions(selected)
                        | Modal::Changes {
                            selected,
                            detail: None,
                        } => {
                            *selected = index;
                            Key::Enter
                        }
                        _ => return Action::None,
                    }
                } else {
                    return Action::None;
                }
            }
            (_, key) => key,
        };
        // Only consume wheel and button events in the body of the active surface.
        let key = match key {
            Key::Wheel { up, row, col }
                if matches!(
                    self.modal,
                    Modal::Commands(_)
                        | Modal::Agents(_)
                        | Modal::Models { .. }
                        | Modal::Sessions(_)
                        | Modal::DotThreads(_)
                ) =>
            {
                let Some(panel) = view::picker_panel(self, dimensions) else {
                    return Action::None;
                };
                if !(panel.x..panel.x + panel.width).contains(&col)
                    || !(panel.y..panel.y + panel.lines.len()).contains(&row)
                {
                    return Action::None;
                }
                if up { Key::Up } else { Key::Down }
            }
            Key::Wheel { .. } | Key::Click { .. }
                if matches!(self.modal, Modal::SessionMemory(_)) =>
            {
                key
            }
            Key::Wheel { up, row, col } if (2..dimensions.1.saturating_sub(1)).contains(&row) => {
                if matches!(self.modal, Modal::None)
                    && let Some(dot) = self.dot_thread.as_mut()
                {
                    dot.scroll_by(up, 3);
                    return Action::None;
                }
                if matches!(self.modal, Modal::None) {
                    let header = crate::atelier::session_header_rows(self, dimensions.1);
                    let body = header
                        ..dimensions
                            .1
                            .saturating_sub(crate::atelier::bar_rows(dimensions.1));
                    let rail = crate::rail::placement(self, dimensions.0).filter(|placement| {
                        col >= dimensions
                            .0
                            .saturating_sub(crate::rail::columns(*placement, dimensions.0))
                            && body.contains(&row)
                    });
                    let chat = rail
                        .is_none()
                        .then(|| view::chat_geometry(self, dimensions));
                    if chat.is_some_and(|(_, rows)| row >= header + rows) {
                        return Action::None;
                    }
                    let multiplier = if self.settings.scroll_acceleration() {
                        match self
                            .scroll_last
                            .and_then(|last| now.checked_duration_since(last))
                        {
                            Some(interval)
                                if interval <= Duration::from_millis(150)
                                    && interval >= Duration::from_millis(6) =>
                            {
                                self.scroll_last = Some(now);
                                self.scroll_intervals
                                    .push_back(interval.as_secs_f64() * 1000.0);
                                if self.scroll_intervals.len() > 3 {
                                    self.scroll_intervals.pop_front();
                                }
                                let average = self.scroll_intervals.iter().sum::<f64>()
                                    / self.scroll_intervals.len() as f64;
                                (1.0 + 0.8 * ((100.0 / average / 3.0).exp() - 1.0)).min(6.0)
                            }
                            Some(interval) if interval < Duration::from_millis(6) => 1.0,
                            _ => {
                                self.scroll_last = Some(now);
                                self.scroll_intervals.clear();
                                1.0
                            }
                        }
                    } else {
                        self.scroll_last = None;
                        self.scroll_intervals.clear();
                        1.0
                    };
                    self.scroll_remainder += if self.settings.scroll_acceleration() {
                        multiplier
                    } else {
                        self.settings.scroll_speed()
                    };
                    let step = self.scroll_remainder.floor() as usize;
                    self.scroll_remainder -= step as f64;
                    if step == 0 {
                        return Action::None;
                    }
                    if let Some(placement) = rail {
                        let cols = crate::rail::columns(placement, dimensions.0);
                        let rows = body.len();
                        let max =
                            crate::rail::render(self, cols, crate::rail::width(dimensions.0), rows)
                                .max_scroll;
                        self.rail.scroll = if up {
                            self.rail.scroll.min(max).saturating_sub(step)
                        } else {
                            self.rail.scroll.saturating_add(step).min(max)
                        };
                        return Action::None;
                    }
                    if let Some(geometry) = chat
                        && view::scroll_chat(self, geometry, up, Some(step))
                        && self.transcript.before.is_some()
                    {
                        return Action::Older;
                    }
                    return Action::None;
                }
                if up { Key::Up } else { Key::Down }
            }
            Key::Click { row, col } if matches!(self.modal, Modal::Projects(_)) => {
                match crate::atelier::page_row(row, dimensions, crate::projects::PAGE_SKIP) {
                    Some(row) => Key::Click { row, col },
                    None => return Action::None,
                }
            }
            Key::Click { row, col } if matches!(self.modal, Modal::Usage(_)) => {
                match crate::atelier::page_row(row, dimensions, crate::usage::PAGE_SKIP) {
                    Some(row) => Key::Click { row, col },
                    None => return Action::None,
                }
            }
            Key::Click { .. } if matches!(self.modal, Modal::Swarm(_) | Modal::Update(_)) => key,
            Key::Click { .. } if crate::connect::clickable(self) => key,
            Key::Click { .. } if crate::services::clickable(self) => key,
            Key::Click { row, col } => {
                if matches!(self.modal, Modal::None) && self.dot_thread.is_some() {
                    return Action::None;
                }
                if matches!(self.modal, Modal::None) {
                    use crate::terminal::Hit;
                    if let Some(index) = view::attachment_tray_hit(self, dimensions, row, col) {
                        crate::image_view::open_draft(self, index);
                        return Action::None;
                    }
                    if let Some((draft_row, draft_col, width, height)) =
                        view::composer_hit(self, dimensions, row, col)
                    {
                        self.activity_focus = None;
                        self.draft.place_cursor(draft_row, draft_col, width, height);
                        self.sync_slash(true);
                        return Action::None;
                    }
                    if let Some(target) = view::rail_hit(self, dimensions, row, col) {
                        return match target {
                            crate::rail::Target::Section(section) => {
                                self.rail.toggle_section(section);
                                Action::None
                            }
                            crate::rail::Target::Child(id) => Action::Switch(id),
                            crate::rail::Target::TaskPage { older } => {
                                crate::composer::rail_task_page(self, older)
                                    .map_or(Action::None, Action::Composer)
                            }
                        };
                    }
                    let frame = view::frame(self, dimensions);
                    self.activity_focus = None;
                    if view::review_cue_at(self, &frame, dimensions, row, col) {
                        let next = crate::composer::open_reviews(self);
                        return self.compose(next);
                    }
                    if view::collapsed_decision_at(self, dimensions, row)
                        && let Some(request) = self.collapsed_request().cloned()
                    {
                        self.collapsed_decision = None;
                        self.open_decision(request);
                        return Action::None;
                    }
                    if let Some((picture, name)) = frame
                        .lines
                        .get(row)
                        .and_then(|line| crate::image_view::picture_at(line, col))
                    {
                        crate::image_view::open_picture(self, picture, &name);
                        return Action::None;
                    }
                    if let Some(url) = frame.lines.get(row).and_then(|line| line.link_at(col)) {
                        return Action::OpenUrl(url.to_owned());
                    }
                    if let Some(line) = frame.lines.get(row)
                        && let Some(hit) = line.hit.clone()
                    {
                        match hit {
                            Hit::Toggle { target, .. } if target == "project-member-actions" => {
                                if crate::composer::project_confirmation(self).is_none()
                                    && let Some(key) = crate::project_members::inline_action_key(
                                        &frame.lines[row].text,
                                        col,
                                    )
                                    && let Some(next) = crate::composer::key(self, &key)
                                {
                                    return self.compose(next);
                                }
                                return Action::None;
                            }
                            Hit::Toggle {
                                message,
                                part,
                                target,
                            } if target.starts_with("table:") => {
                                let copied = target
                                    .strip_prefix("table:")
                                    .and_then(|table| table.parse().ok())
                                    .and_then(|table| {
                                        crate::message::transcript_table(
                                            &self.transcript.messages,
                                            &message,
                                            &part,
                                            table,
                                        )
                                    });
                                let border = frame.lines[row].text.contains('┌');
                                if let Some((tsv, markdown)) = copied {
                                    return Action::Clip(if border {
                                        crate::history::Clip {
                                            text: markdown,
                                            success: Some("Table copied as Markdown"),
                                            failure: "Could not copy the table",
                                        }
                                    } else {
                                        crate::history::Clip {
                                            text: tsv,
                                            success: Some(
                                                "Table copied as TSV · click its top border for Markdown",
                                            ),
                                            failure: "Could not copy the table",
                                        }
                                    });
                                }
                                return Action::None;
                            }
                            Hit::Toggle {
                                message, target, ..
                            } if target == "project-member" => {
                                if crate::composer::project_confirmation(self).is_none() {
                                    self.composer.tab = None;
                                    return Action::Switch(message);
                                }
                            }
                            Hit::SubagentTask { id, right } => {
                                if col < right
                                    && let Some(next) = crate::composer::picker_task(self, &id)
                                {
                                    return self.compose(next);
                                }
                            }
                            Hit::Toggle {
                                message,
                                part,
                                target,
                            } if target == "review-item" => {
                                let next = crate::composer::review_click(self, &message, &part);
                                return self.compose(next);
                            }
                            Hit::Toggle {
                                message,
                                part,
                                target,
                            } if target == "child-answer" => {
                                if (3..9).contains(&col)
                                    && let Some(parent) = self.id.clone()
                                {
                                    return self.open_child_answer(&crate::composer::ChildTarget {
                                        parent,
                                        child: message,
                                        question: part,
                                    });
                                }
                            }
                            Hit::Change { .. } | Hit::Toggle { .. } => {
                                self.activity_focus = match &hit {
                                    Hit::Toggle { .. } => Some(hit.clone()),
                                    _ => None,
                                };
                                if !self.expanded_changes.remove(&hit) {
                                    self.expanded_changes.insert(hit);
                                }
                            }
                        }
                    }
                    return Action::None;
                }
                if matches!(self.modal, Modal::Sessions(_)) {
                    return match crate::switcher::click(self, dimensions, (row, col)) {
                        Some(key) => self.edit(key, dimensions),
                        None => Action::None,
                    };
                }
                if matches!(self.modal, Modal::DotThreads(_)) {
                    return match crate::dot_thread::list_click(self, dimensions, (row, col)) {
                        Some(key) => self.edit(key, dimensions),
                        None => Action::None,
                    };
                }
                if let Modal::Commands(select) = &self.modal {
                    let (x, y, width, _) = crate::dialog::palette_geometry(dimensions);
                    if !(x..x + width).contains(&col) || row < y {
                        return Action::None;
                    }
                    let (options, _) = crate::palette::options(self);
                    let view = crate::dialog::View::new(&options, &select.filter.text());
                    let viewport = crate::dialog::palette_viewport(dimensions.1);
                    let Some(index) = select.hit(&view, row - y, viewport) else {
                        return Action::None;
                    };
                    if let Modal::Commands(select) = &mut self.modal {
                        select.selected = index;
                    }
                    return self.edit(Key::Enter, dimensions);
                }
                if matches!(self.modal, Modal::Models { .. }) {
                    let Some(index) = crate::model::hit(self, dimensions, row, col) else {
                        return Action::None;
                    };
                    if let Modal::Models { selected, .. } = &mut self.modal {
                        *selected = index;
                    }
                    return self.edit(Key::Enter, dimensions);
                }
                let body = dimensions.1.saturating_sub(3);
                let live_decisions = self.live_decisions().count();
                let (selected, count) = match &mut self.modal {
                    Modal::Terminals(selected) => (selected, self.terminals.len()),
                    Modal::Attachments(selected) => (
                        selected,
                        crate::attachment::list(&self.transcript.messages).len(),
                    ),
                    Modal::Shells(selected) => (selected, self.shells.len()),
                    Modal::Decisions(selected) => (selected, live_decisions),
                    Modal::Changes {
                        selected,
                        detail: None,
                    } => (selected, self.changes.len()),
                    _ => return Action::None,
                };
                if !(3..dimensions.1.saturating_sub(1)).contains(&row) {
                    return Action::None;
                }
                let index = view::picker_start(*selected, count, body) + row - 3;
                if index >= count {
                    return Action::None;
                }
                *selected = index;
                Key::Enter
            }
            key => key,
        };
        if selection_copy_key(&key, cfg!(target_os = "macos"))
            && self.draft_focused()
            && let Some(text) = self.draft.take_selected_text()
            && !text.is_empty()
        {
            return Action::Copy(text);
        }
        if matches!(self.modal, Modal::None)
            && !crate::composer::worker(self)
            && !self.draft.text().is_empty()
            && self.keymap.commands(false, &key).contains(&"input_clear")
        {
            self.draft.clear();
            self.slash = None;
            return Action::None;
        }
        if self.exits(&key) {
            return Action::Quit;
        }
        if matches!(self.modal, Modal::Voice) {
            if key == Key::Escape {
                self.modal = Modal::None;
            } else if self.voice.key(key, self.online && self.id.is_some()) {
                return Action::StartVoice;
            }
            return Action::None;
        }
        if crate::find::engaged(self)
            && matches!(self.modal, Modal::None)
            && self.leader.is_none()
            && self.slash.is_none()
            && crate::find::key(self, &key)
        {
            return Action::None;
        }
        if let Modal::Usage(usage) = &mut self.modal
            && usage.configurable_dialog_open()
        {
            return Action::Usage(usage.configurable_dialog_key(
                key,
                &self.keymap,
                self.settings.leader_timeout(),
            ));
        }
        if self
            .leader
            .is_some_and(|when| when.elapsed() > self.settings.leader_timeout())
        {
            self.leader = None;
        }
        if let Modal::Projects(projects) = &mut self.modal
            && projects.view == crate::project_views::View::List
            && projects.confirm.is_none()
            && self
                .keymap
                .commands(self.leader.is_some(), &key)
                .contains(&"projects.home")
        {
            self.leader = None;
            projects.open_home();
            return Action::None;
        }
        if self.leader.is_none()
            && matches!(self.modal, Modal::Workspaces(_))
            && let Some(action) = self.keymap.workspace(false, &key)
        {
            return self.workspace_key(&key, Some(action), dimensions.0);
        }
        if self.keymap.leader(&key) {
            self.leader = Some(Instant::now());
            return Action::None;
        }
        if self.leader.take().is_some() {
            if matches!(self.modal, Modal::Workspaces(_))
                && let Some(action) = self.keymap.workspace(true, &key)
            {
                return self.workspace_key(&key, Some(action), dimensions.0);
            }
            let commands = self.keymap.commands(true, &key);
            if matches!(self.modal, Modal::None) && self.dot_thread.is_some() {
                if commands.contains(&"command_list") {
                    self.modal = Modal::Commands(crate::dialog::Select::default());
                    return Action::None;
                }
                if commands.contains(&"session_list") {
                    return self.run(Command::Sessions);
                }
                if commands.contains(&"dot_thread_list") {
                    return self.run(Command::DotThreads);
                }
                if commands.contains(&"sidebar_toggle") {
                    crate::rail::toggle(self);
                    return Action::None;
                }
                return match crate::dot_thread::key(self, key, dimensions) {
                    crate::dot_thread::Next::None => Action::None,
                    crate::dot_thread::Next::Op(op) => Action::DotThread(op),
                    crate::dot_thread::Next::Exit => {
                        self.dot_thread = None;
                        Action::None
                    }
                };
            }
            if let Some(action) = self.autocomplete_key(&commands) {
                return action;
            }
            if commands.contains(&"prompt.prediction.accept") && self.accept_prediction(dimensions)
            {
                return Action::None;
            }
            if self.clipboard_binding(&commands) {
                return self.read_clipboard();
            }
            if commands.contains(&"input_attachment_preview")
                && self.draft_focused()
                && crate::image_view::open_draft(self, 0)
            {
                return Action::None;
            }
            if self.edit_prompt_history(&commands, dimensions)
                || self.edit_prompt_binding(&commands, dimensions)
            {
                return Action::None;
            }
            if matches!(self.modal, Modal::None)
                && self.slash.is_none()
                && (commands.contains(&"input_submit") || commands.contains(&"prompt_submit"))
            {
                return self.submit_prompt(None);
            }
            if matches!(self.modal, Modal::None)
                && commands.contains(&crate::composer::ANSWER)
                && let Some(next) = crate::composer::picker_answer(self)
            {
                return self.compose(next);
            }
            let child = commands.contains(&"session_child_first");
            if matches!(self.modal, Modal::None)
                && (child || key != Key::Down)
                && let Some(next) =
                    crate::composer::leader(self, if child { &Key::Down } else { &key })
            {
                return self.compose(next);
            }
            if matches!(&self.modal, Modal::ShellOutput { shell, .. } if shell.status() == "running")
                && key == Key::Char('k')
            {
                return Action::VerifyKill;
            }
            if let Some(action) = self.bound(&commands, true, dimensions) {
                return action;
            }
            return match key {
                Key::Char('U') => {
                    let (usage, requests) = crate::usage::Usage::open();
                    self.modal = Modal::Usage(Box::new(usage));
                    Action::Usage(requests)
                }
                Key::Char('r') => {
                    self.modal = Modal::Decisions(0);
                    Action::None
                }
                _ => Action::None,
            };
        }
        let commands = self.keymap.commands(false, &key);
        if matches!(self.modal, Modal::None) && self.dot_thread.is_some() {
            if commands.contains(&"command_list") {
                self.modal = Modal::Commands(crate::dialog::Select::default());
                return Action::None;
            }
            if commands.contains(&"session_list") {
                return self.run(Command::Sessions);
            }
            if commands.contains(&"dot_thread_list") {
                return self.run(Command::DotThreads);
            }
            return match crate::dot_thread::key(self, key, dimensions) {
                crate::dot_thread::Next::None => Action::None,
                crate::dot_thread::Next::Op(op) => Action::DotThread(op),
                crate::dot_thread::Next::Exit => {
                    self.dot_thread = None;
                    Action::None
                }
            };
        }
        if let Some(action) = self.autocomplete_key(&commands) {
            return action;
        }
        if self.prediction_eligible() {
            if key == Key::Escape && self.prediction_text().is_some() {
                self.dismiss_prediction();
                if !self.interruptible() {
                    return Action::None;
                }
            }
            if crate::composer::project_member_step(self, &key).is_none()
                && (key == Key::Tab || commands.contains(&"prompt.prediction.accept"))
                && self.accept_prediction(dimensions)
            {
                return Action::None;
            }
        }
        if matches!(self.modal, Modal::None)
            && key == Key::Escape
            && !crate::find::engaged(self)
            && crate::composer::visible(self).is_none()
            && self.draft.clear_selection()
        {
            return Action::None;
        }
        if key == Key::Escape && self.clipboard_pending && self.draft_focused() {
            self.clipboard_pending = false;
            self.clipboard_notice =
                Some(("Clipboard read cancelled · draft retained".into(), false));
            return Action::None;
        }
        if self.edit_prompt_history(&commands, dimensions) {
            return Action::None;
        }
        if matches!(self.modal, Modal::None)
            && key != Key::Enter
            && commands.contains(&crate::composer::ANSWER)
            && let Some(next) = crate::composer::picker_answer(self)
            && (key != Key::Char('r') || matches!(next, crate::composer::Next::Answer(_)))
        {
            return self.compose(next);
        }
        if matches!(self.modal, Modal::None)
            && let Some(next) = crate::composer::key(self, &key)
        {
            return self.compose(next);
        }
        if matches!(self.modal, Modal::None)
            && self.activity_focus.is_none()
            && !crate::find::engaged(self)
            && crate::composer::worker(self)
            && commands.contains(&"session_parent")
            && let Some(parent) = wire::field(self.session_info(), "parentID")
        {
            return Action::Switch(parent.to_owned());
        }
        if matches!(self.modal, Modal::None)
            && self.draft.text().is_empty()
            && let Some(target) = crate::composer::project_member_step(self, &key)
        {
            return Action::Switch(target);
        }
        if matches!(self.modal, Modal::None)
            && !crate::composer::worker(self)
            && !self.draft.text().is_empty()
        {
            let input = [
                ("input_move_left", Key::Left),
                ("input_move_right", Key::Right),
                ("input_move_up", Key::Up),
                ("input_move_down", Key::Down),
                ("input_backspace", Key::Backspace),
                ("input_delete", Key::Delete),
                ("input_line_home", Key::Ctrl('a')),
                ("input_line_end", Key::Ctrl('e')),
                ("input_delete_to_line_start", Key::Ctrl('u')),
                ("input_delete_to_line_end", Key::Ctrl('k')),
                ("input_delete_word_backward", Key::Ctrl('w')),
            ]
            .into_iter()
            .find_map(|(name, key)| commands.contains(&name).then_some(key));
            if let Some(input) = input {
                if matches!(input, Key::Up | Key::Down) {
                    if crate::composer::prompt_moves(&mut self.draft, &input)
                        || !commands.contains(&"session_child_first")
                    {
                        return Action::None;
                    }
                } else {
                    let changes_text = matches!(
                        input,
                        Key::Backspace | Key::Delete | Key::Ctrl('u' | 'k' | 'w')
                    );
                    let before = changes_text.then(|| self.draft.text());
                    self.draft.edit(input);
                    if let Some(before) = before {
                        self.sync_slash(before != self.draft.text());
                    }
                    return Action::None;
                }
            }
        }
        if self.clipboard_binding(&commands) {
            return self.read_clipboard();
        }
        if self.edit_prompt_binding(&commands, dimensions) {
            return Action::None;
        }
        if matches!(self.modal, Modal::None)
            && let Some(action) = self.bound(&commands, false, dimensions)
        {
            return action;
        }
        if matches!(self.modal, Modal::Sessions(_)) {
            return match crate::switcher::key(self, key, dimensions) {
                crate::switcher::Next::None => Action::None,
                crate::switcher::Next::Op(op) => Action::Manage(op),
                crate::switcher::Next::Submit(index) => {
                    let Modal::Sessions(select) = &self.modal else {
                        return Action::None;
                    };
                    if self.busy.is_none()
                        && let Some(id) =
                            crate::switcher::chosen(self, &select.filter.text(), index)
                    {
                        self.dot_thread = None;
                        return Action::Switch(id);
                    }
                    Action::None
                }
            };
        }
        if matches!(self.modal, Modal::DotThreads(_)) {
            return match crate::dot_thread::list_key(self, key, dimensions) {
                crate::dot_thread::ListNext::None => Action::None,
                crate::dot_thread::ListNext::Refresh => {
                    Action::DotThread(crate::dot_thread::Op::ListThreads)
                }
                crate::dot_thread::ListNext::Open(summary) => {
                    Action::DotThread(crate::dot_thread::open(self, summary))
                }
            };
        }
        if matches!(self.modal, Modal::Agents(_)) {
            let options = self.agent_options();
            let Modal::Agents(select) = &mut self.modal else {
                unreachable!()
            };
            let view = crate::dialog::View::new(&options, &select.filter.text());
            let viewport =
                crate::dialog::viewport(crate::dialog::Layout::Dialog, dimensions, &view);
            match select.bound_key(key, &self.keymap, &view, viewport) {
                crate::dialog::Outcome::Close => self.modal = Modal::None,
                crate::dialog::Outcome::Submit(index) => {
                    self.modal = Modal::None;
                    self.choose_agent(options[index].title.clone());
                }
                crate::dialog::Outcome::None => {}
            }
            return Action::None;
        }
        if let Modal::Mcp(state) = &mut self.modal {
            return match crate::mcp::key(&self.mcp, state, key, &self.keymap, dimensions) {
                crate::mcp::Next::None => Action::None,
                crate::mcp::Next::Close => {
                    self.modal = Modal::None;
                    Action::None
                }
                crate::mcp::Next::Toggle(server, operation) => Action::McpToggle(server, operation),
                crate::mcp::Next::Copy(text) => Action::Copy(text),
                crate::mcp::Next::Authorize(server) => {
                    let next = crate::authorize::mcp(self, &server);
                    self.service(next)
                }
            };
        }
        if matches!(self.modal, Modal::Service(_)) {
            let next = crate::services::key(self, key, dimensions);
            return self.service(next);
        }
        if matches!(self.modal, Modal::Commands(_)) {
            let (options, commands) = crate::palette::options(self);
            let Modal::Commands(select) = &mut self.modal else {
                unreachable!()
            };
            let view = crate::dialog::View::new(&options, &select.filter.text());
            let viewport = crate::dialog::palette_viewport(dimensions.1);
            match select.bound_key(key, &self.keymap, &view, viewport) {
                crate::dialog::Outcome::Close => self.modal = Modal::None,
                crate::dialog::Outcome::Submit(index) => {
                    self.modal = Modal::None;
                    if let Some(label) = crate::palette::gate_label(commands[index])
                        && let Some((id, _)) = crate::palette::pending_gate(self)
                    {
                        return self.gate_decide(&id, label, dimensions);
                    }
                    return self.run(commands[index]);
                }
                crate::dialog::Outcome::None => {}
            }
            return Action::None;
        }
        if matches!(self.modal, Modal::Swarm(_)) {
            return self.swarm_key(&key, dimensions);
        }
        if let Some(action) = self.route(&key, dimensions.0) {
            return action;
        }
        let live_decisions = if matches!(self.modal, Modal::Decisions(_)) {
            self.live_decisions().count()
        } else {
            0
        };
        match &mut self.modal {
            Modal::Commands(_)
            | Modal::Agents(_)
            | Modal::Sessions(_)
            | Modal::DotThreads(_)
            | Modal::Mcp(_)
            | Modal::Service(_)
            | Modal::Projects(_)
            | Modal::Meeting
            | Modal::Swarm(_)
            | Modal::Workspaces(_) => {
                unreachable!()
            }
            Modal::Approval(row) => {
                let index = *row;
                match key {
                    Key::Escape => self.modal = Modal::None,
                    Key::Up => *row = row.saturating_sub(1),
                    Key::Down => *row = row.saturating_add(1).min(APPROVAL_CATEGORIES.len()),
                    _ if let Some(mode) = [
                        ("dialog.autonomous.all_manual", "manual"),
                        ("dialog.autonomous.all_auto", "auto"),
                    ]
                    .into_iter()
                    .find_map(|(command, mode)| commands.contains(&command).then_some(mode)) =>
                    {
                        return self.change_approval(
                            json!({"permissions":mode,"guardrails":mode,"answers":mode}),
                        );
                    }
                    _ if commands.contains(&"dialog.autonomous.mode_previous")
                        || commands.contains(&"dialog.autonomous.mode_next") =>
                    {
                        if let Some(category) = APPROVAL_CATEGORIES.get(index).copied() {
                            let modes = ["manual", "approve_for_me", "auto"];
                            if let Some(at) = modes
                                .iter()
                                .position(|mode| self.approval()[category] == *mode)
                            {
                                let next = if commands.contains(&"dialog.autonomous.mode_previous")
                                {
                                    (at + modes.len() - 1) % modes.len()
                                } else {
                                    (at + 1) % modes.len()
                                };
                                return self.change_approval(json!({(category): modes[next]}));
                            }
                        } else if index == APPROVAL_CATEGORIES.len() {
                            let next = if crate::chrome::execution_mode(self.approval())
                                == "full_access"
                            {
                                "sandboxed"
                            } else {
                                "full_access"
                            };
                            return self.change_approval(json!({"execution": next}));
                        }
                    }
                    _ if commands.contains(&"dialog.autonomous.default_save") => {
                        if index < APPROVAL_CATEGORIES.len() {
                            return self.change_approval_default(index, false);
                        }
                    }
                    _ if commands.contains(&"dialog.autonomous.default_reset") => {
                        if index < APPROVAL_CATEGORIES.len() {
                            return self.change_approval_default(index, true);
                        }
                    }
                    Key::Ctrl('r') => return Action::Autonomy,
                    _ => {}
                }
                return Action::None;
            }
            Modal::Models {
                filter,
                stage,
                selected,
            } => {
                use crate::model::{Pick, Stage, is_antigravity, options};
                use crate::wire::field;
                let choices = options(
                    &self.models,
                    stage,
                    &filter.text(),
                    self.actions.models.as_ref(),
                    &self.providers,
                );
                match key {
                    Key::Escape => self.modal = Modal::None,
                    Key::Ctrl('t') if matches!(stage, Stage::Variant(..)) => {
                        let choices = options(
                            &self.models,
                            stage,
                            "",
                            self.actions.models.as_ref(),
                            &self.providers,
                        );
                        let current = self
                            .preferred_models
                            .get(&self.id)
                            .unwrap_or(&self.transcript.info["model"]);
                        let index = choices.iter().position(|choice| matches!(&choice.pick, Pick::Selection(value) if value["providerID"] == current["providerID"] && value["id"] == current["id"] && value["profile"] == current["profile"] && value["variant"] == current["variant"])).map_or(0, |index| (index + 1) % choices.len());
                        if let Some(Pick::Selection(value)) =
                            choices.get(index).map(|choice| &choice.pick)
                        {
                            let input = json!({"providerID":value["providerID"],"modelID":value["id"],"profile":value["profile"]});
                            let variant = value["variant"].as_str().map(str::to_owned);
                            crate::cycle::select(self, &input, Some(variant));
                            self.modal = Modal::None;
                        }
                    }
                    Key::Ctrl('u')
                        if stage.can_clear_variant(
                            &self.models,
                            self.preferred_models
                                .get(&self.id)
                                .unwrap_or(&self.transcript.info["model"]),
                        ) =>
                    {
                        if let Stage::Variant(model, profile) = stage {
                            let input = json!({"providerID":model["providerID"],"modelID":model["id"],"profile":profile});
                            crate::cycle::select(self, &input, Some(None));
                            self.modal = Modal::None;
                        }
                    }
                    key if matches!(
                        stage,
                        Stage::List | Stage::Provider { loading: false, .. }
                    ) && self
                        .keymap
                        .commands(false, &key)
                        .contains(&"model_provider_list") =>
                    {
                        return self.connect_from_models();
                    }
                    key if matches!(
                        stage,
                        Stage::List | Stage::Provider { loading: false, .. }
                    ) && self
                        .keymap
                        .commands(false, &key)
                        .contains(&"model_favorite_toggle") =>
                    {
                        if let Some(choice) = choices.get(*selected) {
                            match &choice.pick {
                                Pick::Model(model) => {
                                    if !is_antigravity(model) {
                                        crate::cycle::toggle_favorite(self, model, None)
                                    }
                                }
                                Pick::Profile(model, profile) => {
                                    crate::cycle::toggle_favorite(self, model, profile.as_deref());
                                }
                                Pick::Selection(_) => {}
                            }
                        }
                        return Action::None;
                    }
                    Key::Up | Key::Ctrl('p') => *selected = selected.saturating_sub(1),
                    Key::Down | Key::Ctrl('n') => {
                        *selected = selected
                            .saturating_add(1)
                            .min(choices.len().saturating_sub(1))
                    }
                    Key::PageUp => *selected = selected.saturating_sub(10),
                    Key::PageDown => {
                        *selected = selected
                            .saturating_add(10)
                            .min(choices.len().saturating_sub(1));
                    }
                    Key::Enter if self.busy.is_none() => {
                        if let Some(choice) =
                            choices.into_iter().nth(*selected).map(|choice| choice.pick)
                        {
                            let current = self
                                .preferred_models
                                .get(&self.id)
                                .unwrap_or(&self.transcript.info["model"]);
                            let mut next_index = 0;
                            let selection = match choice {
                                Pick::Model(model) => {
                                    if is_antigravity(&model) {
                                        if model["variants"]
                                            .as_array()
                                            .is_some_and(|variants| !variants.is_empty())
                                        {
                                            *stage = Stage::Variant(model, None);
                                            *selected = 0;
                                            filter.clear();
                                            None
                                        } else {
                                            field(&model, "id").filter(|id| !id.is_empty()).map(
                                                |id| json!({"providerID":"antigravity", "id":id}),
                                            )
                                        }
                                    } else if !matches!(stage, Stage::Speed(_))
                                        && let Some((next, index)) =
                                            crate::model::speed_stage(&self.models, &model, current)
                                    {
                                        *stage = next;
                                        next_index = index;
                                        None
                                    } else {
                                        match crate::model::choose_catalog_model(
                                            model,
                                            current,
                                            self.actions.models.as_ref(),
                                        ) {
                                            Ok(value) => Some(value),
                                            Err(next) => {
                                                *stage = next;
                                                None
                                            }
                                        }
                                    }
                                }
                                Pick::Profile(model, profile) => {
                                    match crate::model::advance(
                                        model,
                                        profile,
                                        current,
                                        self.actions.models.as_ref(),
                                    ) {
                                        Ok(value) => Some(value),
                                        Err(next) => {
                                            *stage = next;
                                            None
                                        }
                                    }
                                }
                                Pick::Selection(r) => Some(r),
                            };
                            *selected = next_index;
                            filter.clear();
                            if let Some(value) = &selection
                                && let Some(op) = crate::drafting::chosen(self, value)
                            {
                                self.modal = Modal::None;
                                return Action::Drafting(op);
                            }
                            if let Some(value) = selection {
                                if self.actions.models.is_some() {
                                    let input = json!({"providerID":value["providerID"],"modelID":value["id"],"profile":value.get("profile").cloned().unwrap_or(Value::Null)});
                                    let variant = value["variant"].as_str().map(str::to_owned);
                                    crate::cycle::select(self, &input, Some(variant));
                                } else {
                                    self.preferred_models.insert(self.id.clone(), value);
                                }
                                self.modal = Modal::None;
                                self.status("Model selected for next prompt", false);
                            }
                        }
                    }
                    key => {
                        filter.edit(key);
                        *selected = 0;
                    }
                }
                return Action::None;
            }
            Modal::Attachments(selected) => {
                let preview = self
                    .keymap
                    .commands(false, &key)
                    .contains(&"dialog.attachment.preview");
                match key {
                    _ if preview => {
                        if let Some((name, digest)) =
                            crate::attachment::list(&self.transcript.messages).get(*selected)
                        {
                            let (name, digest) = (name.clone(), digest.clone());
                            crate::image_view::open_picture(
                                self,
                                crate::graphics::Picture::Attachment(digest),
                                &name,
                            );
                        }
                    }
                    Key::Escape => self.modal = Modal::None,
                    Key::Up => *selected = selected.saturating_sub(1),
                    Key::Down => {
                        *selected = selected.saturating_add(1).min(
                            crate::attachment::list(&self.transcript.messages)
                                .len()
                                .saturating_sub(1),
                        )
                    }
                    Key::Enter => {
                        if let Some((_, digest)) =
                            crate::attachment::list(&self.transcript.messages).get(*selected)
                        {
                            let digest = digest.clone();
                            self.attachment_serial = self.attachment_serial.wrapping_add(1);
                            self.modal = Modal::AttachmentLoading(self.attachment_serial);
                            return Action::Attachment(digest, self.attachment_serial);
                        }
                    }
                    _ => {}
                }
                return Action::None;
            }
            Modal::Image(_) => {
                crate::image_view::key(self, &key);
                return Action::None;
            }
            Modal::AttachmentLoading(_) => {
                if key == Key::Escape {
                    self.modal = Modal::None;
                }
                return Action::None;
            }
            Modal::Terminals(selected) => {
                match key {
                    Key::Escape => self.modal = Modal::None,
                    Key::Char('r') => return Action::Terminals,
                    Key::Up => *selected = selected.saturating_sub(1),
                    Key::Down => {
                        *selected = selected
                            .saturating_add(1)
                            .min(self.terminals.len().saturating_sub(1))
                    }
                    Key::Enter if self.busy.is_none() => {
                        if let Some(id) = self
                            .terminals
                            .get(*selected)
                            .and_then(|t| wire::field(t, "id"))
                        {
                            return Action::Inspect(id.to_owned());
                        }
                    }
                    _ => {}
                }
                return Action::None;
            }
            Modal::Shells(selected) => {
                match key {
                    Key::Escape => self.modal = Modal::None,
                    Key::Char('r') => return Action::Shells,
                    Key::Down => {
                        *selected = selected
                            .saturating_add(1)
                            .min(self.shells.len().saturating_sub(1))
                    }
                    Key::Up => *selected = selected.saturating_sub(1),
                    Key::Enter => {
                        if let Some(shell) = self.shells.get(*selected) {
                            self.modal = Modal::ShellOutput {
                                shell: shell.clone(),
                                text: String::new(),
                                ansi: shell::EscapeState::default(),
                                cursor: 0,
                                back: 0,
                            };
                            self.shell_notice = "Loading output…".into();
                            self.shell_serial += 1;
                            return Action::Output;
                        }
                    }
                    _ => {}
                }
                return Action::None;
            }
            Modal::ShellOutput {
                back, text, shell, ..
            } => {
                let rows = dimensions.1.saturating_sub(7).max(1);
                match key {
                    _ if commands.contains(&"shell_output_kill") && shell.status() == "running" => {
                        return Action::VerifyKill;
                    }
                    _ if commands.contains(&"shell_output_back") => {
                        self.modal = Modal::None;
                        self.shell_serial += 1;
                    }
                    Key::Char('r') => return Action::Output,
                    Key::Up | Key::PageUp => {
                        *back = back
                            .saturating_add(if key == Key::Up { 1 } else { rows })
                            .min(view::shell_history(text, dimensions))
                    }
                    Key::Down | Key::PageDown => {
                        *back = back.saturating_sub(if key == Key::Down { 1 } else { rows })
                    }
                    _ => {}
                }
                return Action::None;
            }
            Modal::Changes { selected, detail } => {
                let room = dimensions.1.saturating_sub(4);
                let step = room.max(1);
                if let Some(offset) = detail
                    && matches!(
                        key,
                        Key::Down | Key::PageDown | Key::Up | Key::PageUp | Key::Home | Key::End
                    )
                {
                    let limit = self.changes.get(*selected).map_or(0, |group| {
                        view::captured_picker_rows(
                            group,
                            dimensions,
                            self.settings.diff_viewer().2,
                            self.settings.diff_wrap(),
                        )
                        .len()
                        .saturating_sub(room)
                    });
                    let shown = (*offset).min(limit);
                    *offset = match key {
                        Key::Home => 0,
                        Key::End => limit,
                        Key::Down => shown.saturating_add(1).min(limit),
                        Key::PageDown => shown.saturating_add(step).min(limit),
                        Key::Up => shown.saturating_sub(1),
                        Key::PageUp => shown.saturating_sub(step),
                        _ => unreachable!(),
                    };
                    return Action::None;
                }
                match key {
                    Key::Escape if detail.is_some() => *detail = None,
                    Key::Escape => self.modal = Modal::None,
                    Key::Ctrl('r') => return Action::Changes,
                    Key::Enter if detail.is_none() && *selected < self.changes.len() => {
                        *detail = Some(0)
                    }
                    Key::Down | Key::PageDown => {
                        let n = if key == Key::PageDown { step } else { 1 };
                        *selected = selected
                            .saturating_add(n)
                            .min(self.changes.len().saturating_sub(1));
                    }
                    Key::Up | Key::PageUp => {
                        let n = if key == Key::PageUp { step } else { 1 };
                        *selected = selected.saturating_sub(n);
                    }
                    _ => {}
                }
                return Action::None;
            }
            Modal::Update(confirm) => {
                if let Some(accepted) = confirm.key_at(&key, dimensions) {
                    self.modal = Modal::None;
                    if accepted {
                        self.updates.install();
                    }
                }
                return Action::None;
            }
            Modal::Help | Modal::MemberExecution { .. } => {
                let limit = view::text_dialog_scroll_limit(self, dimensions);
                let offset = self.text_dialog_scroll.min(limit);
                let page = bounded.map_or(1, |(_, _, _, height)| height.saturating_sub(4).max(1));
                self.text_dialog_scroll = match key {
                    Key::Escape => {
                        self.modal = Modal::None;
                        0
                    }
                    Key::Up => offset.saturating_sub(1),
                    Key::Down => offset.saturating_add(1).min(limit),
                    Key::PageUp => offset.saturating_sub(page),
                    Key::PageDown => offset.saturating_add(page).min(limit),
                    Key::Home => 0,
                    Key::End => limit,
                    _ => offset,
                };
                return Action::None;
            }
            Modal::SessionMemory(memory) => {
                if !memory.key(key, &self.transcript.messages, dimensions) {
                    self.modal = Modal::None;
                }
                return Action::None;
            }
            Modal::Context(scroll) => {
                match key {
                    Key::Escape => self.modal = Modal::None,
                    Key::Up => *scroll = scroll.saturating_sub(1),
                    Key::Down => *scroll = scroll.saturating_add(1),
                    Key::PageUp => *scroll = scroll.saturating_sub(dimensions.1.saturating_sub(3)),
                    Key::PageDown => {
                        *scroll = scroll.saturating_add(dimensions.1.saturating_sub(3))
                    }
                    _ => {}
                }
                return Action::None;
            }
            Modal::Chrome(scroll) => {
                match key {
                    Key::Escape => self.modal = Modal::None,
                    Key::PageUp => {
                        *scroll = crate::dialog::chrome_scroll(*scroll, false, dimensions)
                    }
                    Key::PageDown => {
                        *scroll = crate::dialog::chrome_scroll(*scroll, true, dimensions)
                    }
                    _ => {}
                }
                return Action::None;
            }
            Modal::Usage(usage) => {
                return match usage.key(key, &self.keymap) {
                    Some(requests) => Action::Usage(requests),
                    None => {
                        self.modal = Modal::None;
                        Action::None
                    }
                };
            }
            Modal::Decisions(selected) => {
                match key {
                    Key::Escape => self.modal = Modal::None,
                    Key::Up => *selected = selected.saturating_sub(1),
                    Key::Down => *selected = (*selected + 1).min(live_decisions.saturating_sub(1)),
                    Key::Enter => {
                        let index = *selected;
                        let request = self.live_decisions().nth(index).cloned();
                        if let Some(request) = request {
                            self.open_decision(request);
                        }
                    }
                    Key::Ctrl('r') if self.online && !self.forms_fresh => {
                        return Action::RefreshForms;
                    }
                    Key::Ctrl('r') => return Action::Refresh,
                    _ => {}
                }
                return Action::None;
            }
            Modal::Decision => return self.edit_decision(key, dimensions),
            Modal::Pending(selected) => {
                match key {
                    Key::Escape => self.modal = Modal::None,
                    Key::Up | Key::Down => {
                        let index = self.pending_target.as_deref().and_then(|id| {
                            self.transcript
                                .pending
                                .iter()
                                .position(|item| wire::field(item, "id") == Some(id))
                        });
                        *selected = match (key, index) {
                            (Key::Up, Some(index)) => index.saturating_sub(1),
                            (Key::Down, Some(index)) => {
                                (index + 1).min(self.transcript.pending.len().saturating_sub(1))
                            }
                            _ => 0,
                        };
                        self.pending_target = self
                            .transcript
                            .pending
                            .get(*selected)
                            .and_then(|item| wire::field(item, "id"))
                            .map(str::to_owned);
                    }
                    Key::Char('d' | 's') => {
                        let item = self
                            .pending_target
                            .as_deref()
                            .and_then(|id| self.transcript.pending(id))
                            .filter(|item| item["type"] == "user");
                        if let (Some(session), Some(id)) = (
                            self.id.as_ref(),
                            item.and_then(|item| wire::field(item, "id")),
                        ) {
                            let (operation, label) = if key == Key::Char('d') {
                                ("session.pending.remove", "Withdraw pending prompt")
                            } else {
                                ("session.pending.steer", "Steer pending prompt")
                            };
                            return Action::Control(
                                Identity::Pending(session.clone(), id.into()),
                                Call {
                                    operation,
                                    scope: Scope::Session(session.clone()),
                                    request: json!({"params":{"sessionID":session,"messageID":id}}),
                                },
                                label,
                            );
                        }
                    }
                    _ => {}
                }
                return Action::None;
            }
            Modal::Scrap | Modal::Voice => return Action::None,
            Modal::None => {}
        }
        match key {
            Key::Ctrl('d') if self.draft.text().is_empty() && commands.contains(&"app_exit") => {
                Action::Quit
            }
            _ if self.slash.is_none()
                && (commands.contains(&"input_submit") || commands.contains(&"prompt_submit")) =>
            {
                self.submit_prompt(None)
            }
            Key::Ctrl('q') if crate::composer::worker(self) => Action::None,
            Key::Ctrl('q') => self.submit_prompt(Some(Delivery::Queue)),
            _ if self.id.is_some() && commands.contains(&"session_child_first") => {
                if crate::composer::prompt_moves(&mut self.draft, &key) {
                    return Action::None;
                }
                let next = crate::composer::toggle(self);
                self.compose(next)
            }
            Key::Ctrl('r') => Action::Refresh,
            _ if commands.contains(&"session_interrupt") && self.transcript.running => {
                self.interrupt_session()
            }
            _ if commands.contains(&"messages_page_up")
                || commands.contains(&"messages_page_down") =>
            {
                if view::scroll(
                    self,
                    dimensions,
                    commands.contains(&"messages_page_up"),
                    None,
                ) && self.transcript.before.is_some()
                {
                    Action::Older
                } else {
                    Action::None
                }
            }
            key => {
                if crate::composer::worker(self) {
                    return Action::None;
                }
                if matches!(
                    key,
                    Key::Left
                        | Key::Right
                        | Key::Up
                        | Key::Down
                        | Key::Home
                        | Key::End
                        | Key::Backspace
                        | Key::Delete
                        | Key::Ctrl('a' | 'b' | 'd' | 'e' | 'f' | 'k' | 'u' | 'w')
                ) {
                    return Action::None;
                }
                let before = self.draft.text().clone();
                match key {
                    Key::Paste(text) if text.is_empty() => return self.read_clipboard(),
                    Key::Paste(text) => match crate::clipboard::from_text(text) {
                        Ok(content) => self.paste_content(content),
                        Err(error) => {
                            self.clipboard_notice = Some((format!("Paste refused: {error}"), true))
                        }
                    },
                    key => self.draft.edit(key),
                }
                self.sync_slash(before != self.draft.text());
                Action::None
            }
        }
    }

    fn exits(&self, key: &Key) -> bool {
        *key != Key::Ctrl('d') && self.keymap.commands(false, key).contains(&"app_exit")
    }

    fn bound(
        &mut self,
        commands: &[&'static str],
        leader: bool,
        dimensions: (usize, usize),
    ) -> Option<Action> {
        let idle = matches!(self.modal, Modal::None);
        let session = self.id.is_some();
        for name in commands {
            let action = match *name {
                "model_list" => self.open_models(),
                "agent_list" => self.open_agents(),
                "session_list" => self.run(Command::Sessions),
                "dot_thread_list" => self.run(Command::DotThreads),
                "help_show" => self.run(Command::Help),
                "status_view" if idle || leader => self.run(Command::Status),
                "session_new" if idle => Action::Landing,
                "session_queued_prompts" if session => self.run(Command::Pending),
                "app_exit" if leader && idle => Action::Quit,
                "messages_redo" if idle && crate::actions::reverted(self) => {
                    self.run(Command::Redo)
                }
                "session_compact" if session && idle => self.run(Command::Compact),
                "messages_undo" if session && idle => self.run(Command::Undo),
                "sidebar_toggle" if session && idle => self.run(Command::Sidebar),
                "session_child_first" if leader && idle => self.run(Command::Subagents),
                "session_interrupt" if leader && idle && self.transcript.running => {
                    self.interrupt_session()
                }
                "session_skill_conflict_resolve" if session && idle && self.fresh => {
                    crate::skills::open_conflict(self).map_or(Action::None, Action::Skills)
                }
                "session_rename" if session && idle && self.fresh => self.run(Command::Rename),
                "prompt_steer" if idle => self.submit_prompt(Some(Delivery::Steer)),
                "command_list" if idle => {
                    self.modal = Modal::Commands(crate::dialog::Select::default());
                    Action::None
                }
                "messages_first" | "messages_last" | "messages_last_user"
                    if session && idle && self.draft.text().is_empty() =>
                {
                    match crate::keymap::command(name) {
                        Some(command) => self.run(command),
                        None => continue,
                    }
                }
                "session_parent" | "session_child_cycle" | "session_child_cycle_reverse"
                    if idle && (self.draft.text().is_empty() || crate::composer::worker(self)) =>
                {
                    match crate::keymap::command(name) {
                        Some(command) if crate::palette::options(self).1.contains(&command) => {
                            self.run(command)
                        }
                        _ => continue,
                    }
                }
                name if idle && name.starts_with("session_quick_switch_") => {
                    match crate::keymap::command(name) {
                        Some(command) => self.run(command),
                        None => continue,
                    }
                }
                "messages_menu" if session && idle => {
                    let menu = self.focused_message_menu(dimensions);
                    if menu.is_none() {
                        self.status("No message with actions is visible", false);
                    }
                    self.open_message_menu(menu, dimensions);
                    Action::None
                }
                "messages_line_up"
                | "messages_line_down"
                | "messages_half_page_up"
                | "messages_half_page_down"
                | "messages_next"
                | "messages_previous"
                | "messages_next_user"
                | "messages_previous_user"
                    if session && idle =>
                {
                    match crate::keymap::command(name) {
                        Some(command) => {
                            let next = crate::browse::moved(self, command, dimensions);
                            self.browsed(next)
                        }
                        None => continue,
                    }
                }
                "messages_first"
                | "messages_last"
                | "messages_last_user"
                | "session_parent"
                | "session_child_cycle"
                | "session_child_cycle_reverse"
                | "session_new"
                | "session_queued_prompts"
                | "app_exit"
                | "messages_redo"
                | "session_compact"
                | "messages_undo"
                | "sidebar_toggle"
                | "session_child_first"
                | "session_rename" => continue,
                name if idle => match crate::keymap::command(name) {
                    Some(command) if crate::palette::options(self).1.contains(&command) => {
                        self.run(command)
                    }
                    _ => continue,
                },
                _ => continue,
            };
            return Some(action);
        }
        None
    }

    fn compose(&mut self, next: crate::composer::Next) -> Action {
        use crate::composer::Next;
        match next {
            Next::None => Action::None,
            Next::Answer(target) => self.open_child_answer(&target),
            Next::Switch(id) => Action::Switch(id),
            Next::Op(op) => Action::Composer(op),
            Next::Draft(op) => Action::Drafting(op),
            Next::ProjectWrite(write) => Action::InlineProjectWrite(*write),
            Next::ProjectSettings => {
                let next = crate::browse::run(self, Command::ProjectSettings);
                self.browsed(next)
            }
            Next::Review(identity) => {
                if self.online
                    && self.fresh
                    && crate::composer::visible(self) == Some(crate::composer::Tab::Review)
                    && let Some(request) = self
                        .decisions
                        .iter()
                        .find(|request| request.is_review() && request.identity == identity)
                        .cloned()
                {
                    self.open_decision(request);
                }
                Action::None
            }
            Next::DeleteReview(identity) => {
                if let Some(request) = self.review_delete_target(&identity) {
                    return match request.delete_review() {
                        Ok(call) => {
                            Action::Control(Identity::Decision(identity), call, "Review deletion")
                        }
                        Err(error) => {
                            self.status(error.to_string(), true);
                            Action::None
                        }
                    };
                }
                Action::None
            }
            Next::RefreshReviews => Action::Refresh,
            Next::Shells => Action::Shells,
            Next::Output(id) => {
                let Some(shell) = crate::composer::output(self, &id) else {
                    return Action::None;
                };
                self.modal = Modal::ShellOutput {
                    shell,
                    text: String::new(),
                    ansi: shell::EscapeState::default(),
                    cursor: 0,
                    back: 0,
                };
                self.shell_notice = "Loading output…".into();
                self.shell_serial += 1;
                Action::Output
            }
        }
    }

    fn edit_prompt_history(&mut self, commands: &[&str], dimensions: (usize, usize)) -> bool {
        if !matches!(self.modal, Modal::None)
            || self.slash.is_some()
            || self.completion.is_some()
            || self.activity_focus.is_some()
            || crate::composer::visible(self).is_some()
            || crate::composer::worker(self)
            || self.clipboard_pending
        {
            return false;
        }
        let direction = if commands.contains(&"history_previous") {
            Key::Up
        } else if commands.contains(&"history_next") {
            Key::Down
        } else {
            return false;
        };
        let width = view::composer_width(self, dimensions);
        if self
            .draft
            .move_history_vertical(width, direction == Key::Down)
        {
            return true;
        }
        let text = self.draft.text();
        let entries: Vec<_> = self
            .transcript
            .messages
            .iter()
            .rev()
            .filter_map(|message| {
                let id = wire::field(message, "id")?;
                let text = wire::field(message, "text")?;
                (message["type"] == "user"
                    && message["time"]["consumed"].is_number()
                    && !message["files"]
                        .as_array()
                        .is_some_and(|files| !files.is_empty())
                    && !text.trim().is_empty()
                    && text.len() <= 65_536)
                    .then_some((id, text))
            })
            .take(50)
            .collect();
        let current = self
            .prompt_history
            .as_deref()
            .and_then(|id| entries.iter().position(|(entry_id, _)| *entry_id == id));
        if current.is_some_and(|index| entries[index].1 != text) {
            return false;
        }
        if matches!(direction, Key::Down) && current == Some(0) {
            self.prompt_history = None;
            self.draft = self.history_draft.take().unwrap_or_else(Editor::tracked);
            return true;
        }
        let index = match direction {
            Key::Up => Some(current.map_or(0, |index| index + 1)),
            _ => current.and_then(|index| index.checked_sub(1)),
        };
        let Some((id, text)) = index.and_then(|index| entries.get(index)) else {
            return false;
        };
        if current.is_none() {
            self.history_draft = Some(self.draft.clone());
        }
        self.prompt_history = Some((*id).to_owned());
        self.draft.replace(text);
        if matches!(direction, Key::Up) {
            self.draft.move_to_start();
        }
        true
    }

    fn edit_prompt_binding(&mut self, commands: &[&str], size: (usize, usize)) -> bool {
        use crate::composer_editor::{DraftEdit, SelectionEdge};
        if !matches!(self.modal, Modal::None) || crate::composer::worker(self) {
            return false;
        }
        if !crate::find::engaged(self)
            && crate::composer::visible(self).is_none()
            && self.activity_focus.is_none()
        {
            if commands.contains(&"input_select_all") {
                self.draft.select_all();
                return true;
            }
            let right = commands.contains(&"input_select_right");
            if right || commands.contains(&"input_select_left") {
                self.draft.select_horizontal(right);
                return true;
            }
            let forward = commands.contains(&"input_select_word_forward");
            if forward || commands.contains(&"input_select_word_backward") {
                self.draft.select_word(forward);
                return true;
            }
            let down = commands.contains(&"input_select_down");
            if down || commands.contains(&"input_select_up") {
                self.draft
                    .select_vertical(view::composer_width(self, size), down);
                return true;
            }
            let visual_end = commands.contains(&"input_select_visual_line_end");
            if visual_end || commands.contains(&"input_select_visual_line_home") {
                self.draft
                    .select_visual_edge(view::composer_width(self, size), visual_end);
                return true;
            }
            if let Some(edge) = [
                ("input_select_line_home", SelectionEdge::LineStart),
                ("input_select_line_end", SelectionEdge::LineEnd),
                ("input_select_buffer_home", SelectionEdge::BufferStart),
                ("input_select_buffer_end", SelectionEdge::BufferEnd),
            ]
            .into_iter()
            .find_map(|(name, edge)| commands.contains(&name).then_some(edge))
            {
                self.draft.select_edge(edge);
                return true;
            }
        }
        if commands.contains(&"input_newline") {
            let before = self.draft.text();
            self.draft.edit(Key::Newline);
            self.sync_slash(before != self.draft.text());
            return true;
        }
        let visual_end = commands.contains(&"input_visual_line_end");
        if visual_end || commands.contains(&"input_visual_line_home") {
            if self.draft.text().is_empty() {
                return false;
            }
            self.draft
                .move_visual_edge(view::composer_width(self, size), visual_end);
            return true;
        }
        let action = if commands.contains(&"input_undo") {
            DraftEdit::Undo
        } else if commands.contains(&"input_redo") {
            DraftEdit::Redo
        } else if commands.contains(&"input_word_forward") {
            DraftEdit::Forward
        } else if commands.contains(&"input_word_backward") {
            DraftEdit::Backward
        } else if commands.contains(&"input_delete_word_forward") {
            DraftEdit::DeleteForward
        } else if commands.contains(&"input_delete_line") && !self.draft.text().is_empty() {
            DraftEdit::DeleteLine
        } else if commands.contains(&"input_buffer_home") && !self.draft.text().is_empty() {
            DraftEdit::BufferStart
        } else if commands.contains(&"input_buffer_end") && !self.draft.text().is_empty() {
            DraftEdit::BufferEnd
        } else {
            return false;
        };
        if matches!(action, DraftEdit::Undo | DraftEdit::Redo)
            && (crate::find::engaged(self) || crate::composer::visible(self).is_some())
        {
            return false;
        }
        let before = matches!(
            action,
            DraftEdit::DeleteForward | DraftEdit::DeleteLine | DraftEdit::Undo | DraftEdit::Redo
        )
        .then(|| self.draft.text());
        self.draft.edit_bound(action);
        if let Some(before) = before {
            self.sync_slash(before != self.draft.text());
        }
        true
    }

    fn submit_prompt(&mut self, delivery: Option<Delivery>) -> Action {
        if crate::composer::worker(self) {
            return Action::None;
        }
        if let Some(action) = self.member_sandbox(delivery) {
            return action;
        }
        if let Some(next) = crate::actions::submit(self) {
            return self.act(next);
        }
        if let Some(delivery) = delivery {
            return self.send(delivery);
        }
        if !self.draft.pasted {
            if let Some(next) = crate::drafting::submit(self) {
                return self.drafted(next);
            }
            if let Some(next) = crate::history::submit(self) {
                return self.history(next);
            }
            if let Some(command) = self
                .draft
                .text()
                .trim()
                .strip_prefix('/')
                .and_then(|name| crate::palette::slash(self, name))
            {
                self.draft.clear();
                return self.run(command);
            }
            match self.draft.text().trim() {
                "/autonomous" => {
                    self.draft.clear();
                    return self.open_approval();
                }
                "/review" => {
                    self.draft.clear();
                    if self.id.is_some() && !crate::composer::blocked(self) {
                        let next = crate::composer::open_reviews(self);
                        return self.compose(next);
                    }
                    self.modal = Modal::Decisions(0);
                    return Action::None;
                }
                "/pending" => {
                    self.draft.clear();
                    self.open_pending();
                    return Action::None;
                }
                "/retry-send" => {
                    if self.can_retry_send() {
                        self.draft.clear();
                    }
                    return self.run(Command::RetrySend);
                }
                "/discard-send" => {
                    if self.has_send_recovery() {
                        self.draft.clear();
                    }
                    return self.run(Command::DiscardSend);
                }
                _ => {}
            }
        }
        self.send(Delivery::Steer)
    }

    fn autocomplete_key(&mut self, commands: &[&str]) -> Option<Action> {
        if matches!(self.modal, Modal::None) && self.completion.is_some() {
            if commands.contains(&"prompt.autocomplete.hide") {
                self.completion = None;
                if let Some(job) = self.completion_job.take() {
                    job.abort();
                }
                return Some(Action::None);
            }
            let state = self.completion.as_mut()?;
            let entries = state.entries(&self.agents, &self.skill_catalog);
            let count = entries.len();
            if commands.contains(&"prompt.autocomplete.prev") {
                if count > 0 {
                    state.selected = state.selected.checked_sub(1).unwrap_or(count - 1);
                }
                return Some(Action::None);
            }
            if commands.contains(&"prompt.autocomplete.next") {
                if count > 0 {
                    state.selected = (state.selected + 1) % count;
                }
                return Some(Action::None);
            }
            if commands.contains(&"prompt.autocomplete.select")
                || commands.contains(&"prompt.autocomplete.complete")
            {
                if let Some(entry) = entries.get(state.selected.min(count.saturating_sub(1))) {
                    let drill = commands.contains(&"prompt.autocomplete.complete")
                        && matches!(
                            entry.kind,
                            crate::completion::Kind::File {
                                directory: true,
                                ..
                            }
                        );
                    self.draft.complete(state.trigger.start, &entry.kind, drill);
                    self.completion = None;
                    if let Some(job) = self.completion_job.take() {
                        job.abort();
                    }
                    if drill {
                        self.sync_slash(true);
                    }
                }
                return Some(Action::None);
            }
        }
        let selected = self.slash.filter(|_| matches!(self.modal, Modal::None))?;
        if commands.contains(&"prompt.autocomplete.hide") {
            self.hide_slash();
            return Some(Action::None);
        }
        let command = commands.iter().find(|name| {
            matches!(
                **name,
                "prompt.autocomplete.prev"
                    | "prompt.autocomplete.next"
                    | "prompt.autocomplete.select"
                    | "prompt.autocomplete.complete"
            )
        })?;
        let entries = crate::slash::catalog(self);
        let shown = crate::slash::matches(
            &entries,
            crate::slash::search(&self.draft.text(), self.draft.cursor()),
        );
        if shown.is_empty() {
            return Some(Action::None);
        }
        if *command == "prompt.autocomplete.prev" {
            self.slash = Some(selected.checked_sub(1).unwrap_or(shown.len() - 1));
            return Some(Action::None);
        }
        if *command == "prompt.autocomplete.next" {
            self.slash = Some((selected + 1) % shown.len());
            return Some(Action::None);
        }
        let entry = &entries[shown[selected.min(shown.len() - 1)]];
        self.hide_slash();
        Some(match entry.command {
            Some(command)
                if !crate::drafting::arguments(command) && !crate::history::arguments(command) =>
            {
                self.run(command)
            }
            _ => {
                self.draft.clear();
                self.draft.insert(&format!("/{} ", entry.name));
                Action::None
            }
        })
    }

    fn hide_slash(&mut self) {
        if self.draft.text().starts_with('/') && !self.draft.text().ends_with(' ') {
            self.draft.clear();
        }
        self.slash = None;
    }

    fn sync_slash(&mut self, changed: bool) {
        let cursor = self.draft.cursor();
        if self.slash.is_none() && (changed || self.completion.is_some()) {
            let (text, cursor) = self.draft.visible_cursor();
            let next = crate::completion::trigger(&text, cursor);
            self.completion = match (self.completion.take(), next) {
                (Some(state), Some(trigger)) if state.trigger == trigger => Some(state),
                (_, Some(trigger)) => {
                    if let Some(job) = self.completion_job.take() {
                        job.abort();
                    }
                    self.completion_serial = self.completion_serial.wrapping_add(1);
                    Some(crate::completion::State {
                        trigger,
                        selected: 0,
                        files: Vec::new(),
                        references: Vec::new(),
                        pending: false,
                        failed: false,
                        settled: false,
                        serial: self.completion_serial,
                    })
                }
                _ => {
                    if let Some(job) = self.completion_job.take() {
                        job.abort();
                    }
                    None
                }
            };
        }
        let before = &self.draft.text()[..cursor];
        if self.slash.is_some() {
            if cursor == 0
                || before.contains(char::is_whitespace)
                || crate::slash::hidden_text(&self.draft.text())
            {
                self.slash = None;
            } else if changed {
                self.slash = Some(0);
            }
            return;
        }
        if changed
            && cursor > 0
            && self.draft.text().starts_with('/')
            && !before.contains(char::is_whitespace)
        {
            self.slash = Some(0);
        }
    }

    fn completion_settled(
        &mut self,
        location: Location,
        serial: u64,
        result: Result<Vec<crate::completion::Entry>, String>,
        references: Vec<crate::completion::Entry>,
    ) {
        if self.location != location {
            return;
        }
        let Some(state) = self
            .completion
            .as_mut()
            .filter(|state| state.serial == serial)
        else {
            return;
        };
        state.pending = false;
        state.settled = true;
        state.references = references;
        match result {
            Ok(files) => state.files = files,
            Err(_) => state.failed = true,
        }
    }

    fn run(&mut self, command: Command) -> Action {
        if !crate::palette::route_enabled(self, command) {
            return Action::None;
        }
        match command {
            Command::Sessions => {
                crate::switcher::open(self);
                Action::List
            }
            Command::DotThreads => Action::DotThread(crate::dot_thread::open_list(self)),
            Command::NewMeeting | Command::Meetings => {
                crate::meeting::open(self, command == Command::NewMeeting);
                Action::None
            }
            Command::New => Action::Landing,
            Command::Reviews => {
                self.modal = Modal::Decisions(0);
                Action::None
            }
            Command::RetryChanges => Action::Changes,
            Command::ClearEditorSelection => {
                self.clear_editor_selection();
                Action::None
            }
            Command::RetrySend => {
                if self.can_retry_send() {
                    Action::RetrySend
                } else {
                    self.status(
                        "Refresh the Session before retrying an unconfirmed send",
                        true,
                    );
                    Action::None
                }
            }
            Command::DiscardSend => {
                if self.has_send_recovery() {
                    if self
                        .receipt
                        .as_ref()
                        .is_some_and(|receipt| receipt.state == SendState::Uploading)
                    {
                        self.busy = None;
                    }
                    if let Some(upload) = self.upload.take()
                        && let Some(job) = upload.job
                    {
                        job.abort();
                    }
                    self.receipt = None;
                    self.outbox.clear();
                    self.send_error = None;
                    self.send_retry_at = None;
                    self.send_retries = 0;
                    self.pending_create_id = None;
                    self.pending_create_retry_at = None;
                    self.pending_create_retries = 0;
                    self.status(
                        "Local send recovery discarded; admitted input is unchanged",
                        false,
                    );
                }
                Action::None
            }
            Command::Approval => self.open_approval(),
            Command::Usage => {
                let (usage, requests) = crate::usage::Usage::open();
                self.modal = Modal::Usage(Box::new(usage));
                Action::Usage(requests)
            }
            Command::GateAllowOnce | Command::GateAllowSession | Command::GateDeny => Action::None,
            Command::ApprovalManual | Command::ApprovalApproveForMe | Command::ApprovalAuto => {
                let mode = match command {
                    Command::ApprovalManual => "manual",
                    Command::ApprovalApproveForMe => "approve_for_me",
                    Command::ApprovalAuto => "auto",
                    _ => unreachable!(),
                };
                let before = self.approval();
                let categories = ["permissions", "guardrails", "answers"];
                if before.is_null() || categories.iter().all(|&cat| before[cat] == mode) {
                    return Action::None;
                }
                self.change_approval(json!({"permissions":mode,"guardrails":mode,"answers":mode}))
            }
            Command::Sandbox => {
                let next = if crate::chrome::execution_mode(self.approval()) == "full_access" {
                    "sandboxed"
                } else {
                    "full_access"
                };
                self.change_approval(json!({"execution": next}))
            }
            Command::Interrupt => self.interrupt_session(),
            Command::Steer if self.transcript.running => self.submit_prompt(Some(Delivery::Steer)),
            Command::Steer => Action::None,
            Command::Models => self.open_models(),
            Command::Agents => self.open_agents(),
            Command::Mcp => {
                self.modal = Modal::Mcp(crate::mcp::Dialog::default());
                Action::Mcp
            }
            Command::Subagents => {
                let next = crate::composer::toggle(self);
                self.compose(next)
            }
            Command::Swarm => {
                self.modal = Modal::Swarm(crate::swarm::Page::default());
                Action::None
            }
            Command::Board => {
                self.switch_view(crate::sheet::View::Board);
                Action::None
            }
            Command::FocusSheet => {
                self.switch_view(crate::sheet::View::Focus);
                Action::None
            }
            Command::UnitTimeline => {
                self.switch_view(crate::sheet::View::Timeline);
                Action::None
            }
            Command::BoardToggle => {
                self.sheets.chosen = true;
                if self.sheets.view == crate::sheet::View::Focus {
                    self.sheets.view = crate::sheet::View::Board;
                } else {
                    self.open_focus_sheet();
                }
                Action::None
            }
            Command::AgentCycle => self.cycle_agent(true),
            Command::AgentCycleReverse => self.cycle_agent(false),
            Command::Terminals => {
                self.modal = Modal::Terminals(0);
                self.terminals.clear();
                Action::Terminals
            }
            Command::Shells => {
                self.modal = Modal::Shells(0);
                self.shell_serial += 1;
                self.shell_notice = "Loading shell data…".into();
                Action::Shells
            }
            Command::Changes => {
                self.modal = Modal::Changes {
                    selected: 0,
                    detail: None,
                };
                Action::Changes
            }
            Command::Pending => {
                self.open_pending();
                Action::None
            }
            Command::Refresh => Action::Refresh,
            Command::Sidebar => {
                crate::rail::toggle(self);
                Action::None
            }
            Command::Help => {
                self.text_dialog_scroll = 0;
                self.modal = Modal::Help;
                Action::None
            }
            Command::Chrome => {
                self.modal = Modal::Chrome(0);
                Action::None
            }
            Command::Voice => {
                self.modal = Modal::Voice;
                Action::None
            }
            Command::FrontendRoute(package, route) => {
                if self.decisions.is_empty()
                    && self
                        .frontend_manifests()
                        .get(package)
                        .and_then(|entry| entry.routes.get(route))
                        .is_some()
                {
                    self.modal = Modal::None;
                    self.text_selection = None;
                    self.voice.reset();
                    self.frontend_route = Some((package, route));
                }
                Action::None
            }
            Command::Scrap => {
                self.voice.reset();
                self.modal = Modal::Scrap;
                Action::None
            }
            Command::Update => {
                crate::updates::open(self);
                Action::None
            }
            Command::Exit => Action::Quit,
            Command::Projects => {
                let mut projects = crate::projects::Projects::new(self.id.clone(), epoch_millis());
                projects.notifications = self.settings.coordination_notifications();
                projects.home_key = self.keymap.label("projects.home", false);
                self.modal = Modal::Projects(Box::new(projects));
                Action::Projects
            }
            Command::SessionMemory => {
                if self.id.is_some() {
                    self.modal = Modal::SessionMemory(crate::session_memory::Memory::capture(
                        &self.transcript.messages,
                    ));
                }
                Action::None
            }
            Command::Context => {
                if self.id.is_some() {
                    self.modal = Modal::Context(0);
                }
                Action::None
            }
            Command::ExportAttachment => {
                if self.id.is_some() {
                    self.modal = Modal::Attachments(0);
                }
                Action::None
            }
            Command::Workspaces => {
                let (state, load) = crate::workspaces::Workspaces::new();
                self.modal = Modal::Workspaces(Box::new(state));
                Action::Workspaces(load)
            }
            Command::Share
            | Command::Rename
            | Command::GoalToggle
            | Command::GoalSet
            | Command::Compact
            | Command::Undo
            | Command::Redo
            | Command::Fork
            | Command::ModelCycle
            | Command::ModelCycleReverse
            | Command::FavoriteCycle
            | Command::FavoriteCycleReverse
            | Command::VariantCycle
            | Command::Defer => {
                let next = crate::actions::run(self, command);
                self.act(next)
            }
            Command::Editor
            | Command::Skills
            | Command::Btw
            | Command::BtwSend
            | Command::Suggest
            | Command::Prompt
            | Command::Move
            | Command::Cd => {
                let next = crate::drafting::run(self, command);
                self.drafted(next)
            }
            Command::Connect
            | Command::Settings
            | Command::Status
            | Command::IsolatedBrowser
            | Command::Pair
            | Command::Debug
            | Command::Dots
            | Command::KeepAwake
            | Command::RemoteToggle
            | Command::Docs => {
                let next = crate::services::open(self, command);
                self.service(next)
            }
            Command::Timeline
            | Command::Daybreak
            | Command::Thinking
            | Command::Copy
            | Command::Export
            | Command::Themes
            | Command::Variants
            | Command::Diff => {
                let next = crate::history::run(self, command);
                self.history(next)
            }
            Command::FirstMessage
            | Command::LastMessage
            | Command::LastUser
            | Command::Scrollbar
            | Command::Grouping
            | Command::Background
            | Command::Parent
            | Command::NextChild
            | Command::PreviousChild
            | Command::QuickSwitch(_)
            | Command::Stash
            | Command::StashPop
            | Command::StashList => {
                let next = crate::navigate::run(self, command);
                self.navigated(next)
            }
            Command::Find => {
                if self.id.is_some() {
                    crate::find::open(self);
                }
                Action::None
            }
            Command::SessionSkills => {
                crate::skills::open(self).map_or(Action::None, Action::Skills)
            }
            Command::ProjectMembers if self.inline_projects.is_some() => {
                let next = crate::composer::toggle_projects(self);
                self.compose(next)
            }
            Command::CopyLast
            | Command::LoadOlder
            | Command::RetryHistory
            | Command::ProjectMembers
            | Command::ProjectSettings => {
                let next = crate::browse::run(self, command);
                self.browsed(next)
            }
            Command::RefreshProviders
            | Command::Telemetry
            | Command::ThemeMode
            | Command::ThemeLock
            | Command::Suspend
            | Command::TerminalTitle
            | Command::Animations
            | Command::FileContext
            | Command::DiffWrap
            | Command::PasteSummary => match crate::system::run(self, command) {
                crate::system::Next::None => Action::None,
                crate::system::Next::Op(op) => Action::System(op),
                crate::system::Next::Suspend => Action::Suspend,
            },
            Command::MessageMenu
            | Command::NextMessage
            | Command::PreviousMessage
            | Command::NextUser
            | Command::PreviousUser
            | Command::LineUp
            | Command::LineDown
            | Command::HalfPageUp
            | Command::HalfPageDown => Action::None,
        }
    }

    fn browsed(&mut self, next: crate::browse::Next) -> Action {
        match next {
            crate::browse::Next::None => Action::None,
            crate::browse::Next::Older => Action::Older,
            crate::browse::Next::Clip(clip) => Action::Clip(clip),
            crate::browse::Next::Projects => Action::Projects,
        }
    }

    fn navigated(&mut self, next: crate::navigate::Next) -> Action {
        use crate::navigate::Next;
        match next {
            Next::None => Action::None,
            Next::Older => Action::Older,
            Next::Op(op) => Action::Navigate(op),
            Next::Switch(id) => Action::Switch(id),
        }
    }

    fn drafted(&mut self, next: crate::drafting::Next) -> Action {
        use crate::drafting::Next;
        match next {
            Next::None => Action::None,
            Next::Op(op) => Action::Drafting(op),
            Next::Editor => Action::Editor,
            Next::Models => self.open_models(),
            Next::Home(directory) => Action::Home(directory),
        }
    }

    fn service(&mut self, next: crate::services::Next) -> Action {
        match next {
            crate::services::Next::None => Action::None,
            crate::services::Next::Requests(requests) => Action::Service(requests),
            crate::services::Next::AntigravityLogin => Action::AntigravityLogin,
            crate::services::Next::Copy(text) => Action::Copy(text),
            crate::services::Next::Mcp => {
                self.modal = Modal::Mcp(crate::mcp::Dialog::default());
                Action::Mcp
            }
        }
    }

    fn route(&mut self, key: &Key, width: usize) -> Option<Action> {
        use crate::projects;
        Some(match &mut self.modal {
            Modal::Projects(state) => match state.key(key) {
                projects::Outcome::None => Action::None,
                projects::Outcome::Back => {
                    self.modal = Modal::None;
                    Action::None
                }
                projects::Outcome::Open(id) => Action::Switch(id),
                projects::Outcome::Refresh => Action::Projects,
                projects::Outcome::Write(write) => Action::ProjectWrite(write),
                projects::Outcome::Notifications(value) => {
                    match self
                        .settings
                        .update(&["attention", "coordination"], value.clone())
                    {
                        Ok(()) => {
                            if let Modal::Projects(projects) = &mut self.modal {
                                projects.notifications = value;
                            }
                        }
                        Err(error) => {
                            self.status(format!("Could not save notifications: {error}"), true)
                        }
                    }
                    Action::None
                }
            },
            Modal::Workspaces(_) => {
                return Some(self.workspace_key(key, None, width));
            }
            _ => return None,
        })
    }

    fn workspace_key(
        &mut self,
        key: &Key,
        action: Option<crate::keymap::WorkspaceAction>,
        width: usize,
    ) -> Action {
        use crate::workspaces;
        let Modal::Workspaces(state) = &mut self.modal else {
            return Action::None;
        };
        match state.bound_key(key, action, width, &self.location.directory) {
            workspaces::Outcome::None => Action::None,
            workspaces::Outcome::Back => {
                self.modal = Modal::None;
                Action::None
            }
            workspaces::Outcome::Open(directory) => Action::Home(directory),
            workspaces::Outcome::Unavailable(directory) => {
                workspaces::unavailable(self, &directory);
                Action::None
            }
            workspaces::Outcome::Load(load) => Action::Workspaces(load),
            workspaces::Outcome::DeleteCopy(project, directory) => {
                Action::WorkspaceWrite(workspaces::Write::DeleteCopy, project, directory)
            }
            workspaces::Outcome::ForceDeleteCopy(project, directory) => {
                Action::WorkspaceWrite(workspaces::Write::ForceDeleteCopy, project, directory)
            }
            workspaces::Outcome::Forget(project, directory) => {
                Action::WorkspaceWrite(workspaces::Write::Forget, project, directory)
            }
        }
    }

    fn open_pending(&mut self) {
        self.pending_target = self
            .transcript
            .pending
            .first()
            .and_then(|item| wire::field(item, "id"))
            .map(str::to_owned);
        self.modal = Modal::Pending(0);
    }

    pub(crate) fn decision_state(&self, draft: &DecisionDraft) -> DecisionState {
        let identity = Identity::Decision(draft.request.identity.clone());
        if matches!(&self.busy, Some(Mutation::Control(active, _)) if *active == identity) {
            return DecisionState::Submitting;
        }
        if self.uncertain.contains(&identity) {
            return DecisionState::Uncertain;
        }
        if draft
            .request
            .location
            .as_ref()
            .is_some_and(|location| !self.online || !self.forms_fresh || location != &self.location)
        {
            return DecisionState::StaleLocationForm;
        }
        if !self.online {
            return DecisionState::Syncing;
        }
        if !self.decisions.iter().any(|item| draft.matches(item)) {
            return DecisionState::Settled;
        }
        DecisionState::Active
    }

    pub(crate) fn decision_editable(&self, draft: &DecisionDraft) -> bool {
        matches!(
            self.decision_state(draft),
            DecisionState::Active | DecisionState::Syncing
        )
    }

    pub(crate) fn review_feedback<'a>(
        &'a self,
        draft: &'a DecisionDraft,
    ) -> Option<(&'a str, bool)> {
        match self.decision_state(draft) {
            DecisionState::Submitting => return Some(("Submitting decision…", false)),
            DecisionState::StaleLocationForm => {
                return if self.online {
                    self.forms_error.as_deref().map(|error| (error, true))
                } else {
                    None
                };
            }
            DecisionState::Uncertain => {
                return Some((
                    "Decision outcome uncertain. This request will not be repeated.",
                    true,
                ));
            }
            _ => {}
        }
        if let Some((message, danger)) = &draft.feedback {
            return Some((message, *danger));
        }
        match self.decision_state(draft) {
            DecisionState::Syncing => Some(("Waiting for current request state", false)),
            DecisionState::Settled => Some(("Request is no longer current", true)),
            _ => None,
        }
    }

    pub(crate) fn live_decisions(&self) -> impl Iterator<Item = &decision::Pending> {
        self.decisions.iter().filter(|request| !request.is_review())
    }

    pub(crate) fn decisions_by_arrival(&self) -> Vec<&decision::Pending> {
        let mut requests = self.live_decisions().collect::<Vec<_>>();
        requests.sort_by_key(|request| {
            self.decision_order
                .get(&request.identity)
                .copied()
                .unwrap_or(u64::MAX)
        });
        requests
    }

    fn review_only(&self, request: &decision::Pending) -> bool {
        request.is_review()
            && request.category() != "recovery"
            && (self.autonomy["effective"]["deferred"] == true
                || self.autonomy["defer"].is_object())
    }

    fn has_blocking_decision(&self) -> bool {
        self.decisions
            .iter()
            .any(|request| !self.review_only(request))
    }

    pub(crate) fn dockable(&self) -> Vec<&decision::Pending> {
        let mut requests = self
            .decisions
            .iter()
            .filter(|request| {
                request.location.is_none()
                    && !self.review_only(request)
                    && !self
                        .uncertain
                        .contains(&Identity::Decision(request.identity.clone()))
            })
            .collect::<Vec<_>>();
        requests.sort_by_key(|request| {
            self.decision_order
                .get(&request.identity)
                .copied()
                .unwrap_or(u64::MAX)
        });
        requests
    }

    pub(crate) fn collapsed_request(&self) -> Option<&decision::Pending> {
        let identity = self.collapsed_decision.as_ref()?;
        self.decisions
            .iter()
            .find(|request| request.identity == *identity)
    }

    fn open_focus_sheet(&mut self) {
        self.sheets.view = crate::sheet::View::Focus;
        self.sheets.from_board = false;
        self.dock_live_decision();
    }

    fn open_unit(&mut self, unit: &str) {
        let latest = crate::sheet::spans(&self.transcript.messages.iter().collect::<Vec<_>>())
            .last()
            .is_some_and(|span| span.id == unit);
        self.transcript.anchor = (!latest).then(|| crate::transcript::Anchor {
            id: unit.to_owned(),
            line: 0,
        });
        self.navigation.aligned = None;
        self.sheets.view = crate::sheet::View::Focus;
        self.sheets.from_board = true;
        self.dock_live_decision();
    }

    /// Opens the Focus Sheet at one resident message: a Timeline node or a folio-map unit.
    fn open_event(&mut self, message: &str) {
        let latest = crate::sheet::spans(&self.transcript.messages.iter().collect::<Vec<_>>())
            .last()
            .is_some_and(|span| span.id == message);
        self.transcript.anchor = (!latest).then(|| crate::transcript::Anchor {
            id: message.to_owned(),
            line: 0,
        });
        self.navigation.aligned = None;
        self.sheets.view = crate::sheet::View::Focus;
        self.sheets.from_board = true;
        self.dock_live_decision();
    }

    fn sheet_focus(&mut self, key: crate::sheet::Key, board: &crate::sheet::Board) {
        let last = board.columns.len().checked_sub(1);
        self.sheets.pinned = key == crate::sheet::Key::Folio || board.column_of(&key) != last;
        if let Some(unit) = key.unit() {
            self.sheets.unit = Some(unit.to_owned());
        }
        self.sheets.focus = Some(key);
    }

    fn open_sheet(
        &mut self,
        focus: Option<crate::sheet::Key>,
        board: &crate::sheet::Board,
    ) -> Action {
        use crate::sheet::Key as Sheet;
        match focus {
            Some(Sheet::Folio) if self.transcript.before.is_some() && !self.paging => Action::Older,
            Some(Sheet::Folio) => {
                if let Some(first) = board.units.first() {
                    self.sheet_focus(Sheet::Prompt(first.id.clone()), board);
                }
                Action::None
            }
            Some(Sheet::Gate(id)) => {
                let request = self
                    .decisions
                    .iter()
                    .find(|request| request.identity == id && !request.is_review())
                    .cloned();
                self.open_focus_sheet();
                if let Some(request) = request {
                    self.collapsed_decision = None;
                    self.open_decision(request);
                }
                Action::None
            }
            Some(key) => {
                if let Some(unit) = key.unit() {
                    let unit = unit.to_owned();
                    self.open_unit(&unit);
                }
                Action::None
            }
            None => Action::None,
        }
    }

    fn pointer_overlays(&mut self) -> bool {
        !matches!(self.modal, Modal::None)
            || self.slash.is_some()
            || self.completion.is_some()
            || self.message_menu.is_some()
            || self.dot_thread.is_some()
            || self.frontend_route().is_some()
            || crate::actions::engaged(self)
            || crate::drafting::engaged(self)
            || crate::history::engaged(self)
            || crate::navigate::engaged(self)
            || crate::skills::engaged(self)
    }

    fn panel(&mut self, panel: crate::rail::Panel, size: (usize, usize)) -> Action {
        use crate::rail::{Panel, Sessions};
        self.rail.transition = Some((panel, self.presentation_time()));
        let menu = self.rail.menu.take();
        match panel {
            Panel::Menu => {
                if menu.is_none() {
                    self.rail.menu = Some(false);
                }
            }
            Panel::Search => {
                if let Some(state) = &mut self.rail.sessions {
                    state.focused = true;
                }
            }
            Panel::Sessions => {
                if self.rail.sessions.take().is_none() {
                    if size.0 < 120 && crate::rail::evidence(self) {
                        crate::rail::toggle_panel(self);
                    }
                    self.rail.sessions = Some(Sessions {
                        focused: true,
                        ..Sessions::default()
                    });
                    return Action::List;
                }
            }
            Panel::Evidence => {
                if size.0 < 120 {
                    self.rail.sessions = None;
                }
                if let Some(state) = &mut self.rail.sessions {
                    state.focused = false;
                }
                crate::rail::toggle_panel(self);
            }
        }
        Action::None
    }

    fn panel_key(&mut self, key: &Key, size: (usize, usize)) -> Option<Action> {
        use crate::rail::Panel;
        let leader = self
            .leader
            .is_some_and(|at| at.elapsed() <= self.settings.leader_timeout());
        if leader || !matches!(key, Key::Char(_)) {
            let commands = self.keymap.commands(leader, key);
            if self.clipboard_binding(&commands) {
                return None;
            }
            for (binding, panel) in [
                ("panel_sessions", Panel::Sessions),
                ("panel_evidence", Panel::Evidence),
                ("panel_menu", Panel::Menu),
            ] {
                if commands.contains(&binding) {
                    self.leader = None;
                    return Some(self.panel(panel, size));
                }
            }
        }
        if let Some(right) = self.rail.menu {
            match key {
                Key::Up | Key::Down | Key::Tab | Key::BackTab => self.rail.menu = Some(!right),
                Key::Enter => {
                    return Some(self.panel(
                        if right {
                            Panel::Evidence
                        } else {
                            Panel::Sessions
                        },
                        size,
                    ));
                }
                Key::Escape => self.rail.menu = None,
                Key::Click { row, col } => {
                    let spots = view::hotspots(self, size);
                    if let Some(crate::atelier::Intent::Panel(panel)) =
                        crate::atelier::at(&spots, *row, *col)
                    {
                        return Some(self.panel(*panel, size));
                    }
                    self.rail.menu = None;
                }
                Key::MouseMove { .. } => return None,
                _ => {}
            }
            return Some(Action::None);
        }
        if size.0 < 120 && *key == Key::Escape && crate::rail::evidence(self) {
            crate::rail::toggle_panel(self);
            return Some(Action::None);
        }
        if size.0 < 120 && *key == Key::Escape && self.rail.sessions.is_some() {
            self.rail.sessions = None;
            return Some(Action::None);
        }
        let cols = crate::rail::sessions_width(self, size.0);
        let state = self.rail.sessions.as_ref()?;
        let count = if matches!(key, Key::Down | Key::Wheel { .. }) {
            crate::switcher::sessions(self, &state.search).len()
        } else {
            0
        };
        let state = self.rail.sessions.as_mut()?;
        match key {
            Key::Click { .. } => {
                state.focused = false;
                return None;
            }
            Key::Wheel { col, up, .. } if *col < cols => {
                state.focused = true;
                state.selected = if *up {
                    state.selected.saturating_sub(1)
                } else {
                    (state.selected + 1).min(count.saturating_sub(1))
                };
            }
            _ if !state.focused || leader => return None,
            Key::Ctrl(_) | Key::Chord(_, _) if !self.keymap.leader(key) => {}
            Key::Delete
            | Key::Left
            | Key::Right
            | Key::Home
            | Key::End
            | Key::Newline
            | Key::BackTab => {}
            Key::Escape | Key::Tab => state.focused = false,
            Key::Char(c) => {
                state.search.push(*c);
                state.selected = 0;
            }
            Key::Paste(s) => {
                state.search.push_str(&terminal::safe(s));
                state.selected = 0;
            }
            Key::Backspace => {
                state.search.pop();
                state.selected = 0;
            }
            Key::Up => state.selected = state.selected.saturating_sub(1),
            Key::Down => state.selected = (state.selected + 1).min(count.saturating_sub(1)),
            Key::Enter => {
                let (index, search) = (state.selected, state.search.clone());
                let chosen = crate::switcher::chosen(self, &search, index);
                if chosen.is_some()
                    && let Some(state) = self.rail.sessions.as_mut()
                {
                    state.focused = false;
                }
                return Some(chosen.map_or(Action::None, Action::Switch));
            }
            _ => return None,
        }
        Some(Action::None)
    }

    fn pointer_hotspot(&mut self, key: &Key, size: (usize, usize)) -> Option<Action> {
        if self.pointer_overlays() {
            return None;
        }
        match key {
            Key::MouseDown { row, col } => {
                let spots = view::hotspots(self, size);
                self.hot_press = crate::atelier::at(&spots, *row, *col).cloned();
                self.hot_dragged = false;
                None
            }
            Key::MouseDrag { .. } => {
                self.hot_dragged = true;
                None
            }
            Key::Click { row, col } => {
                let pressed = self.hot_press.take();
                if std::mem::take(&mut self.hot_dragged) {
                    return None;
                }
                let spots = view::hotspots(self, size);
                let intent = crate::atelier::at(&spots, *row, *col)?.clone();
                pressed
                    .is_none_or(|pressed| pressed == intent)
                    .then(|| self.perform_intent(intent, size))
            }
            Key::Wheel { up, row, col } if self.id.is_some() => {
                if self.sheets.view == crate::sheet::View::Focus {
                    return None;
                }
                let _ = col;
                Some(if !view::board_rows(self, size).contains(row) {
                    Action::None
                } else if self.sheets.view == crate::sheet::View::Timeline {
                    self.timeline_step(TimelineStep::By(if *up { -3 } else { 3 }), size)
                } else {
                    self.pan_view(*up)
                })
            }
            _ => None,
        }
    }

    fn follow_newest(&mut self) {
        self.sheets.pinned = false;
        self.sheets.focus = None;
        self.sheets.unit = None;
        self.sheets.event = None;
        self.sheets.top = None;
    }

    /// Moves the Timeline cursor through the chronology of every resident unit. Moving past the
    /// newest event follows it again, and moving before the first loads older history.
    fn timeline_step(&mut self, step: TimelineStep, size: (usize, usize)) -> Action {
        let board = crate::sheet_view::model(self);
        let chronology = crate::river::chronology(&board);
        let len = chronology.items.len();
        if len == 0 {
            return Action::None;
        }
        let cursor = chronology.cursor(self, &board);
        let position = cursor.unwrap_or(len);
        let header = |at: usize| {
            chronology.items[..=at]
                .iter()
                .rposition(|(_, row)| *row == 0)
                .unwrap_or(0)
        };
        let older = if self.transcript.before.is_some() && !self.paging {
            Action::Older
        } else {
            Action::None
        };
        let target = match step {
            TimelineStep::By(delta) => match position.checked_add_signed(delta) {
                None if position == 0 => return older,
                None => Some(0),
                Some(next) => (next < len).then_some(next),
            },
            TimelineStep::Header(false) => {
                let current = header(position.min(len - 1));
                if cursor != Some(current) {
                    Some(current)
                } else if current == 0 {
                    return older;
                } else {
                    Some(header(current - 1))
                }
            }
            TimelineStep::Header(true) => {
                (position + 1..len).find(|at| chronology.items[*at].1 == 0)
            }
        };
        let Some(at) = target else {
            self.follow_newest();
            return Action::None;
        };
        let body = view::board_rows(self, size).len();
        let heights = chronology.heights(crate::river::rhythm(body));
        let hint = self
            .sheets
            .top
            .as_ref()
            .and_then(|key| chronology.locate(&board, key));
        let top = crate::river::window(
            &heights,
            body.saturating_sub(crate::river::TOP_ROWS),
            Some(at),
            hint,
        );
        let key = chronology.key(&board, at);
        self.sheets.top = Some(chronology.key(&board, top));
        self.sheet_focus(crate::sheet::Key::Prompt(key.0.clone()), &board);
        self.sheets.event = Some(key);
        Action::None
    }

    fn pan_view(&mut self, up: bool) -> Action {
        use crate::sheet::Key as Sheet;
        let board = crate::sheet_view::model(self);
        let focus = crate::sheet_view::focus(self, &board);
        let at = focus
            .as_ref()
            .and_then(|key| board.column_of(key))
            .or_else(|| board.units.len().checked_sub(1));
        let Some(at) = at else {
            return Action::None;
        };
        let target = if up { at.checked_sub(1) } else { Some(at + 1) }
            .and_then(|index| board.units.get(index));
        match target {
            Some(unit) => {
                self.sheet_focus(Sheet::Prompt(unit.id.clone()), &board);
                Action::None
            }
            None if up && self.transcript.before.is_some() && !self.paging => Action::Older,
            None => Action::None,
        }
    }

    /// Landing keys: with an empty draft, Right and Left walk the suggestion chips and recent
    /// Session cards, Enter runs the selected one and Escape or any other key drops the selection.
    fn home_key(&mut self, key: &Key, size: (usize, usize)) -> Option<Action> {
        if !matches!(
            key,
            Key::MouseDown { .. } | Key::MouseDrag { .. } | Key::Click { .. } | Key::Wheel { .. }
        ) {
            self.home_intro.stop();
        }
        let items = crate::home::items(self);
        let selected = self.home_focus.filter(|at| *at < items.len());
        if selected.is_none() {
            self.home_focus = None;
        }
        let browsing = !items.is_empty()
            && self.draft.text().is_empty()
            && !matches!(
                key,
                Key::MouseDown { .. }
                    | Key::MouseDrag { .. }
                    | Key::Click { .. }
                    | Key::Wheel { .. }
            );
        if !browsing {
            return None;
        }
        match (key, selected) {
            (Key::Right, None) => {
                self.home_focus = Some(0);
                Some(Action::None)
            }
            (Key::Right, Some(at)) => {
                self.home_focus = Some((at + 1) % items.len());
                Some(Action::None)
            }
            (Key::Left, Some(at)) => {
                self.home_focus = Some((at + items.len() - 1) % items.len());
                Some(Action::None)
            }
            (Key::Enter, Some(at)) => {
                self.home_focus = None;
                Some(self.perform_intent(items[at].intent.clone(), size))
            }
            (Key::Escape, Some(_)) => {
                self.home_focus = None;
                Some(Action::None)
            }
            (_, Some(_)) => {
                self.home_focus = None;
                None
            }
            _ => None,
        }
    }

    fn perform_intent(&mut self, intent: crate::atelier::Intent, size: (usize, usize)) -> Action {
        use crate::atelier::Intent;
        use crate::sheet::Key as Sheet;
        match intent {
            Intent::Panel(panel) => self.panel(panel, size),
            Intent::View(view) => {
                self.switch_view(view);
                Action::None
            }
            Intent::Sheet(key) => {
                let parked = std::mem::take(&mut self.sheets.composing);
                let board = crate::sheet_view::model(self);
                let focus = crate::sheet_view::focus(self, &board);
                if !parked && focus.as_ref() == Some(&key) {
                    self.open_sheet(focus, &board)
                } else {
                    self.sheet_focus(key, &board);
                    Action::None
                }
            }
            Intent::Unit(id) => {
                let board = crate::sheet_view::model(self);
                self.sheet_focus(Sheet::Prompt(id), &board);
                Action::None
            }
            Intent::Tick(id) => {
                let board = crate::sheet_view::model(self);
                let focus = crate::sheet_view::focus(self, &board);
                if focus.as_ref().and_then(Sheet::unit) == Some(id.as_str()) {
                    self.open_unit(&id);
                } else {
                    self.sheets.event = Some((id.clone(), 0));
                    self.sheets.top = None;
                    self.sheet_focus(Sheet::Prompt(id), &board);
                }
                Action::None
            }
            Intent::Event(message) => {
                self.open_event(&message);
                Action::None
            }
            Intent::Gate(id, label) => self.gate_decide(&id, &label, size),
            Intent::Run(command) => self.run(command),
            Intent::Keys(keys) => {
                for key in keys {
                    let action = self.edit(key, size);
                    if !matches!(action, Action::None) {
                        return action;
                    }
                }
                Action::None
            }
            Intent::Send => self.submit_prompt(None),
            Intent::Reviews => {
                let next = crate::composer::open_reviews(self);
                self.compose(next)
            }
            Intent::Older if self.transcript.before.is_some() && !self.paging => Action::Older,
            Intent::Older => Action::None,
            Intent::Switch(id) => Action::Switch(id),
            Intent::Prefill(text) => {
                self.home_focus = None;
                self.draft.clear();
                self.draft.insert(&text);
                Action::None
            }
        }
    }

    /// Switches the visible view. Leaving Board or Timeline for Focus opens the focused unit.
    pub(crate) fn switch_view(&mut self, target: crate::sheet::View) {
        self.rail.menu = None;
        if let Some(state) = &mut self.rail.sessions {
            state.focused = false;
        }
        use crate::sheet::{Key as Sheet, View};
        self.sheets.chosen = true;
        if target == self.sheets.view {
            return;
        }
        self.sheets.composing = false;
        if target != View::Focus {
            self.sheets.view = target;
            return;
        }
        let board = crate::sheet_view::model(self);
        let focus = crate::sheet_view::focus(self, &board);
        match focus.as_ref().and_then(Sheet::unit) {
            Some(unit) => {
                let unit = unit.to_owned();
                self.open_unit(&unit);
            }
            None => self.open_focus_sheet(),
        }
    }

    /// View switches by key: `view_board`, `view_focus`, `view_timeline`, `view_next` and
    /// `view_previous`. A bare printable stroke types into the draft on the Focus Sheet.
    fn view_key(&mut self, key: &Key) -> Option<Action> {
        use crate::sheet::View;
        let leader = self
            .leader
            .is_some_and(|when| when.elapsed() <= self.settings.leader_timeout());
        if leader && self.keymap.leader(key) {
            return None;
        }
        if !leader
            && (self.sheets.view == View::Focus || self.sheets.composing)
            && matches!(key, Key::Char(_))
        {
            return None;
        }
        let commands = self.keymap.commands(leader, key);
        let has = |name: &str| commands.contains(&name);
        let order = [View::Board, View::Focus, View::Timeline];
        let at = order.iter().position(|view| *view == self.sheets.view)?;
        let target = if has("view_board") {
            View::Board
        } else if has("view_focus") {
            View::Focus
        } else if has("view_timeline") {
            View::Timeline
        } else if has("view_next") {
            order[(at + 1) % order.len()]
        } else if has("view_previous") {
            order[(at + order.len() - 1) % order.len()]
        } else {
            return None;
        };
        self.leader = None;
        self.switch_view(target);
        Some(Action::None)
    }

    /// Board, Timeline and Focus-return keys. The composer is not focused on the Board or
    /// Timeline, so their single-key bindings never reach the draft.
    fn sheet_key(&mut self, key: &Key, size: (usize, usize)) -> Option<Action> {
        use crate::sheet::{Direction, Key as Sheet, View};
        let commands = self.keymap.commands(false, key);
        let has = |name: &str| commands.contains(&name);
        if self.sheets.view == View::Focus {
            if self.sheets.from_board
                && has("board_back")
                && !self.transcript.running
                && self.text_selection.is_none()
                && self.message_menu.is_none()
                && self.activity_focus.is_none()
                && !crate::find::engaged(self)
                && crate::composer::visible(self).is_none()
            {
                self.sheets.view = View::Board;
                self.sheets.from_board = false;
                self.transcript.anchor = None;
                return Some(Action::None);
            }
            return None;
        }
        if crate::composer::visible(self).is_some() {
            return crate::composer::key(self, key)
                .map(|next| self.compose(next))
                .or_else(|| {
                    matches!(
                        key,
                        Key::Char(_) | Key::Paste(_) | Key::Enter | Key::Backspace | Key::Delete
                    )
                    .then_some(Action::None)
                });
        }
        if self.sheets.composing {
            if has("board_back") && !self.clipboard_pending {
                self.sheets.composing = false;
                return Some(Action::None);
            }
            return None;
        }
        if has("board_compose") {
            self.sheets.composing = true;
            return Some(Action::None);
        }
        let board = crate::sheet_view::model(self);
        let focus = crate::sheet_view::focus(self, &board);
        let geometry = crate::sheet_view::geometry(
            &board,
            focus.as_ref(),
            self.sheets.unit.as_deref(),
            size.0,
        );
        if self.sheets.view == View::Board
            && let Some(Sheet::Gate(id)) = &focus
            && let Some(gate) = board.gate(id)
            && let Some((_, label)) = crate::sheet::gate_keys(&gate.input.actions)
                .into_iter()
                .find(|(binding, _)| has(binding))
        {
            return Some(self.gate_decide(id, &label, size));
        }
        let timeline = self.sheets.view == View::Timeline;
        if timeline {
            let step = if has("board_up") || has("board_previous") {
                Some(TimelineStep::By(-1))
            } else if has("board_down") || has("board_next") {
                Some(TimelineStep::By(1))
            } else if has("board_left") {
                Some(TimelineStep::Header(false))
            } else if has("board_right") {
                Some(TimelineStep::Header(true))
            } else if matches!(key, Key::PageUp | Key::PageDown) {
                let body = view::board_rows(self, size).len();
                let page = (body.saturating_sub(crate::river::TOP_ROWS)
                    / crate::river::rhythm(body))
                .max(1) as isize;
                Some(TimelineStep::By(if *key == Key::PageUp {
                    -page
                } else {
                    page
                }))
            } else {
                None
            };
            if let Some(step) = step {
                return Some(self.timeline_step(step, size));
            }
            if has("board_open") {
                let chronology = crate::river::chronology(&board);
                let message = chronology
                    .cursor(self, &board)
                    .or(chronology.items.len().checked_sub(1))
                    .and_then(|at| {
                        let (unit, row) = chronology.items[at];
                        chronology.rows[unit][row].message.clone()
                    });
                if let Some(message) = message {
                    self.open_event(&message);
                }
                return Some(Action::None);
            }
        }
        let direction = [
            ("board_left", Direction::Left),
            ("board_right", Direction::Right),
            ("board_up", Direction::Up),
            ("board_down", Direction::Down),
            ("board_next", Direction::Next),
            ("board_previous", Direction::Previous),
        ]
        .into_iter()
        .find(|(name, _)| has(name))
        .map(|(_, direction)| direction);
        if let Some(direction) = direction {
            let next = focus
                .as_ref()
                .and_then(|key| board.step(key, direction, geometry.unit));
            if let Some(next) = next {
                self.sheet_focus(next, &board);
            } else if direction == Direction::Left
                && geometry.unit == 0
                && self.transcript.before.is_some()
                && !self.paging
            {
                return Some(Action::Older);
            }
            return Some(Action::None);
        }
        if has("board_open") {
            return Some(self.open_sheet(focus, &board));
        }
        if has("board_back") && timeline {
            self.sheets.view = View::Board;
            return Some(Action::None);
        }
        if has("board_follow") {
            self.follow_newest();
            return Some(Action::None);
        }
        match key {
            Key::Char(_)
            | Key::Paste(_)
            | Key::Backspace
            | Key::Delete
            | Key::Enter
            | Key::Wheel { .. } => Some(Action::None),
            _ => None,
        }
    }

    pub(crate) fn gate_ready(&self, request: &decision::Pending) -> bool {
        self.online
            && self.busy.is_none()
            && !request.is_review()
            && (request.location.is_none()
                || (self.forms_fresh && request.location.as_ref() == Some(&self.location)))
            && !self
                .uncertain
                .contains(&Identity::Decision(request.identity.clone()))
    }

    fn gate_decide(
        &mut self,
        id: &decision::Identity,
        label: &str,
        size: (usize, usize),
    ) -> Action {
        let Some(request) = self
            .decisions
            .iter()
            .find(|request| &request.identity == id && self.gate_ready(request))
            .cloned()
        else {
            return Action::None;
        };
        let Some(index) = request.actions.iter().position(|action| *action == label) else {
            return Action::None;
        };
        self.open_decision(request);
        if let Some(draft) = self.decision_draft.as_mut() {
            draft.selected = Some(index);
        }
        let action = self.edit_decision(Key::Enter, size);
        if matches!(self.modal, Modal::Decision) {
            self.modal = Modal::None;
        }
        action
    }

    fn dock_live_decision(&mut self) {
        if self.id.is_none() {
            return;
        }
        if self.collapsed_decision.is_some()
            && self
                .collapsed_request()
                .is_none_or(|request| self.review_only(request))
        {
            self.collapsed_decision = None;
        }
        if self.collapsed_decision.is_some()
            || !self.online
            || !matches!(self.modal, Modal::None)
            || self.pointer.is_some()
            || self
                .leader
                .is_some_and(|when| when.elapsed() <= self.settings.leader_timeout())
            || (self.transcript.info.is_object()
                && !matches_location(&self.transcript.info, &self.location))
            || self.transcript.info["time"]["archived"].is_number()
            || self.frontend_route().is_some()
            || crate::actions::engaged(self)
            || crate::drafting::dialog_open(self)
            || crate::history::engaged(self)
            || crate::navigate::engaged(self)
            || crate::skills::engaged(self)
            || crate::find::engaged(self)
            || crate::composer::visible(self).is_some()
        {
            return;
        }
        if let Some(request) = self
            .dockable()
            .into_iter()
            .find(|request| {
                if request.is_review() {
                    !matches!(
                        request.category(),
                        "form" | "question" | "subagent_question"
                    )
                } else {
                    self.sheets.view == crate::sheet::View::Focus
                }
            })
            .cloned()
        {
            self.leader = None;
            self.open_decision(request);
        }
    }

    fn review_oldest(&mut self) -> bool {
        let Some(request) = self.dockable().first().map(|request| (*request).clone()) else {
            return false;
        };
        self.collapsed_decision = None;
        self.open_decision(request);
        true
    }

    fn open_decision(&mut self, request: decision::Pending) {
        if !self
            .decision_draft
            .as_ref()
            .is_some_and(|draft| draft.matches(&request))
        {
            self.park_review_draft();
            self.decision_draft = Some(
                self.review_drafts
                    .remove(&request.identity)
                    .filter(|draft| draft.matches(&request))
                    .unwrap_or_else(|| DecisionDraft::new(request)),
            );
        }
        self.modal = Modal::Decision;
    }

    fn park_review_draft(&mut self) {
        if self
            .decision_draft
            .as_ref()
            .is_some_and(|draft| draft.request.is_review())
            && let Some(draft) = self.decision_draft.take()
            && self.decisions.iter().any(|request| draft.matches(request))
        {
            self.review_drafts
                .insert(draft.request.identity.clone(), draft);
        }
    }

    fn reconcile_decision(&mut self, identity: &decision::Identity) {
        if self.uncertain.remove(&Identity::Decision(identity.clone()))
            && !self
                .uncertain
                .iter()
                .any(|pending| matches!(pending, Identity::Decision(_)))
            && (self.notice == "Decision outcome uncertain. This request will not be repeated."
                || self.notice == format!("Decision {}", Settlement::Unknown.description()))
        {
            self.notice.clear();
            self.danger = false;
        }
    }

    fn decision_settled(&mut self, identity: &decision::Identity) {
        self.decision_order.remove(identity);
        self.reconcile_decision(identity);
        self.review_drafts.remove(identity);
        if !self
            .decision_draft
            .as_ref()
            .is_some_and(|draft| &draft.request.identity == identity)
        {
            if self.collapsed_decision.as_ref() == Some(identity) {
                self.collapsed_decision = None;
            }
            return;
        }
        if matches!(self.modal, Modal::Decision) {
            self.modal = Modal::None;
        }
        if self.collapsed_decision.as_ref() == Some(identity) {
            self.collapsed_decision = None;
        }
        self.decision_draft = None;
    }

    fn decision_notice(&mut self, text: impl Into<String>, danger: bool) {
        let text = text.into();
        if let Some(draft) = &mut self.decision_draft {
            draft.feedback = Some((text.clone(), danger));
        }
        self.status(text, danger);
    }

    fn edit_decision(&mut self, key: Key, size: (usize, usize)) -> Action {
        if matches!(key, Key::PageUp | Key::PageDown) {
            let offset = crate::review_dialog::layout(self, size).page_offset(key == Key::PageDown);
            if let Some(draft) = &mut self.decision_draft {
                draft.scroll = offset;
            }
            return Action::None;
        }
        let Some(state) = self
            .decision_draft
            .as_ref()
            .map(|draft| self.decision_state(draft))
        else {
            self.modal = Modal::None;
            return Action::None;
        };
        if state == DecisionState::StaleLocationForm {
            return match key {
                Key::Escape => {
                    self.modal = Modal::Decisions(0);
                    Action::None
                }
                Key::Ctrl('r') if self.online => Action::RefreshForms,
                _ => Action::None,
            };
        }
        if matches!(
            state,
            DecisionState::Settled | DecisionState::Uncertain | DecisionState::Submitting
        ) {
            match key {
                Key::Escape => {}
                Key::Tab | Key::BackTab => {
                    if state != DecisionState::Submitting
                        && let Some(draft) = self.decision_draft.as_mut()
                    {
                        draft.selected = None;
                    }
                    return Action::None;
                }
                Key::Enter => {
                    if state == DecisionState::Settled {
                        let identity = self
                            .decision_draft
                            .as_ref()
                            .map(|draft| draft.request.identity.clone());
                        let message = if identity.as_ref().is_some_and(|id| {
                            self.decisions.iter().any(|entry| entry.identity == *id)
                        }) {
                            "The request changed; reopen it before answering"
                        } else {
                            "That request is not pending in the current view"
                        };
                        self.decision_notice(message, true);
                    } else if state == DecisionState::Uncertain {
                        self.decision_notice(
                            "Decision outcome uncertain. This request will not be repeated.",
                            true,
                        );
                    }
                    return Action::None;
                }
                _ => return Action::None,
            }
        }
        let Some(draft) = self.decision_draft.as_mut() else {
            self.modal = Modal::None;
            return Action::None;
        };
        if matches!(key, Key::Char(_)) && draft.structured.is_none() && !draft.request.plain_answer
        {
            let commands = self.keymap.commands(false, &key);
            if let Some(index) = crate::sheet::GATE_BINDINGS
                .iter()
                .filter(|(_, binding)| commands.contains(binding))
                .find_map(|(label, _)| {
                    draft
                        .request
                        .actions
                        .iter()
                        .position(|action| action == label)
                })
            {
                draft.selected = Some(index);
                return self.edit_decision(Key::Enter, size);
            }
        }
        match key {
            Key::Escape => {
                let identity = draft.request.identity.clone();
                if crate::composer::visible(self).is_none() {
                    self.collapsed_decision = Some(identity);
                }
                self.modal = Modal::None;
            }
            Key::Ctrl('o') => {
                let current = self.decisions.iter().any(|current| draft.matches(current));
                if current
                    && let Some(url) = draft
                        .structured
                        .as_ref()
                        .and_then(decision::Structured::external_url)
                {
                    return Action::OpenUrl(url);
                }
                self.decision_notice("No current external link is available", true);
            }
            Key::Tab | Key::BackTab => {
                let count = draft.request.actions.len();
                if count > 0 {
                    draft.selected = Some(if key == Key::BackTab {
                        draft
                            .selected
                            .unwrap_or(0)
                            .checked_sub(1)
                            .unwrap_or(count - 1)
                    } else {
                        draft.selected.map_or(0, |index| (index + 1) % count)
                    });
                    draft.feedback = None;
                }
            }
            Key::Enter if draft.selected.is_some() => {
                let identity = draft.request.identity.clone();
                let Some(current) = self
                    .decisions
                    .iter()
                    .find(|entry| entry.identity == identity)
                else {
                    self.decision_notice("That request is not pending in the current view", true);
                    return Action::None;
                };
                if !draft.matches(current) {
                    self.decision_notice("The request changed; reopen it before answering", true);
                    return Action::None;
                }
                return match draft.control() {
                    Ok(call) => Action::Control(Identity::Decision(identity), call, "Decision"),
                    Err(error) => {
                        self.decision_notice(error.to_string(), true);
                        Action::None
                    }
                };
            }
            key => {
                if let Some(structured) = &mut draft.structured {
                    if matches!(key, Key::Ctrl('n' | 'p')) {
                        draft.scroll = 0;
                    }
                    draft.feedback = None;
                    structured.key(key);
                } else if draft.request.plain_answer {
                    draft.feedback = None;
                    draft
                        .answer
                        .edit(if key == Key::Enter { Key::Newline } else { key });
                } else if matches!(key, Key::Char(_) | Key::Paste(_)) {
                    let identity = draft.request.identity.clone();
                    if crate::composer::visible(self).is_none() {
                        self.collapsed_decision = Some(identity);
                    }
                    self.modal = Modal::None;
                    return self.edit(key, size);
                }
            }
        }
        Action::None
    }

    pub(crate) fn interruptible(&self) -> bool {
        self.id.is_some()
            && (self.transcript.running || self.autonomy["goal"]["status"] == "active")
    }

    fn interrupt_session(&mut self) -> Action {
        let Some(id) = self
            .id
            .as_ref()
            .filter(|_| self.interruptible() && self.can_write())
        else {
            return Action::None;
        };
        Action::Control(
            Identity::Interrupt(id.clone()),
            Call {
                operation: "session.interrupt",
                scope: Scope::Session(id.clone()),
                request: json!({"params":{"sessionID":id}}),
            },
            "Interrupt",
        )
    }

    fn start_home_copy(
        &mut self,
        prompt: Prompt,
    ) -> Result<Option<crate::drafting::Op>, Box<Prompt>> {
        let Some((serial, operation)) = crate::drafting::begin_home_copy(self) else {
            return Err(Box::new(prompt));
        };
        self.home_copy_prompt = operation.as_ref().map(|_| (serial, prompt));
        Ok(operation)
    }

    fn take_home_copy_prompt(&mut self) -> Option<Prompt> {
        let serial = crate::drafting::take_home_copy_ready(self)?;
        self.home_copy_prompt
            .take()
            .filter(|(owner, _)| *owner == serial)
            .map(|(_, prompt)| prompt)
    }

    fn send(&mut self, delivery: Delivery) -> Action {
        if crate::composer::worker(self) {
            return Action::None;
        }
        if self.model_switch_problem().is_some() {
            return Action::None;
        }
        if self.review_oldest() {
            self.status("Review the pending request before sending a prompt", false);
            return Action::None;
        }
        if self.transcript.info["time"]["archived"].is_number() {
            self.status("This Session is archived", true);
            return Action::None;
        }
        let Some(prompt) =
            Prompt::from_draft(&self.draft, delivery, &self.commands, &self.skill_catalog)
        else {
            return Action::None;
        };
        if !prompt.fits_admission(
            self.id
                .as_deref()
                .unwrap_or("ses_00000000-0000-4000-8000-000000000000"),
        ) {
            self.clipboard_notice = Some((
                "Message is too large or invalid to send; edit the retained draft".into(),
                true,
            ));
            return Action::None;
        }
        self.clipboard_notice = None;
        if self.online && self.fresh && self.catalog.ready && !crate::target::ready(self) {
            if self.id.is_none() && crate::target::agent(self).is_none() {
                return Action::Integrations;
            }
            return Action::None;
        }
        let id = new_id("msg").unwrap_or_else(|_| format!("msg_{:016x}", epoch_millis()));
        let submission = Submission {
            id,
            prompt: prompt.clone(),
            state: SendState::Queued,
            epoch: self.epoch.clone(),
            admitted: None,
        };
        self.enqueue_submission(submission);
        if self.id.is_none() {
            if self.pending_create_id.is_none() {
                self.pending_create_id = new_id("ses").ok();
            }
            return Action::Create(Some(prompt));
        }
        Action::Send(prompt)
    }

    fn integrations(&mut self, result: io::Result<Value>) -> Option<Vec<crate::services::Request>> {
        let connected = result.ok().and_then(|value| {
            value["data"].as_array().map(|items| {
                items.iter().any(|item| {
                    item["connections"]
                        .as_array()
                        .is_some_and(|connections| !connections.is_empty())
                })
            })
        });
        if connected == Some(true) || !matches!(self.modal, Modal::None) {
            return None;
        }
        match crate::services::open(self, Command::Connect) {
            crate::services::Next::Requests(requests) => Some(requests),
            _ => None,
        }
    }

    fn establish_snapshot(&mut self, snapshot: Value, epoch: &str, id: &str) -> io::Result<()> {
        self.establish_covered_snapshot(snapshot, epoch, id, None)
    }

    fn establish_covered_snapshot(
        &mut self,
        snapshot: Value,
        epoch: &str,
        id: &str,
        recovered_older: Option<usize>,
    ) -> io::Result<()> {
        if !matches_location(&snapshot["session"], &self.location) {
            return Err(io::Error::other(
                "the selected Session does not belong to this Location",
            ));
        }
        let prediction = snapshot.get("prediction").and_then(|value| {
            Some((
                wire::field(value, "sourceMessageID")?.to_owned(),
                wire::field(value, "text")?.to_owned(),
            ))
        });
        if let Some(recovered_older) = recovered_older {
            self.transcript
                .latest_covered(id, epoch, snapshot, Some(recovered_older))?;
        } else {
            self.transcript.latest(id, epoch, snapshot)?;
        }
        self.prediction.apply_snapshot(id.to_owned(), prediction);
        if self
            .model_failures
            .get(id)
            .is_some_and(|(target, _)| self.transcript.info["model"] == *target)
        {
            self.model_failures.remove(id);
        }
        self.session_preview = None;
        if self.receipt.is_none()
            && self
                .parked_uploads
                .get(id)
                .is_some_and(|(upload, _, _)| upload.location == self.location)
            && let Some((upload, receipt, error)) = self.parked_uploads.remove(id)
        {
            self.upload = Some(upload);
            self.receipt = Some(receipt);
            self.send_error = Some(error);
        }
        self.session_sync_error = None;
        self.dock_live_decision();
        Ok(())
    }

    pub(crate) fn apply_autonomy(&mut self, autonomy: Value) {
        let was_docked = self
            .decision_draft
            .as_ref()
            .is_some_and(|draft| !self.review_only(&draft.request));
        crate::actions::apply_autonomy(&mut self.autonomy, autonomy);
        if was_docked
            && matches!(self.modal, Modal::Decision)
            && crate::composer::visible(self) != Some(crate::composer::Tab::Review)
            && self
                .decision_draft
                .as_ref()
                .is_some_and(|draft| self.review_only(&draft.request))
        {
            self.park_review_draft();
            self.modal = Modal::None;
        }
    }

    fn establish_autonomy(&mut self, autonomy: Value) {
        self.apply_autonomy(autonomy);
        crate::actions::reconcile_goal_draft(self);
    }

    fn track_autonomy_write(&mut self, identity: &Identity) {
        if matches!(
            identity,
            Identity::Autonomy(..) | Identity::AutonomyDefault(..)
        ) {
            self.autonomy_writes.insert(
                identity.clone(),
                AutonomyFence {
                    source_epoch: self.epoch.clone(),
                    revision: match identity {
                        Identity::Autonomy(..) => self.autonomy["revision"].as_u64(),
                        _ => None,
                    },
                },
            );
        }
    }

    fn mark_autonomy_uncertain(&mut self, identity: &Identity) {
        if let Identity::Autonomy(session, _) = identity {
            self.uncertain.insert(identity.clone());
            self.setup_autonomy.remove(session);
            self.auto_prompt = None;
        } else if matches!(identity, Identity::AutonomyDefault(..)) {
            self.uncertain.insert(identity.clone());
            self.read_autonomy_defaults = true;
        }
    }

    fn retire_autonomy_write(&mut self) {
        if let Some(Mutation::Control(
            identity @ (Identity::Autonomy(..) | Identity::AutonomyDefault(..)),
            _,
        )) = &self.busy
        {
            let identity = identity.clone();
            self.busy = None;
            self.mark_autonomy_uncertain(&identity);
        }
    }

    fn reconcile_autonomy_defaults(&mut self, authoritative: &Value) {
        let mut reconciled = false;
        self.autonomy_writes.retain(|identity, fence| {
            let Identity::AutonomyDefault(category, mode) = identity else {
                return true;
            };
            if fence.source_epoch != self.epoch
                || !self.uncertain.contains(identity)
                || authoritative[*category].as_str() != Some(*mode)
            {
                return true;
            }
            self.uncertain.remove(identity);
            reconciled = true;
            false
        });
        if reconciled {
            self.status(
                "Current autonomy default matches the requested change",
                false,
            );
        }
    }

    fn reconcile_autonomy(&mut self, authoritative: &Value) {
        let Some(revision) = authoritative["revision"].as_u64() else {
            return;
        };
        if Some(revision) < self.autonomy["revision"].as_u64() {
            return;
        }
        let mut reconciled = false;
        self.autonomy_writes.retain(|identity, fence| {
            let Identity::Autonomy(session, change) = identity else {
                return true;
            };
            if self.id.as_ref() != Some(session)
                || fence.source_epoch != self.epoch
                || Some(revision) < fence.revision
                || !self.uncertain.contains(identity)
            {
                return true;
            }
            let Ok(Value::Object(fields)) = serde_json::from_str(change) else {
                return true;
            };
            if fields.is_empty()
                || fields.iter().any(|(key, wanted)| {
                    !matches!(
                        key.as_str(),
                        "permissions" | "guardrails" | "answers" | "execution"
                    ) || authoritative.get(key) != Some(wanted)
                })
            {
                return true;
            }
            self.uncertain.remove(identity);
            reconciled = true;
            false
        });
        if reconciled {
            self.status(
                "Current Session autonomy matches the requested change",
                false,
            );
        }
    }

    fn establish_controls(&mut self, controls: SessionControls) {
        self.transcript.pending = controls.pending;
        self.transcript.sample_execution(controls.running);
        self.reconcile_receipt(true);
        self.fresh = true;
        if self.notice == "Synchronizing Session" || self.notice.starts_with("Connection lost") {
            self.status("Connected", false);
        }
        crate::composer::invalidate(self);
        self.shell_sync.invalidate();
    }

    fn establish_decisions(&mut self, kind: decision::Kind, decisions: Vec<decision::Pending>) {
        let open = decisions
            .iter()
            .map(|request| request.identity.clone())
            .collect::<Vec<_>>();
        self.replace_decisions(
            |request| request.location.is_none() && request.identity.kind == kind,
            decisions,
        );
        let reconciled = self
            .uncertain
            .iter()
            .filter_map(|identity| match identity {
                Identity::Decision(id)
                    if id.kind == kind
                        && id.owner_session().is_some()
                        && (open.contains(id)
                            || !self.decisions.iter().any(|request| request.identity == *id)) =>
                {
                    Some(id.clone())
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        for id in reconciled {
            self.reconcile_decision(&id);
            if open.contains(&id)
                && let Some(draft) = self
                    .decision_draft
                    .as_mut()
                    .filter(|draft| draft.request.identity == id)
                    .or_else(|| self.review_drafts.get_mut(&id))
            {
                draft.selected = None;
                draft.feedback = Some((
                    "The earlier decision was not recorded. Choose again.".into(),
                    false,
                ));
            }
        }
    }

    fn retire_location_forms(&mut self) {
        self.forms_fresh = false;
        self.forms_error = None;
        self.replace_decisions(|request| request.location.is_some(), Vec::new());
        self.uncertain
            .retain(|identity| !is_location_form_decision(identity));
        if matches!(&self.busy, Some(Mutation::Control(identity, _)) if is_location_form_decision(identity))
        {
            self.busy = None;
        }
    }

    fn settle_location_forms(&mut self, result: io::Result<Vec<decision::Pending>>) {
        match result {
            Ok(forms) => {
                self.replace_decisions(|request| request.location.is_some(), forms);
                self.forms_fresh = true;
                self.forms_error = None;
                if let Some(draft) = &mut self.decision_draft
                    && draft.request.location.is_some()
                    && self
                        .uncertain
                        .contains(&Identity::Decision(draft.request.identity.clone()))
                {
                    draft.selected = None;
                    draft.feedback = Some((
                        "The earlier decision was not recorded. Choose again.".into(),
                        false,
                    ));
                }
                self.uncertain
                    .retain(|identity| !is_location_form_decision(identity));
            }
            Err(error) => {
                self.forms_fresh = false;
                self.forms_error = Some(error.to_string());
            }
        }
    }

    fn apply_decision_event(&mut self, event: &Value) {
        let Some(id) = self.id.clone() else {
            return;
        };
        let name = wire::field(event, "type").unwrap_or_default();
        let Some(kind) = decision::Kind::for_event(name) else {
            return;
        };
        let data = &event["data"];
        if matches!(
            name,
            "permission.asked"
                | "guardrail.asked"
                | "question.asked"
                | "form.created"
                | "session.review.deferred"
        ) {
            let item = if name == "form.created" {
                &data["form"]
            } else {
                data
            };
            if let Some(request) = decision::Pending::parse(kind, &id, item) {
                let identity = request.identity.clone();
                self.replace_decisions(|current| current.identity == identity, vec![request]);
                self.dock_live_decision();
            }
            return;
        }
        if name == "session.task.updated" && wire::field(data, "parentID") == Some(id.as_str()) {
            let change = &data["change"];
            let change_type = wire::field(change, "type").unwrap_or_default();
            if change_type == "question_asked" && change["question"].is_object() {
                let task = json!({
                    "sessionID": data["sessionID"],
                    "parentID": id,
                    "question": change["question"],
                });
                if let Some(request) =
                    decision::Pending::parse(decision::Kind::ChildQuestion, &id, &task)
                {
                    let identity = request.identity.clone();
                    self.replace_decisions(|current| current.identity == identity, vec![request]);
                    self.dock_live_decision();
                }
                return;
            }
            if matches!(
                change_type,
                "question_answered"
                    | "question_deferred"
                    | "completed"
                    | "failed"
                    | "cancelled"
                    | "stopped"
            ) {
                let child = wire::field(data, "sessionID");
                let question = wire::field(change, "questionID")
                    .or_else(|| wire::field(&change["answer"], "questionID"));
                let settled = self
                    .decisions
                    .iter()
                    .filter(|current| {
                        current.location.is_none()
                            && current.identity.kind == decision::Kind::ChildQuestion
                            && current.identity.child() == child
                            && question.is_none_or(|wanted| current.identity.id() == wanted)
                    })
                    .map(|current| current.identity.clone())
                    .collect::<Vec<_>>();
                for identity in settled {
                    self.decisions
                        .retain(|current| current.identity != identity);
                    self.decision_settled(&identity);
                }
                self.dock_live_decision();
            }
            return;
        }
        let settles = [
            ".replied",
            ".rejected",
            ".cancelled",
            ".timed_out",
            ".deferred",
            ".decided",
            ".withdrawn",
            ".consumed",
        ]
        .iter()
        .any(|suffix| name.ends_with(suffix));
        let Some(request) = ["requestID", "itemID", "id"]
            .into_iter()
            .find_map(|key| wire::field(data, key))
            .filter(|_| settles)
        else {
            return;
        };
        let settled = self
            .decisions
            .iter()
            .filter(|current| {
                current.location.is_none()
                    && current.identity.kind == kind
                    && current.identity.owner_session() == wire::field(data, "sessionID")
                    && current.identity.id() == request
            })
            .map(|current| current.identity.clone())
            .collect::<Vec<_>>();
        for identity in settled {
            self.decisions
                .retain(|current| current.identity != identity);
            self.decision_settled(&identity);
        }
        self.dock_live_decision();
    }

    fn replace_decisions(
        &mut self,
        from_source: impl Fn(&decision::Pending) -> bool,
        decisions: Vec<decision::Pending>,
    ) {
        let selected = match self.modal {
            Modal::Decisions(index) => self
                .live_decisions()
                .nth(index)
                .map(|request| request.identity.clone()),
            _ => None,
        };
        self.decisions.retain(|request| !from_source(request));
        for request in &decisions {
            if !self.decision_order.contains_key(&request.identity) {
                self.decision_arrivals += 1;
                self.decision_order
                    .insert(request.identity.clone(), self.decision_arrivals);
            }
        }
        self.decisions.extend(decisions);
        self.decisions
            .sort_by_key(|request| (request.location.is_some(), request.identity.kind));
        let current = &self.decisions;
        self.decision_order
            .retain(|identity, _| current.iter().any(|request| request.identity == *identity));
        if let Some(selected) = selected {
            let index = self
                .live_decisions()
                .position(|request| request.identity == selected);
            let count = self.live_decisions().count();
            if let Modal::Decisions(current) = &mut self.modal {
                *current = index.unwrap_or_else(|| (*current).min(count.saturating_sub(1)));
            }
        }
        self.review_drafts
            .retain(|_, draft| self.decisions.iter().any(|request| draft.matches(request)));
        if let Some(draft) = self
            .decision_draft
            .as_ref()
            .filter(|draft| from_source(&draft.request))
            && !self
                .decisions
                .iter()
                .any(|request| request.identity == draft.request.identity)
        {
            let identity = draft.request.identity.clone();
            self.decision_settled(&identity);
        }
        if let Some(draft) = &mut self.decision_draft
            && let Some(current) = self
                .decisions
                .iter()
                .find(|p| p.identity == draft.request.identity)
        {
            if !draft.matches(current) {
                *draft = DecisionDraft::new(current.clone());
            }
            let action = draft
                .selected
                .and_then(|index| draft.request.actions.get(index));
            draft.selected = current
                .actions
                .iter()
                .position(|candidate| Some(candidate) == action);
            draft.request = current.clone();
        }
    }

    pub(crate) fn bind_connection(&mut self, location: Location, epoch: &str) {
        if self.epoch != epoch {
            crate::meeting::reset(self);
            self.voice.reset();
            self.retire_location_forms();
            self.views.clear();
            self.inline_projects = None;
            crate::browse::settle_owner(self, None);
            self.rail_swarm = None;
        }
        if self.location != location || self.epoch != epoch {
            self.review_drafts.clear();
            self.decisions.clear();
            self.decision_order.clear();
            self.collapsed_decision = None;
            if let Some(draft) = self.decision_draft.as_ref() {
                let identity = draft.request.identity.clone();
                self.decision_settled(&identity);
            }
        }
        self.bind_location(location);
        self.epoch = epoch.to_owned();
    }

    fn reconcile_receipt(&mut self, authoritative: bool) {
        self.sent_receipts.retain(|item| {
            self.transcript.find(&item.id).is_none() && self.transcript.pending(&item.id).is_none()
        });
        if self.upload.is_some() {
            if (authoritative || self.fresh)
                && self.receipt.as_ref().is_some_and(|receipt| {
                    self.transcript.pending(&receipt.id).is_some()
                        || self.transcript.find(&receipt.id).is_some()
                })
            {
                if let Some(job) = self.upload.as_mut().and_then(|upload| upload.job.take()) {
                    job.abort();
                }
                if let Some(receipt) = self.receipt.as_mut() {
                    if receipt.state == SendState::Uploading {
                        self.busy = None;
                    }
                    receipt.state = SendState::Uncertain;
                }
                self.receipt_refreshed = false;
                self.send_error =
                    Some("A prompt with this ID already exists; not resending".into());
            }
            return;
        }
        if let Some(receipt) = &mut self.receipt {
            if self.transcript.find(&receipt.id).is_some_and(|message| {
                message["time"]["consumed"].is_number() && receipt.matches_user_message(message)
            }) {
                self.receipt = None;
                self.send_error = None;
                self.send_retry_at = None;
                self.send_retries = 0;
                self.promote_outbox();
                return;
            } else if authoritative
                && matches!(receipt.state, SendState::Uncertain | SendState::NeedWake)
                && let Some(id) = self.id.as_deref()
                && let Some(pending) = self.transcript.pending(&receipt.id)
                && (receipt.admitted.is_none()
                    || receipt.admitted.as_ref().is_some_and(|admitted| {
                        admitted["data"].is_null()
                            && admitted["admittedSeq"] == pending["admittedSeq"]
                            && admitted["timeCreated"] == pending["timeCreated"]
                    }))
                && receipt.accept_pending(id, pending)
            {
                receipt.epoch = self.epoch.clone();
                self.send_error = None;
                self.send_retry_at = None;
                self.send_retries = 0;
            } else if authoritative
                && matches!(receipt.state, SendState::NeedWake | SendState::Uncertain)
                && self.transcript.pending(&receipt.id).is_none()
                && let Some(message) = self.transcript.find(&receipt.id)
                && message["time"]["consumed"].is_null()
                && receipt.accept_promoted(message)
            {
                receipt.epoch = self.epoch.clone();
                self.send_error = None;
                self.send_retry_at = None;
                self.send_retries = 0;
                self.promote_outbox();
                return;
            } else if receipt.state == SendState::NeedWake && receipt.epoch != self.epoch {
                receipt.state = SendState::Uncertain;
            }
            if authoritative
                && let Some(receipt) = &self.receipt
                && receipt.state == SendState::Uncertain
            {
                self.receipt_refreshed = if let Some(admitted) = &receipt.admitted {
                    self.transcript.pending(&receipt.id).is_some_and(|pending| {
                        pending["sessionID"].as_str() == self.id.as_deref()
                            && pending["type"] == "user"
                            && pending["delivery"] == admitted["delivery"]
                            && pending["data"] == admitted["data"]
                    }) || self.transcript.find(&receipt.id).is_some_and(|message| {
                        message["time"]["consumed"].is_null()
                            && receipt.matches_user_message(message)
                    })
                } else {
                    self.transcript.pending(&receipt.id).is_none()
                        && self.transcript.find(&receipt.id).is_none()
                };
            }
        }
        self.promote_outbox();
    }

    pub(crate) fn has_send_recovery(&self) -> bool {
        !self.outbox.is_empty()
            || self
                .receipt
                .as_ref()
                .is_some_and(|receipt| match receipt.state {
                    SendState::Uploading => self.upload.is_some(),
                    SendState::Queued | SendState::AwaitingUploadReconnect(_) => true,
                    SendState::Rejected | SendState::Uncertain => self.busy.is_none(),
                    _ => false,
                })
    }

    pub(crate) fn can_retry_send(&self) -> bool {
        self.can_write() && self.retry_allowed()
    }

    fn retry_allowed(&self) -> bool {
        if self.model_switch_problem().is_some() {
            return false;
        }
        self.receipt
            .as_ref()
            .is_some_and(|receipt| match receipt.state {
                SendState::Rejected => self.upload.as_ref().is_none_or(|upload| {
                    self.id.as_ref() == Some(&upload.session) && self.location == upload.location
                }),
                SendState::Uncertain
                    if self.upload.is_none()
                        && self.receipt_refreshed
                        && receipt.prompt.skill.is_none() =>
                {
                    if let Some(admitted) = &receipt.admitted {
                        self.transcript.pending(&receipt.id).is_some_and(|pending| {
                            pending["sessionID"].as_str() == self.id.as_deref()
                                && pending["type"] == "user"
                                && pending["delivery"] == admitted["delivery"]
                                && pending["data"] == admitted["data"]
                        }) || self.transcript.find(&receipt.id).is_some_and(|message| {
                            message["time"]["consumed"].is_null()
                                && receipt.matches_user_message(message)
                        })
                    } else {
                        self.transcript.pending(&receipt.id).is_none()
                            && self.transcript.find(&receipt.id).is_none()
                    }
                }
                _ => false,
            })
    }

    fn retry_receipt(&mut self) -> Option<Submission> {
        self.reconcile_receipt(false);
        if !self.retry_allowed() {
            return None;
        }
        let mut receipt = self.receipt.take()?;
        receipt.epoch = self.epoch.clone();
        self.send_error = None;
        if receipt.admitted.is_some() {
            receipt.state = SendState::NeedWake;
            self.receipt = Some(receipt);
            None
        } else {
            if receipt.prompt.stage_files {
                receipt.prompt.uploaded = receipt.prompt.editor.references();
            }
            receipt.state = SendState::Admitting;
            Some(receipt)
        }
    }

    fn settle_prompt(&mut self, waking: bool, result: Result<Value, Settlement>) -> bool {
        let (Some(session), Some(receipt)) = (&self.id, &mut self.receipt) else {
            return false;
        };
        match result {
            Ok(result) if receipt.accept(session, result.clone()) => {
                self.send_error = None;
                self.send_retry_at = None;
                self.send_retries = 0;
                if waking {
                    receipt.state = SendState::Sent;
                    self.reconcile_receipt(false);
                } else if receipt.prompt.skill.is_some() {
                    self.receipt = None;
                    self.promote_outbox();
                    self.status("Skill loaded", false);
                }
                return true;
            }
            Err(Settlement::Rejected(reason)) => {
                receipt.state = SendState::Rejected;
                self.send_error = Some(reason);
                self.schedule_send_retry(Instant::now());
                return false;
            }
            Err(Settlement::Unsent) => {
                receipt.state = if receipt.admitted.is_some() {
                    SendState::NeedWake
                } else {
                    SendState::Queued
                };
                self.send_error = None;
                self.schedule_send_retry(Instant::now());
                return false;
            }
            Ok(_) | Err(Settlement::Unknown) => {
                receipt.state = SendState::Uncertain;
                self.send_error = None;
                self.schedule_send_retry(Instant::now());
            }
        }
        self.receipt_refreshed = false;
        self.fresh = false;
        true
    }
}

fn retry_initial_open(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::TimedOut
            | io::ErrorKind::WouldBlock
            | io::ErrorKind::UnexpectedEof
    )
}

fn reconnect_backoff_with(attempt: u32, entropy: u64) -> Duration {
    let shift = attempt.min(4);
    let millis = RECONNECT
        .as_millis()
        .saturating_mul(1u128 << shift)
        .min(MAX_RECONNECT_BACKOFF.as_millis());
    let base = Duration::from_millis(millis as u64);
    let quarter = base.as_nanos() / 4;
    let extra = (quarter.saturating_mul((entropy % 10_001) as u128)) / 10_000;
    base.saturating_add(Duration::from_nanos(
        u64::try_from(extra).unwrap_or(u64::MAX),
    ))
}

fn reconnect_backoff(attempt: u32) -> Duration {
    use std::hash::{BuildHasher as _, Hasher as _};
    let entropy = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish();
    reconnect_backoff_with(attempt, entropy)
}

pub(crate) async fn run(
    target: &mut Target,
    location: Location,
    selection: Selection,
) -> io::Result<()> {
    let mut terminal = Terminal::open()?;
    let mut app = App::new(location, selection);
    app.apply_settings(crate::settings::Settings::load());
    app.updates = crate::updates::Updates::start();
    app.frontend_package_cache = target.frontend_package_cache();
    app.remote_runtime = target.is_remote();
    app.reconnect_overlay_at = Some(Instant::now() + Duration::from_secs(5));
    app.actions.models = Some(crate::cycle::load());
    let mut connected_once = false;
    let mut reconnect_attempt = 0u32;
    loop {
        let Some(client) = while_waiting(&mut terminal, &mut app, target.connect()).await? else {
            return Ok(());
        };
        let client = match client {
            Ok(client) => {
                app.services.info.password = client.password().unwrap_or_default().into();
                client
            }
            Err(error) => {
                if terminal_refusal(&error)
                    || !connected_once && !target.retry_initial_connect(&error)
                {
                    return Err(error);
                }
                app.disconnected(&error.to_string());
                let delay = reconnect_backoff(reconnect_attempt);
                reconnect_attempt = reconnect_attempt.saturating_add(1).min(4);
                if while_waiting(&mut terminal, &mut app, sleep(delay))
                    .await?
                    .is_none()
                {
                    return Ok(());
                }
                continue;
            }
        };
        let requested = app.location.clone();
        let exact = app.id.clone();
        let latest = app.selection == Selection::Latest;
        let mut opened = while_waiting(
            &mut terminal,
            &mut app,
            open(&client, requested.clone(), exact.clone(), latest),
        )
        .await;
        let mut refused = None;
        if connected_once
            && exact.is_some()
            && let Ok(Some(Err(error))) = &opened
            && error.kind() == io::ErrorKind::NotFound
        {
            refused = Some(error.to_string());
            app.landing();
            opened = while_waiting(
                &mut terminal,
                &mut app,
                open(&client, requested, None, false),
            )
            .await;
        }
        let (location, id, preview, feed) = match opened {
            Ok(Some(Ok(result))) => result,
            Ok(Some(Err(error))) => {
                if terminal_refusal(&error) || !connected_once && !retry_initial_open(&error) {
                    client.shutdown().await.map_err(io::Error::other)?;
                    return Err(error);
                }
                client
                    .close("session open failed")
                    .await
                    .map_err(io::Error::other)?;
                app.disconnected(&error.to_string());
                let delay = reconnect_backoff(reconnect_attempt);
                reconnect_attempt = reconnect_attempt.saturating_add(1).min(4);
                if while_waiting(&mut terminal, &mut app, sleep(delay))
                    .await?
                    .is_none()
                {
                    return Ok(());
                }
                continue;
            }
            Ok(None) => {
                return client.shutdown().await.map_err(io::Error::other);
            }
            Err(error) => {
                client.shutdown().await.map_err(io::Error::other)?;
                return Err(error);
            }
        };
        let ready_at = Instant::now();
        app.bind_connection(location, client.source_epoch());
        if app.selection == Selection::Latest {
            if let Some(id) = id {
                app.switch(id)
            } else {
                app.selection = Selection::Home;
            }
        }
        if app.id.is_some() && !app.transcript.info.is_object() {
            app.session_preview = preview;
        }
        crate::skills::reset(&mut app);
        if crate::model::pending_provider(&app.modal).is_some()
            || matches!(&app.modal, Modal::Service(dialog)
                if matches!(dialog.as_ref(), crate::services::Dialog::Connect(connect) if connect.model_origin.is_some()))
        {
            app.modal = Modal::None;
        }
        app.model_dialog_source = None;
        app.model_dialog_return = None;
        crate::services::dots_disconnected(&mut app);
        app.online = true;
        connected_once = true;
        app.reconnect_overlay_at = None;
        app.fresh = app.id.is_none();
        app.status(
            if app.fresh {
                "Connected"
            } else {
                "Synchronizing Session"
            },
            false,
        );
        if let Some(refused) = refused {
            app.status(refused, true);
        }
        let flow = connected(&mut terminal, &mut app, &client, feed).await;
        if matches!(&flow, Ok(Flow::Lost(_))) {
            app.voice.disconnect();
        } else {
            app.voice.stop();
        }
        match &flow {
            Ok(Flow::Lost(reason)) => client.close(&format!("link lost: {reason}")).await,
            _ => client.shutdown().await,
        }
        .map_err(io::Error::other)?;
        match flow? {
            Flow::Quit => return Ok(()),
            Flow::Refused(reason) => {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, reason));
            }
            Flow::Lost(_) => {
                app.disconnected("Connection lost · retaining this view and draft");
                if ready_at.elapsed() >= Duration::from_secs(30) {
                    reconnect_attempt = 0;
                }
                let delay = reconnect_backoff(reconnect_attempt);
                reconnect_attempt = reconnect_attempt.saturating_add(1).min(4);
                if while_waiting(&mut terminal, &mut app, sleep(delay))
                    .await?
                    .is_none()
                {
                    return Ok(());
                }
            }
        }
    }
}

fn terminal_refusal(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::InvalidData | io::ErrorKind::NotFound
    )
}

async fn while_waiting<F: Future>(
    terminal: &mut Terminal,
    app: &mut App,
    future: F,
) -> io::Result<Option<F::Output>> {
    let future = future.fuse();
    let mut future = std::pin::pin!(future);
    terminal.request_paint(Instant::now());
    loop {
        select! {
            output = future.as_mut() => return Ok(Some(output)),
            event = app.voice.next().fuse() => {
                app.voice.update(event);
                terminal.request_paint(Instant::now());
            }
            event = terminal.event(None).fuse() => {
                let event=event?;
                app.expire_upload_reconnect(Instant::now());
                if app.settings.attention()["enabled"] == false || app.settings.attention()["sound"] == false {app.attention_player.apply(crate::attention::Effect::Stop);}
                let dimensions=terminal.size()?;
                app.presentation_time.get_or_insert_with(epoch_millis);
                for key in event.keys {
                    if app.reconnect_overlay_age(Instant::now()).is_some() {
                        if key == Key::Ctrl('d') {
                            return Ok(None);
                        }
                        if matches!(key, Key::Ctrl('c') | Key::CtrlCPress) {
                            if matches!(app.confirm_ctrl_c(Instant::now(), key == Key::CtrlCPress), Action::Quit) {
                                return Ok(None);
                            }
                        } else {
                            app.quit_confirmation = None;
                        }
                        continue;
                    }
                    match app.edit(key,dimensions) {
                        Action::Quit=>return Ok(None),
                        Action::Copy(text)=>copy_selection(terminal,app,&text),
                        Action::Clipboard=>{
                            app.clipboard_pending=false;
                            app.clipboard_notice=None;
                        }
                        _=>{}
                    }
                }
                present(terminal,app,dimensions,false)?;
            }
        }
    }
}

fn copy_selection(terminal: &mut Terminal, app: &mut App, text: &str) {
    let result = terminal.copy(text);
    if result.is_ok()
        && let Modal::Mcp(state) = &mut app.modal
    {
        state.copied = true;
    }
    app.actions.toast = Some(crate::actions::clipboard_feedback(result, None, None));
}

fn refresh_switcher(
    state: &mut LiveState,
    jobs: &mut JoinSet<Reply>,
    client: &Client,
    app: &mut App,
    reload: bool,
) {
    if reload && !state.listing {
        state.listing = true;
        let location_gen = state.location_gen;
        let client = client.clone();
        let location = app.location.clone();
        jobs.spawn(
            async move { Reply::List(location_gen, sessions(&client, &location, None).await) },
        );
    }
    for op in crate::switcher::follow(app) {
        if op == crate::switcher::Op::Activity {
            if state.activity_reading {
                state.activity_dirty = true;
                continue;
            }
            state.activity_reading = true;
            crate::switcher::begin_activity(app);
        }
        let location_gen = state.location_gen;
        let client = client.clone();
        let location = app.location.clone();
        let known = crate::switcher::known_roots(app);
        jobs.spawn(async move {
            Reply::Switcher(
                location_gen,
                crate::switcher::perform(&client, &location, op, known).await,
            )
        });
    }
}

fn fetch_pictures(app: &mut App, jobs: &mut JoinSet<Reply>, client: &Client) {
    app.pictures.scope(app.id.as_deref());
    let Some(session) = app.id.clone() else {
        return;
    };
    for digest in app.pictures.take_wanted() {
        let client = client.clone();
        let session = session.clone();
        jobs.spawn(async move {
            let result = crate::attachment::read(&client, &session, &digest).await;
            Reply::Picture(session, digest, result)
        });
    }
}

#[derive(Default)]
struct RenderTelemetry {
    next: Option<Instant>,
    pending: bool,
}

impl RenderTelemetry {
    fn ready(&self, enabled: bool, now: Instant) -> bool {
        enabled && !self.pending && self.next.is_none_or(|next| now >= next)
    }

    fn send(
        &mut self,
        jobs: &mut JoinSet<Reply>,
        client: &Client,
        duration: Duration,
        now: Instant,
    ) {
        self.pending = true;
        self.next = Some(now + Duration::from_secs(60));
        let client = client.clone();
        let at = crate::services::iso(epoch_millis());
        let duration_ms = duration.as_millis().min(600_000) as u64;
        jobs.spawn(async move {
            let _ = crate::services::call(&client, "telemetry.append", Scope::Machine,
                json!({"payload":{"samples":[{"kind":"client", "at":at, "surface":"tui", "metric":"terminal.render", "durationMs":duration_ms}]}}),
                Duration::from_secs(5)).await;
            Reply::RenderTelemetry
        });
    }
}

fn next_visual(app: &App, size: (usize, usize), now: Instant) -> Option<Instant> {
    let time = app.presentation_time();
    let mut next = [
        app.actions.toast.as_ref().map(|toast| toast.until),
        app.quit_confirmation.map(|(until, _)| until),
        app.leader.map(|at| at + Duration::from_secs(2)),
        app.leader.map(|at| at + app.settings.leader_timeout()),
        app.reconnect_overlay_at.filter(|_| !app.online),
        app.receipt
            .as_ref()
            .and_then(|receipt| match receipt.state {
                SendState::AwaitingUploadReconnect(until) => Some(until),
                _ => None,
            }),
    ]
    .into_iter()
    .flatten()
    .filter(|at| *at > now)
    .min();
    let mut schedule = |ms| {
        let at = now + Duration::from_millis(ms);
        next = Some(next.map_or(at, |other| at.min(other)));
    };
    let step = crate::ink::STEP_MS;
    if let Some(age) = app.reconnect_overlay_age(now) {
        if app.settings.animations() {
            schedule(step - age.as_millis() as u64 % step);
        }
        return next;
    }
    if matches!(app.modal, Modal::Image(_) | Modal::Scrap) {
        return next;
    }
    if matches!(app.modal, Modal::None)
        && crate::intro::moving(app, size)
        && let Some(start) = app.home_intro.started
    {
        schedule(step - time.saturating_sub(start) % step);
    }
    if let Modal::Projects(projects) = &app.modal {
        schedule(5000 - time.saturating_sub(projects.clock) % 5000);
    }
    if let Modal::Workspaces(state) = &app.modal {
        let selected = state.entries.get(state.selected).filter(|_| size.0 >= 120);
        for entry in state.entries.iter().take(size.1).chain(selected) {
            let age = time.saturating_sub(entry.active);
            let unit = match age {
                ..3_600_000 => 60_000,
                3_600_000..86_400_000 => 3_600_000,
                _ => 86_400_000,
            };
            schedule(unit - age % unit);
        }
    }
    if app.settings.animations() && !app.transcript.still {
        if app
            .rail
            .transition
            .is_some_and(|(_, start)| time.saturating_sub(start) < 150)
        {
            schedule(35);
        }
        let moving = match &app.modal {
            Modal::Sessions(_) => crate::switcher::moving(app),
            Modal::DotThreads(_) => app
                .switcher
                .dot_threads
                .iter()
                .any(|thread| thread.status.as_deref() == Some("active")),
            Modal::Workspaces(state) => state.loading,
            Modal::Projects(state) => state.items.iter().flatten().any(|project| {
                project
                    .roster()
                    .any(|(_, member)| member.state == crate::projects::State::Running)
            }),
            Modal::Swarm(_) => app
                .rail_swarm
                .as_ref()
                .and_then(|swarm| swarm.data["nodes"].as_array())
                .is_some_and(|nodes| {
                    nodes.iter().any(|node| {
                        matches!(wire::field(node, "state"), Some("starting" | "running"))
                    })
                }),
            _ => false,
        };
        if moving
            || app.transcript.running
            || app.has_unsent_submissions()
            || !app.decisions.is_empty()
            || app
                .dot_thread
                .as_ref()
                .is_some_and(crate::dot_thread::State::moving)
            || matches!(app.actions.fork, Some(crate::fork::Picker::Forking))
            || app
                .composer
                .page
                .as_ref()
                .is_some_and(|page| page.tasks.iter().any(|task| task["state"] == "running"))
        {
            schedule(step - time % step);
        }
    }
    if app.transcript.running
        || app.shells.iter().any(|shell| shell.status() == "running")
        || matches!(app.modal, Modal::ShellOutput { .. } | Modal::Shells(_))
        || crate::composer::visible(app).is_some()
        || crate::rail::subagent_clock_visible(app, size.0)
    {
        schedule(1000 - time % 1000);
    }
    if app.id.is_none()
        || matches!(
            app.modal,
            Modal::Usage(_) | Modal::Sessions(_) | Modal::Projects(_)
        )
    {
        schedule(60_000 - time % 60_000);
    }
    next
}

fn present(
    terminal: &mut Terminal,
    app: &mut App,
    size: (usize, usize),
    measure: bool,
) -> io::Result<Option<Duration>> {
    let now = Instant::now();
    app.presentation_time.get_or_insert_with(epoch_millis);
    if app.id.is_some() {
        app.sheets.adapt(size.0);
    }
    let geometry = terminal.geometry();
    app.pictures.cell_px = (geometry.cell_width, geometry.cell_height);
    terminal.mouse(app.settings.mouse())?;
    terminal.title(crate::system::terminal_title(app).as_deref())?;
    let started = measure.then(Instant::now);
    if app.id.is_none() {
        app.home_intro.begin(app.presentation_time());
    }
    terminal.draw(view::frame(app, size))?;
    if let Some(at) = next_visual(app, size, now) {
        terminal.request_paint(at);
    }
    app.presentation_time = None;
    Ok(started.map(|started| started.elapsed()))
}

async fn resolve_session_location(client: &Client, id: &str) -> io::Result<(Location, Value)> {
    let mut result = wire::read(
        client,
        "session.get",
        Scope::Session(id.into()),
        json!({"params":{"sessionID":id}}),
    )
    .await?;
    let session = result["data"].take();
    if wire::field(&session, "id") != Some(id) {
        return Err(io::Error::other("the backend returned a different Session"));
    }
    let saved = &session["location"];
    let location = Location {
        directory: wire::field(saved, "directory")
            .ok_or_else(|| io::Error::other("Session Location did not resolve"))?
            .to_owned(),
        workspace_id: wire::field(saved, "workspaceID").map(str::to_owned),
    };
    Ok((location, session))
}

async fn resolve_location(client: &Client, location: &Location) -> io::Result<Location> {
    let mut location_query = json!({"directory":location.directory});
    if let Some(workspace) = &location.workspace_id {
        location_query["workspace"] = json!(workspace);
    }
    let result = wire::read(
        client,
        "location.get",
        Scope::Location(location.clone()),
        json!({"query":{"location":location_query}}),
    )
    .await?;
    let data = &result["data"];
    let directory = wire::field(data, "directory")
        .ok_or_else(|| io::Error::other("Location did not resolve"))?
        .to_owned();
    let backend = Location {
        directory,
        workspace_id: wire::field(data, "workspaceID").map(str::to_owned),
    };
    if backend.workspace_id != location.workspace_id {
        return Err(io::Error::other(
            "the backend returned a different workspace",
        ));
    }
    Ok(backend)
}

async fn resolve_switch(
    client: &Client,
    id: &str,
    current: &Location,
) -> io::Result<(Location, Value)> {
    let (target, session) = resolve_session_location(client, id).await?;
    if target == *current {
        return Ok((target, session));
    }
    let resolved = resolve_location(client, &target).await?;
    Ok((resolved, session))
}

async fn open(
    client: &Client,
    location: Location,
    mut id: Option<String>,
    latest: bool,
) -> io::Result<(Location, Option<String>, Option<Value>, EventFeed)> {
    let (location, mut preview) = if let Some(id) = id.as_deref() {
        let (location, session) = resolve_session_location(client, id).await?;
        (location, Some(session))
    } else {
        (location, None)
    };
    let backend = resolve_location(client, &location).await?;
    if latest {
        let selected = sessions(client, &backend, None)
            .await?
            .into_iter()
            .find(|item| item["time"]["archived"].is_null());
        id = selected
            .as_ref()
            .and_then(|item| wire::field(item, "id"))
            .map(str::to_owned);
        preview = selected;
    }
    let mut feed = EventFeed::open(client).await?;
    if let Some(session_id) = id.as_ref() {
        feed.set_sessions(BTreeSet::from([session_id.clone()]));
    }
    Ok((backend, id, preview, feed))
}

pub(crate) async fn sessions(
    client: &Client,
    location: &Location,
    search: Option<&str>,
) -> io::Result<Vec<Value>> {
    let mut query =
        json!({"directory":location.directory,"parentID":null,"background":"exclude","limit":50});
    if let Some(workspace) = &location.workspace_id {
        query["workspace"] = json!(workspace);
    }
    if let Some(search) = search {
        query["search"] = json!(search);
    }
    let result = wire::read(
        client,
        "session.list",
        Scope::Machine,
        json!({"query":query}),
    )
    .await?;
    let items = result["data"]["data"]
        .as_array()
        .ok_or_else(|| io::Error::other("invalid Session list"))?;
    Ok(visible_sessions(items, location))
}

fn visible_sessions(items: &[Value], location: &Location) -> Vec<Value> {
    items
        .iter()
        .filter(|item| matches_location(item, location) && item["origin"] != "dots-unattributed")
        .cloned()
        .collect()
}

fn matches_location(session: &Value, location: &Location) -> bool {
    let ref_value = &session["location"];
    wire::field(ref_value, "directory") == Some(location.directory.as_str())
        && wire::field(ref_value, "workspaceID") == location.workspace_id.as_deref()
}

async fn captured_changes(client: &Client, id: &str) -> io::Result<Vec<Value>> {
    let mut payload = json!({});
    let mut seen = BTreeSet::new();
    let mut groups = Vec::new();
    loop {
        let mut result = wire::read(
            client,
            "session.capturedChanges.list",
            Scope::Session(id.into()),
            json!({"payload":payload}),
        )
        .await?;
        let items = result["data"]
            .as_array_mut()
            .ok_or_else(|| io::Error::other("Invalid captured changes page"))?;
        groups.append(items);
        let Some(next) = wire::field(&result["cursor"], "next") else {
            return Ok(groups);
        };
        if !seen.insert(next.to_owned()) {
            return Err(io::Error::other("Repeated captured changes cursor"));
        }
        payload["cursor"] = json!(next);
    }
}

async fn read_snapshot(
    client: &Client,
    cache: &ycoding_client::transcript::Cache,
    id: &str,
    before: Option<&str>,
    known_head: Option<&str>,
) -> io::Result<(Value, bool)> {
    let mut query = json!({"limit":PAGE});
    if let Some(before) = before {
        query["before"] = json!(before);
    }
    if let Some(known_head) = known_head {
        query["knownHead"] = json!(known_head);
    }
    let read = client
        .has_matching_contract()
        .then(|| cache.read(client.origin().as_str(), id, client.source_epoch(), before));
    let input = wire::encode(json!({"params":{"sessionID":id},"query":query}));
    let input = match &read {
        Some(read) => read
            .request(input)
            .map_err(|error| wire::read_error("session.snapshot", error))?,
        None => input,
    };
    let result =
        wire::read_domain(client, "session.snapshot", Scope::Session(id.into()), input).await?;
    let (result, conditional) = match read {
        Some(read) => read
            .resolve_with_status(result)
            .map_err(|error| wire::read_error("session.snapshot", error))?,
        None => (result, false),
    };
    let data = wire::decode(result)?["data"].take();
    if data["headUnchanged"] == true
        && !known_head.is_some_and(|head| wire::field(&data, "headToken") == Some(head))
    {
        return Err(io::Error::other(
            "The unchanged snapshot did not match the requested head",
        ));
    }
    Ok((data, conditional))
}

async fn recover_snapshot(
    client: &Client,
    cache: &ycoding_client::transcript::Cache,
    id: &str,
    known_head: Option<&str>,
    coverage: Option<ycoding_client::transcript::Coverage>,
) -> io::Result<(Value, Option<usize>)> {
    let (mut snapshot, conditional) = read_snapshot(client, cache, id, None, known_head).await?;
    let recovered_older = match coverage {
        Some(coverage) if conditional => Some(
            coverage
                .refresh(
                    &mut snapshot,
                    async |cursor| {
                        Ok(read_snapshot(client, cache, id, Some(&cursor), None)
                            .await?
                            .0)
                    },
                    || io::Error::other("the older transcript did not match the recovered Session"),
                )
                .await?,
        ),
        _ if conditional => Some(0),
        _ => None,
    };
    Ok((snapshot, recovered_older))
}

async fn session_controls(client: &Client, id: &str) -> io::Result<SessionControls> {
    let (mut pending, running) = futures_util::try_join!(
        wire::read(
            client,
            "session.pending.list",
            Scope::Session(id.into()),
            json!({"params":{"sessionID":id}})
        ),
        wire::read(client, "session.active", Scope::Machine, json!({})),
    )?;
    let pending = pending["data"]
        .as_array_mut()
        .map(std::mem::take)
        .ok_or_else(|| io::Error::other("invalid pending input list"))?;
    let running = running["data"]
        .as_object()
        .ok_or_else(|| io::Error::other("invalid Session activity list"))?
        .contains_key(id);
    Ok(SessionControls { pending, running })
}

pub(crate) fn session_call(operation: &'static str, id: &str, payload: Value) -> Call {
    Call {
        operation,
        scope: Scope::Session(id.into()),
        request: json!({"params":{"sessionID":id},"payload":payload}),
    }
}

impl App {
    pub(crate) fn model_switch_problem(&self) -> Option<&str> {
        let (model, problem) = self.model_failures.get(self.id.as_ref()?)?;
        (self.preferred_models.get(&self.id) == Some(model)).then_some(problem)
    }

    fn commit_model(&mut self, model: &Value) {
        crate::cycle::commit(self, model);
        if self.preferred_models.get(&self.id) == Some(model) {
            self.preferred_models.remove(&self.id);
        }
    }

    fn begin_model_switch(&mut self, session: &str) -> Option<Call> {
        let model = self.preferred_models.get(&self.id)?.clone();
        if self.transcript.info["model"] == model {
            self.commit_model(&model);
            return None;
        }
        let call = session_call("session.switchModel", session, json!({"model":model}));
        self.switching_model = Some(model);
        Some(call)
    }

    fn settle_model_switch(&mut self, result: Result<Value, Settlement>) {
        let (Some(model), Some(session)) = (self.switching_model.take(), self.id.as_ref()) else {
            return;
        };
        let problem = match result {
            Ok(_) => {
                self.model_failures.remove(session);
                self.commit_model(&model);
                return;
            }
            Err(Settlement::Unknown) => "Model switch unconfirmed · prompt retained".into(),
            Err(Settlement::Rejected(reason)) => format!("Model switch refused: {reason}"),
            Err(Settlement::Unsent) => "Model switch not sent · prompt retained".into(),
        };
        self.model_failures
            .insert(session.clone(), (model, problem));
        self.auto_prompt = None;
        self.send_retry_at = None;
        if self.outbox.is_empty()
            && self.draft.text().is_empty()
            && let Some(receipt) = self.receipt.take_if(|r| r.state == SendState::Queued)
        {
            self.draft = receipt.prompt.editor;
        }
    }
}

pub(crate) fn new_id(prefix: &str) -> io::Result<String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_millis();
    let random = random_hex()?;
    let order = if prefix == "ses" {
        !(now << 12)
    } else {
        now << 12
    };
    Ok(format!(
        "{prefix}_{:012x}{}",
        order & 0xffff_ffff_ffff,
        &random[..14]
    ))
}

fn begin_session_creation(
    app: &mut App,
    jobs: &mut JoinSet<Reply>,
    client: &Client,
    session_gen: u64,
    prompt: Option<Prompt>,
) -> io::Result<()> {
    let identity = create_identity(&app.location);
    if app.pending_create_id.is_none() && app.uncertain.contains(&identity) {
        crate::actions::creation_failed(app);
        app.status(
            "Session creation is uncertain; inspect the Session list before starting again",
            true,
        );
        return Ok(());
    }
    let mut location = json!({"directory":app.location.directory});
    if let Some(workspace) = &app.location.workspace_id {
        location["workspaceID"] = json!(workspace);
    }
    let id = match app.pending_create_id.clone() {
        Some(id) => id,
        None => {
            let id = new_id("ses")?;
            if app.has_unsent_submissions() {
                app.pending_create_id = Some(id.clone());
            }
            id
        }
    };
    let mut payload = json!({"id":id,"location":location});
    if let Some(model) = crate::target::model(app) {
        payload["model"] = model;
    }
    if let Some(agent) = crate::target::agent(app).and_then(|agent| wire::field(agent, "id")) {
        payload["agent"] = json!(agent);
    }
    let call = Call {
        operation: "session.create",
        scope: Scope::Location(app.location.clone()),
        request: json!({"payload":payload}),
    };
    app.auto_prompt = prompt.map(|prompt| (app.epoch.clone(), id, prompt));
    let mutation = Mutation::Create(identity);
    app.busy = Some(mutation.clone());
    write(jobs, client, session_gen, mutation, call);
    Ok(())
}

fn write(
    jobs: &mut JoinSet<Reply>,
    client: &Client,
    session_gen: u64,
    mutation: Mutation,
    call: Call,
) {
    let client = client.clone();
    jobs.spawn(async move {
        let form_location = match &call.scope {
            Scope::GlobalForm(location) => Some(location.clone()),
            _ => None,
        };
        let request = client.call(call.operation, call.scope, wire::encode(call.request));
        let response = if mutation == Mutation::SwitchModel {
            Ok(request.await)
        } else {
            timeout(Duration::from_secs(5), request).await
        };
        let result = match response {
            Ok(Ok(value)) => wire::decode(value).map_err(|_| Settlement::Unknown),
            Ok(Err(Error::Server { type_name, payload })) => {
                let value = wire::decode(payload).unwrap_or_default();
                if (matches!(
                    mutation,
                    Mutation::Admitted | Mutation::Woken | Mutation::SwitchModel
                ) && (type_name == "ycoding.v5.ServiceUnavailableError"
                    || value["kind"] == "unavailable"))
                    || (matches!(
                        mutation,
                        Mutation::SwitchModel
                            | Mutation::Control(
                                Identity::Autonomy(..) | Identity::AutonomyDefault(..),
                                _
                            )
                    ) && matches!(
                        type_name.as_str(),
                        "ycoding.v5.UnknownError" | "ycoding.v5.ServiceUnavailableError"
                    ))
                {
                    Err(Settlement::Unknown)
                } else {
                    Err(Settlement::Rejected(
                        wire::field(&value, "message")
                            .unwrap_or("Prompt was refused")
                            .to_owned(),
                    ))
                }
            }
            Ok(Err(
                Error::Unsent
                | Error::RequestRejected(_)
                | Error::UnknownOperation(_)
                | Error::Domain(_)
                | Error::WrongMethod { .. },
            )) => Err(Settlement::Unsent),
            _ => Err(Settlement::Unknown),
        };
        Reply::Write(session_gen, mutation, form_location, result)
    });
}

fn admit_head(
    app: &mut App,
    jobs: &mut JoinSet<Reply>,
    client: &Client,
    session_gen: u64,
    session: String,
) -> io::Result<()> {
    let Some(prompt) = app.receipt.as_ref().map(|receipt| receipt.prompt.clone()) else {
        return Ok(());
    };
    if prompt.skill.is_none()
        && let Some(agent) = app.preferred_agents.get(&app.id)
    {
        if wire::field(&app.transcript.info, "agent") != Some(agent.as_str()) {
            let identity = Identity::Agent(session.clone(), agent.clone());
            let call = session_call("session.switchAgent", &session, json!({"agent":agent}));
            let mutation = Mutation::Control(identity, "Switch agent");
            app.busy = Some(mutation.clone());
            write(jobs, client, session_gen, mutation, call);
            return Ok(());
        }
        app.preferred_agents.remove(&app.id);
    }
    if prompt.skill.is_none()
        && let Some(call) = app.begin_model_switch(&session)
    {
        write(jobs, client, session_gen, Mutation::SwitchModel, call);
        return Ok(());
    }
    if let PromptAction::Editor(text, prompt) = prompt_action(app, prompt) {
        let call = editor_context_call(&session, new_id("msg")?, text);
        let epoch = app.epoch.clone();
        let client = client.clone();
        let target = session.clone();
        let selection = app.editor_selection.clone().unwrap_or_default();
        app.busy = Some(Mutation::EditorContext(selection.clone()));
        jobs.spawn(async move {
            let result = wire::read(&client, call.operation, call.scope, call.request).await;
            Reply::EditorSent(
                session_gen,
                target,
                epoch,
                selection,
                Box::new(prompt),
                result,
            )
        });
        return Ok(());
    }
    let Some(mut submission) = app.receipt.take() else {
        return Ok(());
    };
    submission.state = SendState::Admitting;
    submission.epoch = app.epoch.clone();
    launch_submission(app, jobs, client, session_gen, session, submission, false);
    Ok(())
}

fn admit(
    app: &mut App,
    jobs: &mut JoinSet<Reply>,
    client: &Client,
    session_gen: u64,
    prompt: Prompt,
) -> io::Result<()> {
    let Some(session) = app.id.clone() else {
        return Ok(());
    };
    if app.editor_selection_uncertain() && prompt.command.is_none() && prompt.skill.is_none() {
        app.status(
            "Editor context was not confirmed; change or clear the selection before sending",
            true,
        );
        return Ok(());
    }
    if prompt.skill.is_none()
        && let Some(agent) = app.preferred_agents.get(&app.id)
    {
        if wire::field(&app.transcript.info, "agent") != Some(agent.as_str()) {
            let identity = Identity::Agent(session.clone(), agent.clone());
            if app.uncertain.contains(&identity) {
                app.status("Agent switch is unresolved; refresh before sending", true);
                return Ok(());
            }
            let call = session_call("session.switchAgent", &session, json!({"agent":agent}));
            let mutation = Mutation::Control(identity, "Switch agent");
            app.busy = Some(mutation.clone());
            app.auto_prompt = Some((app.epoch.clone(), session.clone(), prompt));
            write(jobs, client, session_gen, mutation, call);
            return Ok(());
        }
        app.preferred_agents.remove(&app.id);
    }
    if app.model_switch_problem().is_some() {
        return Ok(());
    }
    if prompt.skill.is_none()
        && let Some(call) = app.begin_model_switch(&session)
    {
        app.auto_prompt = Some((app.epoch.clone(), session, prompt));
        write(jobs, client, session_gen, Mutation::SwitchModel, call);
        return Ok(());
    }
    let prompt = match prompt_action(app, prompt) {
        PromptAction::Editor(text, prompt) => {
            let call = editor_context_call(&session, new_id("msg")?, text);
            let epoch = app.epoch.clone();
            let client = client.clone();
            let target = session.clone();
            let selection = app.editor_selection.clone().unwrap_or_default();
            app.busy = Some(Mutation::EditorContext(selection.clone()));
            jobs.spawn(async move {
                let result = wire::read(&client, call.operation, call.scope, call.request).await;
                Reply::EditorSent(
                    session_gen,
                    target,
                    epoch,
                    selection,
                    Box::new(prompt),
                    result,
                )
            });
            return Ok(());
        }
        PromptAction::Normal(prompt) => prompt,
    };
    let submission = Submission {
        id: new_id("msg")?,
        prompt,
        state: SendState::Admitting,
        epoch: app.epoch.clone(),
        admitted: None,
    };
    launch_submission(app, jobs, client, session_gen, session, submission, true);
    Ok(())
}

fn launch_submission(
    app: &mut App,
    jobs: &mut JoinSet<Reply>,
    client: &Client,
    session_gen: u64,
    session: String,
    submission: Submission,
    release_draft: bool,
) {
    let stage = submission.prompt.stage_files || submission.prompt.stage_text;
    app.begin_submission(submission, release_draft);
    let receipt = app
        .receipt
        .as_ref()
        .expect("receipt installed before dispatch");
    if stage {
        spawn_upload(app, jobs, client);
        return;
    }
    write(
        jobs,
        client,
        session_gen,
        Mutation::Admitted,
        receipt.admission(&session),
    );
}

fn spawn_upload(app: &mut App, jobs: &mut JoinSet<Reply>, client: &Client) {
    let (Some(upload), Some(receipt)) = (&mut app.upload, &app.receipt) else {
        return;
    };
    let attempt = app.upload_attempt;
    let session = upload.session.clone();
    let mut files = if receipt.prompt.stage_files {
        receipt.prompt.files.to_vec()
    } else {
        Vec::new()
    };
    if receipt.prompt.stage_text {
        files.push(crate::clipboard::File {
            name: "prompt.txt".into(),
            mime: "text/plain",
            bytes: receipt.prompt.text.as_bytes().to_vec(),
        });
    }
    let client = client.clone();
    upload.job = Some(jobs.spawn(async move {
        let result = crate::clipboard::upload(&client, &session, &files).await;
        Reply::Uploaded(attempt, result)
    }));
}

fn editor_context_call(session: &str, id: String, text: String) -> Call {
    Call {
        operation: "session.synthetic",
        scope: Scope::Session(session.to_owned()),
        request: json!({"params":{"sessionID":session},"payload":{"id":id,"text":text,"resume":false}}),
    }
}

enum PromptAction {
    Editor(String, Prompt),
    Normal(Prompt),
}

fn prompt_action(app: &App, prompt: Prompt) -> PromptAction {
    if !prompt.editor_done
        && prompt.skill.is_none()
        && prompt.command.is_none()
        && !app.editor_sent
        && let Some(text) = app
            .offered_editor_selection()
            .and_then(ycoding_client::editor::context)
    {
        return PromptAction::Editor(text, prompt);
    }
    PromptAction::Normal(prompt)
}

fn editor_settled(
    app: &mut App,
    id: &str,
    epoch: &str,
    selection: &Value,
    mut prompt: Prompt,
    result: io::Result<Value>,
) -> Option<Prompt> {
    if app.id.as_deref() != Some(id) || app.epoch != epoch {
        return None;
    }
    app.busy = None;
    match result {
        Ok(_) => {
            if app
                .editor_selection
                .as_ref()
                .is_some_and(|latest| same_editor_selection(latest, selection))
            {
                app.editor_sent = true;
            }
            prompt.editor_done = true;
            Some(prompt)
        }
        Err(error) => {
            app.editor_uncertain = Some(EditorSelectionIdentity::new(app, selection));
            app.status(
                format!("Editor context was not confirmed: {error} · draft retained"),
                true,
            );
            None
        }
    }
}

enum Flow {
    Quit,
    Lost(&'static str),
    Refused(String),
}

enum Transition {
    Switch(String),
    Created(String),
    Home(String),
    Landing,
    Resume { before_location: Option<Location> },
}

#[derive(Default)]
struct SyncRetry {
    at: Option<Instant>,
    attempts: u32,
}

impl SyncRetry {
    const MAX_ATTEMPTS: u32 = 5;

    fn failed(&mut self, now: Instant, kind: io::ErrorKind) {
        if !matches!(kind, io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) {
            self.attempts = Self::MAX_ATTEMPTS + 1;
            self.at = None;
            return;
        }
        self.attempts = self.attempts.saturating_add(1);
        self.at = (self.attempts <= Self::MAX_ATTEMPTS)
            .then(|| now + Duration::from_secs(1 << (self.attempts - 1).min(3)));
    }

    fn reset(&mut self) {
        *self = Self::default();
    }

    fn ready(&mut self, now: Instant, syncing: bool, fresh: bool, has_session: bool) -> bool {
        if !syncing && !fresh && has_session && self.at.is_some_and(|at| now >= at) {
            self.at = None;
            return true;
        }
        false
    }

    fn allows_sync(&self) -> bool {
        self.at.is_none() && self.attempts <= Self::MAX_ATTEMPTS
    }
}

#[derive(Default)]
struct AccountingRead {
    dirty: bool,
    active: bool,
}

impl AccountingRead {
    fn published(&mut self, current: Option<&str>, notice: Option<&str>) {
        self.dirty |= current.is_some() && (notice.is_none() || notice == current);
    }

    fn start(&mut self) -> bool {
        if self.active || !self.dirty {
            return false;
        }
        self.dirty = false;
        self.active = true;
        true
    }
}

struct LiveState {
    session_gen: u64,
    location_gen: u64,
    bound_location: Location,
    frontend_specs: VecDeque<String>,
    needs_sync: bool,
    sync_serial: u64,
    sync: Option<SessionSync>,
    sync_retry: SyncRetry,
    decision_reads: [(decision::Kind, DecisionRead); decision::Kind::ALL.len()],
    buffered: Backlog,
    listing: bool,
    activity_reading: bool,
    activity_dirty: bool,
    loading_shell: Option<u64>,
    next_output: Instant,
    reading_changes: bool,
    changes_dirty: bool,
    needs_forms: bool,
    reading_forms: bool,
    needs_chrome: bool,
    reading_chrome: bool,
    accounting: AccountingRead,
    needs_mcp: bool,
    reading_mcp: bool,
    swarm_read: u64,
    project_reads: u64,
    project_read_active: bool,
    project_read_due: bool,
    project_snapshot: Option<crate::projects::Snapshot>,
}

fn location_value(location: &Location) -> Value {
    let mut value = json!({"directory": location.directory});
    if let Some(workspace) = &location.workspace_id {
        value["workspaceID"] = json!(workspace);
    }
    value
}

fn session_location(session: &Value) -> Option<Location> {
    let saved = &session["location"];
    Some(Location {
        directory: wire::field(saved, "directory")?.to_owned(),
        workspace_id: wire::field(saved, "workspaceID").map(str::to_owned),
    })
}

fn local_switch_target(app: &App, id: &str, bound_location: &Location) -> Option<Option<Value>> {
    if app.location == *bound_location
        && let Some(page) = app.composer.page.as_ref()
        && let Some(task) = page
            .tasks
            .iter()
            .find(|task| wire::field(task, "sessionID") == Some(id))
    {
        let mut preview = json!({
            "id": id,
            "parentID": wire::field(task, "parentID").unwrap_or(&page.parent),
            "location": location_value(bound_location),
        });
        if let Some(agent) = wire::field(task, "agent") {
            preview["agent"] = json!(agent);
        }
        if task["model"].is_object() {
            preview["model"] = task["model"].clone();
        }
        if let Some(description) = wire::field(task, "description") {
            preview["title"] = json!(description);
        }
        return Some(Some(preview));
    }
    if let Some(item) = app
        .list
        .iter()
        .find(|item| wire::field(item, "id") == Some(id) && matches_location(item, bound_location))
    {
        return Some(Some(item.clone()));
    }
    if let Some(item) = app
        .saved_previews
        .get(id)
        .filter(|item| matches_location(item, bound_location))
    {
        return Some(Some(item.clone()));
    }
    if wire::field(app.session_info(), "parentID") == Some(id)
        && matches_location(app.session_info(), bound_location)
    {
        return Some(None);
    }
    None
}

fn apply_project_snapshot(app: &mut App, snapshot: &crate::projects::Snapshot) {
    app.apply_inline_projects(snapshot);
    let current = app.id.as_deref().and_then(|owner| {
        snapshot
            .projects
            .iter()
            .find(|project| {
                project.master.session == owner
                    || project.members.iter().any(|member| member.session == owner)
            })
            .map(|project| (owner, project))
    });
    match current {
        None => app.rail_swarm = None,
        Some((owner, project)) => {
            if let Some(swarm) = &mut app.rail_swarm
                && swarm.group == project.id
                && swarm.master == project.master.session
                && swarm.owner == owner
            {
                swarm.dirty = true;
            } else {
                app.rail_swarm = Some(crate::board::RailSwarm::new(
                    project.id.clone(),
                    project.master.session.clone(),
                    owner.to_owned(),
                ));
            }
        }
    }
    app.attention.masters = Some(
        snapshot
            .projects
            .iter()
            .map(|project| project.master.session.clone())
            .collect(),
    );
    for attention in app.attention.states.values_mut() {
        attention.masters = app.attention.masters.clone();
    }
}

enum SyncSettle {
    Pending,
    Settled,
    Lost(&'static str),
}

fn settle_session_sync(app: &mut App, state: &mut LiveState) -> SyncSettle {
    if state
        .decision_reads
        .iter()
        .any(|(_, read)| read.result.is_none())
    {
        return SyncSettle::Pending;
    }
    let Some(result) = state.sync.as_mut().and_then(SessionSync::settlement) else {
        return SyncSettle::Pending;
    };
    state.sync = None;
    let error = state
        .decision_reads
        .iter()
        .find_map(|(_, read)| read.result.as_ref()?.as_ref().err());
    match result.and_then(|baseline| {
        error.map_or(Ok(baseline), |error| Err(io::Error::other(error.clone())))
    }) {
        Ok((autonomy, controls)) if !state.buffered.gap && !state.needs_sync => {
            let superseded = state.buffered.events.iter().any(|event| {
                event["type"] == "session.autonomy.updated"
                    && event["data"]["sessionID"].as_str() == app.id.as_deref()
                    && event["data"]["revision"].as_u64() > autonomy["revision"].as_u64()
            });
            if !superseded {
                app.reconcile_autonomy(&autonomy);
            }
            app.establish_autonomy(autonomy);
            app.establish_controls(controls);
            if superseded && app.uncertain.iter().any(|identity| {
                matches!(identity, Identity::Autonomy(id, _) if app.id.as_ref() == Some(id))
            }) {
                state.needs_sync = true;
                app.fresh = false;
            }
        }
        Ok(_) => {}
        Err(error) => app.session_sync_error = Some(error.to_string()),
    }
    match state.buffered.release() {
        Some(events) => {
            for event in events {
                if !apply_event(app, &event, &mut state.needs_sync) {
                    return SyncSettle::Lost("event could not be applied");
                }
            }
        }
        None => state.needs_sync = true,
    }
    SyncSettle::Settled
}

async fn load_frontend_manifest(
    client: &Client,
    location: &Location,
    cache: &std::path::Path,
    spec: &str,
) -> Option<crate::frontend_extensions::Manifest> {
    let mut query = json!({"location":{"directory":location.directory}});
    if let Some(workspace) = &location.workspace_id {
        query["location"]["workspace"] = json!(workspace);
    }
    let receipt = crate::services::call(
        client,
        "frontendPackage.resolve",
        Scope::Location(location.clone()),
        json!({"query":query,"payload":{"spec":spec}}),
        Duration::from_secs(30),
    )
    .await
    .ok()?;
    let descriptor = receipt.get("data")?;
    let root = std::path::Path::new(descriptor["root"].as_str()?).to_owned();
    let path = descriptor["entrypoint"]["path"].as_str()?.to_owned();
    let digest = descriptor["entrypoint"]["digest"].as_str()?.to_owned();
    let cache = cache.to_owned();
    compio::runtime::spawn_blocking(move || {
        crate::frontend_extensions::Manifest::load(&cache, &root, &path, &digest).ok()
    })
    .await
    .ok()
    .flatten()
}

fn next_frontend_manifest(
    jobs: &mut JoinSet<Reply>,
    client: &Client,
    location_gen: u64,
    location: &Location,
    cache: Option<&std::path::Path>,
    specs: &mut VecDeque<String>,
) {
    let (Some(cache), Some(spec)) = (cache, specs.pop_front()) else {
        return;
    };
    let (client, location, cache) = (client.clone(), location.clone(), cache.to_owned());
    jobs.spawn(async move {
        let manifest = load_frontend_manifest(&client, &location, &cache, &spec).await;
        Reply::FrontendManifest(location_gen, location, manifest)
    });
}

fn on_location_changed(
    app: &mut App,
    state: &mut LiveState,
    jobs: &mut JoinSet<Reply>,
    client: &Client,
    backend: Location,
) {
    if state.bound_location == backend && app.location == backend {
        return;
    }
    app.location = state.bound_location.clone();
    app.review_drafts.clear();
    app.bind_location(backend.clone());
    state.bound_location = backend;
    crate::skills::reset(app);
    app.frontend_route = None;
    app.frontend_manifests.clear();
    if crate::model::pending_provider(&app.modal).is_some()
        || matches!(&app.modal, Modal::Service(dialog)
            if matches!(dialog.as_ref(), crate::services::Dialog::Connect(connect) if connect.model_origin.is_some()))
    {
        app.modal = Modal::None;
    }
    app.model_dialog_source = None;
    app.model_dialog_return = None;
    state.location_gen = state.location_gen.wrapping_add(1);
    state.needs_chrome = true;
    state.reading_chrome = false;
    state.needs_mcp = true;
    state.reading_mcp = false;
    state.needs_forms = true;
    state.reading_forms = false;
    state.listing = false;
    state.activity_reading = false;
    state.activity_dirty = false;
    state.frontend_specs = VecDeque::from(app.settings.frontend_manifest_specs());
    next_frontend_manifest(
        jobs,
        client,
        state.location_gen,
        &app.location,
        app.frontend_package_cache.as_deref(),
        &mut state.frontend_specs,
    );
}

fn on_session_switched(
    app: &mut App,
    state: &mut LiveState,
    jobs: &mut JoinSet<Reply>,
    client: &Client,
) {
    state.session_gen = state.session_gen.wrapping_add(1);
    app.retire_autonomy_write();
    app.busy = None;
    state.sync = None;
    state.sync_retry.reset();
    state.buffered = Backlog::default();
    state.decision_reads = decision::Kind::ALL.map(|kind| (kind, DecisionRead::default()));
    state.loading_shell = None;
    state.reading_changes = false;
    state.changes_dirty = app.id.is_some();
    state.accounting = AccountingRead::default();
    state.needs_sync = app.id.is_some();
    app.fresh = app.id.is_none();
    app.status(
        if app.fresh {
            "Connected"
        } else {
            "Synchronizing Session"
        },
        false,
    );
    if let Some(snapshot) = state.project_snapshot.as_ref() {
        apply_project_snapshot(app, snapshot);
        if app.inline_projects.is_some() || app.rail_swarm.is_some() {
            state.project_reads = state.project_reads.wrapping_add(1);
            state.project_read_due = true;
        }
    } else {
        state.project_reads = state.project_reads.wrapping_add(1);
        state.project_read_due = true;
    }
    if let Some(id) = app.id.clone() {
        let client = client.clone();
        let session_gen = state.session_gen;
        jobs.spawn(async move {
            let recall = crate::recall::load(&client, &id).await;
            Reply::Recall(session_gen, id, recall)
        });
    }
}

async fn apply_transition(
    terminal: &mut Terminal,
    app: &mut App,
    client: &Client,
    jobs: &mut JoinSet<Reply>,
    state: &mut LiveState,
    transition: Transition,
) -> io::Result<Option<Flow>> {
    let created = matches!(transition, Transition::Created(_));
    match transition {
        Transition::Switch(id) | Transition::Created(id) => {
            if app.id.as_ref() == Some(&id) {
                if matches!(app.modal, Modal::Meeting) {
                    app.switch_view(crate::sheet::View::Focus);
                }
                app.dot_thread = None;
                app.modal = Modal::None;
                return Ok(None);
            }
            let preview =
                if let Some(preview) = local_switch_target(app, &id, &state.bound_location) {
                    preview
                } else {
                    let Some(resolved) = while_waiting(
                        terminal,
                        app,
                        resolve_switch(client, &id, &state.bound_location),
                    )
                    .await?
                    else {
                        return Ok(Some(Flow::Quit));
                    };
                    let (target_location, preview) = match resolved {
                        Ok(result) => result,
                        Err(error) if error.kind() == io::ErrorKind::ConnectionAborted => {
                            return Ok(Some(Flow::Lost("connection lost while switching Session")));
                        }
                        Err(error) => {
                            app.status(error.to_string(), true);
                            return Ok(None);
                        }
                    };
                    if target_location != state.bound_location {
                        on_location_changed(app, state, jobs, client, target_location);
                    }
                    Some(preview)
                };
            app.open_session(id, created);
            app.session_preview = preview;
            crate::actions::arrive(app);
            on_session_switched(app, state, jobs, client);
            Ok(None)
        }
        Transition::Home(directory) => {
            let requested = Location {
                directory,
                workspace_id: None,
            };
            if requested != state.bound_location {
                let Some(resolved) =
                    while_waiting(terminal, app, resolve_location(client, &requested)).await?
                else {
                    return Ok(Some(Flow::Quit));
                };
                match resolved {
                    Ok(backend) => {
                        if backend != state.bound_location {
                            on_location_changed(app, state, jobs, client, backend);
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::ConnectionAborted => {
                        return Ok(Some(Flow::Lost("connection lost while changing Location")));
                    }
                    Err(error) => {
                        app.status(error.to_string(), true);
                        return Ok(None);
                    }
                }
            }
            app.landing();
            on_session_switched(app, state, jobs, client);
            Ok(None)
        }
        Transition::Landing => {
            app.landing();
            on_session_switched(app, state, jobs, client);
            Ok(None)
        }
        Transition::Resume { before_location } => {
            if let Some(before) = before_location {
                let target = app.location.clone();
                app.location = before;
                let Some(resolved) =
                    while_waiting(terminal, app, resolve_location(client, &target)).await?
                else {
                    return Ok(Some(Flow::Quit));
                };
                match resolved {
                    Ok(backend) => on_location_changed(app, state, jobs, client, backend),
                    Err(error) if error.kind() == io::ErrorKind::ConnectionAborted => {
                        return Ok(Some(Flow::Lost(
                            "connection lost while refreshing Location",
                        )));
                    }
                    Err(error) => {
                        on_location_changed(app, state, jobs, client, target);
                        app.status(error.to_string(), true);
                    }
                }
            }
            state.session_gen = state.session_gen.wrapping_add(1);
            app.retire_autonomy_write();
            app.paging = false;
            app.transcript.reset_execution_observation();
            state.sync = None;
            state.sync_retry.reset();
            state.buffered = Backlog::default();
            state.needs_sync = app.id.is_some();
            state.decision_reads = decision::Kind::ALL.map(|kind| (kind, DecisionRead::default()));
            app.fresh = app.id.is_none();
            state.needs_forms = true;
            app.forms_fresh = false;
            state.reading_changes = false;
            state.changes_dirty = app.id.is_some();
            state.accounting.active = false;
            state.project_snapshot = None;
            state.project_reads = state.project_reads.wrapping_add(1);
            state.project_read_due = true;
            if let Some(swarm) = &mut app.rail_swarm {
                swarm.dirty = true;
            }
            Ok(None)
        }
    }
}

async fn connected(
    terminal: &mut Terminal,
    app: &mut App,
    client: &Client,
    mut feed: EventFeed,
) -> io::Result<Flow> {
    let mut jobs = JoinSet::new();
    let mut render_telemetry = RenderTelemetry::default();
    app.services.telemetry = false;
    app.frontend_route = None;
    app.frontend_manifests.clear();
    app.forms_fresh = false;
    app.antigravity_context_live = false;
    app.attention.reconnect();
    feed.set_sessions(desired_sessions(app));
    app.rail_blockers.connect(&app.epoch);
    if let Some(swarm) = &mut app.rail_swarm {
        swarm.invalidate();
    }
    let mut state = LiveState {
        session_gen: 0,
        location_gen: 0,
        bound_location: app.location.clone(),
        frontend_specs: VecDeque::from(app.settings.frontend_manifest_specs()),
        needs_sync: app.id.is_some(),
        sync_serial: 0,
        sync: None,
        sync_retry: SyncRetry::default(),
        decision_reads: decision::Kind::ALL.map(|kind| (kind, DecisionRead::default())),
        buffered: Backlog::default(),
        listing: false,
        activity_reading: false,
        activity_dirty: false,
        loading_shell: None,
        next_output: Instant::now(),
        reading_changes: false,
        changes_dirty: true,
        needs_forms: true,
        reading_forms: false,
        needs_chrome: true,
        reading_chrome: false,
        accounting: AccountingRead::default(),
        needs_mcp: true,
        reading_mcp: false,
        swarm_read: 0,
        project_reads: 0,
        project_read_active: false,
        project_read_due: app.inline_projects.is_some()
            || app.rail_swarm.is_some()
            || matches!(app.modal, Modal::Projects(_)),
        project_snapshot: None,
    };
    next_frontend_manifest(
        &mut jobs,
        client,
        state.location_gen,
        &app.location,
        app.frontend_package_cache.as_deref(),
        &mut state.frontend_specs,
    );
    let mut brief_generation = 0;
    let mut next_refresh = Instant::now() + Duration::from_secs(10);
    let mut next_editor = Instant::now();
    let (editor_tx, editor_rx) = async_channel::bounded(32);
    let (editor_directory, directory_rx) = see::sync::channel(app.location.directory.clone());
    {
        jobs.spawn(async move {
            ycoding_client::editor_socket::run(directory_rx, editor_tx).await;
            Reply::EditorSocketClosed
        });
    }
    let requests = crate::services::startup(app);
    service_jobs(&mut jobs, client, &app.location, requests);
    let mut remote_poll = interval(Duration::from_secs(2));
    remote_poll.tick().await;
    {
        let client = client.clone();
        jobs.spawn(async move {
            Reply::System(crate::system::perform(&client, crate::system::startup()).await)
        });
    }
    if let Some(id) = app.id.clone() {
        let client = client.clone();
        let session_gen = state.session_gen;
        jobs.spawn(async move {
            let recall = crate::recall::load(&client, &id).await;
            Reply::Recall(session_gen, id, recall)
        });
    }
    if matches!(app.modal, Modal::Sessions(_)) {
        refresh_switcher(&mut state, &mut jobs, client, app, true);
    }
    if let Modal::Usage(usage) = &mut app.modal {
        usage_jobs(&mut jobs, client, &app.location, usage.reconnect());
    }
    for (id, attention) in &mut app.attention.states {
        let key = (id.clone(), attention.initial_generation());
        if app
            .attention_initial
            .get(&key)
            .is_some_and(|receiver| receiver.has_changed().is_err() && receiver.borrow().is_none())
        {
            attention.refresh_initial();
        }
    }
    let mut attention_settings = app.settings.attention().clone();
    terminal.request_paint(Instant::now());
    let mut drag_at = None;
    let mut burst = 0;
    let zed = std::env::var("ZED_TERM").as_deref() == Ok("true")
        || std::env::var("TERM_PROGRAM").is_ok_and(|value| value.eq_ignore_ascii_case("zed"));
    app.read_autonomy_defaults |= app.uncertain.iter().any(|identity| {
        matches!(identity, Identity::AutonomyDefault(..))
            && app
                .autonomy_writes
                .get(identity)
                .is_some_and(|fence| fence.source_epoch == app.epoch)
    });
    loop {
        if burst >= 32 {
            burst = 0;
            let mut yielded = false;
            std::future::poll_fn(|cx| {
                if std::mem::replace(&mut yielded, true) {
                    return std::task::Poll::Ready(());
                }
                cx.waker().wake_by_ref();
                std::task::Poll::Pending
            })
            .await;
        }
        feed.set_sessions(desired_sessions(app));
        if std::mem::take(&mut app.read_autonomy_defaults) {
            app.autonomy_defaults_revision = app.autonomy_defaults_revision.wrapping_add(1);
            let revision = app.autonomy_defaults_revision;
            let client = client.clone();
            jobs.spawn(async move {
                let value =
                    wire::read(&client, "autonomyDefaults.get", Scope::Machine, json!({})).await;
                Reply::AutonomyDefaults(revision, value.map(|mut result| result["data"].take()))
            });
        }
        match settle_session_sync(app, &mut state) {
            SyncSettle::Pending => {}
            SyncSettle::Settled => {
                terminal.request_paint(Instant::now());
            }
            SyncSettle::Lost(reason) => return Ok(Flow::Lost(reason)),
        }
        app.dock_live_decision();
        if state.project_read_due && !state.project_read_active {
            state.project_read_due = false;
            state.project_read_active = true;
            if let Modal::Projects(projects) = &mut app.modal {
                projects.scheduled = false;
            }
            let client = client.clone();
            let read = state.project_reads;
            jobs.spawn(async move {
                Reply::AttentionProjects(read, crate::projects::load(&client).await)
            });
        }
        if !state.project_read_active
            && let Modal::Projects(projects) = &mut app.modal
            && projects.view == crate::project_views::View::Home
            && !projects.revalidating
            && projects.error.is_none()
            && let Some(project) = projects
                .items
                .as_ref()
                .and_then(|items| items.get(projects.cursor_index()))
        {
            projects
                .home
                .start(project, &mut brief_generation, |read, target| {
                    let client = client.clone();
                    jobs.spawn(async move { Reply::ProjectBrief(read, target.load(&client).await) })
                });
        }
        if let Some(swarm) = &mut app.rail_swarm
            && swarm.dirty
            && swarm.read.is_none()
        {
            swarm.dirty = false;
            state.swarm_read = state.swarm_read.wrapping_add(1);
            let read = state.swarm_read;
            swarm.read = Some(read);
            let (group, master, owner) = (
                swarm.group.clone(),
                swarm.master.clone(),
                swarm.owner.clone(),
            );
            let client = client.clone();
            jobs.spawn(async move {
                let result = crate::board::read_snapshot(&client, &group).await;
                Reply::RailSwarm(read, group, master, owner, result)
            });
        }
        if attention_settings != *app.settings.attention() {
            attention_settings = app.settings.attention().clone();
            if attention_settings["enabled"] == false || attention_settings["sound"] == false {
                app.attention_player.apply(crate::attention::Effect::Stop);
            }
            app.attention.available();
        }
        app.attention
            .deliver_quotas(app.settings.attention(), app.terminal_focused, |effect| {
                app.attention_player.apply(effect)
            });
        let _ = editor_directory.send_if_modified(|directory| {
            if *directory == app.location.directory {
                return false;
            }
            directory.clone_from(&app.location.directory);
            app.editor_selection = None;
            app.editor_sent = false;
            app.editor_connected = false;
            true
        });
        for (owner, attention) in &mut app.attention.states {
            for generation in attention.initial_checks() {
                let id = owner.clone();
                let client = client.clone();
                let (send, receive) = see::sync::channel(None);
                app.attention_initial
                    .retain(|(session, _), _| session != owner);
                app.attention_initial
                    .insert((owner.clone(), generation), receive);
                jobs.spawn(async move {
                    let result = wire::read(
                        &client,
                        "session.autonomy.get",
                        Scope::Session(id.clone()),
                        json!({"params":{"sessionID":id}}),
                    )
                    .await
                    .map(|value| value["data"].clone())
                    .map_err(|error| error.to_string());
                    let _ = send.send(Some(result));
                    Reply::AttentionInitial
                });
            }
            if let Some((generation, event)) = attention.failure() {
                let id = owner.clone();
                let client = client.clone();
                let epoch = app.epoch.clone();
                jobs.spawn(async move {
                    let result = wire::read(
                        &client,
                        "session.get",
                        Scope::Session(id.clone()),
                        json!({"params":{"sessionID":id}}),
                    )
                    .await
                    .map(|value| value["data"].clone());
                    Reply::AttentionFailure(id, epoch, generation, event, result)
                });
            }
            if let Some((generation, completed)) = attention.settlement()
                && let Some(mut initial) = app
                    .attention_initial
                    .get(&(owner.clone(), attention.initial_generation()))
                    .cloned()
            {
                let id = owner.clone();
                let client = client.clone();
                let epoch = app.epoch.clone();
                jobs.spawn(async move {
                let result = async {
                    while initial.borrow_and_update().is_none() {
                        if initial.changed().await.is_err() {
                            break;
                        }
                    }
                    let initial = initial
                        .borrow_and_update()
                        .clone()
                        .ok_or_else(|| io::Error::other("initial autonomy unavailable"))?
                        .map_err(io::Error::other)?;
                    client.call("session.wait", Scope::Session(id.clone()), wire::encode(json!({"params":{"sessionID":id}}))).await.map_err(|error| io::Error::other(format!("session.wait failed: {error}")))?;
                    let params = json!({"params":{"sessionID":id}});
                    let (session, final_state, subagents) = futures_util::try_join!(
                        wire::read(&client,"session.get",Scope::Session(id.clone()),params.clone()),
                        wire::read(&client,"session.autonomy.get",Scope::Session(id.clone()),params),
                        wire::read(&client,"session.subagent.list",Scope::Session(id.clone()),crate::composer::tasks_request(&id,None)),
                    )?;
                    let location = Location {
                        directory: session["data"]["location"]["directory"].as_str().ok_or_else(|| io::Error::other("session location unavailable"))?.to_owned(),
                        workspace_id: session["data"]["location"]["workspaceID"].as_str().map(str::to_owned),
                    };
                    let shells = wire::read(&client,"shell.list",Scope::Location(location),json!({"query":{}})).await?;
                    Ok(json!({"initial":initial,"session":session["data"],"final":final_state["data"],"subagents":subagents["data"],"shells":shells["data"]}))
                }.await;
                Reply::AttentionSettled(id,epoch,generation,completed,result)
            });
            }
            for (category, request, event, serial) in attention.checks() {
                let id = owner.clone();
                let epoch = app.epoch.clone();
                let client = client.clone();
                jobs.spawn(async move {
                    compio::time::sleep(Duration::from_millis(500)).await;
                    if event["data"]["form"]["sessionID"] == "global" {
                        let Some(directory) = event["location"]["directory"].as_str() else {
                            return Reply::Attention(
                                id,
                                epoch,
                                category,
                                request,
                                event,
                                serial,
                                Err(io::Error::other("Location Form location unavailable")),
                            );
                        };
                        let location = Location {
                            directory: directory.to_owned(),
                            workspace_id: event["location"]["workspaceID"]
                                .as_str()
                                .map(str::to_owned),
                        };
                        let result = decision::read_location(&client, &location).await;
                        return Reply::Attention(
                            id, epoch, category, request, event, serial, result,
                        );
                    }
                    let operation = match category.as_str() {
                        "form" => "session.form.list",
                        "question" => "session.question.list",
                        "guardrail" => "session.guardrail.request.list",
                        _ => "session.permission.list",
                    };
                    let scope = if category == "form" {
                        Scope::Form(id.clone())
                    } else {
                        Scope::Session(id.clone())
                    };
                    let result = wire::read(
                        &client,
                        operation,
                        scope,
                        json!({"params":{"sessionID":id}}),
                    )
                    .await;
                    let result = match result {
                        Ok(mut value) => {
                            match wire::read(
                                &client,
                                "session.get",
                                Scope::Session(id.clone()),
                                json!({"params":{"sessionID":id}}),
                            )
                            .await
                            {
                                Ok(session) => {
                                    value["attentionSession"] = session["data"].clone();
                                    Ok(value)
                                }
                                Err(error) => Err(error),
                            }
                        }
                        Err(error) => Err(error),
                    };
                    Reply::Attention(id, epoch, category, request, event, serial, result)
                });
            }
        }
        if state.needs_mcp && !state.reading_mcp {
            let client = client.clone();
            let location = app.location.clone();
            let location_gen = state.location_gen;
            jobs.spawn(async move {
                Reply::Mcp(location_gen, crate::mcp::list(&client, &location).await)
            });
            state.needs_mcp = false;
            state.reading_mcp = true;
        }
        if let Some(id) = app.id.as_ref()
            && state.accounting.start()
        {
            let client = client.clone();
            let revision = app.diagnostics_revision;
            let id = id.clone();
            let session_gen = state.session_gen;
            jobs.spawn(async move { accounting(&client, session_gen, id, revision).await });
        }
        if state.needs_chrome && !state.reading_chrome {
            let client = client.clone();
            let location = app.location.clone();
            let location_gen = state.location_gen;
            jobs.spawn(
                async move { Reply::Chrome(location_gen, chrome(&client, &location).await) },
            );
            state.needs_chrome = false;
            state.reading_chrome = true;
        }
        if let Some(completion) = &mut app.completion
            && completion.trigger.mode == crate::completion::Mode::Mention
            && !completion.pending
            && !completion.settled
        {
            completion.pending = true;
            let serial = completion.serial;
            let query = completion.trigger.query.clone();
            let location = app.location.clone();
            let client = client.clone();
            app.completion_job = Some(jobs.spawn(async move {
                let result = crate::completion::files(&client, &location, &query).await;
                Reply::Completion(location, serial, result)
            }));
        }
        if let Modal::ShellOutput { shell, cursor, .. } = &app.modal
            && state.loading_shell != Some(app.shell_serial)
            && Instant::now() >= state.next_output
            && let Some(id) = app.id.clone()
        {
            let owner = app.shell_serial;
            let shell = shell.clone();
            let cursor = *cursor;
            let client = client.clone();
            let session_gen = state.session_gen;
            jobs.spawn(async move {
                Reply::Output(
                    session_gen,
                    owner,
                    shell::output(&client, &id, &shell, cursor).await,
                )
            });
            state.loading_shell = Some(owner);
        }
        if app.fresh
            && state.changes_dirty
            && !state.reading_changes
            && let Some(id) = app.id.clone()
        {
            let client = client.clone();
            let session_gen = state.session_gen;
            if app.changes.is_empty() {
                app.changes_status = "Loading captured changes".into();
            }
            jobs.spawn(
                async move { Reply::Changes(session_gen, captured_changes(&client, &id).await) },
            );
            state.changes_dirty = false;
            state.reading_changes = true;
        }
        if let Some(request) = crate::services::dots_due(app) {
            service_jobs(&mut jobs, client, &app.location, vec![request]);
        }
        if let Some(request) = crate::connect::due(app) {
            service_jobs(&mut jobs, client, &app.location, vec![request]);
        }
        if let Some(op) = crate::composer::due(app) {
            let client = client.clone();
            let session_gen = state.session_gen;
            jobs.spawn(async move {
                Reply::Composer(session_gen, crate::composer::perform(&client, op).await)
            });
        }
        if let Some(op) = crate::composer::cache_due(app) {
            let client = client.clone();
            let session_gen = state.session_gen;
            jobs.spawn(async move {
                Reply::Composer(session_gen, crate::composer::perform(&client, op).await)
            });
        }
        if let Some((id, generation)) = app.due_shells() {
            let client = client.clone();
            jobs.spawn(async move { Reply::Shells(generation, shell::list(&client, &id).await) });
        }
        if state.needs_forms && !state.reading_forms && feed.covers_index() {
            let client = client.clone();
            let location = state.bound_location.clone();
            let location_gen = state.location_gen;
            jobs.spawn(async move {
                let result = decision::read_location(&client, &location)
                    .await
                    .and_then(|value| decision::location_forms(&location, &value));
                Reply::Forms(location_gen, result)
            });
            state.reading_forms = true;
            state.needs_forms = false;
        }
        if let Some(id) = &app.id {
            let session_gen = state.session_gen;
            for (kind, read) in &mut state.decision_reads {
                if feed.covers_session(id) && read.start() {
                    let (client, id, kind) = (client.clone(), id.clone(), *kind);
                    jobs.spawn(async move {
                        Reply::Decisions(
                            session_gen,
                            kind,
                            decision::read(&client, &id, kind).await,
                        )
                    });
                }
            }
        }
        if !state.needs_sync
            && state.sync.is_none()
            && let Some(id) = app.id.clone().filter(|id| feed.covers_session(id))
            && let Some(cursor) = crate::find::page_cursor(app).map(str::to_owned)
        {
            let client = client.clone();
            let cache = app.snapshot_cache.clone();
            let session_gen = state.session_gen;
            app.paging = true;
            jobs.spawn(async move {
                let result = read_snapshot(&client, &cache, &id, Some(&cursor), None)
                    .await
                    .map(|(page, _)| page);
                Reply::Older(session_gen, cursor, result)
            });
        }
        if state.needs_sync
            && state.sync.is_none()
            && state.sync_retry.allows_sync()
            && !app.paging
            && let Some(id) = app.id.clone().filter(|id| feed.covers_session(id))
        {
            let session_gen = state.session_gen;
            state.sync_serial = state.sync_serial.wrapping_add(1);
            let serial = state.sync_serial;
            state.buffered = Backlog::default();
            {
                let client = client.clone();
                let id = id.clone();
                let head = app.transcript.known_head(client.origin(), &id, &app.epoch);
                let head = client.has_matching_contract().then(|| head.to_owned());
                let cache = app.snapshot_cache.clone();
                let coverage = app.transcript.coverage(&id, &app.epoch);
                jobs.spawn(async move {
                    Reply::SyncSnapshot(
                        serial,
                        recover_snapshot(&client, &cache, &id, head.as_deref(), coverage).await,
                    )
                });
            }
            {
                let client = client.clone();
                let id = id.clone();
                jobs.spawn(async move {
                    Reply::SyncControls(serial, session_controls(&client, &id).await)
                });
            }
            {
                let client = client.clone();
                let id = id.clone();
                jobs.spawn(async move {
                    Reply::SyncAutonomy(
                        serial,
                        wire::read(
                            &client,
                            "session.autonomy.get",
                            Scope::Session(id.clone()),
                            json!({"params":{"sessionID":id}}),
                        )
                        .await
                        .map(|mut result| result["data"].take()),
                    )
                });
            }
            {
                let client = client.clone();
                jobs.spawn(async move {
                    let result = wire::read(
                        &client,
                        "session.todo.list",
                        Scope::Session(id.clone()),
                        json!({"params":{"sessionID":id}}),
                    )
                    .await;
                    Reply::Todos(session_gen, id, result)
                });
            }
            state.needs_sync = false;
            state.sync = Some(SessionSync {
                serial,
                ..SessionSync::default()
            });
            app.fresh = false;
        }
        let dispatch_at = Instant::now();
        if let Some(job) = crate::meeting::due(app, dispatch_at) {
            let client = client.clone();
            jobs.spawn(async move { Reply::Meeting(job.perform(&client).await) });
        }
        if let Some(op) = crate::dot_thread::due(app, dispatch_at) {
            let client = client.clone();
            let location = app.location.clone();
            jobs.spawn(async move {
                Reply::DotThread(crate::dot_thread::perform(&client, &location, op).await)
            });
        }
        if app.resume_upload() {
            spawn_upload(app, &mut jobs, client);
        }
        if app.can_write() {
            if let Some(id) = app.id.clone()
                && let Some(change) = app
                    .setup_autonomy
                    .get_mut(&id)
                    .and_then(VecDeque::pop_front)
            {
                if app.setup_autonomy.get(&id).is_some_and(VecDeque::is_empty) {
                    app.setup_autonomy.remove(&id);
                }
                let identity = Identity::Autonomy(id.clone(), change.to_string());
                app.track_autonomy_write(&identity);
                let call = session_call("session.autonomy.set", &id, change);
                let mutation = Mutation::Control(identity, "Autonomy");
                app.busy = Some(mutation.clone());
                write(&mut jobs, client, state.session_gen, mutation, call);
            } else if let Some(op) = crate::actions::due(app)
                && let Some(id) = app.id.clone()
            {
                let client = client.clone();
                let session_gen = state.session_gen;
                let version = crate::actions::goal_version(app, &op);
                jobs.spawn(async move {
                    let result = crate::actions::perform(&client, &id, &op, version).await;
                    Reply::Act(session_gen, id, op, result)
                });
            } else if let Some((epoch, session, prompt)) = app.auto_prompt.as_ref()
                && !app.has_blocking_decision()
            {
                let current = epoch == &app.epoch && app.id.as_ref() == Some(session);
                let prompt = prompt.clone();
                app.auto_prompt = None;
                if current {
                    admit(app, &mut jobs, client, state.session_gen, prompt)?;
                }
            } else {
                match app.prepare_retry_head(dispatch_at) {
                    OutboxDispatch::None => {}
                    OutboxDispatch::Sync => {
                        if state.sync.is_none() {
                            state.needs_sync = true;
                        }
                    }
                    OutboxDispatch::Wake(call) => {
                        write(&mut jobs, client, state.session_gen, Mutation::Woken, call);
                    }
                    OutboxDispatch::AdmitHead(session) => {
                        admit_head(app, &mut jobs, client, state.session_gen, session)?;
                    }
                    OutboxDispatch::CreateSession => {
                        if let Some(prompt) = app.receipt.as_ref().map(|r| r.prompt.clone())
                            && let Ok(operation) = app.start_home_copy(prompt)
                        {
                            if let Some(op) = operation {
                                let client = client.clone();
                                jobs.spawn(async move {
                                    Reply::Drafting(crate::drafting::perform(&client, op).await)
                                });
                            }
                        } else {
                            begin_session_creation(
                                app,
                                &mut jobs,
                                client,
                                state.session_gen,
                                None,
                            )?;
                        }
                    }
                }
            }
        }
        if terminal.paint_due() {
            let dimensions = terminal.size()?;
            let now = Instant::now();
            let measure = render_telemetry.ready(app.services.telemetry, now);
            if let Some(duration) = present(terminal, app, dimensions, measure)? {
                render_telemetry.send(&mut jobs, client, duration, now);
            }
            fetch_pictures(app, &mut jobs, client);
            if app.pointer.as_ref().is_some_and(|press| {
                press.moved
                    && press.size == dimensions
                    && matches!(press.target, PointerTarget::Transcript { .. })
            }) {
                drag_at.get_or_insert(now + Duration::from_millis(35));
            } else {
                drag_at = None;
            }
        }
        let mut transition: Option<Transition> = None;
        let retry_at = state
            .sync_retry
            .at
            .filter(|_| state.sync.is_none() && !app.fresh && app.id.is_some());
        let poll_editor =
            zed && !app.editor_connected && !app.editor_loading && app.settings.editor_context();
        let output_at = (matches!(app.modal, Modal::ShellOutput { .. })
            && state.loading_shell != Some(app.shell_serial)
            && app.id.is_some())
        .then_some(state.next_output);
        let poll_remote = matches!(app.modal, Modal::Service(_))
            || crate::services::remote_palette_status(app) != "● off";
        let maintenance = [
            Some(next_refresh),
            retry_at,
            drag_at,
            output_at,
            poll_editor.then_some(next_editor),
            app.send_retry_at.filter(|at| *at > dispatch_at),
            app.pending_create_retry_at.filter(|at| *at > dispatch_at),
            crate::services::dots_refresh_at(app),
            crate::connect::poll_at(app),
            crate::dot_thread::retry_at(app),
            crate::meeting::refresh_at(app),
        ]
        .into_iter()
        .flatten()
        .min();
        select! {
            event = app.voice.next().fuse() => {
                app.voice.update(event);
                terminal.request_paint(Instant::now());
            }
            event = async {
                match editor_rx.recv().await {
                    Ok(event) => event,
                    Err(_) => std::future::pending().await,
                }
            }.fuse() => {
                if event["directory"].as_str() != Some(app.location.directory.as_str()) { continue; }
                terminal.coalesce();
                if event["method"]=="editor.connected" {app.editor_connected=true;}
                if event["method"]=="editor.disconnected" {
                    app.editor_connected=false;
                    if app.editor_selection.as_ref().is_some_and(|selection| selection["source"]=="websocket") {
                        app.update_editor_selection(None);
                    }
                }
                if event["method"]=="at_mentioned" && let (Some(path),Some(start),Some(end))=(event["params"]["filePath"].as_str(),event["params"]["lineStart"].as_u64(),event["params"]["lineEnd"].as_u64()) {app.draft.reference(path,&app.location.directory,start,end);}
                if app.settings.editor_context() && event["method"]=="selection_changed" && let Some(selection)=ycoding_client::editor_socket::selection(&event["params"]) {
                    app.update_editor_selection(Some(selection));
                }
            }
            event = terminal.event_or(maintenance, feed.next()).fuse() => match event {
                Either::Right(event) => {
                    let mut pending = Some(event);
                    let until = Instant::now() + Duration::from_millis(3);
                    while let Some(event) = pending.take() {
                        burst += 1;
                        if !matches!(event, Feed::IndexEvent(_) | Feed::SessionEvent { .. }) {
                            terminal.coalesce();
                        }
                        match event {
                            Feed::Lost(reason) => return Ok(Flow::Lost(reason)),
                            Feed::Refused(reason) => return Ok(Flow::Refused(reason)),
                            Feed::IndexGap => {
                                app.forms_fresh = false;
                                state.needs_forms = true;
                            }
                            Feed::IndexResubscribed => {
                                crate::switcher::disconnected(app);
                                if matches!(app.modal, Modal::Sessions(_)) {
                                    refresh_switcher(&mut state, &mut jobs, client, app, true);
                                }
                                app.forms_fresh = false;
                                state.needs_forms = true;
                                state.needs_mcp = true;
                                state.needs_chrome = true;
                                app.attention.reconnect();
                                app.shell_sync.invalidate();
                                if let Some(swarm) = &mut app.rail_swarm {
                                    swarm.invalidate();
                                }
                                state.project_snapshot = None;
                                if let Modal::Projects(projects) = &mut app.modal {
                                    projects.invalidate_home();
                                }
                                if app.inline_projects.is_some() || app.rail_swarm.is_some() || matches!(app.modal, Modal::Projects(_)) {
                                    state.project_reads = state.project_reads.wrapping_add(1);
                                    state.project_read_due = true;
                                }
                                if let Modal::Usage(usage) = &mut app.modal {
                                    usage_jobs(&mut jobs, client, &app.location, usage.event("server.connected"));
                                }
                                continue;
                            }
                            Feed::SessionCovered(id) | Feed::SessionResubscribed(id) => {
                                if app.id.as_deref() == Some(id.as_str()) {
                                    app.resubscribed();
                                    if let Modal::Projects(projects) = &mut app.modal {
                                        projects.invalidate_home();
                                        state.project_reads = state.project_reads.wrapping_add(1);
                                        state.project_read_due = true;
                                    }
                                    state.sync = None;
                                    state.sync_retry.reset();
                                    state.buffered = Backlog::default();
                                    state.needs_sync = true;
                                    for (_, read) in &mut state.decision_reads {
                                        read.invalidate();
                                    }
                                    state.changes_dirty = true;
                                } else if app.decision_draft.as_ref().is_some_and(|draft| {
                                    draft.request.identity.owner_session() == Some(id.as_str())
                                        || draft.request.identity.child_session() == Some(id.as_str())
                                }) || app.child_answer_owner.as_ref().is_some_and(|owner| {
                                    owner.session == id || owner.question.target.child == id
                                }) {
                                    for (_, read) in &mut state.decision_reads {
                                        read.invalidate();
                                    }
                                    app.composer.dirty = true;
                                }
                                continue;
                            }
                            Feed::SessionGap(id) => {
                                if app.id.as_deref() == Some(id.as_str()) {
                                    app.resubscribed();
                                    state.sync = None;
                                    state.sync_retry.reset();
                                    state.buffered = Backlog::default();
                                    state.needs_sync = true;
                                }
                                continue;
                            }
                            Feed::SessionEnded { session, reason } => {
                                if app.id.as_deref() == Some(session.as_str()) {
                                    app.resubscribed();
                                    state.sync = None;
                                    state.sync_retry.reset();
                                    state.buffered = Backlog::default();
                                    state.needs_sync = false;
                                    app.session_sync_error = Some(format!("Session stream closed: {reason}"));
                                }
                                continue;
                            }
                            Feed::IndexEvent(value) => {
                                let Ok(raw) = wire::decode(value) else {
                                    return Ok(Flow::Lost("event could not be decoded"));
                                };
                                if wire::field(&raw, "sourceEpoch").is_some_and(|source| source != app.epoch) {
                                    return Ok(Flow::Lost("runtime source changed"));
                                }
                                let (event, notice_kind, notice_session) = if is_index_notice(&raw) {
                                    let kind = wire::field(&raw, "kind").map(str::to_owned);
                                    let session = wire::field(&raw, "session_id").map(str::to_owned);
                                    (normalize_index_notice(&raw, &app.epoch), kind, session)
                                } else {
                                    (raw, None, None)
                                };
                                if !matches!(notice_kind.as_deref(), Some("INDEX_NOTICE_USAGE_UPDATED" | "INDEX_NOTICE_CHROME_INVALIDATED" | "INDEX_NOTICE_MCP_INVALIDATED" | "INDEX_NOTICE_SHELL_CHANGED")) {
                                    terminal.coalesce();
                                }
                                if decision::location_form_changed(&event, &state.bound_location) {
                                    app.forms_fresh = false;
                                    state.needs_forms = true;
                                }
                                if crate::switcher::observe(app, &event) {
                                    refresh_switcher(&mut state, &mut jobs, client, app, true);
                                }
                                let reads = app.project_event(&event);
                                if matches!(
                                    notice_kind.as_deref(),
                                    Some(
                                        "INDEX_NOTICE_CHROME_INVALIDATED"
                                            | "INDEX_NOTICE_PROJECT_INVALIDATED"
                                    )
                                ) || matches!(
                                    wire::field(&event, "type"),
                                    Some(
                                        "vcs.branch.updated"
                                            | "agent.updated"
                                            | "command.updated"
                                            | "skill.updated"
                                    )
                                ) {
                                    state.needs_chrome = true;
                                }
                                if notice_kind.as_deref() == Some("INDEX_NOTICE_MCP_INVALIDATED")
                                    || matches!(
                                        wire::field(&event, "type"),
                                        Some("mcp.status.changed" | "mcp.tools.changed")
                                    )
                                {
                                    state.needs_mcp = true;
                                }
                                if notice_kind.as_deref() == Some("INDEX_NOTICE_SHELL_CHANGED") {
                                    if notice_session.is_none()
                                        || notice_session.as_deref() == app.id.as_deref()
                                    {
                                        app.shell_sync.mark();
                                    }
                                } else if matches!(
                                    wire::field(&event, "type"),
                                    Some("shell.created" | "shell.exited" | "shell.deleted")
                                ) {
                                    app.shell_sync.mark();
                                }
                                if notice_kind.as_deref() == Some("INDEX_NOTICE_USAGE_UPDATED") {
                                    state.accounting.published(app.id.as_deref(), notice_session.as_deref());
                                }
                                if wire::field(&event, "type") == Some("server.connected") {
                                    app.attention.available();
                                }
                                if let (Modal::Usage(usage), Some(kind)) =
                                    (&mut app.modal, wire::field(&event, "type"))
                                {
                                    usage_jobs(&mut jobs, client, &app.location, usage.event(kind));
                                }
                                notification_event(app, &event);
                                if reads.route || reads.attention {
                                    state.project_reads = state.project_reads.wrapping_add(1);
                                    state.project_read_due = true;
                                }
                            }
                            Feed::SessionEvent { session, event } => {
                                let Ok(event) = wire::decode(event) else {
                                    if app.id.as_deref() == Some(session.as_str()) {
                                        state.needs_sync = true;
                                    }
                                    continue;
                                };
                                if wire::field(&event, "sourceEpoch").is_some_and(|source| source != app.epoch) {
                                    return Ok(Flow::Lost("runtime source changed"));
                                }
                                if wire::field(&event, "type") == Some("server.connected") {
                                    continue;
                                }
                                if is_ephemeral_delta(&event) {
                                    if app.id.as_deref() != Some(session.as_str()) || !crate::transcript::belongs_to(&session, &event) {
                                        continue;
                                    }
                                    if state.sync.is_some() {
                                        state.buffered.hold(event);
                                    } else if app.transcript.event(&session, &app.epoch, &event) == Event::Applied
                                        && !matches!(app.modal, Modal::Usage(_) | Modal::Image(_) | Modal::Scrap)
                                    {
                                        terminal.coalesce_stream();
                                    }
                                    if burst < 32 && Instant::now() < until && !terminal.input_pending() && !terminal.paint_due() {
                                        pending = feed.next().now_or_never();
                                    }
                                    continue;
                                }
                                terminal.coalesce();
                                if decision::location_form_changed(&event, &state.bound_location) {
                                    app.forms_fresh = false;
                                    state.needs_forms = true;
                                }
                                if wire::field(&event, "type").is_some_and(|kind| kind.starts_with("coordination."))
                                {
                                    let reads = app.project_event(&event);
                                    if reads.route || reads.attention {
                                        state.project_reads = state.project_reads.wrapping_add(1);
                                        state.project_read_due = true;
                                    }
                                } else if wire::field(&event, "type") == Some("session.task.updated")
                                    && let Some(swarm) = &mut app.rail_swarm
                                {
                                    swarm.event(&event);
                                }
                                if app.id.as_deref() != Some(session.as_str()) {
                                    let kind = wire::field(&event, "type").unwrap_or_default();
                                    if kind.starts_with("session.review.")
                                        || (kind == "session.task.updated"
                                            && wire::field(&event["data"], "parentID") == app.id.as_deref())
                                    {
                                        app.apply_decision_event(&event);
                                    }
                                    if let Some(changed) = decision::Kind::for_event(kind) {
                                        for (decision_kind, read) in &mut state.decision_reads {
                                            if *decision_kind == changed {
                                                read.invalidate();
                                            }
                                        }
                                    }
                                    if kind == "session.task.updated" {
                                        app.composer.dirty = true;
                                    }
                                    continue;
                                }
                                app.prediction_event(&event);
                                let belongs = crate::transcript::belongs_to(&session, &event);
                                let kind = wire::field(&event, "type").unwrap_or_default();
                                let autonomy = belongs
                                    && kind == "session.autonomy.updated"
                                    && (event["data"]["effectiveChanged"] == true
                                        || ["permissions", "guardrails", "answers", "defer", "execution"]
                                            .iter()
                                            .any(|key| app.autonomy[*key] != event["data"]["state"][*key]));
                                let changed = decision::Kind::for_event(kind);
                                let decision_event = belongs
                                    || kind.starts_with("session.review.")
                                    || (kind == "session.task.updated"
                                        && wire::field(&event["data"], "parentID")
                                            == Some(session.as_str()));
                                if decision_event {
                                    app.apply_decision_event(&event);
                                    for (kind, read) in &mut state.decision_reads {
                                        if !autonomy && changed != Some(*kind) {
                                            continue;
                                        }
                                        read.invalidate();
                                    }
                                }
                                if autonomy {
                                    app.fresh = false;
                                }
                                state.accounting.dirty |= app.accounting_event(&event);
                                if wire::field(&event["data"], "sessionID") == app.id.as_deref()
                                    && wire::field(&event, "type") == Some("todo.updated")
                                    && let Some(todos) = event["data"]["todos"].as_array()
                                {
                                    app.todos = todos.clone();
                                }
                                if matches!(
                                    wire::field(&event, "type"),
                                    Some("session.tool.success" | "session.task.updated")
                                ) {
                                    state.changes_dirty = true;
                                }
                                app.observe_event(&event);
                                if state.sync.is_some() {
                                    if belongs {
                                        state.buffered.hold(event);
                                    }
                                } else if !apply_event(app, &event, &mut state.needs_sync) {
                                    return Ok(Flow::Lost("event could not be applied"));
                                }
                            }
                        }
                    }
                }
                Either::Left(event) => {
                    let event=event?;
                    let dimensions=terminal.size()?;
                    if event.tick {
                        let now = Instant::now();
                        state.needs_sync |= state.sync_retry.ready(now, state.sync.is_some(), app.fresh, app.id.is_some());
                        if drag_at.is_some_and(|at| now >= at) {
                            drag_at = None;
                            if app.drag_tick(dimensions) { terminal.request_paint(now); }
                        }
                        if poll_editor && now>=next_editor {
                            next_editor=Instant::now()+Duration::from_secs(3);
                            app.editor_loading=true;
                            let directory=app.location.directory.clone();
                            jobs.spawn_blocking(move || {
                                let result=ycoding_client::editor::zed_selection(std::path::Path::new(&directory));
                                Reply::Editor(directory,result)
                            });
                        }
                        if Instant::now()>=next_refresh {
                            next_refresh=Instant::now()+Duration::from_secs(10);
                            for (_, read) in &mut state.decision_reads {read.retry_failed();}
                            state.needs_forms |= !app.forms_fresh && !state.reading_forms;
                            if app.transcript.running {state.changes_dirty=true;}
                            if state.sync_retry.attempts == 0 && !app.fresh && app.busy.is_none() {state.needs_sync|=state.sync.is_none();}
                            if state.sync_retry.attempts == 0 && matches!(app.modal,Modal::Decisions(_)|Modal::Decision) {state.needs_sync|=state.sync.is_none();}
                            if matches!(app.modal,Modal::Sessions(_)) {
                                refresh_switcher(&mut state,&mut jobs,client,app,false);
                            }
                        }
                    }
                    if !event.keys.is_empty() { app.presentation_time = Some(epoch_millis()); }
                    for key in event.keys {
                        let action=app.edit(key,dimensions);
                        match action {
                            Action::Quit=>return Ok(Flow::Quit),
                            Action::StartVoice=>{
                                if app.online && let Some(id) = &app.id {
                                    app.voice.start(client, id);
                                }
                            }
                            Action::Switch(id) if app.id.as_ref()!=Some(&id)=>{
                                transition=Some(Transition::Switch(id));
                                break;
                            }
                            Action::Switch(id)=>app.switch(id),
                            Action::DotThread(op)=>{
                                let client=client.clone(); let location=app.location.clone();
                                jobs.spawn(async move {Reply::DotThread(crate::dot_thread::perform(&client,&location,op).await)});
                            }
                            Action::List=>{
                                refresh_switcher(&mut state,&mut jobs,client,app,true);
                            }
                            Action::Manage(op)=>{
                                let client=client.clone(); let location=app.location.clone();
                                let location_gen=state.location_gen;
                                let known=crate::switcher::known_roots(app);
                                jobs.spawn(async move {Reply::Switcher(location_gen,crate::switcher::perform(&client,&location,op,known).await)});
                            }
                            Action::Integrations=>{
                                let client=client.clone(); let location=app.location.clone();
                                let location_gen=state.location_gen;
                                jobs.spawn(async move {Reply::Integrations(location_gen,wire::read(&client,"integration.list",Scope::Location(location),json!({"query":{}})).await)});
                            }
                            Action::Autonomy=>{
                                if matches!(app.modal,Modal::Approval(_)) {
                                    app.read_autonomy_defaults = true;
                                }
                                if let Some(owner)=app.id.clone() {
                                    let client=client.clone();
                                    let session_gen=state.session_gen;
                                    jobs.spawn(async move {Reply::Autonomy(session_gen,owner.clone(),wire::read(&client,"session.autonomy.get",Scope::Session(owner.clone()),json!({"params":{"sessionID":owner}})).await.map(|mut result|result["data"].take()))});
                                }
                            },
                            Action::Models=>{
                                let client=client.clone();let place=app.location.clone();
                                let location_gen=state.location_gen;
                                jobs.spawn(async move {Reply::Models(location_gen,crate::model::refresh_provider_catalog(&client,&place).await)});
                            }
                            Action::Terminals=>if let Some(owner)=app.id.clone(){
                                let location=app.location.clone();let client=client.clone();
                                let session_gen=state.session_gen;
                                jobs.spawn(async move {Reply::Terminals(session_gen,crate::inspector::list(&client,&owner,&location).await)});
                            },
                            Action::Inspect(pty)=>if let Some(owner)=app.id.clone(){
                                let result = crate::inspector::run(terminal,client,&app.location,&owner,&pty).await;
                                terminal.request_paint(Instant::now());
                                app.presentation_time = None;
                                match result {
                                    Ok(())=>{
                                        app.modal=Modal::None;
                                        transition=Some(Transition::Resume { before_location: None });
                                        break;
                                    }
                                    Err(error)=>app.status(error.to_string(),true),
                                }
                            },
                            Action::Shells=>app.shell_sync.invalidate(),
                            Action::VerifyKill if app.can_write()=>if let (Some(id),Modal::ShellOutput{shell,..})=(app.id.clone(),&app.modal) {
                                let owner=app.shell_serial;
                                let shell=shell.clone();
                                let client=client.clone();
                                let session_gen=state.session_gen;
                                jobs.spawn(async move {let verified=shell::verify(&client,&id,&shell).await; Reply::VerifyKill(session_gen,owner,shell,verified)});
                            },
                            Action::Output=>state.next_output=Instant::now(),
                            Action::Usage(requests)=>usage_jobs(&mut jobs,client,&app.location,requests),
                            Action::Changes=>state.changes_dirty=true,
                            Action::Mcp=>state.needs_mcp=true,
                            Action::Service(requests)=>service_jobs(&mut jobs,client,&app.location,requests),
                            Action::AntigravityLogin=>{
                                let requests=crate::connect::login(terminal,app)?;
                                service_jobs(&mut jobs,client,&app.location,requests);
                            }
                            Action::McpToggle(server,operation)=>{
                                let client=client.clone();let location=app.location.clone();
                                let location_gen=state.location_gen;
                                jobs.spawn(async move {
                                    let result=crate::mcp::toggle_server(&client,&location,&server,operation).await;
                                    Reply::McpToggle(location_gen,server,result)
                                });
                            }
                            Action::History(op)=>{
                                let client=client.clone();let location=app.location.clone();let id=app.id.clone();
                                jobs.spawn(async move {Reply::History(crate::history::perform(&client,&location,id,op).await)});
                            }
                            Action::Clip(clip)=>{
                                let result=terminal.copy(&clip.text);
                                crate::history::copied(app,&clip,result);
                            }
                            Action::Copy(text)=>copy_selection(terminal,app,&text),
                            Action::ClipboardText=>{
                                jobs.spawn(async move {
                                    let result = compio::runtime::spawn_blocking(crate::clipboard::read_text)
                                        .await.map_err(io::Error::from).and_then(|result|result);
                                    Reply::ClipboardText(result)
                                });
                            }
                            Action::Clipboard=>{
                                let serial=app.clipboard_serial;let epoch=app.epoch.clone();let id=app.id.clone();
                                jobs.spawn(async move {
                                    let result = compio::runtime::spawn_blocking(|| crate::clipboard::read_with(crate::clipboard::read))
                                        .await.map_err(io::Error::from).and_then(|result|result);
                                    Reply::Clipboard(serial,epoch,id,result)
                                });
                            }
                            Action::OpenUrl(url)=>{
                                let directory=app.session_directory().to_owned();
                                let remote=app.remote_runtime;
                                jobs.spawn_blocking(move || Reply::Link(crate::services::open_link(&url,std::path::Path::new(&directory),remote)));
                            }
                            Action::Attachment(digest,serial)=>if let Some(id)=app.id.clone() {
                                let client=client.clone();let epoch=app.epoch.clone();
                                jobs.spawn(async move {let result=crate::attachment::read(&client,&id,&digest).await;Reply::Attachment(id,epoch,serial,result)});
                            },
                            Action::Refresh=>{
                                state.sync_retry.reset();
                                state.needs_sync|=app.id.is_some();
                                for (_, read) in &mut state.decision_reads {read.invalidate();}
                                app.fresh &= app.id.is_none();
                                state.needs_forms=true;
                                app.forms_fresh=false;
                            }
                            Action::RefreshForms=>{
                                state.needs_forms=true;
                                app.forms_fresh=false;
                            }
                            Action::Older if !app.paging && state.sync.is_none() && app.fresh=>{
                                if let (Some(id),Some(cursor))=(app.id.clone(),app.transcript.before.clone()) {
                                    let client=client.clone(); app.paging=true;
                                    let session_gen=state.session_gen;
                                    let cache = app.snapshot_cache.clone();
                                    jobs.spawn(async move {let result=read_snapshot(&client,&cache,&id,Some(&cursor),None).await.map(|(page,_)|page);Reply::Older(session_gen,cursor,result)});
                                }
                            }
                            Action::Send(_)=>{},
                            Action::RetrySend if app.can_write()=>{
                                if let Some(session)=app.id.clone() && let Some(receipt)=app.retry_receipt() {
                                    launch_submission(app,&mut jobs,client,state.session_gen,session,receipt,false);
                                }
                            },
                            Action::Create(Some(_))=>{},
                            Action::Create(None) if app.can_write()=>{
                                begin_session_creation(app, &mut jobs, client, state.session_gen, None)?;
                            }
                            Action::Control(identity,call,label)=>{
                                if !app.control_ready(&identity,&call) {app.status("Waiting for fresh state; nothing was sent",false);continue;}
                                if app.uncertain.contains(&identity) {app.status("Outcome is uncertain; this operation will not be repeated",true);continue;}
                                app.track_autonomy_write(&identity);
                                let mutation=if let Identity::ChildAnswer(target)=&identity {
                                    let Some(owner)=app.child_answer_owner.clone().filter(|owner|owner.question.target==*target && app.current_child_answer(owner) && !app.child_answer_blocked()) else {continue;};
                                    let Some(text) = call.request["payload"]["text"].as_str() else { continue; };
                                    Mutation::ChildAnswer { owner, revision: app.child_answer_revision, text: text.to_owned() }
                                } else {Mutation::Control(identity,label)};
                                app.busy=Some(mutation.clone());
                                write(&mut jobs,client,state.session_gen,mutation,call);
                            }
                            Action::Composer(op)=>{
                                let client=client.clone();
                                let session_gen=state.session_gen;
                                jobs.spawn(async move {Reply::Composer(session_gen,crate::composer::perform(&client,op).await)});
                            }
                            Action::Drafting(op)=>{
                                if let crate::drafting::Op::Prediction { session, .. } = &op {
                                    app.prediction.rearm(session);
                                }
                                let client=client.clone();
                                jobs.spawn(async move {Reply::Drafting(crate::drafting::perform(&client,op).await)});
                            }
                            Action::Editor=>crate::drafting::edit_draft(app,terminal),
                            Action::Act(op)=>if let Some(id)=app.id.clone() {
                                let client=client.clone();
                                let session_gen=state.session_gen;
                                let version=crate::actions::goal_version(app,&op);
                                jobs.spawn(async move {let result=crate::actions::perform(&client,&id,&op,version).await;Reply::Act(session_gen,id,op,result)});
                            },
                            Action::Create(None)=>{
                                crate::actions::creation_failed(app);
                                app.status("Waiting for Location or Session state; no Session was created",false);
                            },
                            Action::Home(directory)=>{
                                transition=Some(Transition::Home(directory));
                                break;
                            }
                            Action::Landing=>{
                                transition=Some(Transition::Landing);
                                break;
                            }
                            Action::Projects=>{
                                state.project_reads=state.project_reads.wrapping_add(1);
                                state.project_read_due=true;
                            }
                            Action::InlineProjectWrite(mut write)=>{
                                if let Some((owner,project))=app.inline_projects.as_ref().and_then(|inline| inline.current.as_ref().zip(inline.project_ref())) {
                                    let (owner,project)=(owner.clone(),project.id.clone());
                                    let epoch=app.inline_project_epoch;
                                    let client=client.clone();
                                    jobs.spawn(async move {
                                        let result=crate::projects::execute(&client,&mut write).await;
                                        Reply::InlineProjectWrite(epoch,owner,project,write,result)
                                    });
                                }
                            }
                            Action::MemberExecution(master,execution)=>{
                                let client=client.clone();
                                jobs.spawn(async move {
                                    let result=member_execution::perform(&client,&master,execution).await;
                                    Reply::MemberExecution(master,result)
                                });
                            }
                            Action::ProjectWrite(write)=>{
                                let client=client.clone();
                                jobs.spawn(async move {
                                    let mut write=write;
                                    let result=crate::projects::execute(&client,&mut write).await;
                                    Reply::ProjectWrite(write,result)
                                });
                            }
                            Action::Workspaces(load)=>workspace_jobs(&mut jobs,client,load),
                            Action::Navigate(op)=>{
                                let client=client.clone();
                                let session_gen=state.session_gen;
                                jobs.spawn(async move {Reply::Navigate(session_gen,crate::navigate::perform(&client,op).await)});
                            }
                            Action::System(op)=>{
                                if matches!(op, crate::system::Op::Telemetry(true)) { app.services.telemetry = false; }
                                let client=client.clone();
                                jobs.spawn(async move {Reply::System(crate::system::perform(&client,op).await)});
                            }
                            Action::Skills(op)=>{
                                let client=client.clone();
                                let location_gen=state.location_gen;
                                jobs.spawn(async move {Reply::Skills(location_gen,crate::skills::perform(&client,op).await)});
                            }
                            Action::Suspend=>{
                                app.voice.stop();
                                terminal.background()?;
                            }
                            Action::WorkspaceWrite(write,project,directory)=>{
                                let client=client.clone();let location=app.location.clone();
                                jobs.spawn(async move {
                                    let result=crate::workspaces::write(&client,write,&project,&directory,&location).await;
                                    Reply::WorkspaceWrite(write,project,directory,result)
                                });
                            }
                            _=>{}
                        }
                    }
                }
            },
            result = app.updates.next().fuse() => {
                crate::updates::settle(app, result);
                terminal.request_paint(Instant::now());
            }
            _ = async {
                if poll_remote {
                    remote_poll.tick().await;
                } else {
                    std::future::pending::<()>().await;
                }
            }
            .fuse() => {
                let requests = app.services.remote.refresh();
                service_jobs(&mut jobs, client, &app.location, requests);
            }
            result = async {
                if jobs.is_empty() {
                    std::future::pending().await
                } else {
                    jobs.join_next().await
                }
            }.fuse() => {
                let result = match result {
                    Some(Ok(result)) => result,
                    Some(Err(compio::runtime::JoinError::Cancelled)) => continue,
                    _ => return Ok(Flow::Lost("background job failed")),
                };
                let visible = match &result {
                    Reply::RenderTelemetry | Reply::AttentionInitial | Reply::EditorSocketClosed => false,
                    Reply::Service(response) => !app.services.remote.unchanged(response),
                    Reply::Usage(_) => matches!(app.modal, Modal::Usage(_)),
                    _ => true,
                };
                if visible { terminal.coalesce(); }
                match result {
                    Reply::Uploaded(attempt,result)=>{
                        if app.current_upload(attempt) && result.as_ref().is_err_and(|error| error.kind()==io::ErrorKind::ConnectionAborted) {
                            return Ok(Flow::Lost("upload connection aborted"));
                        }
                        if let Some(call)=app.upload_settled(attempt,result) {
                            write(&mut jobs,client,state.session_gen,Mutation::Admitted,call);
                        }
                    }
                    Reply::ClipboardText(result)=>{
                        match result {
                            Ok(Some(text)) if !text.is_empty() => {
                                let dimensions=terminal.size()?;
                                if let Action::Copy(text)=app.edit(Key::Paste(text),dimensions) {copy_selection(terminal,app,&text);}
                            }
                            Ok(_) => {}
                            Err(error) => app.status(format!("Clipboard read failed: {error}"),true),
                        }
                    }
                    Reply::Clipboard(serial,epoch,id,result)=>{
                        if app.clipboard_pending && app.clipboard_serial == serial {app.clipboard_settled(&epoch,&id,result);}
                    }
                    Reply::Picture(session,digest,result)=>{
                        app.pictures.loaded_for(&session,digest,result);
                    }
                    Reply::Attachment(id,epoch,serial,result)=>{
                        if app.id.as_deref()==Some(&id) && app.epoch==epoch && matches!(app.modal,Modal::AttachmentLoading(current) if current==serial) {
                            match result.and_then(|bytes|crate::attachment::save(&bytes)) {
                                Ok(path)=>{app.modal=Modal::None;app.status(format!("Attachment exported to {}",path.display()),false);},
                                Err(error)=>{app.modal=Modal::Attachments(0);app.status(format!("Attachment export failed: {error}"),true)},
                            }
                        }
                    }
                    Reply::Accounting(session_gen,id,revision,diagnostics,usage,tree)=>{
                        if session_gen != state.session_gen { continue; }
                        state.accounting.active=false;
                        if app.id.as_deref()==Some(id.as_str()) {
                            app.accept_accounting(revision,diagnostics,usage,tree);
                        }
                    }
                    Reply::Mcp(location_gen,result)=>{
                        if location_gen != state.location_gen { continue; }
                        state.reading_mcp=false;
                        match result {
                            Ok(servers)=>app.mcp=servers,
                            Err(error)=>if matches!(app.modal,Modal::Mcp(_)) {crate::actions::toast(app,crate::actions::Variant::Error,None,error,5000);},
                        }
                    }
                    Reply::Service(response)=>{
                        let previous = crate::model::pending_provider(&app.modal);
                        if let Some(request) = crate::services::settle(app,response) {
                            service_jobs(&mut jobs, client, &app.location, vec![request]);
                        }
                        if let Some(serial) = crate::model::pending_provider(&app.modal)
                            && Some(serial) != previous
                        {
                            let client=client.clone();
                            let location=app.location.clone();
                            let location_gen=state.location_gen;
                            jobs.spawn(async move {Reply::ProviderModels(location_gen,serial,crate::model::refresh_provider_catalog(&client,&location).await)});
                        }
                    },
                    Reply::ProviderModels(location_gen,serial,data)=>{
                        if location_gen != state.location_gen { continue; }
                        app.apply_provider_models(serial,data);
                    },
                    Reply::McpToggle(location_gen,server,result)=>{
                        if location_gen != state.location_gen { continue; }
                        if let Modal::Mcp(mcp)=&mut app.modal && mcp.loading.as_deref()==Some(server.as_str()) {mcp.loading=None;}
                        if let Err(error)=result {crate::actions::toast(app,crate::actions::Variant::Error,None,error,5000);}
                        state.needs_mcp=true;
                    }
                    Reply::Todos(session_gen,id,result)=>if session_gen==state.session_gen && app.id.as_deref()==Some(id.as_str()) && let Ok(mut value)=result && let Some(todos)=value["data"].as_array_mut() {
                        app.todos=std::mem::take(todos);
                    },
                    Reply::Chrome(location_gen,data)=>{
                        if location_gen != state.location_gen { continue; }
                        state.reading_chrome = false;
                        if let Some(branch) = data.branch { app.branch = branch; }
                        app.catalog.settle(data.agents.is_some() && data.catalog.is_ok() && data.default.is_some(), data.default);
                        if let Some(agents) = data.agents { app.agents = agents; }
                        match data.catalog { Ok(catalog) => { app.providers = catalog.providers; app.models = catalog.models; }, Err(error) => app.status(format!("Model catalog unavailable: {error}"), true) }
                        if let Some(commands) = data.commands { app.commands = commands; }
                        if let Some(skills) = data.skills { app.skill_catalog = skills; }
                    }
                    Reply::Completion(location, serial, (result, references))=>app.completion_settled(location,serial,result,references),
                    Reply::ProjectBrief(read,result)=>if let Modal::Projects(projects)=&mut app.modal {
                        projects.home.settle(read,result);
                    },
                    Reply::Recall(session_gen,id,result)=>if session_gen==state.session_gen && app.id.as_deref()==Some(id.as_str()) {
                        match result {Ok(mut recall)=>{for mut event in std::mem::take(&mut app.recall.entries) {event["type"]=json!("session.recall.recorded");recall.event(&event);} app.recall=recall;},Err(error)=>app.status(format!("Recall history unavailable: {error}"),true)}
                    },
                    Reply::Link(result)=>match result {
                        Ok(crate::services::OpenLinkOutcome::Opened)=>{}
                        Ok(crate::services::OpenLinkOutcome::RemotePath(path))=>app.status(format!("{path} is on the remote runtime and cannot be opened on this device"),true),
                        Err(error)=>app.status(format!("Could not open link: {error}"),true),
                    },
                    Reply::Editor(directory,result)=>{
                        app.editor_loading=false;
                        if !app.editor_connected && app.location.directory==directory && let Ok(selection)=result {app.update_editor_selection(selection);}
                    },
                    Reply::EditorSocketClosed=>{},
                    Reply::AttentionInitial=>{},
                    Reply::RailSwarm(read, group, master, owner, result)=>{
                        if let Some(swarm)=&mut app.rail_swarm
                            && swarm.read==Some(read) && swarm.group==group && swarm.master==master && swarm.owner==owner
                        {
                            swarm.settle(result);
                            app.rail_blockers.restore(swarm);
                        }
                    }
                    Reply::AttentionProjects(read,result)=>{
                        state.project_read_active=false;
                        if read!=state.project_reads {continue;}
                        if let Modal::Projects(projects)=&mut app.modal {
                            projects.apply(result.clone(),epoch_millis());
                            crate::browse::focus(app);
                        }
                        match result {
                            Ok(snapshot)=>{
                                apply_project_snapshot(app,&snapshot);
                                state.project_snapshot=Some(snapshot);
                            }
                            Err(_)=>{
                                state.project_snapshot=None;
                                app.attention.masters=None;
                                for attention in app.attention.states.values_mut() {attention.masters=None;}
                            }
                        }
                    },
                    Reply::AttentionFailure(id,epoch,generation,event,result)=>{
                        if app.epoch==epoch && let Ok(session)=result && let Some(attention)=app.attention.states.get_mut(&id) {
                            attention.confirm_failure(generation,&event,&session,app.settings.attention(),app.terminal_focused,|effect|app.attention_player.apply(effect));
                        }
                    },
                    Reply::AttentionSettled(id,epoch,generation,completed,result)=>{
                        if app.epoch==epoch && let Some(attention)=app.attention.states.get_mut(&id) {
                            if let Ok(snapshot)=result {
                                attention.finish(generation,completed,&snapshot,app.settings.attention(),app.terminal_focused,|effect|app.attention_player.apply(effect));
                            } else {
                                attention.settlement_failed(generation);
                            }
                        }
                    },
                    Reply::Attention(id,epoch,category,request,event,serial,result)=>{
                        if app.epoch==epoch && let Some(attention)=app.attention.states.get_mut(&id) {
                            let pending=result.ok().and_then(|value|{attention.child=value["attentionSession"]["parentID"].is_string();value["data"].as_array().map(|items|items.iter().any(|item|item["id"]==request && (event["data"]["form"]["sessionID"]!="global" || item["sessionID"]=="global")))});
                            if let Some(pending)=pending {
                                let session=if id.starts_with("global\0") {"global"} else {&id};
                                attention.confirm(session,(&category,&request,&event,serial),pending,app.settings.attention(),app.terminal_focused,|effect|app.attention_player.apply(effect));
                            } else {
                                attention.check_failed(&category,&request,serial);
                            }
                        }
                    },
                    Reply::EditorSent(session_gen,id,epoch,selection,prompt,result)=>{
                        if session_gen != state.session_gen { continue; }
                        if app.receipt.as_ref().is_some_and(|r| r.state == SendState::Queued) {
                            if app.id.as_deref() == Some(id.as_str()) && app.epoch == epoch {
                                app.busy = None;
                                match result {
                                    Ok(_) => {
                                        if app.editor_selection.as_ref().is_some_and(|latest| same_editor_selection(latest, &selection)) {
                                            app.editor_sent = true;
                                        }
                                        if let Some(receipt) = app.receipt.as_mut() {
                                            receipt.prompt.editor_done = true;
                                        }
                                    }
                                    Err(_) => {
                                        app.schedule_send_retry(Instant::now());
                                    }
                                }
                            }
                        } else if let Some(prompt)=editor_settled(app,&id,&epoch,&selection,*prompt,result) {
                            admit(app,&mut jobs,client,state.session_gen,prompt)?;
                        }
                    },
                    Reply::InlineProjectWrite(epoch,owner,project,write,result)=>{
                        let open=app.inline_projects.as_mut().filter(|inline| {
                            app.inline_project_epoch==epoch && inline.current.as_deref()==Some(owner.as_str())
                                && inline.project_ref().is_some_and(|inline| inline.id==project)
                        }).and_then(|inline| inline.settle(&write,result));
                        state.project_reads=state.project_reads.wrapping_add(1);
                        state.project_read_due=true;
                        if let Some(id)=open {
                            app.composer.tab=None;
                            if app.id.as_ref()!=Some(&id) {transition=Some(Transition::Switch(id));}
                        }
                    }
                    Reply::MemberExecution(master,result)=>app.settle_member_execution(&master,result),
                    Reply::ProjectWrite(write,result)=>{
                        let open=if let Modal::Projects(projects)=&mut app.modal {projects.settle(&write,result)} else {None};
                        state.project_reads=state.project_reads.wrapping_add(1);
                        state.project_read_due=true;
                        if let Some(id)=open {
                            app.modal=Modal::None;
                            if app.id.as_ref()!=Some(&id) {transition=Some(Transition::Switch(id));}
                        }
                    }
                    Reply::Inventory(generation,more,result)=>if let Modal::Workspaces(workspaces)=&mut app.modal {
                        let details=terminal.size()?.0>=120;
                        if let Some(recent)=workspaces.apply_page(generation,more,result,details) {
                            workspace_jobs(&mut jobs,client,crate::workspaces::Load{page:None,recent:Some(recent)});
                        }
                    },
                    Reply::Recent(generation,directory,result)=>if let Modal::Workspaces(workspaces)=&mut app.modal {
                        workspaces.apply_recent(generation,directory,result);
                    },
                    Reply::Usage(response)=>if let Modal::Usage(usage)=&mut app.modal {
                        usage_jobs(&mut jobs,client,&app.location,usage.apply(response));
                    },
                    Reply::WorkspaceWrite(write,project,directory,result)=>crate::workspaces::settle(app,write,(&project,&directory),result),
                    Reply::Autonomy(session_gen,owner,result)=>{
                        if session_gen != state.session_gen || app.id.as_ref() != Some(&owner) { continue; }
                        match result {Ok(value)=>{
                            app.apply_autonomy(value);
                        },Err(error)=>app.status(error.to_string(),true)}
                    }
                    Reply::AutonomyDefaults(revision,result)=>{
                        if revision==app.autonomy_defaults_revision {
                            match result {
                                Ok(value)=>{
                                    app.reconcile_autonomy_defaults(&value);
                                    app.autonomy_defaults=value;
                                }
                                Err(error)=>app.status(error.to_string(),true),
                            }
                        }
                    }
                    Reply::Models(location_gen,result)=>if location_gen==state.location_gen && matches!(app.modal,Modal::Models{..}) {
                        match result {Ok(catalog)=>{app.models=catalog.models;app.providers=catalog.providers},Err(error)=>app.status(error.to_string(),true)}
                    },
                    Reply::Terminals(session_gen,result)=>if session_gen==state.session_gen && matches!(app.modal,Modal::Terminals(_)) {
                        match result {Ok(items)=>app.terminals=items,Err(error)=>app.status(error.to_string(),true)}
                    },
                    Reply::Shells(owner,result)=>app.settle_shells(owner,result),
                    Reply::VerifyKill(session_gen,owner,shell,result)=>{
                        if session_gen!=state.session_gen || owner!=app.shell_serial || !matches!(&app.modal,Modal::ShellOutput{shell:current,..} if current.id==shell.id && current.owner==shell.owner) {continue;}
                        if !app.can_write() {app.status("Shell stop was not sent",true);continue;}
                        let Ok(info)=result else {app.status("Shell ownership could not be verified",true);continue;};
                        if wire::field(&info,"status")!=Some("running") {state.next_output=Instant::now();continue;}
                        let identity=Identity::KillShell(shell.owner.clone(),shell.id.clone());
                        if app.uncertain.contains(&identity) {app.status("Shell stop was not confirmed",true);continue;}
                        app.shell_serial+=1;
                        let mutation=Mutation::Control(identity,"Stop shell");
                        app.busy=Some(mutation.clone());
                        write(&mut jobs,client,state.session_gen,mutation,Call { operation:"shell.remove",scope:Scope::Location(shell.location),request:json!({"query":{},"params":{"id":shell.id}}) });
                    }
                    Reply::Output(session_gen,owner,result)=>{
                        if session_gen != state.session_gen { continue; }
                        if state.loading_shell==Some(owner) {state.loading_shell=None;}
                        if owner!=app.shell_serial {continue;}
                        if let Modal::ShellOutput{shell,text,ansi,cursor,..}=&mut app.modal {
                            match result {
                                Ok(page)=>{
                                    shell.info=page.info;
                                    shell::append_tail(text,&ansi.plain(&page.text));
                                    *cursor=page.cursor;
                                    app.shell_notice.clear();
                                    state.next_output=Instant::now()+if page.more {Duration::ZERO} else if shell.status()=="running" {Duration::from_secs(1)} else {Duration::from_secs(86400)};
                                }
                                Err(error)=>{app.shell_notice=format!("{error} · r retry");state.next_output=Instant::now()+Duration::from_secs(86400);}
                            }
                        }
                    }
                    Reply::Changes(session_gen,result)=>{
                        if session_gen != state.session_gen { continue; }
                        state.reading_changes=false;
                        app.changes_result(result);
                    }
                    Reply::SyncSnapshot(serial,result)=>{
                        if SessionSync::accepts(&mut state.sync, serial).is_none() { continue; }
                        let Some(id)=app.id.clone() else { continue; };
                        let epoch=app.epoch.clone();
                        let result = result.and_then(|(value, recovered_older)| {
                            if !matches_location(&value["session"], &app.location)
                                && let Some(actual) = session_location(&value["session"])
                            {
                                on_location_changed(app, &mut state, &mut jobs, client, actual);
                            }
                            if recovered_older.is_some() {
                                app.establish_covered_snapshot(value, &epoch, &id, recovered_older)
                            } else {
                                app.establish_snapshot(value, &epoch, &id)
                            }
                        });
                        match result {
                            Ok(())=>{
                                state.sync_retry.reset();
                                state.accounting.dirty=true;
                                if let Some(sync)=SessionSync::accepts(&mut state.sync, serial) {
                                    sync.snapshot=true;
                                    if !state.buffered.gap
                                        && !state.needs_sync
                                        && let Some(autonomy)=sync.ready_autonomy()
                                    {
                                        app.establish_autonomy(autonomy.clone());
                                    }
                                }
                            }
                            Err(error)=>{
                                state.sync=None;
                                app.session_sync_error=Some(error.to_string());
                                state.buffered=Backlog::default();
                                state.sync_retry.failed(Instant::now(), error.kind());
                            }
                        }
                    }
                    Reply::SyncAutonomy(serial,result)=>{
                        if let Some(sync)=SessionSync::accepts(&mut state.sync, serial) {
                            sync.autonomy=Some(result);
                            if !state.buffered.gap
                                && !state.needs_sync
                                && let Some(autonomy)=sync.ready_autonomy()
                            {
                                app.establish_autonomy(autonomy.clone());
                            }
                        }
                    }
                    Reply::SyncControls(serial,result)=>{
                        if let Some(sync)=SessionSync::accepts(&mut state.sync, serial) {
                            sync.controls=Some(result);
                        }
                    }
                    Reply::Decisions(session_gen,kind,result)=>{
                        if session_gen != state.session_gen { continue; }
                        if let Some((_, read)) = state.decision_reads.iter_mut().find(|(source, _)| *source == kind)
                            && let Some(decisions) = read.settle(result)
                        {
                            app.establish_decisions(kind, decisions);
                        }
                    }
                    Reply::Forms(location_gen,result)=>{
                        if location_gen != state.location_gen { continue; }
                        state.reading_forms=false;
                        if !state.needs_forms {
                            app.settle_location_forms(result);
                        }
                    }
                    Reply::Older(session_gen,cursor,result)=>{
                        if session_gen != state.session_gen { continue; }
                        app.paging=false;
                        let mut loaded=false;
                        if let Some(id)=&app.id {
                            match result.and_then(|page|app.transcript.older(id,&app.epoch,&cursor,page)) {
                                Ok(true)=>{loaded=true;crate::browse::paged(app,true);app.status("Older messages loaded",false)},
                                Ok(false)=>{},
                                Err(error)=>{crate::browse::paged(app,false);app.status(format!("{error} · Page Up to retry the read"),true)},
                            }
                        }
                        crate::find::paged(app, loaded);
                        match crate::actions::paged(app,loaded) {
                            crate::actions::Next::Act(op)=>if let Some(id)=app.id.clone() {
                                let client=client.clone();
                                let version=crate::actions::goal_version(app,&op);
                                jobs.spawn(async move {let result=crate::actions::perform(&client,&id,&op,version).await;Reply::Act(session_gen,id,op,result)});
                            },
                            crate::actions::Next::Older=>if let (Some(id),Some(cursor))=(app.id.clone(),app.transcript.before.clone()) {
                                let client=client.clone(); app.paging=true;
                                let cache = app.snapshot_cache.clone();
                                jobs.spawn(async move {let result=read_snapshot(&client,&cache,&id,Some(&cursor),None).await.map(|(page,_)|page);Reply::Older(session_gen,cursor,result)});
                            },
                            _=>{}
                        }
                        if crate::navigate::paged(app,loaded) && !app.paging && let (Some(id),Some(cursor))=(app.id.clone(),app.transcript.before.clone()) {
                            let client=client.clone(); app.paging=true;
                            let cache = app.snapshot_cache.clone();
                            jobs.spawn(async move {let result=read_snapshot(&client,&cache,&id,Some(&cursor),None).await.map(|(page,_)|page);Reply::Older(session_gen,cursor,result)});
                        }
                    }
                    Reply::Navigate(session_gen,outcome)=>{
                        if session_gen != state.session_gen { continue; }
                        if let Some(id)=crate::navigate::apply(app,outcome) {transition=Some(Transition::Switch(id));}
                    },
                    Reply::FrontendManifest(location_gen, location, manifest) => {
                        if location_gen != state.location_gen { continue; }
                        if let Some(manifest) = manifest {
                            app.accept_frontend_manifest(&location, manifest);
                        }
                        next_frontend_manifest(
                            &mut jobs, client, state.location_gen, &app.location, app.frontend_package_cache.as_deref(), &mut state.frontend_specs,
                        );
                    }
                    Reply::System(outcome)=>state.needs_chrome|=crate::system::apply(app,outcome),
                    Reply::RenderTelemetry => render_telemetry.pending = false,
                    Reply::Skills(location_gen,outcome)=>if location_gen==state.location_gen {crate::skills::apply(app,outcome);},
                    Reply::Switcher(location_gen,outcome)=>{
                        if location_gen != state.location_gen { continue; }
                        let activity=matches!(outcome,crate::switcher::Outcome::Activity(_));
                        if activity {state.activity_reading=false;}
                        if activity && std::mem::take(&mut state.activity_dirty) {
                            if let crate::switcher::Outcome::Activity(partial) = outcome {
                                crate::switcher::apply_stale_activity(app, partial);
                            }
                            if matches!(app.modal,Modal::Sessions(_)) {
                                refresh_switcher(&mut state,&mut jobs,client,app,false);
                            }
                        } else if crate::switcher::apply(app,outcome) {
                            refresh_switcher(&mut state,&mut jobs,client,app,true);
                        }
                    },
                    Reply::Meeting(outcome)=>{
                        if let Some(id)=crate::meeting::apply(app,outcome) {
                            transition=Some(Transition::Created(id));
                        }
                    }
                    Reply::DotThread(outcome)=>{
                        if let Some(op)=crate::dot_thread::apply(app,outcome) {
                            let client=client.clone(); let location=app.location.clone();
                            jobs.spawn(async move {Reply::DotThread(crate::dot_thread::perform(&client,&location,op).await)});
                        }
                    }
                    Reply::Integrations(location_gen,result)=>if location_gen==state.location_gen && let Some(requests)=app.integrations(result) {
                        service_jobs(&mut jobs,client,&app.location,requests);
                    },
                    Reply::Composer(session_gen,outcome)=>if session_gen==state.session_gen {crate::composer::apply(app,outcome);},
                    Reply::Drafting(crate::drafting::Outcome::RemovedCopy(target, force, result))=>{
                        match crate::drafting::removal_response(app,*target,force,result) {
                            crate::drafting::Removed::None=>{},
                            crate::drafting::Removed::Home(directory)=>transition=Some(Transition::Home(directory)),
                            crate::drafting::Removed::Reload(op)=>{
                                let client=client.clone();
                                jobs.spawn(async move {Reply::Drafting(crate::drafting::perform(&client,op).await)});
                            }
                        }
                    }
                    Reply::Drafting(crate::drafting::Outcome::Copy(response))=>{
                        let before=app.location.clone();
                        if let Some(op)=crate::drafting::copy_response(app,*response) {
                            let client=client.clone();
                            jobs.spawn(async move {Reply::Drafting(crate::drafting::perform(&client,op).await)});
                        } else if let Some(prompt) = app.take_home_copy_prompt() {
                            let next = if app.has_unsent_submissions() { None } else { Some(prompt) };
                            begin_session_creation(app, &mut jobs, client, state.session_gen, next)?;
                        } else if app.location!=before {
                            transition=Some(Transition::Resume { before_location: Some(before) });
                        }
                    }
                    Reply::Drafting(outcome)=>{
                        crate::drafting::apply(app,outcome);
                        if let Some(id)=crate::drafting::destination(app) {transition=Some(Transition::Switch(id));}
                    }
                    Reply::History(done)=>if let Some(clip)=crate::history::settle(app,done) {
                        let result=terminal.copy(&clip.text);
                        crate::history::copied(app,&clip,result);
                    },
                    Reply::Act(session_gen,id,op,result)=>{
                        if session_gen != state.session_gen { continue; }
                        state.needs_sync|=crate::actions::settle(app,&id,op,result);
                        if let Some(id)=crate::actions::destination(app) {transition=Some(Transition::Switch(id));}
                    }
                    Reply::List(location_gen,result)=>{
                        if location_gen != state.location_gen { continue; }
                        state.listing=false;
                        app.settle_sessions(result);
                    }
                    Reply::Write(session_gen,Mutation::ChildAnswer { owner, revision, text }, _, result)=>{
                        if session_gen != state.session_gen { continue; }
                        state.needs_sync |= app.settle_child_answer(&owner, revision, &text, result);
                    }
                    Reply::Write(session_gen,Mutation::SwitchModel,_,result)=>{
                        if session_gen != state.session_gen { continue; }
                        app.settle_model_switch(result);
                        state.needs_sync=true;
                    }
                    Reply::Write(session_gen,mutation,form_location,result)=>{
                        if let Some(location) = &form_location {
                            if location != &state.bound_location { continue; }
                            app.forms_fresh=false;
                            state.needs_forms=true;
                        }
                        if session_gen != state.session_gen { continue; }
                        if matches!(mutation, Mutation::Control(Identity::Decision(_), _)) && app.busy.as_ref() != Some(&mutation) { continue; }
                        app.busy=None;
                        if form_location.is_none() && app.id.is_some() {state.needs_sync|=!matches!(mutation,Mutation::Admitted)&&result.is_ok();}
                        match (mutation,result) {
                            (Mutation::Create(_),Ok(result))=>{
                                if matches_location(&result["data"],&app.location) && let Some(id)=wire::field(&result["data"],"id") {
                                    app.pending_create_retry_at=None;
                                    app.pending_create_retries=0;
                                    if app.id.is_none() {
                                        let changes = home_autonomy_changes(&app.home_autonomy);
                                        if !changes.is_empty() {
                                            app.setup_autonomy.insert(id.into(), changes);
                                        }
                                    }
                                    app.saved_previews
                                        .insert(id.to_owned(), result["data"].clone());
                                    crate::actions::created(app,id);
                                    transition=Some(Transition::Created(id.to_owned()));
                                } else if app.has_unsent_submissions() {
                                    crate::actions::creation_failed(app);
                                    let delay = send_retry_backoff(app.pending_create_retries);
                                    app.pending_create_retries = app.pending_create_retries.saturating_add(1);
                                    app.pending_create_retry_at = Some(Instant::now() + delay);
                                } else {
                                    crate::actions::creation_failed(app);
                                    app.uncertain.insert(create_identity(&app.location));
                                    app.auto_prompt=None;
                                    app.status("Session creation was not confirmed; inspect the Session list",true);
                                }
                            }
                            (Mutation::Create(identity),Err(error))=>{
                                crate::actions::creation_failed(app);
                                if app.has_unsent_submissions() {
                                    let delay = send_retry_backoff(app.pending_create_retries);
                                    app.pending_create_retries = app.pending_create_retries.saturating_add(1);
                                    app.pending_create_retry_at = Some(Instant::now() + delay);
                                } else {
                                    if matches!(error,Settlement::Unknown) {app.uncertain.insert(identity);}
                                    app.auto_prompt=None;
                                    app.status(format!("Session creation {}",error.description()),true);
                                }
                            }
                            (mutation @ (Mutation::Admitted|Mutation::Woken),result)=>{
                                state.needs_sync |= app.settle_prompt(matches!(mutation,Mutation::Woken),result);
                            }
                            (Mutation::Control(identity,label),Ok(result))=>{
                                app.settle_pending_edit(&identity,true);
                                app.autonomy_writes.remove(&identity);
                                if matches!(&identity,Identity::Autonomy(..)) {
                                    app.apply_autonomy(result["data"].clone());
                                }
                                if matches!(&identity,Identity::AutonomyDefault(..)) {
                                    app.autonomy_defaults_revision=app.autonomy_defaults_revision.wrapping_add(1);
                                    app.autonomy_defaults=result["data"].clone();
                                }
                                if let Identity::Decision(id)=&identity {
                                    if form_location.is_none()
                                        && let Some((_, read)) = state.decision_reads.iter_mut().find(|(kind, _)| *kind == id.kind)
                                    {
                                        read.invalidate();
                                    }
                                    app.decisions.retain(|request| request.identity != *id);
                                    app.decision_settled(id);
                                }
                                if matches!(&identity,Identity::Agent(..)) {app.preferred_agents.remove(&app.id);}
                                if form_location.is_none() {app.status(format!("{label} accepted"),false);}
                            }
                            (Mutation::Control(identity,label),Err(error))=>{
                                app.settle_pending_edit(&identity,false);
                                if app.has_unsent_submissions() && matches!(&identity, Identity::Agent(..)) {
                                    app.schedule_send_retry(Instant::now());
                                    state.needs_sync |= app.id.is_some();
                                    continue;
                                }
                                if matches!(&identity,Identity::Agent(..)|Identity::Autonomy(..)) {app.auto_prompt=None;}
                                if let Identity::Decision(id) = &identity
                                    && !app.decisions.iter().any(|request| request.identity == *id)
                                {
                                    continue;
                                }
                                if let Identity::Decision(id) = &identity
                                    && let Some(draft) = app.decision_draft.as_mut()
                                        .filter(|draft| &draft.request.identity == id)
                                        .or_else(|| app.review_drafts.get_mut(id))
                                {
                                    draft.feedback = Some((format!("{label} {}", error.description()), true));
                                }
                                if matches!(error,Settlement::Unknown) {
                                    app.mark_autonomy_uncertain(&identity);
                                    if form_location.is_none()
                                        && let Identity::Decision(id) = &identity
                                        && let Some((_, read)) = state.decision_reads.iter_mut().find(|(kind, _)| *kind == id.kind)
                                    {
                                        read.invalidate();
                                    }
                                    if matches!(&identity, Identity::Autonomy(..)) {
                                        app.fresh=false;
                                        state.sync=None;
                                        state.buffered=Backlog::default();
                                    }
                                    app.uncertain.insert(identity);
                                } else {
                                    app.autonomy_writes.remove(&identity);
                                }
                                if form_location.is_none() {
                                    state.needs_sync|=app.id.is_some();
                                    app.status(format!("{label} {}",error.description()),true);
                                }
                            }
                            (Mutation::SwitchModel | Mutation::ChildAnswer { .. } | Mutation::EditorContext(_), _) => unreachable!(),
                        }
                    }
                }
            }
        }
        if let Some(transition) = transition {
            if let Some(flow) =
                apply_transition(terminal, app, client, &mut jobs, &mut state, transition).await?
            {
                return Ok(flow);
            }
            feed.set_sessions(desired_sessions(app));
            terminal.request_paint(Instant::now());
        }
    }
}

pub(crate) fn epoch_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

fn usage_jobs(
    jobs: &mut JoinSet<Reply>,
    client: &Client,
    location: &Location,
    requests: impl IntoIterator<Item = crate::usage::Request>,
) {
    for request in requests {
        let client = client.clone();
        let location = location.clone();
        jobs.spawn(
            async move { Reply::Usage(crate::usage::read(&client, &location, request).await) },
        );
    }
}

fn service_jobs(
    jobs: &mut JoinSet<Reply>,
    client: &Client,
    location: &Location,
    requests: Vec<crate::services::Request>,
) {
    for request in requests {
        let client = client.clone();
        let location = location.clone();
        jobs.spawn(async move {
            Reply::Service(crate::services::perform(&client, &location, request).await)
        });
    }
}

fn workspace_jobs(jobs: &mut JoinSet<Reply>, client: &Client, load: crate::workspaces::Load) {
    if let Some(page) = load.page {
        let client = client.clone();
        jobs.spawn(async move {
            let result = crate::workspaces::page(&client, &page).await;
            Reply::Inventory(page.generation, page.cursor.is_some(), result)
        });
    }
    if let Some((generation, directory)) = load.recent {
        let client = client.clone();
        jobs.spawn(async move {
            let result = crate::workspaces::recent(&client, &directory).await;
            Reply::Recent(generation, directory, result)
        });
    }
}

fn desired_sessions(app: &App) -> BTreeSet<String> {
    let mut desired = BTreeSet::new();
    let mut insert = |id: &str| {
        if !id.is_empty() && id != "global" {
            desired.insert(id.to_owned());
        }
    };
    if let Some(id) = app.id.as_deref() {
        insert(id);
    }
    if let Some(owner) = &app.child_answer_owner {
        insert(&owner.session);
        insert(&owner.question.target.child);
    }
    if let Some(draft) = &app.decision_draft {
        if let Some(owner) = draft.request.identity.owner_session() {
            insert(owner);
        }
        if let Some(child) = draft.request.identity.child_session() {
            insert(child);
        }
    }
    desired
}

fn is_index_notice(event: &Value) -> bool {
    wire::field(event, "kind").is_some_and(|kind| kind.starts_with("INDEX_NOTICE_"))
        && event.get("data").is_none()
}

fn strip_event_version(raw: &str) -> &str {
    match raw.rsplit_once('.') {
        Some((prefix, suffix))
            if !prefix.is_empty()
                && !suffix.is_empty()
                && suffix.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            prefix
        }
        _ => raw,
    }
}

fn normalize_index_notice(notice: &Value, epoch: &str) -> Value {
    let notice_kind = wire::field(notice, "kind").unwrap_or_default();
    let event_type = wire::field(notice, "event_type")
        .map(strip_event_version)
        .unwrap_or_else(|| {
            match (
                notice_kind,
                wire::field(notice, "state"),
                wire::field(notice, "attention_need"),
            ) {
                ("INDEX_NOTICE_SESSION_STATE", Some("INDEX_SESSION_STATE_RUNNING"), _) => {
                    "session.execution.started"
                }
                ("INDEX_NOTICE_SESSION_STATE", Some("INDEX_SESSION_STATE_IDLE"), _) => {
                    "session.execution.succeeded"
                }
                ("INDEX_NOTICE_SESSION_STATE", Some("INDEX_SESSION_STATE_COMPLETED"), _) => {
                    "session.work.completed"
                }
                ("INDEX_NOTICE_SESSION_STATE", Some("INDEX_SESSION_STATE_FAILED"), _) => {
                    "session.execution.failed"
                }
                ("INDEX_NOTICE_SESSION_LIFECYCLE", Some("INDEX_SESSION_STATE_DELETED"), _) => {
                    "session.deleted"
                }
                ("INDEX_NOTICE_SESSION_LIFECYCLE", _, _) => "session.updated",
                ("INDEX_NOTICE_GLOBAL_FORM", Some("INDEX_SESSION_STATE_ATTENTION"), _) => {
                    "form.created"
                }
                ("INDEX_NOTICE_GLOBAL_FORM", _, _) => "form.replied",
                (
                    "INDEX_NOTICE_ATTENTION",
                    Some("INDEX_SESSION_STATE_ATTENTION"),
                    Some("PERMISSION"),
                ) => "permission.asked",
                (
                    "INDEX_NOTICE_ATTENTION",
                    Some("INDEX_SESSION_STATE_ATTENTION"),
                    Some("QUESTION"),
                ) => "question.asked",
                (
                    "INDEX_NOTICE_ATTENTION",
                    Some("INDEX_SESSION_STATE_ATTENTION"),
                    Some("REVIEW"),
                ) => "guardrail.asked",
                ("INDEX_NOTICE_TASK", _, _) => "session.task.updated",
                ("INDEX_NOTICE_COORDINATION", _, _) => "coordination.updated",
                ("INDEX_NOTICE_QUOTA_PACE", _, _) => "provider.quota.pace",
                ("INDEX_NOTICE_USAGE_UPDATED", _, _) => "session.usage.updated",
                ("INDEX_NOTICE_MCP_INVALIDATED", _, _) => "mcp.status.changed",
                ("INDEX_NOTICE_CHROME_INVALIDATED", _, _) => "session.interaction.changed",
                ("INDEX_NOTICE_PROJECT_INVALIDATED", _, _) => "vcs.branch.updated",
                ("INDEX_NOTICE_SHELL_CHANGED", _, _) => "shell.exited",
                ("INDEX_NOTICE_PTY_CHANGED", _, _) => "pty.updated",
                _ => "",
            }
        });
    let session_id = wire::field(notice, "session_id");
    let root_session_id = wire::field(notice, "root_session_id").or_else(|| {
        event_type
            .starts_with("guardrail.")
            .then_some(session_id)
            .flatten()
    });
    let request_id = wire::field(notice, "request_id");
    let detail = wire::field(notice, "detail");
    let secondary_detail = wire::field(notice, "secondary_detail");
    let title = wire::field(notice, "title");
    let is_global_form = notice_kind == "INDEX_NOTICE_GLOBAL_FORM";

    let mut data = serde_json::Map::new();
    if is_global_form {
        if event_type == "form.created" {
            let mut form = serde_json::Map::new();
            form.insert("sessionID".into(), json!("global"));
            if let Some(id) = request_id {
                form.insert("id".into(), json!(id));
            }
            if let Some(title) = title {
                form.insert("title".into(), json!(title));
            }
            data.insert("form".into(), Value::Object(form));
        } else {
            data.insert("sessionID".into(), json!("global"));
            if let Some(id) = request_id {
                data.insert("id".into(), json!(id));
            }
        }
    } else {
        if let Some(session_id) = session_id {
            data.insert("sessionID".into(), json!(session_id));
        }
        if let Some(root) = root_session_id {
            data.insert("rootSessionID".into(), json!(root));
        }
        if event_type == "form.created" {
            let mut form = serde_json::Map::new();
            if let Some(session_id) = session_id {
                form.insert("sessionID".into(), json!(session_id));
            }
            if let Some(id) = request_id {
                form.insert("id".into(), json!(id));
            }
            if let Some(title) = title {
                form.insert("title".into(), json!(title));
            }
            data.insert("form".into(), Value::Object(form));
        } else if matches!(
            event_type,
            "permission.asked" | "question.asked" | "guardrail.asked"
        ) || event_type.starts_with("form.")
        {
            if let Some(id) = request_id {
                data.insert("id".into(), json!(id));
            }
        } else if let Some(id) = request_id {
            data.insert("requestID".into(), json!(id));
            data.insert("id".into(), json!(id));
        }
    }

    if event_type == "session.status" {
        let status = match wire::field(notice, "state") {
            Some("INDEX_SESSION_STATE_RUNNING") => Some("busy"),
            Some("INDEX_SESSION_STATE_IDLE") => Some("idle"),
            _ => None,
        };
        if let Some(status) = status {
            data.insert("status".into(), json!({"type": status}));
        }
    }
    if notice["task_completed"] == true {
        data.insert("taskCompleted".into(), json!(true));
    }
    if event_type == "session.execution.failed"
        && let Some(message) = detail
    {
        data.insert("error".into(), json!({"message": message}));
    }
    if event_type == "session.execution.interrupted"
        && let Some(reason) = detail
    {
        data.insert("reason".into(), json!(reason));
    }
    if event_type == "session.task.updated" {
        let mut change = serde_json::Map::new();
        if let Some(status) = detail {
            change.insert("type".into(), json!(status));
        }
        if let Some(parent) = wire::field(notice, "parent_id") {
            data.insert("parentID".into(), json!(parent));
            change.insert("parentID".into(), json!(parent));
        }
        if !change.is_empty() {
            data.insert("change".into(), Value::Object(change));
        }
    }
    if event_type == "provider.quota.pace" {
        let heading = title.unwrap_or("Quota");
        data.insert("title".into(), json!(heading));
        let body = title
            .or(secondary_detail)
            .or(detail)
            .unwrap_or("Quota pace alert");
        data.insert("body".into(), json!(body));
    }

    let mut normalized = serde_json::Map::new();
    normalized.insert("type".into(), json!(event_type));
    normalized.insert("sourceEpoch".into(), json!(epoch));
    if event_type == "provider.quota.pace" {
        let id = format!(
            "quota:{}:{}:{}",
            detail.unwrap_or_default(),
            secondary_detail.unwrap_or_default(),
            notice["updated_ms"].as_u64().unwrap_or(0)
        );
        normalized.insert("id".into(), json!(id));
    }
    if let Some(created) = notice["updated_ms"].as_u64() {
        normalized.insert("created".into(), json!(created));
    }
    if let (Some(session_id), Some(seq)) = (session_id, notice["durable_seq"].as_u64()) {
        normalized.insert(
            "durable".into(),
            json!({"aggregateID": session_id, "seq": seq}),
        );
    }
    if let Some(directory) = wire::field(notice, "directory") {
        let mut location = serde_json::Map::new();
        location.insert("directory".into(), json!(directory));
        if let Some(workspace) = wire::field(notice, "workspace_id") {
            location.insert("workspaceID".into(), json!(workspace));
        }
        normalized.insert("location".into(), Value::Object(location));
    }
    normalized.insert("data".into(), Value::Object(data));
    Value::Object(normalized)
}

fn notification_event(app: &mut App, event: &Value) {
    if !app.settings.builtin_enabled("internal:notifications") {
        return;
    }
    if app.attention.event(
        app.settings.attention(),
        event,
        app.terminal_focused,
        |effect| app.attention_player.apply(effect),
    ) && let Some(body) = event["data"]["body"].as_str()
    {
        let title = event["data"]["title"].as_str().unwrap_or("Quota");
        crate::actions::toast(
            app,
            crate::actions::Variant::Warning,
            Some(title),
            body,
            5000,
        );
    }
}

fn apply_event(app: &mut App, event: &Value, needs_sync: &mut bool) -> bool {
    let Some(id) = app.id.as_deref() else {
        return true;
    };
    let kind = wire::field(event, "type").unwrap_or_default();
    let was_running = app.transcript.running;
    let observed = app.transcript.observed_execution();
    let result = app.transcript.event(id, &app.epoch, event);
    if kind == "session.execution.started"
        && result != Event::WrongEpoch
        && (result != Event::Ignored || was_running != app.transcript.running)
    {
        app.uncertain.remove(&Identity::Interrupt(id.to_owned()));
    }
    match result {
        Event::WrongEpoch => return false,
        Event::Resnapshot => {
            *needs_sync = true;
            app.fresh = false;
        }
        Event::Applied | Event::Ignored
            if kind == "session.autonomy.updated"
                && event["durable"]["aggregateID"].as_str() == Some(id)
                && event["sourceEpoch"].as_str() == Some(&app.epoch) =>
        {
            let data = &event["data"];
            let mut state = data["state"].clone();
            if data["sessionID"].as_str() == Some(id)
                && state.is_object()
                && data["revision"].as_u64() > app.autonomy["revision"].as_u64()
            {
                *needs_sync |= data["effectiveChanged"] == true
                    || ["permissions", "guardrails", "answers", "defer", "execution"]
                        .iter()
                        .any(|key| app.autonomy[*key] != state[*key]);
                state["effective"] = app.autonomy["effective"].clone();
                state["revision"] = data["revision"].clone();
                app.apply_autonomy(state);
            }
        }
        _ => {}
    }
    if kind == "session.execution.failed" && app.transcript.observed_execution() > observed {
        let message = wire::field(&event["data"]["error"], "message")
            .filter(|message| !message.trim().is_empty())
            .unwrap_or("The Session stopped without a reported error message.");
        crate::actions::toast(
            app,
            crate::actions::Variant::Error,
            Some("Session failed"),
            crate::terminal::safe_multiline(message),
            5000,
        );
    }
    if result != Event::Ignored || kind == "form.created" {
        app.recall.event(event);
    }
    if kind == "session.autonomy.updated" {
        crate::actions::reconcile_goal_draft(app);
    }
    app.reconcile_receipt(false);
    true
}

fn create_identity(location: &Location) -> Identity {
    Identity::Create(format!(
        "{}\0{}",
        location.directory,
        location.workspace_id.as_deref().unwrap_or_default()
    ))
}

fn home_autonomy_changes(home: &Value) -> VecDeque<Value> {
    let mut changes = VecDeque::new();
    if ["permissions", "guardrails", "answers"]
        .iter()
        .any(|&cat| home[cat] != "manual")
    {
        changes.push_back(json!({
            "permissions": home["permissions"],
            "guardrails": home["guardrails"],
            "answers": home["answers"],
        }));
    }
    if crate::chrome::execution_mode(home) == "full_access" {
        changes.push_back(json!({"execution": "full_access"}));
    }
    changes
}

#[cfg(test)]
mod oracle;
#[cfg(test)]
mod review_dialog_tests;

#[cfg(test)]
mod decision_dock_design_tests;

#[cfg(test)]
mod sheet_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_tui_workspaces_refreshes_relative_time_without_motion() {
        let mut app = crate::browse::sample();
        app.presentation_time = Some(120_020);
        app.settings.update(&["animations"], json!(false)).unwrap();
        let (mut workspaces, _) = crate::workspaces::Workspaces::new();
        let entry = crate::workspaces::Entry::parse(&json!({
            "projectID":"proj","projectWorktree":"/fixture","directory":"/fixture",
            "sessions":1,"timeActive":60_000,"available":true
        }))
        .unwrap();
        workspaces.apply_page(1, false, Ok((vec![entry], None)), false);
        app.modal = Modal::Workspaces(Box::new(workspaces));
        let now = Instant::now();
        assert_eq!(
            next_visual(&app, (160, 40), now),
            Some(now + Duration::from_millis(59_980))
        );
    }

    #[test]
    fn review_tui_running_child_keeps_elapsed_time_on_idle_parent() {
        let mut app = crate::browse::sample();
        app.presentation_time = Some(10_020);
        app.settings.update(&["animations"], json!(false)).unwrap();
        app.sheets.view = crate::sheet::View::Focus;
        app.rail.open = true;
        app.rail.toggle_section(crate::rail::Section::Subagents);
        let parent = app.id.clone().unwrap();
        crate::composer::apply(
            &mut app,
            crate::composer::Outcome::Tasks(
                parent.clone(),
                true,
                0,
                Ok((
                    json!({"data":[{
                        "sessionID":"ses_worker", "parentID":parent, "description":"Worker",
                        "state":"running", "time":{"created":1}
                    }]}),
                    Default::default(),
                )),
            ),
        );
        assert!(
            crate::rail::render(&app, 50, 50., 60)
                .lines
                .iter()
                .any(|line| line.text.contains("Worker"))
        );
        let now = Instant::now();
        assert_eq!(
            next_visual(&app, (160, 60), now),
            Some(now + Duration::from_millis(980))
        );
        app.rail.toggle_section(crate::rail::Section::Subagents);
        assert_eq!(next_visual(&app, (160, 60), now), None);
    }

    #[test]
    fn stream_performance_static_session_sleeps_and_expiry_preempts_motion() {
        let mut app = crate::browse::sample();
        app.transcript.still = false;
        app.presentation_time = Some(10_020);
        let now = Instant::now();
        let size = (110, 40);
        assert_eq!(next_visual(&app, size, now), None);
        app.transcript.running = true;
        assert_eq!(
            next_visual(&app, size, now),
            Some(now + Duration::from_millis(230))
        );
        let until = now + Duration::from_millis(90);
        app.quit_confirmation = Some((until, true));
        assert_eq!(next_visual(&app, size, now), Some(until));
        app.quit_confirmation = None;
        app.settings.update(&["animations"], json!(false)).unwrap();
        assert_eq!(
            next_visual(&app, size, now),
            Some(now + Duration::from_millis(980))
        );
        app.transcript.running = false;
        assert_eq!(next_visual(&app, size, now), None);
    }

    #[test]
    fn recovery_local_retry_leaves_time_for_rediscovery_and_handshake() {
        for attempt in [0, 1, 4, u32::MAX] {
            let delay = reconnect_backoff_with(attempt, 10_000);
            assert!(
                delay < Duration::from_secs(1),
                "local retry {attempt} consumes the entire recovery budget: {delay:?}"
            );
        }
    }

    #[test]
    fn snapshot_retry_backoff_is_bounded_and_rearms_sync_at_the_deadline() {
        let now = Instant::now();
        let mut retry = SyncRetry::default();
        for seconds in [1, 2, 4, 8, 8] {
            retry.failed(now, io::ErrorKind::TimedOut);
            let deadline = now + Duration::from_secs(seconds);
            assert_eq!(retry.at, Some(deadline));
            assert!(!retry.allows_sync());
            assert!(!retry.ready(deadline, true, false, true));
            assert!(!retry.ready(deadline, false, true, true));
            assert!(!retry.ready(deadline, false, false, false));
            assert!(!retry.ready(deadline - Duration::from_millis(1), false, false, true));
            let mut needs_sync = false;
            needs_sync |= retry.ready(deadline, false, false, true);
            assert!(needs_sync);
            assert!(retry.allows_sync());
        }
        retry.failed(now, io::ErrorKind::TimedOut);
        assert_eq!(retry.at, None);
        assert!(!retry.allows_sync());
    }

    #[test]
    fn snapshot_retry_reset_restores_immediate_sync() {
        let mut retry = SyncRetry::default();
        retry.failed(Instant::now(), io::ErrorKind::Other);
        assert_eq!(retry.at, None);
        assert!(!retry.allows_sync());
        retry.reset();
        assert_eq!(retry.at, None);
        assert_eq!(retry.attempts, 0);
        assert!(retry.allows_sync());
    }

    const IMAGE: &[u8] = include_bytes!("../../core/src/resources/image/small.png");

    fn image_app(prefix: &str) -> App {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.online = true;
        app.fresh = true;
        app.epoch = "image-epoch".into();
        app.draft.insert(prefix);
        let epoch = app.epoch.clone();
        let id = app.id.clone();
        assert!(matches!(
            app.edit(Key::Paste(String::new()), (110, 30)),
            Action::Clipboard
        ));
        app.clipboard_settled(
            &epoch,
            &id,
            Ok(crate::clipboard::Content::Files(vec![
                crate::clipboard::File {
                    name: "clipboard.png".into(),
                    mime: "image/png",
                    bytes: IMAGE.to_vec(),
                },
            ])),
        );
        app
    }

    fn image_frame(app: &App) -> String {
        crate::testing::grid(&view::frame(app, (110, 30)))
            .rows()
            .join("\n")
    }

    fn image_body(app: &App) -> String {
        crate::testing::grid(&view::frame(app, (110, 30)))
            .rows()
            .split_off(3)
            .join("\n")
    }

    fn image_wire(call: Call) -> Value {
        use ycoding_protocol::{OPERATIONS, domain_json, limits};
        let descriptor = OPERATIONS
            .iter()
            .find(|op| op.diagnostic_name == call.operation)
            .unwrap();
        let bytes = domain_json::encode(
            &descriptor.request_type,
            &wire::encode(call.request),
            limits::INLINE_BODY_BYTES as usize,
        )
        .unwrap();
        wire::decode(domain_json::decode(&descriptor.request_type, &bytes).unwrap()).unwrap()["payload"].clone()
    }

    fn image_pending(app: &App) -> Value {
        let receipt = app.receipt.as_ref().unwrap();
        let digest = "a".repeat(64);
        json!({"id":receipt.id,"sessionID":"ses_test","type":"user","delivery":"steer",
            "admittedSeq":1,"timeCreated":1,"data":{"text":receipt.text(),"files":[
                {"name":"clipboard.png","mime":"image/png","mention":receipt.prompt.mentions[0],
                "content":{"type":"managed","digest":digest,"bytes":IMAGE.len(),
                    "path":format!("attachments/sha256/aa/{digest}")}}]}})
    }

    #[test]
    fn image_ambiguous_admission_uses_late_ack_and_reload_retires_the_receipt() {
        let mut app = image_app("");
        let submission = Submission {
            id: "msg_image".into(),
            prompt: Prompt::from_draft(&app.draft, Delivery::Steer, &[], &[]).unwrap(),
            state: SendState::Admitting,
            epoch: app.epoch.clone(),
            admitted: None,
        };
        assert_eq!(
            submission.files()[0]["mention"],
            submission.prompt.mentions[0]
        );
        app.begin_submission(submission, true);
        let pending = image_pending(&app);
        app.busy = None;
        assert!(app.settle_prompt(false, Err(Settlement::Unknown)));
        assert!(app.retry_receipt().is_none());
        let mut unrelated = pending.clone();
        unrelated["data"].as_object_mut().unwrap().remove("files");
        app.transcript.record_pending(unrelated);
        app.reconcile_receipt(true);
        assert!(app.retry_receipt().is_none());
        assert_eq!(app.receipt.as_ref().unwrap().state, SendState::Uncertain);
        app.transcript.record_pending(pending.clone());
        app.reconcile_receipt(true);
        let wake = app
            .receipt
            .as_ref()
            .unwrap()
            .wake("ses_test", &app.epoch)
            .unwrap();
        let wake = image_wire(wake);
        assert_eq!(wake["id"], "msg_image");
        assert_eq!(wake["resume"], true);
        assert_eq!(
            wake["files"][0]["uri"],
            format!("ycoding-attachment://sha256/{}", "a".repeat(64))
        );
        app.receipt.as_mut().unwrap().state = SendState::Waking;
        assert_eq!(image_body(&app).matches("[Image 1]").count(), 1);
        assert!(app.settle_prompt(true, Err(Settlement::Unknown)));
        assert!(app.retry_receipt().is_none());
        app.draft.insert("unrelated new draft");
        let snapshot = json!({"sourceEpoch":app.epoch,"session":{"id":"ses_test"},
            "watermark":{"aggregateID":"ses_test","seq":3},"messages":[{"id":"msg_image",
                "type":"user","text":"[Image 1] ","files":pending["data"]["files"],
                "time":{"created":1,"consumed":3}}]});
        app.transcript
            .latest("ses_test", &app.epoch, snapshot.clone())
            .unwrap();
        app.reconcile_receipt(true);
        assert!(app.receipt.is_none());
        assert!(app.retry_receipt().is_none());
        let frame = image_body(&app);
        assert_eq!(frame.matches("[Image 1]").count(), 1);
        assert!(frame.contains("clipboard.png"));
        assert!(frame.contains("unrelated new draft"));
        let mut reopened = App::new(app.location.clone(), Selection::Exact("ses_test".into()));
        reopened
            .transcript
            .latest("ses_test", &app.epoch, snapshot)
            .unwrap();
        let frame = image_body(&reopened);
        assert_eq!(frame.matches("[Image 1]").count(), 1);
        assert!(frame.contains("clipboard.png"));
    }

    #[test]
    fn image_refused_admission_retains_the_exact_serialized_first_send_for_manual_retry() {
        let mut app = image_app("Review ");
        let submission = Submission {
            id: "msg_image".into(),
            prompt: Prompt::from_draft(&app.draft, Delivery::Queue, &[], &[]).unwrap(),
            state: SendState::Admitting,
            epoch: app.epoch.clone(),
            admitted: None,
        };
        let first = image_wire(submission.admission("ses_test"));
        app.begin_submission(submission, true);
        app.busy = None;
        assert!(!app.settle_prompt(
            false,
            Err(Settlement::Rejected("Image is unavailable".into()))
        ));
        app.reconcile_receipt(true);
        assert!(
            app.receipt
                .as_ref()
                .unwrap()
                .wake("ses_test", &app.epoch)
                .is_none()
        );
        app.draft.insert("new draft");
        app.transcript.still = true;
        let frame = image_frame(&app);
        assert!(frame.contains("⋯"), "{frame}");
        assert!(!frame.contains("Image is unavailable"), "{frame}");
        assert!(!frame.contains("Retry send"), "{frame}");
        let retry = app.retry_receipt().unwrap();
        assert_eq!(image_wire(retry.admission("ses_test")), first);
        assert_eq!(retry.prompt.files[0].bytes, IMAGE);
        app.begin_submission(retry, false);
        assert_eq!(app.draft.text(), "new draft");
        assert!(app.retry_receipt().is_none());
    }

    #[test]
    fn image_first_send_keeps_the_rendered_marker_and_exact_bytes_on_the_wire() {
        for prefix in ["", "Review 🖼 "] {
            let app = image_app(prefix);
            let text = format!("{prefix}[Image 1] ");
            let frame = image_frame(&app);
            assert_eq!(frame.matches(text.trim_end()).count(), 1);
            assert!(!frame.contains("clipboard.png"));
            let prompt = Prompt::from_draft(&app.draft, Delivery::Steer, &[], &[]).unwrap();
            let submission = Submission {
                id: "msg_image".into(),
                prompt,
                state: SendState::Admitting,
                epoch: app.epoch.clone(),
                admitted: None,
            };
            let wire = image_wire(submission.admission("ses_test"));
            assert_eq!(wire["text"], text);
            assert_eq!(wire["resume"], false);
            assert_eq!(
                wire["files"],
                json!([{
                    "uri":format!("data:image/png;base64,{}", terminal::base64(IMAGE)),
                    "name":"clipboard.png",
                    "mention":{"start":prefix.encode_utf16().count(),"end":prefix.encode_utf16().count()+9,"text":"[Image 1]"}
                }])
            );
        }
    }

    #[test]
    fn image_acknowledgement_without_managed_bytes_does_not_wake() {
        let app = image_app("Review ");
        let mut receipt = Submission {
            id: "msg_image".into(),
            prompt: Prompt::from_draft(&app.draft, Delivery::Steer, &[], &[]).unwrap(),
            state: SendState::Admitting,
            epoch: app.epoch.clone(),
            admitted: None,
        };
        let reply = json!({"data":{"id":"msg_image","sessionID":"ses_test","type":"user","delivery":"steer","admittedSeq":1,"timeCreated":1}});
        assert!(receipt.accept("ses_test", reply));
        assert!(receipt.wake("ses_test", &app.epoch).is_none());
        assert_eq!(receipt.prompt.files[0].bytes, IMAGE);
    }

    #[compio::test]
    #[cfg(unix)]
    async fn staged_prompt_recovers_after_upload_disconnect() {
        use ycoding_client::Domain;
        let mut app = staged_prompt_app();
        let first = app.upload_attempt;
        let files = app.receipt.as_ref().unwrap().prompt.files.clone();
        let original_text = app.receipt.as_ref().unwrap().text().to_owned();
        let mut chunks = 0;
        let mut old_ids = BTreeSet::new();
        let interrupted = crate::clipboard::upload_with(&files, |request| {
            let Domain::Object(request) = request else {
                panic!("upload request")
            };
            let Domain::Object(payload) = &request[0].1 else {
                panic!("upload payload")
            };
            old_ids.insert(upload_chunk_id(payload));
            chunks += 1;
            std::future::ready(if chunks == 1 {
                Ok(wire::encode(json!({"received":21_000})))
            } else {
                Err(io::Error::from(io::ErrorKind::ConnectionAborted))
            })
        })
        .await;
        assert_eq!(chunks, 2);
        assert!(interrupted.is_err());
        app.disconnected("Connection lost");
        app.transcript.still = true;
        let frame = image_frame(&app);
        assert!(frame.contains("⋯"), "{frame}");
        assert!(frame.contains("clipboard.png"));
        assert!(frame.contains("notes.txt"));
        assert!(!app.resume_upload());

        app.draft.insert("separate draft");
        app.online = true;
        assert!(!app.resume_upload());
        establish_staged_prompt(&mut app);
        assert!(!app.resume_upload());
        app.forms_fresh = true;
        assert!(app.resume_upload());
        assert!(!app.resume_upload());
        let second = app.upload_attempt;
        let retained = app.receipt.as_ref().unwrap().prompt.files.clone();
        assert_eq!(*retained, *files);
        assert!(
            app.upload_settled(first, Ok(vec![json!("stale")]))
                .is_none()
        );

        let mut chunks = BTreeMap::<String, Vec<u8>>::new();
        let uploaded = crate::clipboard::upload_with(&retained, |request| {
            let Domain::Object(request) = request else {
                panic!("upload request")
            };
            let Domain::Object(payload) = &request[0].1 else {
                panic!("upload payload")
            };
            let id = upload_chunk_id(payload);
            assert!(!old_ids.contains(&id));
            let mut data = None;
            let mut offset = None;
            let mut last = None;
            for (name, value) in payload {
                match (String::from_utf16(name).unwrap().as_str(), value) {
                    ("data", Domain::Bytes(bytes)) => data = Some(bytes),
                    ("offset", Domain::Number(value)) => offset = Some(*value),
                    ("last", Domain::Bool(value)) => last = Some(*value),
                    _ => {}
                }
            }
            let accumulated = chunks.entry(id.clone()).or_default();
            assert_eq!(offset, Some(accumulated.len() as f64));
            accumulated.extend(data.unwrap());
            let reply = if last.unwrap() {
                json!({"uri":format!("ycoding-upload://{id}")})
            } else {
                json!({"received":accumulated.len()})
            };
            std::future::ready(Ok(wire::encode(reply)))
        })
        .await
        .unwrap();
        let admission = app.upload_settled(second, Ok(uploaded.clone())).unwrap();
        assert_eq!(admission.operation, "session.prompt");
        assert_eq!(admission.scope, Scope::Session("ses_test".into()));
        let payload = image_wire(admission);
        assert_eq!(payload["id"], "msg_image");
        assert_eq!(payload["delivery"], "queue");
        assert_eq!(payload["resume"], false);
        assert_eq!(payload["text"], original_text);
        for (index, file) in files.iter().enumerate() {
            let sent = &payload["files"][index];
            assert_eq!(sent["name"], file.name);
            let id = sent["uri"]
                .as_str()
                .unwrap()
                .strip_prefix("ycoding-upload://")
                .unwrap();
            assert_eq!(chunks[id], file.bytes);
        }
        assert!(app.upload_settled(second, Ok(uploaded)).is_none());
        assert_eq!(app.draft.text(), "separate draft");
        app.disconnected("Admission acknowledgement lost");
        establish_staged_prompt(&mut app);
        assert!(!app.resume_upload());
        assert_eq!(app.receipt.as_ref().unwrap().state, SendState::Uncertain);
    }

    #[cfg(unix)]
    fn upload_chunk_id(payload: &[(Vec<u16>, ycoding_client::Domain)]) -> String {
        let (_, ycoding_client::Domain::Text(id)) = payload
            .iter()
            .find(|(name, _)| String::from_utf16(name).unwrap() == "uploadID")
            .unwrap()
        else {
            panic!("upload identity")
        };
        String::from_utf16(id).unwrap()
    }

    fn staged_prompt_app() -> App {
        let mut app = image_app("Review ");
        let mut files = app.draft.attachments();
        files[0].bytes.resize(42_001, 0xA5);
        files.push(crate::clipboard::File {
            name: "notes.txt".into(),
            mime: "text/plain",
            bytes: b"original notes".to_vec(),
        });
        app.draft.clear();
        app.draft.insert("Review ");
        app.paste_content(crate::clipboard::Content::Files(files));
        let prompt = Prompt::from_draft(&app.draft, Delivery::Queue, &[], &[]).unwrap();
        assert!(prompt.stage_files);
        app.begin_submission(
            Submission {
                id: "msg_image".into(),
                prompt,
                state: SendState::Admitting,
                epoch: app.epoch.clone(),
                admitted: None,
            },
            true,
        );
        app
    }

    fn establish_staged_prompt(app: &mut App) {
        let epoch = app.epoch.clone();
        let id = app.id.clone().unwrap();
        let snapshot = json!({"sourceEpoch":epoch,"session":{"id":id,"location":{"directory":app.location.directory}},
            "watermark":{"aggregateID":id,"seq":0},"messages":[]});
        app.establish_snapshot(snapshot, &epoch, &id).unwrap();
        app.establish_controls(SessionControls {
            pending: Vec::new(),
            running: false,
        });
    }

    #[test]
    fn staged_prompt_does_not_restart_after_target_change_or_reconnect_deadline() {
        for change in ["epoch", "location", "deadline"] {
            let mut app = staged_prompt_app();
            app.disconnected("Connection lost");
            let SendState::AwaitingUploadReconnect(deadline) = app.receipt.as_ref().unwrap().state
            else {
                panic!("upload must await reconnect");
            };
            match change {
                "epoch" => app.epoch = "different runtime".into(),
                "location" => app.location.directory = "/elsewhere".into(),
                "deadline" => app.expire_upload_reconnect(deadline),
                _ => unreachable!(),
            }
            app.online = true;
            establish_staged_prompt(&mut app);
            app.forms_fresh = true;
            assert!(!app.resume_upload(), "{change}");
            assert_eq!(app.receipt.as_ref().unwrap().state, SendState::Rejected);
            assert_eq!(app.can_retry_send(), change != "location");
            assert!(
                app.send_error
                    .as_deref()
                    .unwrap()
                    .contains("prompt was not sent")
            );
        }
    }

    #[test]
    fn staged_prompt_resumes_only_once_and_can_be_discarded_while_pending() {
        let mut app = staged_prompt_app();
        app.disconnected("Connection lost");
        app.online = true;
        establish_staged_prompt(&mut app);
        app.forms_fresh = true;
        assert!(app.resume_upload());
        let restarted = app.upload_attempt;
        app.disconnected("Connection lost again");
        app.online = true;
        establish_staged_prompt(&mut app);
        app.forms_fresh = true;
        assert!(!app.resume_upload());
        assert!(app.upload_settled(restarted, Ok(vec![])).is_none());
        assert_eq!(app.receipt.as_ref().unwrap().state, SendState::Rejected);
        assert!(app.can_retry_send());

        for disconnected in [true, false] {
            let mut app = staged_prompt_app();
            let attempt = app.upload_attempt;
            if disconnected {
                app.disconnected("Connection lost");
            }
            assert!(app.has_send_recovery());
            assert!(!app.can_retry_send());
            app.draft.insert("another draft");
            assert!(matches!(app.run(Command::DiscardSend), Action::None));
            assert_eq!(app.draft.text(), "another draft");
            assert!(app.receipt.is_none());
            assert!(app.busy.is_none());
            app.online = true;
            establish_staged_prompt(&mut app);
            app.forms_fresh = true;
            assert!(!app.resume_upload());
            assert!(app.upload_settled(attempt, Ok(vec![])).is_none());
        }
    }

    #[test]
    fn staged_prompt_is_retained_without_resending_after_leaving_its_session() {
        let mut app = staged_prompt_app();
        let attempt = app.upload_attempt;
        let files = app.receipt.as_ref().unwrap().prompt.files.clone();
        app.disconnected("Connection lost");
        app.draft.insert("other unsent text");
        app.landing();
        assert!(app.receipt.is_none());
        app.switch("ses_new".into());
        app.online = true;
        establish_staged_prompt(&mut app);
        app.forms_fresh = true;
        assert!(!app.resume_upload());
        assert!(app.upload_settled(attempt, Ok(vec![])).is_none());

        app.switch("ses_test".into());
        establish_staged_prompt(&mut app);
        assert!(!app.resume_upload());
        let receipt = app.retry_receipt().unwrap();
        assert_eq!(receipt.id, "msg_image");
        assert_eq!(*receipt.prompt.files, *files);
        assert_eq!(app.draft.text(), "other unsent text");
    }

    #[test]
    fn staged_prompt_does_not_resend_an_id_already_visible_after_reconnect() {
        let mut app = staged_prompt_app();
        app.disconnected("Connection lost");
        app.online = true;
        establish_staged_prompt(&mut app);
        app.forms_fresh = true;
        app.transcript.record_pending(
            json!({"id":"msg_image","sessionID":"ses_test","type":"user",
            "delivery":"queue","data":{"text":"different prompt"}}),
        );
        app.reconcile_receipt(true);
        assert_eq!(app.receipt.as_ref().unwrap().state, SendState::Uncertain);
        assert!(!app.resume_upload());
        assert!(!app.can_retry_send());
    }

    #[compio::test]
    #[cfg(unix)]
    async fn image_upload_failure_renders_the_receipt_and_retries_beside_a_new_draft() {
        use ycoding_client::Domain;
        use ycoding_protocol::{domain_json, limits};
        let mut app = image_app("Review ");
        let mut prompt = Prompt::from_draft(&app.draft, Delivery::Steer, &[], &[]).unwrap();
        let bytes = [IMAGE, &vec![0xA5; 28_000]].concat();
        let mut files = prompt.files.to_vec();
        files[0].bytes = bytes.clone();
        app.draft.clear();
        app.draft.insert("Review ");
        app.paste_content(crate::clipboard::Content::Files(files));
        prompt = Prompt::from_draft(&app.draft, Delivery::Steer, &[], &[]).unwrap();
        assert!(prompt.stage_files);
        let submission = Submission {
            id: "msg_image".into(),
            prompt,
            state: SendState::Admitting,
            epoch: app.epoch.clone(),
            admitted: None,
        };
        let epoch = app.epoch.clone();
        app.begin_submission(submission, true);
        assert!(
            app.upload_settled(
                app.upload_attempt,
                Err(io::Error::other("Upload limit exceeded"))
            )
            .is_none()
        );
        app.transcript.still = true;
        let failed = image_frame(&app);
        assert_eq!(failed.matches("Review [Image 1]").count(), 1);
        assert!(failed.contains("⋯"), "{failed}");
        assert!(!failed.contains("Upload limit exceeded"), "{failed}");
        assert!(!failed.contains("Retry send"), "{failed}");
        assert!(
            app.receipt
                .as_ref()
                .unwrap()
                .wake("ses_test", &epoch)
                .is_none()
        );
        app.draft.insert("new independent draft");
        let (_, commands) = crate::palette::options(&app);
        assert!(commands.contains(&Command::RetrySend));
        assert!(matches!(app.run(Command::RetrySend), Action::RetrySend));
        let receipt = app.retry_receipt().unwrap();
        assert_eq!(receipt.id, "msg_image");
        assert_eq!(receipt.text(), "Review [Image 1] ");
        assert_eq!(receipt.prompt.files[0].bytes, bytes);
        assert_eq!(app.draft.text(), "new independent draft");
        assert!(app.retry_receipt().is_none());
        let mut offset = 0;
        let mut pieces = 0;
        let uploaded = crate::clipboard::upload_with(&receipt.prompt.files, |request| {
            let ty = "ycoding.v5.session_attachment_upload_Request";
            let wire =
                domain_json::encode(ty, &request, limits::INLINE_BODY_BYTES as usize).unwrap();
            let Domain::Object(request) = domain_json::decode(ty, &wire).unwrap() else {
                panic!("upload request")
            };
            let Domain::Object(payload) = &request[0].1 else {
                panic!("upload payload")
            };
            let field = |name: &str| {
                &payload
                    .iter()
                    .find(|(key, _)| String::from_utf16_lossy(key) == name)
                    .unwrap()
                    .1
            };
            let Domain::Bytes(part) = field("data") else {
                panic!("upload bytes")
            };
            let Domain::Text(id) = field("uploadID") else {
                panic!("upload identity")
            };
            assert_eq!(field("index"), &Domain::Number(pieces as f64));
            assert_eq!(field("offset"), &Domain::Number(offset as f64));
            assert_eq!(part, &bytes[offset..offset + part.len()]);
            offset += part.len();
            pieces += 1;
            let last = offset == bytes.len();
            assert_eq!(field("last"), &Domain::Bool(last));
            let response = if last {
                json!({"uri":format!("ycoding-upload://{}",String::from_utf16_lossy(id))})
            } else {
                json!({"received":offset})
            };
            let ty = "ycoding.v5.session_attachment_upload_Result";
            let wire = domain_json::encode(
                ty,
                &wire::encode(response),
                limits::INLINE_BODY_BYTES as usize,
            )
            .unwrap();
            std::future::ready(Ok(domain_json::decode(ty, &wire).unwrap()))
        })
        .await
        .unwrap();
        assert_eq!(offset, bytes.len());
        assert_eq!(pieces, 2);
        app.begin_submission(receipt, false);
        let call = app
            .upload_settled(app.upload_attempt, Ok(uploaded))
            .unwrap();
        let payload = image_wire(call);
        assert_eq!(payload["id"], "msg_image");
        assert_eq!(payload["resume"], false);
        assert!(
            payload["files"][0]["uri"]
                .as_str()
                .unwrap()
                .starts_with("ycoding-upload://")
        );
        assert_eq!(app.draft.text(), "new independent draft");
        assert!(app.upload_settled(app.upload_attempt, Ok(vec![])).is_none());
    }

    #[test]
    #[cfg(unix)]
    fn image_iocraft_draw_reaches_a_pty() {
        use std::{
            fs::File,
            io::{Read, Write},
            os::fd::FromRawFd,
        };
        let (mut master, mut slave) = (-1, -1);
        assert_eq!(
            unsafe {
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            },
            0
        );
        let (mut master, mut slave) =
            unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) };
        let reading = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Err(error) = master.read_to_end(&mut bytes) {
                assert_eq!(error.raw_os_error(), Some(libc::EIO));
            }
            bytes
        });
        let app = image_app("Review ");
        slave
            .write_all(&crate::ui::ansi(&view::frame(&app, (110, 30))))
            .unwrap();
        drop(slave);
        let output = reading.join().unwrap();
        let mut emulator = vt100::Parser::new(30, 110, 0);
        emulator.process(&output);
        let screen = emulator.screen().contents();
        assert_eq!(screen.matches("Review [Image 1]").count(), 1);
        assert!(!screen.contains("clipboard.png"));
    }

    #[test]
    fn keyboard_copy_clears_highlight_before_the_draft_clear_binding() {
        let size = (100, 30);
        let mut app = image_app("");
        app.draft.clear();
        app.draft.insert("abc雪");
        for key in crate::terminal::decode_input(b"\x1b[H\x1b[C\x1b[1;2C") {
            app.edit(key, size);
        }
        assert!(matches!(
            app.edit(Key::Ctrl('c'), size),
            Action::Copy(text) if text == "bc"
        ));
        assert_eq!(app.draft.text(), "abc雪");
        assert_eq!(app.draft.selected_columns(0, 94, 5), None);

        assert!(matches!(app.edit(Key::Ctrl('c'), size), Action::None));
        assert!(app.draft.text().is_empty());
        assert!(matches!(app.edit(Key::CtrlCPress, size), Action::None));
        assert!(matches!(app.edit(Key::CtrlCPress, size), Action::Quit));
    }

    #[test]
    fn keyboard_copy_expands_compact_paste_and_keeps_image_staged() {
        let size = (100, 30);
        let mut app = image_app("Review ");
        app.draft.paste("one\ntwo\nthree".into(), true);
        let select_all = || crate::terminal::decode_input(b"\x1b[97;9u").pop().unwrap();

        app.edit(select_all(), size);
        app.edit(Key::Ctrl('p'), size);
        assert!(matches!(app.modal, Modal::Commands(_)));
        assert!(!matches!(app.edit(Key::Ctrl('c'), size), Action::Copy(_)));
        app.edit(Key::Escape, size);

        app.edit(select_all(), size);
        let before = app.draft.text();
        assert_eq!(before, "Review [Image 1] one\ntwo\nthree");
        assert!(matches!(
            app.edit(Key::Ctrl('c'), size),
            Action::Copy(text) if text == before
        ));
        assert_eq!(app.draft.text(), before);
        assert_eq!(app.draft.attachments()[0].bytes, IMAGE);
    }

    #[test]
    fn selection_copy_key_recognizes_macos_super_and_meta_reports() {
        for report in [b"\x1b[99;9u".as_slice(), b"\x1bc"] {
            let key = crate::terminal::decode_input(report).pop().unwrap();
            assert!(selection_copy_key(&key, true));
            assert!(!selection_copy_key(&key, false));
        }
        assert!(selection_copy_key(&Key::Ctrl('c'), true));
        assert!(selection_copy_key(&Key::Ctrl('c'), false));
    }

    #[test]
    fn input_paste_uses_defaults_and_overrides_without_remapping_terminal_paste() {
        let size = (100, 30);
        let key = |bytes: &[u8]| crate::terminal::decode_input(bytes).pop().unwrap();
        let mut app = image_app("Keep ");
        assert!(matches!(app.edit(Key::Ctrl('v'), size), Action::Clipboard));
        let serial = app.clipboard_serial;
        let command_v = key(b"\x1b[118;9u");
        assert!(matches!(app.edit(command_v.clone(), size), Action::None));
        assert_eq!(app.clipboard_serial, serial);
        app.edit(Key::Escape, size);
        assert!(!app.clipboard_pending);
        assert!(matches!(app.edit(command_v, size), Action::Clipboard));
        app.edit(Key::Escape, size);

        app.apply_settings(crate::settings::Settings::with(json!({"keybinds": {
            "input_paste": "f8,<leader>v"
        }})));
        assert!(matches!(app.edit(Key::Ctrl('v'), size), Action::None));
        assert!(matches!(
            app.edit(key(b"\x1b[19~"), size),
            Action::Clipboard
        ));
        let epoch = app.epoch.clone();
        let id = app.id.clone();
        app.clipboard_settled(
            &epoch,
            &id,
            Ok(crate::clipboard::Content::Text("more".into())),
        );
        assert!(app.draft.text().contains("more"));
        app.edit(Key::Ctrl('x'), size);
        assert!(matches!(app.edit(Key::Char('v'), size), Action::Clipboard));
        app.edit(Key::Escape, size);

        app.edit(Key::Ctrl('p'), size);
        assert!(matches!(app.modal, Modal::Commands(_)));
        let serial = app.clipboard_serial;
        app.edit(key(b"\x1b[19~"), size);
        assert_eq!(app.clipboard_serial, serial);
        app.edit(Key::Escape, size);

        app.apply_settings(crate::settings::Settings::with(
            json!({"keybinds": {"input_paste": "none"}}),
        ));
        assert!(matches!(app.edit(Key::Ctrl('v'), size), Action::None));
        assert!(matches!(app.edit(key(b"\x1b[118;9u"), size), Action::None));
        app.edit(Key::Paste(" terminal paste".into()), size);
        assert!(app.draft.text().contains("terminal paste"));
        assert_eq!(app.clipboard_serial, serial);
    }

    #[test]
    fn image_clipboard_diagnostic_redraw_preserves_the_draft() {
        let mut app = image_app("Review ");
        let epoch = app.epoch.clone();
        let id = app.id.clone();
        assert!(matches!(
            app.edit(Key::Paste(String::new()), (110, 30)),
            Action::Clipboard
        ));
        assert!(image_frame(&app).contains("Reading clipboard…"));
        app.clipboard_settled(&epoch, &id, Err(io::Error::other("Image decoding failed")));
        let failed = image_frame(&app);
        assert!(failed.contains("Image decoding failed"));
        assert!(!failed.contains("Reading clipboard…"));
        assert_eq!(failed.matches("Review [Image 1]").count(), 1);
        assert_eq!(app.draft.attachments()[0].bytes, IMAGE);
    }

    #[test]
    fn prediction_accepts_only_the_visible_source_without_sending() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_prediction".into()),
        );
        let size = (48, 24);
        app.online = true;
        app.fresh = true;
        let event = |session: &str, source: &str, text: &str| {
            json!({
                "type": "session.prediction.updated",
                "data": {"sessionID":session,"sourceMessageID":source,"text":text}
            })
        };
        let text = "Review the latest changes before writing a focused follow-up. Include the tests you ran, the exact files that changed, and a brief explanation of any remaining risks.";
        crate::drafting::apply(
            &mut app,
            crate::drafting::Outcome::Prediction(
                "ses_prediction".into(),
                Ok(json!({"status":"suggested","text":text})),
            ),
        );
        assert!(app.draft.text().is_empty());
        assert!(app.prediction_text().is_none());
        app.prediction_event(&event("ses_other", "msg_latest", text));
        assert!(app.prediction_text().is_none());
        app.establish_snapshot(
            json!({
                "sourceEpoch": "epoch_1",
                "session": {
                    "id": "ses_prediction",
                    "location": {"directory": "/repo"},
                    "title": "Prediction",
                    "time": {"created": 1, "updated": 1}
                },
                "messages": [{"type": "assistant", "id": "msg_latest"}],
                "watermark": {"type": "log.synced", "aggregateID": "ses_prediction", "seq": 1},
                "prediction": {"sourceMessageID": "msg_latest", "text": text}
            }),
            "epoch_1",
            "ses_prediction",
        )
        .unwrap();
        assert_eq!(app.prediction_text(), Some(text));
        let tiny_frame = view::frame(&app, (10, 9));
        assert!(
            tiny_frame
                .lines
                .iter()
                .any(|line| line.text.contains("Review"))
        );
        app.edit(Key::Right, (3, 3));
        assert!(app.draft.text().is_empty());

        let frame = view::frame(&app, size);
        assert!(
            frame
                .lines
                .iter()
                .any(|line| line.text.contains("Review the latest changes"))
        );
        let compact = frame
            .lines
            .iter()
            .flat_map(|line| line.text.split_whitespace())
            .filter(|word| !matches!(*word, "│" | "▌"))
            .collect::<Vec<_>>()
            .join(" ");
        assert!(compact.contains(text), "{compact}");
        assert!(compact.contains("tab / → use suggestion"), "{compact}");
        assert!(
            frame
                .lines
                .iter()
                .all(|line| terminal::cell_width(&line.text) <= size.0)
        );
        app.prediction_event(&event("ses_prediction", "msg_latest", ""));
        assert!(app.prediction_text().is_none());
        app.prediction_event(&event("ses_prediction", "msg_latest", text));
        assert_eq!(app.prediction_text(), Some(text));
        assert!(matches!(app.edit(Key::Right, size), Action::None));
        assert_eq!(app.draft.text(), text);
        assert!(app.receipt.is_none());
        app.draft.clear();
        app.prediction_event(&event("ses_prediction", "msg_latest", text));
        assert!(app.prediction_text().is_none());

        app.apply_settings(crate::settings::Settings::with(
            json!({"keybinds":{"prompt.prediction.accept":"f8"}}),
        ));
        app.prediction_event(&event("ses_prediction", "msg_next", text));
        app.edit(Key::Right, size);
        assert!(app.draft.text().is_empty());
        app.modal = Modal::Help;
        assert!(app.prediction_text().is_none());
        app.edit(Key::Function(8, false), size);
        assert!(app.draft.text().is_empty());
        app.modal = Modal::None;
        assert!(matches!(
            app.edit(Key::Function(8, false), size),
            Action::None
        ));
        assert_eq!(app.draft.text(), text);
        app.draft.clear();

        app.prediction_event(&event("ses_prediction", "msg_third", text));
        app.edit(Key::Escape, size);
        assert!(app.prediction_text().is_none());
        app.prediction_event(&event("ses_prediction", "msg_third", text));
        assert!(app.prediction_text().is_none());
        app.prediction.rearm("ses_prediction");
        app.prediction_event(&event("ses_prediction", "msg_third", text));
        assert!(matches!(app.edit(Key::Tab, size), Action::None));
        assert_eq!(app.draft.text(), text);
        app.draft.clear();
        app.prediction_event(&event("ses_prediction", "msg_fourth", text));
        app.disconnected("Fixture disconnected");
        assert!(app.prediction_text().is_none());
        assert!(app.draft.text().is_empty());
    }

    #[test]
    fn home_copy_stages_until_send_and_releases_the_exact_first_prompt_once() {
        use crate::drafting::{CopyRequest, CopyResponse, Op, Outcome};
        let size = (96, 30);
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.online = true;
        app.fresh = true;
        app.apply_settings(crate::settings::Settings::with(json!({
            "keybinds":{"dialog.move_session.new":"f8"}
        })));
        let Action::Drafting(Op::Directories { generation, .. }) = app.run(Command::Move) else {
            panic!("Move did not request directories");
        };
        crate::drafting::apply(
            &mut app,
            Outcome::Directories(
                generation,
                Some("proj_example".into()),
                Ok(vec![json!({"directory":"/repo"})]),
            ),
        );
        assert!(matches!(
            app.edit(Key::Function(8, false), size),
            Action::None
        ));
        for ch in "My Copy".chars() {
            assert!(matches!(app.edit(Key::Char(ch), size), Action::None));
        }
        assert!(matches!(app.edit(Key::Enter, size), Action::None));
        assert_eq!(crate::drafting::home_copy_name(&app), Some("my-copy"));
        assert!(app.home_copy_prompt.is_none());
        assert_eq!(app.location.directory, "/repo");
        assert!(
            view::frame(&app, size)
                .lines
                .iter()
                .any(|line| line.text.contains("New copy: my-copy"))
        );

        app.draft.insert("first message");
        let prompt = Prompt::from_draft(&app.draft, Delivery::Queue, &[], &[]).unwrap();
        let Ok(Some(Op::Copy(request))) = app.start_home_copy(prompt) else {
            panic!("submission did not prepare the staged copy");
        };
        let CopyRequest::Prepare(owner, name) = *request else {
            panic!("copy skipped setup")
        };
        assert_eq!(name, "my-copy");
        assert!(app.take_home_copy_prompt().is_none());
        assert!(
            matches!(crate::drafting::copy_response(&mut app, CopyResponse::Prepared(owner.clone(), Ok(("/backend/copies".into(), name)))),
            Some(Op::Copy(request)) if matches!(&*request, CopyRequest::Create(_, _, name) if name == "my-copy"))
        );
        let path = "/backend/copies/my-copy-2";
        assert!(
            matches!(crate::drafting::copy_response(&mut app, CopyResponse::Created(owner.clone(), Ok(path.into()))),
            Some(Op::Copy(request)) if matches!(&*request, CopyRequest::Initialize(_, directory) if directory == path))
        );
        assert!(
            crate::drafting::copy_response(
                &mut app,
                CopyResponse::Initialized(owner.clone(), "/foreign".into(), Ok(()))
            )
            .is_none()
        );
        assert!(app.take_home_copy_prompt().is_none());
        assert!(
            crate::drafting::copy_response(
                &mut app,
                CopyResponse::Initialized(owner, path.into(), Ok(()))
            )
            .is_none()
        );
        assert_eq!(app.location.directory, path);
        assert_eq!(app.take_home_copy_prompt().unwrap().text, "first message");
        assert!(app.take_home_copy_prompt().is_none());
        assert_eq!(app.draft.text(), "first message");
        assert!(crate::drafting::home_copy_name(&app).is_none());
    }

    #[test]
    fn editor_context_precedes_prompt_only_when_enabled_and_present() {
        for (enabled, present) in [(true, true), (true, false), (false, true), (false, false)] {
            let mut app = App::new(
                Location {
                    directory: "/repo".into(),
                    workspace_id: None,
                },
                Selection::Exact("ses_test".into()),
            );
            app.settings = crate::settings::Settings::default();
            app.settings
                .update(&["prompt", "editor"], json!(enabled))
                .unwrap();
            if present {
                app.editor_selection = Some(
                    json!({"filePath":"/repo/a.rs","ranges":[{"text":"x","selection":{"start":{"line":1,"character":1},"end":{"line":1,"character":2}}}]}),
                );
            }
            app.draft.insert("hello");
            let prompt = Prompt::from_draft(&app.draft, Delivery::Queue, &[], &[]).unwrap();
            let mut operations = Vec::new();
            let prompt = match prompt_action(&app, prompt) {
                PromptAction::Editor(text, prompt) => {
                    assert!(text.contains("/repo/a.rs"));
                    let call = editor_context_call("ses_test", "msg_context".into(), text);
                    assert_eq!(call.request["payload"]["resume"], false);
                    operations.push(call.operation);
                    let selection = app.editor_selection.clone().unwrap();
                    let epoch = app.epoch.clone();
                    let prompt = editor_settled(
                        &mut app,
                        "ses_test",
                        &epoch,
                        &selection,
                        prompt,
                        Ok(json!({})),
                    )
                    .unwrap();
                    match prompt_action(&app, prompt) {
                        PromptAction::Normal(prompt) => prompt,
                        PromptAction::Editor(_, _) => panic!("context repeated"),
                    }
                }
                PromptAction::Normal(prompt) => prompt,
            };
            let submission = Submission {
                id: "msg_test".into(),
                prompt,
                state: SendState::Admitting,
                epoch: "epoch".into(),
                admitted: None,
            };
            operations.push(submission.admission("ses_test").operation);
            let expected = if enabled && present {
                vec!["session.synthetic", "session.prompt"]
            } else {
                vec!["session.prompt"]
            };
            assert_eq!(operations, expected);
        }
    }

    #[test]
    fn clear_editor_context_suppresses_the_exact_scoped_selection_without_replaying_a_send() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: Some("wrk_one".into()),
            },
            Selection::Exact("ses_original".into()),
        );
        assert!(app.keymap.display("prompt_editor_context_clear").is_empty());
        app.apply_settings(crate::settings::Settings::with(json!({
            "prompt": {"editor":true},
            "keybinds": {"prompt_editor_context_clear":"f8"}
        })));
        let size = (110, 30);
        let selection = json!({
            "filePath":"/repo/example.rs", "source":"websocket",
            "ranges":[{"text":"first","selection":{"start":{"line":1,"character":1},"end":{"line":1,"character":5}}}]
        });
        app.update_editor_selection(Some(selection.clone()));
        app.draft.insert("Keep this draft");
        let prompt = || Prompt::from_draft(&app.draft, Delivery::Queue, &[], &[]).unwrap();
        assert!(matches!(
            prompt_action(&app, prompt()),
            PromptAction::Editor(_, _)
        ));
        assert!(
            crate::palette::options(&app)
                .1
                .contains(&Command::ClearEditorSelection)
        );
        app.busy = Some(Mutation::EditorContext(selection.clone()));
        assert!(matches!(
            app.edit(Key::Function(8, false), size),
            Action::None
        ));
        assert!(app.offered_editor_selection().is_some());
        assert_eq!(app.busy, Some(Mutation::EditorContext(selection.clone())));
        app.disconnected("Synthetic link dropped");
        assert!(app.editor_selection_uncertain());
        let mut poll = selection.clone();
        poll["source"] = json!("zed");
        app.update_editor_selection(None);
        assert!(!app.editor_selection_uncertain());
        app.update_editor_selection(Some(poll.clone()));
        assert!(app.editor_selection_uncertain());
        assert!(matches!(
            app.edit(Key::Function(8, false), size),
            Action::None
        ));
        assert!(!app.editor_selection_uncertain());
        assert!(app.offered_editor_selection().is_none());
        assert!(
            !crate::palette::options(&app)
                .1
                .contains(&Command::ClearEditorSelection)
        );
        app.update_editor_selection(None);
        app.update_editor_selection(Some(poll));
        assert!(app.offered_editor_selection().is_none());
        let prompt = Prompt::from_draft(&app.draft, Delivery::Queue, &[], &[]).unwrap();
        assert!(matches!(
            prompt_action(&app, prompt),
            PromptAction::Normal(_)
        ));
        assert_eq!(app.draft.text(), "Keep this draft");

        app.location.workspace_id = Some("wrk_other".into());
        assert!(app.offered_editor_selection().is_some());
        app.location.workspace_id = Some("wrk_one".into());
        app.id = Some("ses_other".into());
        assert!(app.offered_editor_selection().is_some());
        app.id = Some("ses_original".into());
        let mut changed = selection;
        changed["ranges"][0]["text"] = json!("different");
        app.update_editor_selection(Some(changed));
        assert!(app.offered_editor_selection().is_some());
    }

    #[test]
    fn editor_mention_is_kept_in_prompt_files() {
        let mut draft = Editor::default();
        draft.reference("/repo/a.rs", "/repo", 2, 4);
        let prompt = Prompt::from_draft(&draft, Delivery::Queue, &[], &[]).unwrap();
        assert_eq!(prompt.text, "@a.rs#2-4 ");
        assert_eq!(prompt.uploaded[0]["uri"], "file:///repo/a.rs?start=2&end=4");
        assert_eq!(prompt.uploaded[0]["mention"]["text"], "@a.rs#2-4");
    }

    #[test]
    fn transcript_tables_copy_and_inline_images_open_the_preview() {
        use crate::graphics::decode::tests::{png_bytes, solid};
        let size = (110, 50);
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        let png = crate::terminal::base64(&png_bytes(&solid(64, 32, [9, 120, 200, 255])));
        let text = format!(
            "Results\n\n| Name | Score |\n| --- | ---: |\n| a\\|b | 1 |\n\n![chart](data:image/png;base64,{png})"
        );
        app.transcript.messages = vec![
            json!({"id":"msg_user","type":"user","text":"go","time":{"created":1}}),
            json!({"id":"msg_answer","type":"assistant","time":{"created":2,"completed":3},"content":[
                {"type":"tool","id":"call_shot","name":"browser","state":{"status":"completed","input":{"action":"capture"},"structured":{},"content":[
                    {"type":"text","text":"Read image"},
                    {"type":"file","uri":format!("data:image/png;base64,{png}"),"mime":"image/png","name":"shot.png"},
                    {"type":"file","uri":"data:image/png;base64,bm90IHBuZw==","mime":"image/svg+xml","name":"skip.svg"}
                ]}},
                {"type":"text","text":text}
            ]}),
        ];
        let frame = view::frame(&app, size);
        let row_of = |needle: &str| {
            frame
                .lines
                .iter()
                .position(|line| line.text.contains(needle))
                .unwrap_or_else(|| panic!("missing {needle}"))
        };
        let clip = |app: &mut App, row: usize| match app.edit(Key::Click { row, col: 6 }, size) {
            Action::Clip(clip) => (clip.text, clip.success.unwrap_or_default()),
            _ => panic!("table click did not copy"),
        };
        let (tsv, toast) = clip(&mut app, row_of("a|b"));
        assert_eq!(tsv, "Name\tScore\na|b\t1");
        assert!(toast.starts_with("Table copied as TSV"));
        let (markdown, toast) = clip(&mut app, row_of("┌"));
        assert_eq!(markdown, "| Name | Score |\n| --- | ---: |\n| a\\|b | 1 |");
        assert_eq!(toast, "Table copied as Markdown");
        let labels = frame
            .lines
            .iter()
            .flat_map(|line| &line.images)
            .filter(|slice| slice.row == 0)
            .map(|slice| slice.label.to_string())
            .collect::<Vec<_>>();
        assert_eq!(labels, ["shot.png", "skip.svg", "chart"]);
        let (image_row, slice) = frame
            .lines
            .iter()
            .enumerate()
            .filter_map(|(row, line)| line.images.first().map(|slice| (row, slice.clone())))
            .find(|(_, slice)| &*slice.label == "chart")
            .unwrap();
        assert!(matches!(slice.picture, crate::graphics::Picture::Ready(_)));
        assert!(
            frame.lines[image_row + usize::from(slice.rows)]
                .text
                .contains("▣ chart")
        );
        assert!(matches!(
            app.edit(
                Key::Click {
                    row: image_row,
                    col: usize::from(slice.col)
                },
                size
            ),
            Action::None
        ));
        assert!(matches!(
            &app.modal,
            Modal::Image(preview) if preview.source == crate::pictures::Source::Picture(slice.picture.clone(), "chart".into())
        ));
    }

    #[test]
    fn message_menu_opens_from_keyboard_and_right_click_with_context_actions() {
        use crate::graphics::decode::tests::{png_bytes, solid};
        let size = (110, 50);
        let png = crate::terminal::base64(&png_bytes(&solid(64, 32, [9, 120, 200, 255])));
        let text = format!(
            "See [the docs](https://example.test/docs).\n\n| Name | Score |\n| --- | ---: |\n| a | 1 |\n\n![chart](data:image/png;base64,{png})"
        );
        let mut app = transcript_app(
            "ses_menu",
            vec![
                json!({"id":"msg_user","type":"user","text":"go","time":{"created":1}}),
                json!({"id":"msg_answer","type":"assistant","time":{"created":2,"completed":3},"content":[{"type":"text","text":text}]}),
            ],
        );
        let labels = |app: &App| {
            let placed = crate::message_menu::place(app, size).expect("menu is open");
            let context = &app.message_menu.as_ref().unwrap().context;
            placed
                .items
                .iter()
                .map(|item| item.label(context))
                .collect::<Vec<_>>()
        };
        let choose = |app: &mut App, label: &str| {
            let index = labels(app).iter().position(|item| item == label).unwrap();
            app.edit(Key::Home, size);
            for _ in 0..index {
                app.edit(Key::Down, size);
            }
            app.edit(Key::Enter, size)
        };

        assert!(matches!(
            app.edit(Key::Function(10, true), size),
            Action::None
        ));
        assert_eq!(
            app.message_menu.as_ref().map(|menu| menu.id.as_str()),
            Some("msg_answer")
        );
        assert_eq!(
            labels(&app),
            [
                "Copy",
                "Open link",
                "Copy link",
                "Copy table",
                "Preview image"
            ]
        );
        assert_eq!(
            app.notice,
            "Message actions: Copy (1 of 5) · ↑↓ choose · Enter run · Esc close"
        );
        let header = |app: &App| {
            let lines = view::frame(app, size).lines;
            lines[lines.len() - 2..]
                .iter()
                .map(|line| line.text.clone())
                .collect::<String>()
        };
        assert!(header(&app).contains("Message actions: Copy (1 of 5)"));
        app.edit(Key::Down, size);
        assert!(
            app.notice
                .starts_with("Message actions: Open link https://example.test/docs (2 of 5)")
        );
        let frame = view::frame(&app, size);
        assert!(
            frame
                .lines
                .iter()
                .any(|line| line.text.contains(" Open link "))
        );
        assert!(header(&app).contains("Message actions: Open link https://example.test/docs"));
        app.edit(Key::Escape, size);
        assert!(app.message_menu.is_none());
        assert!(app.notice.is_empty());
        assert!(!header(&app).contains("Message actions"));

        app.edit(Key::Function(10, true), size);
        assert!(matches!(choose(&mut app, "Copy"), Action::Copy(copied) if copied == text));
        app.edit(Key::Function(10, true), size);
        assert!(matches!(
            choose(&mut app, "Open link"),
            Action::OpenUrl(url) if url == "https://example.test/docs"
        ));
        app.edit(Key::Function(10, true), size);
        assert!(matches!(
            choose(&mut app, "Copy link"),
            Action::Copy(url) if url == "https://example.test/docs"
        ));
        app.edit(Key::Function(10, true), size);
        assert!(matches!(
            choose(&mut app, "Copy table"),
            Action::Clip(clip) if clip.text == "| Name | Score |\n| --- | ---: |\n| a | 1 |"
        ));

        let link = locate(&app, size, "the docs");
        app.edit(
            Key::MenuClick {
                row: link.0,
                col: link.1 + 1,
            },
            size,
        );
        assert_eq!(labels(&app), ["Copy", "Open link", "Copy link"]);
        app.edit(Key::Click { row: 0, col: 0 }, size);
        assert!(app.message_menu.is_none());

        let table = locate(&app, size, "│ a");
        app.edit(
            Key::MenuClick {
                row: table.0,
                col: table.1 + 2,
            },
            size,
        );
        assert_eq!(labels(&app), ["Copy", "Copy table"]);
        app.edit(Key::Escape, size);

        let frame = view::frame(&app, size);
        let (image_row, slice) = frame
            .lines
            .iter()
            .enumerate()
            .find_map(|(row, line)| line.images.first().map(|slice| (row, slice.clone())))
            .unwrap();
        app.edit(
            Key::MenuClick {
                row: image_row,
                col: usize::from(slice.col) + 1,
            },
            size,
        );
        assert_eq!(labels(&app), ["Copy", "Preview image"]);
        let placed = crate::message_menu::place(&app, size).unwrap();
        let rows = placed.y..placed.y + placed.items.len();
        let covered = |frame: &terminal::Frame| {
            frame.lines[rows.clone()].iter().any(|line| {
                line.images.iter().any(|image| {
                    let start = usize::from(image.col);
                    start + usize::from(image.cols) > placed.x && start < placed.x + placed.width
                })
            })
        };
        let menu = app.message_menu.take();
        assert!(
            covered(&view::frame(&app, size)),
            "the menu must open over image cells"
        );
        app.message_menu = menu;
        let frame = view::frame(&app, size);
        assert!(!covered(&frame));
        assert!(frame.lines[placed.y].text.contains(" Copy"));
        assert!(matches!(choose(&mut app, "Preview image"), Action::None));
        assert!(matches!(
            &app.modal,
            Modal::Image(preview) if preview.source == crate::pictures::Source::Picture(slice.picture.clone(), "chart".into())
        ));
    }

    #[test]
    fn switching_sessions_keeps_each_draft_with_its_image_attachments() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_a".into()),
        );
        app.id = Some("ses_a".into());
        app.draft.insert("look ");
        app.draft.attach(vec![crate::clipboard::File {
            name: "a.png".into(),
            mime: "image/png",
            bytes: vec![1, 2, 3],
        }]);
        app.switch("ses_b".into());
        assert_eq!(app.draft.text(), "");
        assert!(app.draft.images().is_empty());
        app.draft.attach(vec![crate::clipboard::File {
            name: "b.png".into(),
            mime: "image/png",
            bytes: vec![4],
        }]);
        app.switch("ses_a".into());
        assert_eq!(app.draft.text(), "look [Image 1] ");
        assert_eq!(app.draft.images()[0].name, "a.png");
        app.switch("ses_b".into());
        assert_eq!(app.draft.images()[0].name, "b.png");
        assert_eq!(app.draft.attachments().len(), 1);
    }

    #[test]
    fn delivered_image_attachments_render_file_chips() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.transcript.messages = vec![
            json!({"id":"msg_one","type":"user","text":"[Image 1] ","files":[{"name":"clipboard.png","mime":"image/png","content":{"digest":"abc"}}],"time":{"created":1}}),
            json!({"id":"msg_two","type":"user","text":"","files":[{"name":"first.jpg","mime":"image/jpeg","content":{"digest":"def"}},{"name":"second.png","mime":"image/png","content":{"digest":"ghi"}},{"mime":"image/png","content":{"digest":"jkl"}}],"time":{"created":2}}),
        ];
        let frame = view::frame(&app, (110, 60));
        let text = frame
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let thumbnails = frame
            .lines
            .iter()
            .flat_map(|line| &line.images)
            .filter(|slice| slice.row == 0)
            .map(|slice| (slice.picture.clone(), slice.label.to_string()))
            .collect::<Vec<_>>();
        assert_eq!(
            thumbnails,
            ["abc", "def", "ghi", "jkl"]
                .into_iter()
                .zip(["clipboard.png", "first.jpg", "second.png", "jkl"])
                .map(|(digest, name)| (
                    crate::graphics::Picture::Attachment(digest.into()),
                    name.to_owned()
                ))
                .collect::<Vec<_>>()
        );
        assert_eq!(app.pictures.take_wanted().len(), 4);
        for expected in [
            "[Image 1]",
            "file  clipboard.png",
            "file  first.jpg",
            "file  second.png",
            "file  ycoding-attachment://sha256/jkl",
        ] {
            assert!(text.contains(expected), "missing {expected}");
        }
    }

    #[test]
    fn composer_renders_multiple_image_markers_in_order() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.draft.insert("Review ");
        app.draft.attach(vec![
            crate::clipboard::File {
                name: "clipboard.png".into(),
                mime: "image/png",
                bytes: vec![1],
            },
            crate::clipboard::File {
                name: "two.jpg".into(),
                mime: "image/jpeg",
                bytes: vec![2],
            },
        ]);
        app.draft.insert("please");
        for size in [(80, 24), (110, 30), (160, 48)] {
            let frame = view::frame(&app, size);
            let row = frame
                .lines
                .iter()
                .position(|line| line.text.contains("Review [Image 1] [Image 2] please"))
                .unwrap();
            let labels = row - if size.0 >= 148 { 2 } else { 3 };
            assert!(frame.lines[labels].text.contains("2 two.jpg"));
            assert_eq!(
                frame.lines[labels - crate::pictures::THUMB_ROWS]
                    .images
                    .len(),
                2
            );
        }
        assert_eq!(app.draft.attachment_mentions().len(), 2);
    }

    #[test]
    fn team_panel_returns_with_parent_draft_after_visiting_worker() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_parent".into()),
        );
        let size = (110, 30);
        app.online = true;
        app.fresh = true;
        assert!(matches!(app.edit(Key::Down, size), Action::None));
        assert_eq!(app.composer.tab, Some(crate::composer::Tab::Subagents));
        let Some(crate::composer::Op::Tasks {
            parent,
            top,
            generation,
            ..
        }) = crate::composer::due(&mut app)
        else {
            panic!("Team task read");
        };
        crate::composer::apply(
            &mut app,
            crate::composer::Outcome::Tasks(
                parent,
                top,
                generation,
                Ok((
                    json!({"data":[{"sessionID":"ses_child","parentID":"ses_parent","agent":"worker","state":"running"}],"summary":{"total":1},"cursor":{}}),
                    BTreeMap::new(),
                )),
            ),
        );
        app.draft.insert("parent draft");
        let Action::Switch(child) = app.edit(Key::Enter, size) else {
            panic!("selecting the worker should switch Sessions");
        };
        assert_eq!(child, "ses_child");
        app.switch(child);
        assert!(app.composer.tab.is_none());
        app.switch("ses_parent".into());
        assert!(app.composer.tab.is_none());
        assert_eq!(app.draft.text(), "parent draft");
    }

    #[test]
    fn worker_navigation_ignores_retained_hidden_draft() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_child".into()),
        );
        app.transcript.info = json!({"id":"ses_child","parentID":"ses_parent","agent":"worker"});
        app.draft.insert("retained");
        assert!(matches!(
            app.edit(Key::Right, (110, 30)),
            Action::Navigate(crate::navigate::Op::Sibling { forward: true, .. })
        ));
        assert!(matches!(app.edit(Key::Up, (110, 30)), Action::Switch(id) if id == "ses_parent"));
        assert_eq!(app.draft.text(), "retained");
    }

    #[test]
    fn worker_question_uses_owned_answer_composer() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_child".into()),
        );
        app.transcript.info = json!({"id":"ses_child","parentID":"ses_parent","agent":"worker"});
        app.draft.insert("parent draft");
        crate::composer::apply(
            &mut app,
            crate::composer::Outcome::Tasks(
                "ses_parent".into(),
                true,
                0,
                Ok((
                    json!({"data":[{"sessionID":"ses_child","parentID":"ses_parent","agent":"worker","state":"waiting","question":{"id":"qst_1","text":"Which option?"}}],"summary":{"total":1},"cursor":{}}),
                    Default::default(),
                )),
            ),
        );
        let text = view::frame(&app, (110, 30))
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("Which option?") && text.contains("Enter answer"),
            "{text}"
        );
        for key in "option A".chars() {
            app.edit(Key::Char(key), (110, 30));
        }
        let action = app.edit(Key::Enter, (110, 30));
        let Action::Control(_, call, _) = action else {
            panic!("expected child answer")
        };
        assert_eq!(call.operation, "session.subagent.answer");
        assert_eq!(
            call.request["params"],
            json!({"parentID":"ses_parent","childID":"ses_child","questionID":"qst_1"})
        );
        assert_eq!(call.request["payload"]["text"], "option A");
        assert_eq!(app.draft.text(), "parent draft");

        let owner = app.child_answer_owner.clone().expect("worker answer owner");
        let revision = app.child_answer_revision;
        let sent_text = call.request["payload"]["text"].as_str().unwrap().to_owned();
        app.busy = Some(Mutation::ChildAnswer {
            owner: owner.clone(),
            revision,
            text: sent_text.clone(),
        });
        assert!(matches!(app.edit(Key::Char('!'), (110, 30)), Action::None));
        assert!(matches!(app.edit(Key::Ctrl('-'), (110, 30)), Action::None));
        assert_ne!(app.child_answer_revision, revision);
        assert_eq!(app.child_answer.text(), "option A");
        assert!(app.settle_child_answer(&owner, revision, &sent_text, Ok(json!({}))));
        assert!(app.child_answer.text().is_empty());
        assert!(app.child_answer_submitted());
        assert!(matches!(app.edit(Key::Enter, (110, 30)), Action::None));
        assert_eq!(app.draft.text(), "parent draft");
    }

    #[test]
    fn uncertain_child_answer_returns_only_after_a_fresh_page_still_shows_the_question() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_child".into()),
        );
        app.transcript.info = json!({"id":"ses_child","parentID":"ses_parent","agent":"worker"});
        let page = |generation| {
            crate::composer::Outcome::Tasks(
                "ses_parent".into(),
                true,
                generation,
                Ok((
                    json!({"data":[{"sessionID":"ses_child","parentID":"ses_parent","agent":"worker","state":"waiting","question":{"id":"qst_1","text":"Which option?"}}],"summary":{"total":1},"cursor":{}}),
                    Default::default(),
                )),
            )
        };
        crate::composer::apply(&mut app, page(0));
        for key in "option A".chars() {
            app.edit(Key::Char(key), (110, 30));
        }
        let Action::Control(identity, call, _) = app.edit(Key::Enter, (110, 30)) else {
            panic!("expected child answer")
        };
        let owner = app.child_answer_owner.clone().expect("worker answer owner");
        let revision = app.child_answer_revision;
        let text = call.request["payload"]["text"].as_str().unwrap().to_owned();
        app.busy = Some(Mutation::ChildAnswer {
            owner: owner.clone(),
            revision,
            text: text.clone(),
        });
        app.settle_child_answer(&owner, revision, &text, Err(Settlement::Unknown));
        assert!(app.uncertain.contains(&identity));

        crate::composer::apply(&mut app, page(0));
        assert!(
            app.uncertain.contains(&identity),
            "a page read before the uncertain answer cannot confirm it"
        );
        crate::composer::apply(&mut app, page(1));
        assert!(!app.uncertain.contains(&identity));
    }

    #[test]
    fn worker_changed_question_retains_draft_without_answering_the_new_question() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_child".into()),
        );
        app.transcript.info = json!({"id":"ses_child","parentID":"ses_parent","agent":"worker"});
        let page = |id: &str| json!({"data":[{"sessionID":"ses_child","parentID":"ses_parent","agent":"worker","state":"waiting","question":{"id":id,"text":"Question"}}],"summary":{"total":1},"cursor":{}});
        crate::composer::apply(
            &mut app,
            crate::composer::Outcome::Tasks(
                "ses_parent".into(),
                true,
                0,
                Ok((page("one"), Default::default())),
            ),
        );
        app.edit(Key::Char('A'), (110, 30));
        crate::composer::apply(
            &mut app,
            crate::composer::Outcome::Tasks(
                "ses_parent".into(),
                true,
                0,
                Ok((page("two"), Default::default())),
            ),
        );
        assert_eq!(app.child_answer.text(), "A");
        assert!(app.child_answer_stale());
        assert!(matches!(app.edit(Key::Enter, (110, 30)), Action::None));
    }

    #[test]
    fn worker_session_hides_ordinary_prompt_and_does_not_send() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_child".into()),
        );
        app.transcript.info = json!({"id":"ses_child","parentID":"ses_parent","agent":"build"});
        app.online = true;
        app.fresh = true;
        app.draft.insert("retained draft");
        for size in [(110, 30), (80, 10)] {
            let frame = view::frame(&app, size);
            assert!(
                !frame
                    .lines
                    .iter()
                    .any(|line| line.text.contains("retained draft"))
            );
        }
        assert!(matches!(app.edit(Key::Char('x'), (110, 30)), Action::None));
        assert!(matches!(app.edit(Key::Enter, (110, 30)), Action::None));
        assert_eq!(app.draft.text(), "retained draft");
    }

    #[test]
    fn decoded_subagent_parent_navigation_switches_to_immediate_parent() {
        let size = (110, 30);
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_parent".into()),
        );
        app.draft.insert("parent draft");
        app.switch("ses_child".into());
        app.transcript.info = json!({"id":"ses_child","parentID":"ses_parent","agent":"build"});
        let mut action = Action::None;
        for key in crate::terminal::decode_input(b"\x1b[A") {
            action = app.edit(key, size);
        }
        let Action::Switch(parent) = action else {
            panic!("child parent navigation must switch")
        };
        assert_eq!(parent, "ses_parent");
        app.switch(parent);
        assert_eq!(app.draft.text(), "parent draft");
        app.switch("ses_child".into());
        app.transcript.info = json!({"id":"ses_child","parentID":"ses_parent","agent":"build"});
        app.draft.insert("child draft");
        let mut action = Action::None;
        for key in crate::terminal::decode_input(b"\x10Go to parent session\r") {
            action = app.edit(key, size);
        }
        let Action::Switch(parent) = action else {
            panic!("parent palette action must switch with a child draft")
        };
        assert_eq!(parent, "ses_parent");
        app.switch(parent);
        assert_eq!(app.draft.text(), "parent draft");
        app.switch("ses_child".into());
        assert_eq!(app.draft.text(), "child draft");
    }

    #[test]
    fn decoded_up_preserves_draft_cursor_and_root_does_not_navigate_to_parent() {
        let size = (110, 30);
        for (id, parent, agent) in [
            ("ses_root", None, "build"),
            ("ses_child", Some("ses_parent"), "btw"),
        ] {
            let mut app = App::new(
                Location {
                    directory: "/synthetic".into(),
                    workspace_id: None,
                },
                Selection::Exact(id.into()),
            );
            app.transcript.info = json!({"id":id,"parentID":parent,"agent":agent});
            app.draft.insert("first\nsecond");
            let before = app.draft.cursor();
            for key in crate::terminal::decode_input(b"\x1b[A") {
                assert!(matches!(app.edit(key, size), Action::None));
            }
            assert!(app.draft.cursor() < before);
            assert_eq!(app.id.as_deref(), Some(id));
        }
        let mut root = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_root".into()),
        );
        root.transcript.info = json!({"id":"ses_root","agent":"build"});
        for key in crate::terminal::decode_input(b"\x18\x1b[A") {
            assert!(!matches!(root.edit(key, size), Action::Switch(_)));
        }
        assert!(
            !view::frame(&root, size)
                .lines
                .iter()
                .any(|line| line.text.contains("Back to main"))
        );
    }

    #[test]
    fn worker_parent_binding_respects_remapping_and_root_history() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_child".into()),
        );
        app.transcript.info = json!({"id":"ses_child","parentID":"ses_parent","agent":"worker"});
        assert!(matches!(app.edit(Key::Up, (80, 24)), Action::Switch(id) if id == "ses_parent"));
        app.apply_settings(crate::settings::Settings::with(
            json!({"keybinds":{"session_parent":"ctrl+y"}}),
        ));
        assert!(!matches!(app.edit(Key::Up, (80, 24)), Action::Switch(_)));
        assert!(
            matches!(app.edit(Key::Ctrl('y'), (80, 24)), Action::Switch(id) if id == "ses_parent")
        );
    }

    #[test]
    fn thought_disclosure_click_space_and_escape_keep_composer_focus_safe() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.apply_settings(crate::settings::Settings::with(
            json!({"session":{"thinking":"hide"}}),
        ));
        app.transcript.messages = vec![
            json!({"id":"msg", "type":"assistant", "time":{"completed":10}, "content":[{"id":"reason","type":"reasoning","text":"**Investigating**\n\nActual reasoning.","time":{"created":1,"completed":5}}]}),
        ];
        let frame = view::frame(&app, (100, 30));
        let (row, hit) = frame
            .lines
            .iter()
            .enumerate()
            .find_map(|(row, line)| match &line.hit {
                Some(hit @ terminal::Hit::Toggle { target, .. }) if target == "thought" => {
                    Some((row, hit.clone()))
                }
                _ => None,
            })
            .expect("thought row");
        app.edit(Key::Click { row, col: 8 }, (100, 30));
        assert_eq!(app.activity_focus.as_ref(), Some(&hit));
        assert!(app.expanded_changes.contains(&hit));
        app.edit(Key::Char(' '), (100, 30));
        assert!(!app.expanded_changes.contains(&hit));
        app.edit(Key::Escape, (100, 30));
        assert!(app.activity_focus.is_none());
        app.edit(Key::Char('x'), (100, 30));
        assert_eq!(app.draft.text(), "x");
    }

    #[test]
    fn transcript_mouse_drag_stays_within_visible_chat_plane() {
        let mut app = crate::browse::sample();
        let size = (120, 36);
        let columns = view::transcript_columns(&app, size);
        let frame = view::frame(&app, size);
        let top = crate::atelier::session_header_rows(&app, size.1);
        let row = (top..top + view::chat_rows(&app, size))
            .find(|row| {
                frame
                    .lines
                    .get(*row)
                    .is_some_and(|line| !line.text.trim().is_empty())
            })
            .unwrap();
        app.edit(
            Key::MouseDown {
                row,
                col: columns.start.saturating_sub(1),
            },
            size,
        );
        assert!(app.text_selection.is_none());
        app.edit(
            Key::MouseDown {
                row,
                col: columns.start,
            },
            size,
        );
        app.edit(
            Key::MouseDrag {
                row: size.1 - 1,
                col: size.0 - 1,
            },
            size,
        );
        let selected = app.selection_text(size);
        let allowed = frame.lines[top..top + view::chat_rows(&app, size)]
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!selected.is_empty());
        for word in selected.split_whitespace() {
            assert!(allowed.contains(word), "{word:?}");
        }
        assert!(!selected.contains("commands"));
    }

    #[test]
    fn clicking_transcript_markdown_link_or_bare_uri_opens_the_url() {
        let size = (100, 36);
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_links".into()),
        );
        app.id = Some("ses_links".into());
        app.online = true;
        app.transcript.messages = vec![
            json!({
                "id": "msg_u1",
                "type": "user",
                "text": "Check https://example.test/user-link and file:///etc/hosts",
                "time": {"created": 1}
            }),
            json!({
                "id": "msg_a1",
                "type": "assistant",
                "content": [{
                    "type": "text",
                    "text": "Read [the docs](https://example.test/docs) or visit https://example.test/bare?x=1."
                }],
                "time": {"created": 2, "completed": 3}
            }),
        ];
        let frame = view::frame(&app, size);
        let col_of = |needle: &str| {
            frame
                .lines
                .iter()
                .enumerate()
                .skip(3)
                .find_map(|(row, line)| {
                    let byte = line.text.find(needle)?;
                    let col = unicode_width::UnicodeWidthStr::width(&line.text[..byte]);
                    Some((row, col))
                })
                .unwrap_or_else(|| panic!("missing {needle:?} in frame"))
        };

        let (docs_row, docs_col) = col_of("the docs");
        app.edit(
            Key::MouseDown {
                row: docs_row,
                col: docs_col,
            },
            size,
        );
        assert!(matches!(
            app.edit(
                Key::Click {
                    row: docs_row,
                    col: docs_col,
                },
                size,
            ),
            Action::OpenUrl(url) if url == "https://example.test/docs"
        ));

        let (bare_row, bare_col) = col_of("https://example.test/bare?x=1");
        app.edit(
            Key::MouseDown {
                row: bare_row,
                col: bare_col,
            },
            size,
        );
        assert!(matches!(
            app.edit(
                Key::Click {
                    row: bare_row,
                    col: bare_col,
                },
                size,
            ),
            Action::OpenUrl(url) if url == "https://example.test/bare?x=1"
        ));

        let (user_row, user_col) = col_of("https://example.test/user-link");
        app.edit(
            Key::MouseDown {
                row: user_row,
                col: user_col,
            },
            size,
        );
        assert!(matches!(
            app.edit(
                Key::Click {
                    row: user_row,
                    col: user_col,
                },
                size,
            ),
            Action::OpenUrl(url) if url == "https://example.test/user-link"
        ));

        let (file_row, file_col) = col_of("file:///etc/hosts");
        app.edit(
            Key::MouseDown {
                row: file_row,
                col: file_col,
            },
            size,
        );
        assert!(matches!(
            app.edit(
                Key::Click {
                    row: file_row,
                    col: file_col,
                },
                size,
            ),
            Action::OpenUrl(url) if url == "file:///etc/hosts"
        ));
        assert!(app.message_menu.is_none());

        // Dragging across a link selects text instead of opening the link.
        app.edit(
            Key::MouseDown {
                row: docs_row,
                col: docs_col,
            },
            size,
        );
        app.edit(
            Key::MouseDrag {
                row: docs_row,
                col: docs_col + 3,
            },
            size,
        );
        assert!(matches!(
            app.edit(
                Key::Click {
                    row: docs_row,
                    col: docs_col + 3,
                },
                size,
            ),
            Action::None
        ));
    }

    fn transcript_app(id: &str, messages: Vec<Value>) -> App {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact(id.into()),
        );
        app.id = Some(id.into());
        app.online = true;
        app.fresh = true;
        app.transcript.messages = messages;
        app
    }

    fn locate(app: &App, size: (usize, usize), needle: &str) -> (usize, usize) {
        view::frame(app, size)
            .lines
            .iter()
            .enumerate()
            .skip(3)
            .find_map(|(row, line)| {
                let byte = line.text.find(needle)?;
                Some((row, terminal::cell_width(&line.text[..byte])))
            })
            .unwrap_or_else(|| panic!("missing {needle:?} in frame"))
    }

    fn click_at(app: &mut App, size: (usize, usize), (row, col): (usize, usize)) -> Action {
        app.clicks = None;
        app.edit(Key::MouseDown { row, col }, size);
        app.edit(Key::Click { row, col }, size)
    }

    fn drag_between(
        app: &mut App,
        size: (usize, usize),
        (row, col): (usize, usize),
        to: (usize, usize),
    ) -> Action {
        app.clicks = None;
        app.edit(Key::MouseDown { row, col }, size);
        app.edit(
            Key::MouseDrag {
                row: to.0,
                col: to.1,
            },
            size,
        );
        app.edit(
            Key::Click {
                row: to.0,
                col: to.1,
            },
            size,
        )
    }

    #[test]
    fn messages_keep_receipts_without_inline_copy_controls() {
        let user = "Prompt with **formatting**";
        let reply = "Answer with `code`";
        let file = json!({"name":"attachment.png","mime":"image/png","content":{"type":"managed","digest":"synthetic"}});
        for (size, files) in [((80, 24), Vec::new()), ((110, 40), vec![file])] {
            let mut app = transcript_app(
                "ses_copy_icon",
                vec![
                    json!({"id":"user","type":"user","text":user,"files":files,"time":{"consumed":1}}),
                    json!({"id":"answer","type":"assistant","content":[{"type":"text","text":reply}]}),
                ],
            );
            for text in ["Prompt with", "Answer with"] {
                let at = locate(&app, size, text);
                assert!(matches!(click_at(&mut app, size, at), Action::None));
                assert!(app.message_menu.is_none());
            }
            let grid = crate::testing::grid(&view::frame(&app, size));
            let rows = grid.rows();
            assert!(rows.iter().all(|row| !row.contains('⧉')));
            assert!(rows.iter().any(|row| row.contains("✓✓")));
            assert!(rows.iter().any(|row| row.trim_end().ends_with("YCoding")));
        }
    }

    #[test]
    fn message_actions_copy_canonical_markdown_and_selection_copies_tables_as_markdown() {
        let size = (100, 40);
        let source = "Intro line for the answer.\n\n| Host | State |\n| :--- | ---: |\n| alpha | ready |\n| beta | down |\n\n```text\n  +--+\n  |  |\n  +--+\n```";
        let mut app = transcript_app(
            "ses_actions",
            vec![json!({
                "id": "msg_a1",
                "type": "assistant",
                "content": [{"type": "text", "text": source}],
                "time": {"created": 2, "completed": 3}
            })],
        );
        let intro = locate(&app, size, "Intro line");
        app.edit(
            Key::MenuClick {
                row: intro.0,
                col: intro.1,
            },
            size,
        );
        assert_eq!(
            app.message_menu.as_ref().map(|menu| menu.id.as_str()),
            Some("msg_a1")
        );
        let frame = view::frame(&app, size);
        assert!(frame.lines[intro.0 + 1].text.contains(" Copy"));
        assert!(!frame.lines.iter().any(|line| line.text.contains(" Undo")));
        assert!(matches!(app.edit(Key::Enter, size), Action::Copy(text) if text == source));
        assert!(app.message_menu.is_none());
        app.edit(
            Key::MenuClick {
                row: intro.0,
                col: intro.1,
            },
            size,
        );
        assert!(matches!(app.edit(Key::Escape, size), Action::None));
        assert!(app.message_menu.is_none());

        let header = locate(&app, size, "│ Host");
        let last = locate(&app, size, "down");
        assert!(matches!(
            drag_between(&mut app, size, header, (last.0, last.1 + 8)),
            Action::None
        ));
        assert!(app.message_menu.is_none());
        assert!(matches!(
            app.edit(Key::Ctrl('c'), size),
            Action::Copy(text) if text == "| Host | State |\n| :--- | ---: |\n| alpha | ready |\n| beta | down |"
        ));

        let alpha = locate(&app, size, "alpha");
        let ready = locate(&app, size, "ready");
        drag_between(&mut app, size, alpha, (ready.0, ready.1 + 4));
        assert!(matches!(
            app.edit(Key::Ctrl('c'), size),
            Action::Copy(text) if text == "alpha\tready"
        ));

        let diagram = locate(&app, size, "+--+");
        let start = view::transcript_columns(&app, size).start;
        drag_between(
            &mut app,
            size,
            (diagram.0, start),
            (diagram.0 + 2, diagram.1 + 4),
        );
        assert!(matches!(
            app.edit(Key::Ctrl('c'), size),
            Action::Copy(text) if text == "  +--+\n  |  |\n  +--+"
        ));
    }

    #[test]
    fn queued_message_actions_withdraw_through_pending_remove_and_edit_after_acknowledgement() {
        let size = (100, 36);
        let mut app = transcript_app(
            "ses_queue",
            vec![
                json!({"id": "msg_u1", "type": "user", "text": "First prompt", "time": {"created": 1}}),
            ],
        );
        app.transcript.pending = vec![json!({
            "id": "msg_pending_1",
            "type": "user",
            "data": {"text": "Queued **follow-up**"}
        })];
        let queued = locate(&app, size, "Queued");
        app.edit(
            Key::MenuClick {
                row: queued.0,
                col: queued.1,
            },
            size,
        );
        let frame = view::frame(&app, size);
        for label in [" Copy", " Undo", " Edit"] {
            assert!(
                frame.lines.iter().any(|line| line.text.contains(label)),
                "{label}"
            );
        }
        app.edit(Key::Down, size);
        let Action::Control(identity, call, _) = app.edit(Key::Enter, size) else {
            panic!("expected a pending withdrawal");
        };
        assert!(
            matches!(&identity, Identity::Pending(session, id) if session == "ses_queue" && id == "msg_pending_1")
        );
        assert_eq!(call.operation, "session.pending.remove");
        assert_eq!(
            call.request,
            json!({"params": {"sessionID": "ses_queue", "messageID": "msg_pending_1"}})
        );
        assert!(app.pending_edit.is_none());
        assert!(app.message_menu.is_none());

        for accepted in [false, true] {
            app.edit(
                Key::MenuClick {
                    row: queued.0,
                    col: queued.1,
                },
                size,
            );
            app.edit(Key::Down, size);
            app.edit(Key::Down, size);
            let Action::Control(identity, call, _) = app.edit(Key::Enter, size) else {
                panic!("expected an edit withdrawal");
            };
            assert_eq!(call.operation, "session.pending.remove");
            assert_eq!(app.draft.text(), "");
            app.settle_pending_edit(&identity, accepted);
        }
        assert_eq!(app.draft.text(), "Queued **follow-up**");

        app.transcript.messages.push(json!({
            "id": "msg_pending_1",
            "type": "user",
            "text": "Queued **follow-up**",
            "time": {"created": 5}
        }));
        assert_eq!(
            crate::message_menu::items(
                &app,
                "msg_pending_1",
                &crate::message_menu::Context::default()
            ),
            vec![crate::message_menu::Item::Copy]
        );
    }

    #[test]
    fn transcript_selection_stays_anchored_and_edge_drag_scrolls_offscreen_rows_into_the_copy() {
        let size = (100, 30);
        let messages = (0..40)
            .map(|index| {
                json!({
                    "id": format!("msg_{index:02}"),
                    "type": "assistant",
                    "content": [{"type": "text", "text": format!("Paragraph number {index:02} with steady words")}],
                    "time": {"created": index * 10 + 1, "completed": index * 10 + 2}
                })
            })
            .collect();
        let mut app = transcript_app("ses_scroll", messages);
        let initial = view::frame(&app, size)
            .lines
            .iter()
            .filter_map(|line| {
                let at = line.text.find("Paragraph number ")?;
                line.text[at + 17..at + 19].parse::<usize>().ok()
            })
            .min()
            .unwrap();
        assert!(initial > 2);

        let target = format!("Paragraph number {:02}", (initial + 39) / 2);
        let last = locate(&app, size, &target);
        drag_between(&mut app, size, last, (last.0, last.1 + 18));
        view::scroll(&mut app, size, true, Some(3));
        assert_eq!(app.selection_text(size), target);
        let moved = locate(&app, size, &target);
        assert_eq!(moved.0, last.0 + 3);
        assert_eq!(
            terminal::cells(&view::frame(&app, size).lines[moved.0], size.0)[moved.1]
                .0
                .background_color,
            Some(crate::style::Color::DarkGrey)
        );

        let anchor = locate(&app, size, &target);
        app.clicks = None;
        app.edit(
            Key::MouseDown {
                row: anchor.0,
                col: anchor.1,
            },
            size,
        );
        app.edit(Key::MouseDrag { row: 1, col: 10 }, size);
        for _ in 0..30 {
            app.drag_tick(size);
        }
        let copied = app.selection_text(size);
        assert!(
            copied.contains(&format!("Paragraph number {:02}", initial - 1)),
            "{copied}"
        );
        app.edit(Key::Click { row: 1, col: 10 }, size);
        assert!(app.message_menu.is_none());

        let word = locate(&app, size, "steady");
        app.clicks = None;
        for _ in 0..2 {
            app.edit(
                Key::MouseDown {
                    row: word.0,
                    col: word.1,
                },
                size,
            );
            app.edit(
                Key::Click {
                    row: word.0,
                    col: word.1,
                },
                size,
            );
        }
        assert_eq!(app.selection_text(size), "steady");
        assert!(app.message_menu.is_none());
        app.edit(
            Key::MouseDown {
                row: word.0,
                col: word.1,
            },
            size,
        );
        app.edit(
            Key::Click {
                row: word.0,
                col: word.1,
            },
            size,
        );
        let line = app.selection_text(size);
        assert!(
            line.starts_with("Paragraph number ") && line.ends_with(" with steady words"),
            "{line}"
        );
    }

    #[test]
    fn decoded_btw_parent_shortcut_switches_and_restores_both_drafts() {
        let size = (110, 30);
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_parent".into()),
        );
        app.draft.insert("parent draft");
        app.switch("ses_btw".into());
        app.transcript.info = json!({"id":"ses_btw","parentID":"ses_parent","agent":"btw"});
        app.draft.insert("side draft");
        let mut action = Action::None;
        for key in crate::terminal::decode_input(b"\x18\x1b[A") {
            action = app.edit(key, size);
        }
        let Action::Switch(parent) = action else {
            panic!("parent shortcut must switch")
        };
        assert_eq!(parent, "ses_parent");
        app.switch(parent);
        assert_eq!(app.draft.text(), "parent draft");
        app.switch("ses_btw".into());
        assert_eq!(app.draft.text(), "side draft");
    }

    #[test]
    fn btw_footer_click_switches_to_immediate_parent_and_restores_drafts() {
        let size = (110, 30);
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_parent".into()),
        );
        app.draft.insert("parent draft");
        app.switch("ses_btw".into());
        app.transcript.info = json!({"id":"ses_btw","parentID":"ses_parent","agent":"btw"});
        app.draft.insert("side draft");
        let frame = view::frame(&app, size);
        let (row, line) = frame
            .lines
            .iter()
            .enumerate()
            .find(|(_, line)| line.text.contains("Back to main"))
            .expect("BTW footer parent action");
        let col = line.text.find("Back to main").unwrap();
        assert!(matches!(
            app.edit(
                Key::Click {
                    row,
                    col: col + "Back to main".len() + 1
                },
                size
            ),
            Action::None
        ));
        assert!(
            matches!(app.modal, Modal::None),
            "a click between footer items opens nothing"
        );
        assert!(matches!(
            app.edit(Key::Click { row: 3, col: 3 }, (110, 5)),
            Action::None
        ));
        let bytes = format!("\x1b[<0;{};{}m", col + 1, row + 1);
        let mut action = Action::None;
        for key in crate::terminal::decode_input(bytes.as_bytes()) {
            action = app.edit(key, size);
        }
        let Action::Switch(parent) = action else {
            panic!("footer click must switch")
        };
        assert_eq!(parent, "ses_parent");
        app.switch(parent);
        assert_eq!(app.draft.text(), "parent draft");
        app.switch("ses_btw".into());
        assert_eq!(app.draft.text(), "side draft");
    }

    fn swarm_app() -> App {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_lead".into()),
        );
        app.online = true;
        app.fresh = true;
        app.transcript.info = json!({"id":"ses_lead","title":"Lead"});
        app.attention.masters = Some(vec!["ses_lead".into()]);
        app.presentation_time = Some(1_000);
        let mut swarm =
            crate::board::RailSwarm::new("proj_swarm".into(), "ses_lead".into(), "ses_lead".into());
        swarm.dirty = false;
        swarm.settle(Ok(json!({"groupID":"proj_swarm","nodes":[
            {"sessionID":"ses_lead","title":"Lead","role":"master","state":"running"},
            {"sessionID":"ses_scout","parentSessionID":"ses_lead","title":"Scout","role":"subagent","state":"running"},
            {"sessionID":"ses_sup","parentSessionID":"ses_lead","title":"Supervisor","role":"supervisor","state":"supervising"},
            {"sessionID":"ses_api","parentSessionID":"ses_sup","title":"API member","role":"member","state":"running"},
            {"sessionID":"ses_ui","parentSessionID":"ses_sup","title":"UI member","role":"member","state":"idle"},
            {"sessionID":"ses_tests","parentSessionID":"ses_api","title":"Test runner","role":"subagent","state":"completed"},
            {"sessionID":"ses_lint","parentSessionID":"ses_api","title":"Lint","role":"subagent","state":"failed"},
            {"sessionID":"ses_docs","parentSessionID":"ses_ui","title":"Docs","role":"subagent","state":"idle"},
        ]})));
        swarm.event(
            &json!({"type":"session.task.updated","data":{"sessionID":"ses_ui",
            "change":{"type":"question_asked","question":{"text":"Which layout?"}}}}),
        );
        swarm.event(&json!({"id":"evt_blocked","type":"coordination.subagent.request.blocked",
            "data":{"sessionID":"ses_ui","agent":"Reviewer","reason":"concurrency-ceiling","message":"Slots full"}}));
        app.rail_swarm = Some(swarm);
        app
    }

    fn swarm_lines(app: &App, size: (usize, usize)) -> Vec<String> {
        view::frame(app, size)
            .lines
            .iter()
            .map(|line| line.text.trim_end().to_owned())
            .collect()
    }

    fn swarm_cell(lines: &[String], row: usize, col: usize) -> char {
        lines[row].chars().nth(col).unwrap_or(' ')
    }

    /// The row and column of `title` in the Team page's list pane.
    fn swarm_at(lines: &[String], title: &str, width: usize) -> (usize, usize) {
        (0..lines.len())
            .find_map(|row| {
                let list = swarm_list(lines, row, width);
                list.find(title)
                    .map(|byte| (row, list[..byte].chars().count()))
            })
            .unwrap_or_else(|| panic!("{title} is not drawn:\n{}", lines.join("\n")))
    }

    /// The cells of a Team page row left of the list pane's right edge, where each entry's
    /// state word ends.
    fn swarm_list(lines: &[String], row: usize, width: usize) -> String {
        let edge = if width >= 110 {
            (width - 6) / 2
        } else {
            width - 4
        };
        lines[row]
            .chars()
            .take(edge)
            .collect::<String>()
            .trim_end()
            .to_owned()
    }

    #[compio::test]
    async fn update_completion_distinguishes_available_installed_and_failed() {
        use crate::updates::{Outcome, Updates, settle};
        let mut app = swarm_app();
        app.draft.insert("not sent");
        let version = "2.0.0";
        app.updates = Updates::Checking {
            task: compio::runtime::spawn(async { Ok(Outcome::Available("2.0.0".into())) }),
            manual: false,
        };
        let result = app.updates.next().await;
        settle(&mut app, result);
        assert!(matches!(&app.updates, Updates::Available(v) if v == version));
        assert!(matches!(app.modal, Modal::None));
        assert!(app.updates.next().now_or_never().is_none());
        app.updates = Updates::Installing(compio::runtime::spawn(async {
            Err(std::io::Error::other("Release changed"))
        }));
        let result = app.updates.next().await;
        settle(&mut app, result);
        assert!(matches!(app.updates, Updates::Idle(_)));
        assert!(
            app.actions
                .toast
                .as_ref()
                .unwrap()
                .message
                .contains("Release changed")
        );
        app.updates = Updates::Installing(compio::runtime::spawn(async {
            Ok(Outcome::Installed("2.0.0".into()))
        }));
        let result = app.updates.next().await;
        settle(&mut app, result);
        assert_eq!(app.updates.label().as_deref(), Some("Reopen for v2.0.0"));
        assert_eq!(app.draft.text(), "not sent");
    }

    #[test]
    fn local_update_is_available_from_the_palette_and_slash_command() {
        use crate::updates::Updates;
        let mut app = swarm_app();
        assert!(crate::palette::slash(&app, "update").is_none());
        app.updates = Updates::Idle(Instant::now());
        assert_eq!(crate::palette::slash(&app, "update"), Some(Command::Update));
        assert!(
            crate::palette::options(&app)
                .0
                .iter()
                .any(|option| option.title == "Check for updates")
        );
        let size = (160, 48);
        app.draft.insert("unsent message");
        app.updates = Updates::Available("1.2.3".into());
        let narrow = view::frame(&app, (32, 20));
        let footer = &narrow.lines[20 - crate::atelier::bar_rows(20) + 1].text;
        assert!(footer.contains("/update v1.2.3"), "{footer}");
        let frame = view::frame(&app, size);
        let row = size.1 - 2;
        let label = &frame.lines[row].text;
        let col = crate::terminal::cell_width(label.split_once("/update v1.2.3").expect(label).0);
        app.edit(Key::Click { row, col }, size);
        assert!(matches!(app.modal, Modal::Update(_)));
        assert!(
            view::frame(&app, size)
                .lines
                .iter()
                .any(|line| line.text.contains("Update YCoding to v1.2.3?"))
        );
        app.edit(Key::Enter, size);
        assert!(matches!(app.modal, Modal::None));
        assert!(matches!(app.updates, Updates::Available(_)));
        assert_eq!(app.draft.text(), "unsent message");
    }

    #[test]
    fn team_activity_and_attention_are_visible_beside_the_roster() {
        let mut app = swarm_app();
        app.run(Command::Swarm);
        for size in [(160, 48), (110, 40)] {
            let lines = swarm_lines(&app, size);
            let summary = lines[3..6].join(" ");
            for fact in ["8 sessions", "1 waiting", "1 blocked", "1 failed"] {
                assert!(summary.contains(fact), "{fact}: {summary}");
            }
            let edge = (size.0 - 6) / 2;
            let inspector = lines
                .iter()
                .skip(7)
                .map(|line| line.chars().skip(edge).collect::<String>())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                inspector.contains("Which layout?") && inspector.contains("Slots full"),
                "{inspector}"
            );
            assert!(inspector.contains("Lint"));
        }
    }

    #[test]
    fn swarm_page_lists_the_family_as_an_indented_tree_at_wide_and_narrow_widths() {
        let order = [
            ("Lead", 0, "running"),
            ("Scout", 1, "running"),
            ("Supervisor", 1, "supervising"),
            ("API member", 2, "running"),
            ("Test runner", 3, "completed"),
            ("Lint", 3, "failed"),
            ("UI member", 2, "waiting"),
            ("Docs", 3, "idle"),
            ("Reviewer", 3, "blocked"),
        ];
        let twigs = [
            ("Scout", '├'),
            ("Supervisor", '└'),
            ("API member", '├'),
            ("Test runner", '├'),
            ("Lint", '└'),
            ("UI member", '└'),
            ("Docs", '├'),
            ("Reviewer", '└'),
        ];
        for size in [(200, 52), (120, 40), (80, 40)] {
            let mut app = swarm_app();
            app.run(Command::Swarm);
            let frame = view::frame(&app, size);
            let lines = swarm_lines(&app, size);
            let page = lines.join("\n");
            let top = if size.0 >= 110 { 7 } else { 5 };
            assert!(
                lines[1].starts_with(" YCoding   ") && lines[1].contains("Team"),
                "the page bar names the page: {page}"
            );
            assert!(
                !lines[1].contains("FOCUS"),
                "a page shows no view tabs: {page}"
            );
            assert!(
                page.contains("8 sessions") && page.contains("1 waiting"),
                "{page}"
            );
            assert!(
                swarm_list(&lines, top, size.0).contains(&crate::chrome::small_caps("sessions")),
                "the list pane opens with its small-caps heading: {page}"
            );
            assert!(
                swarm_list(&lines, top + 1, size.0).contains("────"),
                "a hairline rules off the heading: {page}"
            );
            let lead = swarm_at(&lines, "Lead", size.0);
            assert_eq!(lead, (top + 2, 6), "{size:?}\n{page}");
            let mut previous = None;
            for (title, depth, state) in order {
                let at = swarm_at(&lines, title, size.0);
                assert_eq!(
                    at.1,
                    lead.1 + 3 * depth,
                    "{size:?}: {title} indents three cells per level\n{page}"
                );
                assert!(
                    previous.is_none_or(|row| at.0 > row),
                    "{size:?}: {title} follows in reading order\n{page}"
                );
                previous = Some(at.0);
                assert!(
                    swarm_list(&lines, at.0, size.0).ends_with(state),
                    "{size:?}: {title} ends its row on its state word\n{page}"
                );
            }
            for (title, twig) in twigs {
                let at = swarm_at(&lines, title, size.0);
                assert_eq!(swarm_cell(&lines, at.0, at.1 - 5), twig, "{title}\n{page}");
                assert_eq!(swarm_cell(&lines, at.0, at.1 - 4), '─', "{title}\n{page}");
            }
            let scout = swarm_at(&lines, "Scout", size.0);
            assert_eq!(
                swarm_cell(&lines, scout.0 + 1, lead.1 - 2),
                '│',
                "the rail runs on under the parent's glyph\n{page}"
            );
            assert!(
                lines[lead.0 + 1].contains("master · current Session"),
                "{page}"
            );
            assert!(lines[scout.0 + 1].contains("subagent"), "{page}");
            let ui = swarm_at(&lines, "UI member", size.0);
            assert!(lines[ui.0 + 2].contains("Which layout?"), "{page}");
            let reviewer = swarm_at(&lines, "Reviewer", size.0);
            assert!(
                lines[reviewer.0 + 2].contains("concurrency-ceiling · Slots full"),
                "{page}"
            );
            let cells = crate::terminal::cells(&frame.lines[lead.0], size.0);
            assert_eq!(cells[2].1, "▌", "{page}");
            assert_eq!(cells[2].0.foreground_color, Some(crate::projects::INFO));
            assert!(
                cells[2..lead.1]
                    .iter()
                    .all(|cell| cell.0.background_color == Some(crate::projects::SELECTED)),
                "the selected entry sits on the raised band"
            );
            let scout_cells = crate::terminal::cells(&frame.lines[scout.0], size.0);
            assert_ne!(
                scout_cells[2].0.background_color,
                Some(crate::projects::SELECTED),
                "only the selected entry is banded"
            );
            if size.0 >= 110 {
                let edge = (size.0 - 6) / 2;
                let heading = lines[top].chars().skip(edge).collect::<String>();
                assert!(
                    heading.contains("Lead") && heading.contains("running"),
                    "the detail pane names the selected Session beside the list: {page}"
                );
                assert!(
                    lines.iter().any(|line| line
                        .chars()
                        .skip(edge)
                        .collect::<String>()
                        .contains(&crate::chrome::small_caps("role"))),
                    "{page}"
                );
                assert!(
                    !page.contains("▸ Lead"),
                    "no detail rows under the list: {page}"
                );
            } else {
                assert!(lines[size.1 - 6].contains("▸ Lead"), "{page}");
                assert!(
                    lines[size.1 - 5].contains("master · running · current Session"),
                    "{page}"
                );
            }
            assert!(lines[size.1 - 4].contains("esc back"), "{page}");
            assert!(lines[size.1 - 4].contains("enter open"), "{page}");
        }
        let size = (48, 24);
        let mut app = swarm_app();
        app.run(Command::Swarm);
        let lines = swarm_lines(&app, size);
        let page = lines.join("\n");
        let lead = swarm_at(&lines, "Lead", size.0);
        assert_eq!(
            lead,
            (5, 6),
            "a terminal under 60 columns keeps only the top bar: {page}"
        );
        for (title, depth, _) in &order[..5] {
            assert_eq!(
                swarm_at(&lines, title, size.0).1,
                lead.1 + 3 * depth,
                "{title}\n{page}"
            );
        }
    }

    #[test]
    fn swarm_page_states_never_show_counts_for_an_unread_board() {
        let size = (80, 24);
        let mut app = swarm_app();
        app.rail_swarm = None;
        app.attention.masters = None;
        app.run(Command::Swarm);
        let page = swarm_lines(&app, size).join("\n");
        assert!(page.contains("Loading team…"), "{page}");
        assert!(
            !page.contains("sessions") && !page.contains("Lead"),
            "{page}"
        );
        app.attention.masters = Some(Vec::new());
        let page = swarm_lines(&app, size).join("\n");
        assert!(page.contains("No team yet"), "{page}");
        assert!(
            page.contains("This Session is not part of a Project."),
            "{page}"
        );
        app.rail_swarm = Some(crate::board::RailSwarm::new(
            "proj_swarm".into(),
            "ses_lead".into(),
            "ses_lead".into(),
        ));
        let page = swarm_lines(&app, size).join("\n");
        assert!(page.contains("Loading team…"), "{page}");
        let swarm = app.rail_swarm.as_mut().unwrap();
        swarm.dirty = false;
        swarm.settle(Err("board read failed".into()));
        let lines = swarm_lines(&app, size);
        let page = lines.join("\n");
        assert!(page.contains("Team unavailable"), "{page}");
        assert!(
            page.contains("The Project board could not be read."),
            "{page}"
        );
        assert!(
            !page.contains("sessions") && !page.contains("0 running"),
            "{page}"
        );
        assert!(lines[size.1 - 3].contains("r retry"), "{page}");
        app.edit(Key::Char('r'), size);
        assert!(app.rail_swarm.as_ref().unwrap().dirty);
        let page = swarm_lines(&app, size).join("\n");
        assert!(page.contains("Loading team…"), "{page}");
        let mut app = swarm_app();
        app.run(Command::Swarm);
        app.online = false;
        let page = swarm_lines(&app, size).join("\n");
        assert!(page.contains("Team unavailable"), "{page}");
        assert!(page.contains("Disconnected from the backend."), "{page}");
        assert!(!page.contains("Scout"), "{page}");
    }

    #[test]
    fn swarm_spinners_step_on_the_motion_clock_and_settle_when_still() {
        let size = (120, 40);
        let mut app = swarm_app();
        app.run(Command::Swarm);
        let at = |app: &mut App, time: u64| {
            app.presentation_time = Some(time);
            view::frame(app, size)
        };
        let first = at(&mut app, 1_000);
        assert_eq!(first, at(&mut app, 1_100));
        assert_ne!(
            first,
            at(&mut app, 1_250),
            "running Sessions spin on the step"
        );
        app.apply_settings(crate::settings::Settings::with(
            json!({"animations": false}),
        ));
        let still = at(&mut app, 1_000);
        assert_eq!(still, at(&mut app, 1_250));
        assert_eq!(still, at(&mut app, 9_000));
        let lines = still
            .lines
            .iter()
            .map(|line| line.text.trim_end().to_owned())
            .collect::<Vec<_>>();
        let scout = swarm_at(&lines, "Scout", size.0);
        assert_eq!(swarm_cell(&lines, scout.0, scout.1 - 2), '●');
        assert_eq!(
            crate::terminal::cells(&still.lines[scout.0], size.0)[scout.1 - 2]
                .0
                .foreground_color,
            Some(crate::projects::SUCCESS)
        );
        assert!(
            !lines
                .iter()
                .any(|line| line.contains('┴') || line.contains('┬')),
            "no org-chart connectors"
        );
        app.apply_settings(crate::settings::Settings::with(json!({})));
        let swarm = app.rail_swarm.as_mut().unwrap();
        swarm.settle(Ok(json!({"groupID":"proj_swarm","nodes":[
            {"sessionID":"ses_lead","title":"Lead","role":"master","state":"idle"},
            {"sessionID":"ses_scout","parentSessionID":"ses_lead","title":"Scout","role":"subagent","state":"completed"},
        ]})));
        let idle = at(&mut app, 1_000);
        assert!(idle.lines.iter().any(|line| line.text.contains("Scout")));
        assert_eq!(idle, at(&mut app, 1_250));
        assert_eq!(idle, at(&mut app, 9_000));
    }

    #[test]
    fn swarm_page_opens_from_the_palette_and_navigates_sessions() {
        let size = (120, 40);
        let edge = (size.0 - 6) / 2;
        let mut app = swarm_app();
        app.draft.insert("keep the draft");
        let background = view::frame(&app, size);
        assert_eq!(crate::palette::slash(&app, "swarm"), Some(Command::Swarm));
        assert!(matches!(app.run(Command::Swarm), Action::None));
        let details = |app: &App| {
            swarm_lines(app, size)[7]
                .chars()
                .skip(edge)
                .collect::<String>()
        };
        assert!(swarm_lines(&app, size)[1].contains("Team"));
        assert!(swarm_lines(&app, size)[4].contains("8 sessions"));
        assert!(details(&app).contains("Lead"));
        assert!(
            !details(&app).contains("Open Session"),
            "the current Session is already open"
        );
        app.edit(Key::Down, size);
        assert!(details(&app).contains("Scout"));
        assert!(details(&app).contains("Open Session"));
        assert!(matches!(app.edit(Key::Enter, size), Action::Switch(id) if id == "ses_scout"));
        let lines = swarm_lines(&app, size);
        let byte = lines[7].find("Open Session").expect("the open action");
        let col = lines[7][..byte].chars().count();
        assert!(
            matches!(app.edit(Key::Click { row: 7, col }, size), Action::Switch(id) if id == "ses_scout"),
            "clicking Open Session opens the selected Session"
        );
        app.edit(Key::Left, size);
        assert!(details(&app).contains("Lead"));
        app.edit(Key::Right, size);
        assert!(details(&app).contains("Scout"));
        app.edit(Key::End, size);
        assert!(details(&app).contains("Reviewer"));
        assert!(
            !details(&app).contains("Open Session"),
            "a blocked request cannot open"
        );
        let page = swarm_lines(&app, size).join("\n");
        assert!(page.contains("concurrency-ceiling · Slots full"), "{page}");
        assert!(!swarm_lines(&app, size)[size.1 - 4].contains("enter open"));
        assert!(matches!(app.edit(Key::Enter, size), Action::None));
        let lines = swarm_lines(&app, size);
        let (row, col) = swarm_at(&lines, "API member", size.0);
        assert!(matches!(
            app.edit(Key::Click { row, col }, size),
            Action::None
        ));
        assert!(details(&app).contains("API member"));
        assert!(
            matches!(app.edit(Key::Click { row: row + 1, col }, size), Action::Switch(id) if id == "ses_api"),
            "any row of the selected entry opens it"
        );
        app.edit(Key::Escape, size);
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(app.draft.text(), "keep the draft");
        assert_eq!(view::frame(&app, size).lines, background.lines);
    }

    #[test]
    fn editor_selection_is_shown_as_pending_and_sent() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.editor_selection = Some(
            json!({"filePath":"/repo/a.rs","ranges":[{"text":"x","selection":{"start":{"line":1,"character":1},"end":{"line":1,"character":2}}}]}),
        );
        let lines = view::frame(&app, (100, 30)).lines;
        assert!(
            lines
                .iter()
                .any(|line| line.text.contains("/repo/a.rs") && line.text.contains("pending"))
        );
        app.editor_sent = true;
        assert!(
            view::frame(&app, (100, 30))
                .lines
                .iter()
                .any(|line| line.text.contains("/repo/a.rs") && line.text.contains("sent"))
        );
    }

    #[test]
    fn recall_event_appears_in_transcript_and_expands() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.transcript.messages.push(json!({
            "id": "prompt", "type": "user", "text": "Review the guide", "time": { "created": 0 }
        }));
        let event = json!({"id":"evt_recall","type":"session.recall.recorded","created":1000,"data":{"sessionID":"ses_test","key":"key","trigger":"prompt","methods":["bm25"],"outcome":"injected","items":[{"kind":"memory","id":"guide","stage":"injected","method":"bm25","source":{"id":"fixture","revision":"r1"}}],"elapsedMs":25,"injectedTokens":35}});
        assert!(apply_event(&mut app, &event, &mut false));
        let frame = view::frame(&app, (100, 30));
        let (row, line) = frame
            .lines
            .iter()
            .enumerate()
            .find(|(_, line)| line.text.contains("Recalled 1 memory: guide"))
            .unwrap();
        assert!(frame.lines[row - 1].text.contains("───"));
        assert!(line.text.trim_end().ends_with("25 ms · ~35 tokens"));
        let col = line.text.find('↺').unwrap();
        app.edit(Key::Click { row, col }, (100, 30));
        assert!(
            view::frame(&app, (100, 30))
                .lines
                .iter()
                .any(|line| line.text.contains("trigger prompt"))
        );
        app.edit(Key::Char(' '), (100, 30));
        assert!(app.draft.text().is_empty());
        assert!(
            !view::frame(&app, (100, 30))
                .lines
                .iter()
                .any(|line| line.text.contains("trigger prompt"))
        );
    }

    #[test]
    fn recall_rows_expand_independently_without_editing_the_composer() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.transcript.messages.push(json!({
            "id": "prompt", "type": "user", "text": "Review the guide", "time": { "created": 0 }
        }));
        for (id, name, created) in [("first", "alpha", 1), ("second", "beta", 2)] {
            app.recall.event(&json!({"id":id,"type":"session.recall.recorded","created":created,"data":{"key":id,"trigger":"prompt","methods":["bm25"],"outcome":"injected","items":[{"kind":"memory","id":name,"stage":"injected","method":"bm25","source":{"id":"fixture","revision":"r1"}}],"elapsedMs":2,"injectedTokens":9}}));
        }
        app.draft.insert("draft");
        let hit = |id: &str| crate::terminal::Hit::Toggle {
            message: id.into(),
            part: "recall".into(),
            target: "recall".into(),
        };
        let frame = view::frame(&app, (100, 30));
        let first = frame
            .lines
            .iter()
            .position(|line| line.text.contains("memory: alpha"))
            .unwrap();
        let second = frame
            .lines
            .iter()
            .position(|line| line.text.contains("memory: beta"))
            .unwrap();
        assert!(first < second);
        app.edit(Key::Click { row: first, col: 4 }, (100, 30));
        let frame = view::frame(&app, (100, 30));
        let second = frame
            .lines
            .iter()
            .position(|line| line.text.contains("memory: beta"))
            .unwrap();
        app.edit(
            Key::Click {
                row: second,
                col: 4,
            },
            (100, 30),
        );
        assert!(
            app.expanded_changes.contains(&hit("first"))
                && app.expanded_changes.contains(&hit("second"))
        );
        app.edit(Key::Enter, (100, 30));
        assert!(
            app.expanded_changes.contains(&hit("first"))
                && !app.expanded_changes.contains(&hit("second"))
        );
        assert_eq!(app.draft.text(), "draft");
    }

    #[test]
    fn notifications_selector_preserves_permission_refresh_and_filters_quota_attention() {
        for (plugins, enabled) in [
            (json!(["-internal:notifications"]), false),
            (json!(["-internal:notifications", "*"]), true),
        ] {
            let mut app = App::new(
                Location {
                    directory: "/repo".into(),
                    workspace_id: None,
                },
                Selection::Exact("ses_notice".into()),
            );
            app.apply_settings(crate::settings::Settings::with(json!({
                "plugins": plugins,
                "attention": {"notifications": true, "sound": false}
            })));
            let quota = json!({
                "id":"evt_quota_fixture", "type":"provider.quota.pace",
                "data":{"title":"Quota fixture","body":"Quota metering"}
            });
            notification_event(&mut app, &quota);
            assert_eq!(app.actions.toast.is_some(), enabled);
            let mut effects = Vec::new();
            app.attention
                .deliver_quotas(app.settings.attention(), false, |effect| {
                    effects.push(effect);
                    true
                });
            assert_eq!(
                effects,
                if enabled {
                    vec![crate::attention::Effect::Notify("Quota metering".into())]
                } else {
                    vec![]
                }
            );

            let permission = json!({
                "id":"evt_permission_fixture", "type":"permission.asked",
                "data":{"id":"permission_fixture","sessionID":"ses_notice"}
            });
            app.online = true;
            app.fresh = true;
            notification_event(&mut app, &permission);
            assert_eq!(
                decision::Kind::for_event("permission.asked"),
                Some(decision::Kind::Permission)
            );
            app.apply_decision_event(&permission);
            assert!(
                app.decisions
                    .iter()
                    .any(|item| item.identity.id() == "permission_fixture")
            );
            assert!(matches!(app.modal, Modal::Decision));
            assert_eq!(
                app.transcript.event("ses_notice", &app.epoch, &permission),
                crate::transcript::Event::RecheckDecisions
            );
            let mut needs_sync = false;
            assert!(apply_event(&mut app, &permission, &mut needs_sync));
            assert!(!needs_sync);
            assert!(app.fresh);
        }
    }

    #[test]
    fn bundled_diff_and_sidebar_slots_resolve_independently() {
        use crate::rail::{Section, Target};

        let size = (150, 40);
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_host".into()),
        );
        app.transcript.info = json!({"id":"ses_host","title":"Host fixture"});
        app.todos = vec![json!({"content":"Review fixture","status":"pending"})];
        app.mcp = vec![json!({"name":"fixture","status":"connected"})];
        crate::composer::apply(
            &mut app,
            crate::composer::Outcome::Tasks(
                "ses_host".into(),
                true,
                0,
                Ok((
                    json!({"data":[
                        {"sessionID":"ses_worker","parentID":"ses_host","agent":"worker","description":"Worker","state":"running"},
                    ],"summary":{"total":1,"active":1,"running":1,"waiting":0}}),
                    Default::default(),
                )),
            ),
        );

        let sections = |app: &App| {
            let mut rendered = crate::rail::render(app, 52, 52.0, size.1)
                .targets
                .into_iter()
                .filter_map(|(_, target)| match target {
                    Target::Section(section) => Some(section),
                    _ => None,
                })
                .collect::<Vec<_>>();
            rendered.dedup();
            rendered
        };
        assert_eq!(
            sections(&app),
            [
                Section::Session,
                Section::Context,
                Section::Todo,
                Section::Subagents,
                Section::Mcp
            ]
        );

        app.apply_settings(crate::settings::Settings::with(json!({
            "plugins": [
                "-*", {"package": "internal:sidebar-todo"}, "not-a-native-extension"
            ],
            "keybinds": {"diff_open": "f4"}
        })));
        assert_eq!(sections(&app), [Section::Session, Section::Todo]);
        assert_eq!(crate::palette::slash(&app, "diff"), None);
        let (_, commands) = crate::palette::options(&app);
        assert!(!commands.contains(&Command::Diff));
        assert!(commands.contains(&Command::Mcp));
        app.edit(Key::Function(4, false), size);
        assert!(!crate::history::engaged(&app));

        app.apply_settings(crate::settings::Settings::with(json!({
            "plugins": ["-diff-viewer", "*", "-ycoding.scrap"],
            "keybinds": {"diff_open": "f4"}
        })));
        assert_eq!(crate::palette::slash(&app, "diff"), Some(Command::Diff));
        assert!(matches!(
            app.edit(Key::Function(4, false), size),
            Action::History(_)
        ));
        assert!(crate::history::engaged(&app));
    }

    #[test]
    fn verified_frontend_route_preserves_native_input_and_retires_on_reconnect() {
        use crate::frontend_extensions::{Manifest, Route};

        let size = (100, 30);
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.online = true;
        app.draft.insert("kept draft");
        let location = app.location.clone();
        let fixture = |id: &str| Manifest {
            id: id.into(),
            routes: vec![Route {
                name: "startup".into(),
                title: "Fixture extension".into(),
                lines: vec!["Fixture extension page".into()],
            }],
            slots: Vec::new(),
        };
        app.accept_frontend_manifest(
            &Location {
                directory: "/other".into(),
                workspace_id: None,
            },
            fixture("fixture.startup"),
        );
        assert!(app.frontend_manifests().is_empty());
        app.accept_frontend_manifest(&location, fixture("fixture.startup"));

        let (options, commands) = crate::palette::options(&app);
        let index = commands
            .iter()
            .position(|command| *command == Command::FrontendRoute(0, 0))
            .unwrap();
        assert_eq!(options[index].category, "Extensions");
        app.run(commands[index]);
        assert!(app.frontend_route().is_some());
        app.accept_frontend_manifest(&location, fixture("fixture.startup"));
        app.accept_frontend_manifest(&location, fixture("fixture.other"));
        assert_eq!(app.frontend_manifests().len(), 2);
        assert_eq!(app.frontend_route().unwrap().name, "startup");
        app.modal = Modal::Help;
        assert!(app.frontend_route().is_none());
        app.modal = Modal::None;
        app.edit(Key::Escape, size);
        assert!(app.frontend_route().is_none());
        assert_eq!(app.draft.text(), "kept draft");
        app.disconnected("Disconnected");
        assert!(app.frontend_manifests().is_empty());
    }

    #[test]
    fn bundled_scrap_opens_from_palette_and_returns_home() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_current".into()),
        );
        let size = (80, 24);
        app.edit(Key::Ctrl('p'), size);
        assert!(matches!(app.modal, Modal::Commands(_)));
        for character in "Open scrap screen".chars() {
            app.edit(Key::Char(character), size);
        }
        app.edit(Key::Enter, size);
        assert!(matches!(app.modal, Modal::Scrap));

        let frame = crate::view::frame(&app, size);
        assert!(frame.cursor.is_none());
        assert_eq!(frame.lines.len(), 24);
        assert!(
            frame.lines[..23]
                .iter()
                .all(|line| line.text.trim().is_empty())
        );
        assert_eq!(frame.lines[23].text.len(), 80);
        assert!(frame.lines[23].text.starts_with(" ~/code/ycoding"));
        assert!(frame.lines[23].text.ends_with("esc home "));
        assert_eq!(
            crate::view::frame(&app, (10, 1)).lines[0].text,
            " esc home "
        );
        assert!(matches!(app.edit(Key::Char('x'), size), Action::None));
        assert!(matches!(app.modal, Modal::Scrap));
        assert!(matches!(app.edit(Key::Escape, size), Action::Landing));
        app.landing();
        assert!(app.id.is_none());
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn meeting_entry() {
        for selection in [Selection::Home, Selection::Exact("ses_current".into())] {
            let mut app = App::new(
                Location {
                    directory: "/repo".into(),
                    workspace_id: None,
                },
                selection,
            );
            let id = app.id.clone();
            let (options, commands) = crate::palette::options(&app);
            for (title, slash) in [("New Meeting", "new-meeting"), ("Meetings", "meetings")] {
                let index = options.iter().position(|row| row.title == title);
                assert!(index.is_some(), "missing palette item: {title}");
                assert_eq!(
                    crate::palette::slash(&app, slash),
                    Some(commands[index.unwrap()])
                );
            }
            app.draft.insert("private draft");
            app.run(crate::palette::slash(&app, "new-meeting").unwrap());
            let size = (80, 24);
            let text = view::frame(&app, size)
                .lines
                .into_iter()
                .map(|line| line.text)
                .collect::<Vec<_>>()
                .join("\n");
            for expected in [
                "Meet URL",
                "When addressed",
                "Speak enabled",
                "Start private Session",
                "Join Google Meet",
            ] {
                assert!(text.contains(expected), "{expected}: {text}");
            }
            assert!(matches!(app.edit(Key::Escape, size), Action::None));
            assert!(matches!(app.modal, Modal::None));
            assert_eq!(id, app.id);
            assert_eq!(app.draft.text(), "private draft");
        }
    }

    #[test]
    fn new_session_returns_to_home_without_creating_a_session() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: Some("workspace".into()),
            },
            Selection::Exact("ses_current".into()),
        );
        let size = (80, 24);
        for character in "/new".chars() {
            app.edit(Key::Char(character), size);
        }
        assert!(matches!(app.edit(Key::Enter, size), Action::Landing));
        assert_eq!(app.location.workspace_id.as_deref(), Some("workspace"));
        app.edit(Key::Ctrl('x'), size);
        assert!(matches!(app.edit(Key::Char('n'), size), Action::Landing));
        app.landing();
        assert_eq!(app.location.workspace_id.as_deref(), Some("workspace"));
        assert!(app.id.is_none());
    }

    #[test]
    fn control_c_clears_a_focused_draft_before_exiting() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        let size = (80, 24);
        app.draft.insert("keep typing");
        assert!(matches!(app.edit(Key::CtrlCPress, size), Action::None));
        assert!(app.draft.text().is_empty());
        assert!(app.quit_hint(Instant::now()).is_none());
        assert!(matches!(app.edit(Key::CtrlCPress, size), Action::None));
        assert!(matches!(app.edit(Key::CtrlCPress, size), Action::Quit));
        app.draft.insert("abc");
        assert!(matches!(app.edit(Key::Ctrl('b'), size), Action::None));
        app.edit(Key::Char('X'), size);
        assert_eq!(app.draft.text(), "abXc");
    }

    #[test]
    fn control_c_quit_confirmation_expires_and_preserves_explicit_exit() {
        let mut app = image_app("");
        app.draft.clear();
        let size = (80, 24);
        let now = Instant::now();
        let footer = view::frame(&app, size).lines.last().unwrap().text.clone();

        for _ in 0..8 {
            assert!(matches!(
                app.edit_at(Key::Ctrl('c'), size, now),
                Action::None
            ));
        }
        assert_eq!(
            app.quit_hint(now),
            Some("Use /exit to quit in this terminal")
        );
        assert!(matches!(
            app.edit_at(Key::CtrlCPress, size, now),
            Action::None
        ));
        assert_eq!(app.quit_hint(now), Some("Press Ctrl+C again to exit"));
        let frame = view::frame(&app, size);
        assert_eq!(frame.lines.last().unwrap().text, footer);
        assert!(
            frame
                .lines
                .iter()
                .any(|line| line.text.contains("Press Ctrl+C"))
        );
        let later = now + Duration::from_secs(3);
        assert!(app.quit_hint(later).is_none());
        assert!(matches!(
            app.edit_at(Key::CtrlCPress, size, later),
            Action::None
        ));
        assert!(matches!(
            app.edit_at(Key::CtrlCPress, size, later),
            Action::Quit
        ));
        assert!(matches!(app.run(Command::Exit), Action::Quit));
        assert!(matches!(app.edit(Key::Ctrl('d'), size), Action::Quit));
    }

    #[test]
    fn control_c_preserves_modal_dismissal_and_running_interrupt() {
        let mut app = image_app("");
        app.draft.clear();
        let size = (80, 24);
        app.modal = Modal::Help;
        assert!(matches!(app.edit(Key::CtrlCPress, size), Action::None));
        assert!(matches!(app.modal, Modal::Help));
        assert!(matches!(app.edit(Key::Escape, size), Action::None));
        assert!(matches!(app.modal, Modal::None));
        assert!(app.quit_hint(Instant::now()).is_none());

        app.transcript.running = true;
        assert!(matches!(app.edit(Key::CtrlCPress, size), Action::None));
        assert!(matches!(
            app.edit(Key::Escape, size),
            Action::Control(Identity::Interrupt(id), call, _)
                if Some(&id) == app.id.as_ref() && call.operation == "session.interrupt"
        ));
        assert!(app.quit_hint(Instant::now()).is_none());
        assert!(matches!(app.edit(Key::Ctrl('g'), size), Action::None));
    }

    #[test]
    fn configured_interrupt_respects_completion_idle_and_in_flight_writes() {
        let mut app = image_app("");
        app.draft.replace("retain draft");
        let size = (80, 24);
        app.keymap = crate::keymap::Keymap::new(&json!({"session_interrupt":"ctrl+g"}));
        app.autonomy = json!({"effective":{"answers":"auto"},"goal":{"status":"active"}});
        assert!(matches!(app.edit(Key::Ctrl('g'), size), Action::None));
        assert!(matches!(app.run(Command::Interrupt), Action::Control(..)));

        app.transcript.running = true;
        app.keymap = crate::keymap::Keymap::new(&json!({"session_interrupt":"escape"}));
        app.draft.replace("$skill");
        app.sync_slash(true);
        assert!(app.completion.is_some());
        assert!(matches!(app.edit(Key::Escape, size), Action::None));
        assert!(app.completion.is_none());
        assert_eq!(app.draft.text(), "$skill");

        app.keymap = crate::keymap::Keymap::new(&json!({"session_interrupt":"ctrl+g"}));
        for key in terminal::decode_input(b"\x1b[103;5:2u") {
            assert!(matches!(app.edit(key, size), Action::None));
        }
        let Action::Control(identity, _, label) = app.edit(Key::Ctrl('g'), size) else {
            panic!("configured interrupt did not send");
        };
        app.busy = Some(Mutation::Control(identity, label));
        assert!(matches!(app.edit(Key::Ctrl('g'), size), Action::None));
        assert_eq!(app.draft.text(), "$skill");
    }

    #[test]
    fn custom_command_with_clipboard_images_reaches_command_admission() {
        let mut app = image_app("/tools:review 😀 inspect ");
        app.commands = vec![json!({"name":"tools:review"})];
        app.transcript.info =
            json!({"agent":"build","model":{"providerID":"test","id":"test-model"}});
        app.agents = vec![json!({"id":"build","mode":"primary"})];
        app.models = vec![json!({"providerID":"test","id":"test-model","enabled":true})];
        app.catalog.settle(true, None);
        app.draft.insert("then ");
        let second = include_bytes!("../../core/src/resources/image/portrait.png");
        let size = (110, 30);
        assert!(matches!(
            app.edit(Key::Paste(String::new()), size),
            Action::Clipboard
        ));
        app.clipboard_settled(
            &app.epoch.clone(),
            &app.id.clone(),
            Ok(crate::clipboard::Content::Files(vec![
                crate::clipboard::File {
                    name: "clipboard.png".into(),
                    mime: "image/png",
                    bytes: second.to_vec(),
                },
            ])),
        );
        let Action::Send(prompt) = app.edit(Key::Enter, size) else {
            panic!("expected command submission");
        };
        let receipt = Submission {
            id: "msg_test".into(),
            prompt,
            state: SendState::Admitting,
            epoch: app.epoch.clone(),
            admitted: None,
        };
        let call = receipt.admission("ses_test");
        assert_eq!(call.operation, "session.command");
        let payload = image_wire(call);
        assert_eq!(payload["command"], "tools:review");
        assert_eq!(payload["arguments"], "😀 inspect [Image 1] then [Image 2]");
        let files = payload["files"].as_array().unwrap();
        assert_eq!(files.len(), 2);
        let managed = files
            .iter()
            .zip([IMAGE, second.as_slice()])
            .enumerate()
            .map(|(i, (file, bytes))| {
                let (start, end, label) = [(11, 20, "[Image 1]"), (26, 35, "[Image 2]")][i];
                assert_eq!(file["name"], "clipboard.png");
                assert_eq!(
                    file["uri"],
                    format!("data:image/png;base64,{}", crate::terminal::base64(bytes))
                );
                assert_eq!(
                    file["mention"],
                    json!({"start":start,"end":end,"text":label})
                );
                json!({"name":"clipboard.png","mime":"image/png",
                "mention":{"start":start+7,"end":end+7,"text":label},
                "content":{"type":"managed","digest":format!("{i:064x}"),"bytes":bytes.len()}})
            })
            .collect::<Vec<_>>();
        let expanded = "Review 😀 inspect [Image 1] then [Image 2]";
        app.begin_submission(receipt, true);
        app.settle_prompt(
            false,
            Ok(json!({"data":{"id":"msg_test","sessionID":"ses_test",
            "type":"user","delivery":"steer","admittedSeq":1,"timeCreated":1}})),
        );
        app.transcript.pending = vec![json!({"id":"msg_test","sessionID":"ses_test",
            "type":"user","delivery":"steer","admittedSeq":1,"timeCreated":1,
            "data":{"text":expanded,"files":managed}})];
        app.reconcile_receipt(true);
        let receipt = app.receipt.as_ref().unwrap();
        assert_eq!(receipt.text(), expanded);
        let wake = image_wire(receipt.wake("ses_test", &app.epoch).unwrap());
        assert_eq!(wake["id"], "msg_test");
        assert_eq!(wake["text"], expanded);
        assert_eq!(wake["files"].as_array().unwrap().len(), 2);
        let frame = image_frame(&app);
        let text = frame.split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(text.matches(expanded).count(), 1, "{frame}");
        assert!(!frame.contains("/tools:review"));
    }

    fn submit_paste(app: &mut App, typed: &str, pasted: &str) -> Action {
        let input = format!("{typed}\x1b[200~{pasted}\x1b[201~\r");
        let mut keys = crate::terminal::decode_input(input.as_bytes());
        let submit = keys.pop().unwrap();
        assert_eq!(submit, Key::Enter);
        for key in keys {
            assert!(matches!(app.edit(key, (110, 30)), Action::None));
        }
        app.edit(submit, (110, 30))
    }

    fn assert_goal_request(app: &mut App, op: &crate::actions::Op, id: &str, objective: &str) {
        let version = crate::actions::goal_version(app, op);
        let call = crate::actions::request(id, op, version);
        assert_eq!(call.operation, "session.autonomy.set");
        assert_eq!(call.scope, Scope::Session(id.into()));
        assert_eq!(call.request["params"], json!({"sessionID":id}));
        assert_eq!(image_wire(call), json!({"goal":objective,"generation":1}));
        assert!(!app.has_local_submissions());
        assert!(app.auto_prompt.is_none());
        assert!(crate::actions::due(app).is_none());
    }

    #[compio::test]
    async fn instant_commands_do_not_wait_for_chrome() {
        let app = transcript_app("ses_test", vec![]);
        let (client, mut peer) = crate::testing::peer().await;
        let response = json!({"location":{"directory":"/synthetic","project":{"directory":"/synthetic","id":"prj_test"}},"data":[{"name":"dev:build","template":"runtime only"}]});
        let (result, request) = futures_util::join!(
            timeout(Duration::from_secs(1), chrome(&client, &app.location)),
            timeout(Duration::from_secs(2), peer.answer_only("command.list", response))
        );
        client.shutdown().await.unwrap();
        assert_eq!(request.unwrap(), ("command.list".into(), json!({"query":{}})));
        assert!(result.is_ok(), "command.list answered but blocked behind unrelated reads");
    }

    #[test]
    fn instant_commands_cold_input_is_retained_and_visible() {
        let mut app = transcript_app("ses_test", vec![]);
        for ch in "/dev:build target".chars() {
            app.edit(Key::Char(ch), (110, 30));
        }
        let action = app.edit(Key::Enter, (110, 30));
        let frame = image_frame(&app);
        assert!(matches!(action, Action::None) && !app.has_local_submissions(), "{frame}");
        assert_eq!(app.draft.text(), "/dev:build target");
        assert!(frame.contains("Loading commands"), "{frame}");
    }

    #[test]
    fn instant_commands_source_switch_drops_old_entries() {
        let mut app = transcript_app("ses_test", vec![]);
        app.bind_connection(app.location.clone(), "epoch_a");
        app.commands = vec![json!({"name":"dev:build"})];
        app.skill_catalog = vec![json!({"id":"old","slash":true})];
        app.bind_connection(app.location.clone(), "epoch_b");
        let entries = crate::slash::catalog(&app);
        assert!(entries.iter().any(|e| e.name == "goal"));
        assert!(!entries.iter().any(|e| matches!(e.name.as_str(), "dev:build" | "old")));
    }

    #[test]
    fn instant_commands_picker_pending_before_delivery_and_refusal() {
        let mut app = transcript_app("ses_test", vec![]);
        app.transcript.info = json!({"id":"ses_test","model":{"providerID":"p","id":"old"}});
        app.models = vec![json!({"providerID":"acme","id":"one","name":"One","enabled":true,"variants":[{"id":"fast"},{"id":"careful"}]})];
        app.actions.models = Some(crate::cycle::Preference {
            variant: serde_json::from_value(json!({"acme/one":"careful"})).unwrap(),
            ..Default::default()
        });
        let start = Instant::now();
        app.open_models();
        assert!(image_frame(&app).contains("One"));
        eprintln!("cached picker {:?}", start.elapsed());
        app.edit(Key::Enter, (110, 30));
        let frame = image_frame(&app);
        assert!(frame.contains("Model pending") && frame.contains("careful"), "{frame}");
        assert!(app.begin_model_switch("ses_test").is_some());
        app.edit(Key::Char('a'), (110, 30));
        assert!(matches!(app.edit(Key::Enter, (110,30)), Action::Send(_)));
        assert!(matches!(app.prepare_retry_head(Instant::now()), OutboxDispatch::None));
        app.settle_model_switch(Err(Settlement::Rejected("offline".into())));
        assert_eq!(app.draft.text(), "a");
        assert!(image_frame(&app).contains("Model switch refused: offline"));
        assert!(matches!(app.prepare_retry_head(Instant::now()), OutboxDispatch::None));
    }

    #[test]
    fn pasted_goal_while_working_is_not_a_steer() {
        let mut app = transcript_app("ses_test", vec![]);
        app.transcript.running = true;
        app.subagents = 1;
        let objective = format!("{}end", "synthetic sample ".repeat(56));
        let draft = format!("/goal {objective}");
        let action = submit_paste(&mut app, "", &draft);
        assert!(!app.has_local_submissions(), "goal entered the chat outbox");
        let Action::Act(op) = action else {
            panic!("expected a goal operation");
        };
        assert_eq!(
            op,
            crate::actions::Op::GoalCommand(json!(objective), "Goal accepted", draft.clone())
        );
        assert_goal_request(&mut app, &op, "ses_test", &objective);
        assert!(matches!(app.edit(Key::Enter, (110, 30)), Action::None));
        crate::actions::settle(&mut app, "ses_test", op, Err("rejected".into()));
        assert_eq!(app.draft.text(), draft);
        assert!(matches!(
            app.edit(Key::Enter, (110, 30)),
            Action::Act(crate::actions::Op::GoalCommand(..))
        ));
        assert!(!app.has_local_submissions());
        assert!(app.transcript.messages.is_empty());
    }

    #[test]
    fn pasted_goal_after_typed_prefix_preserves_multiline_objective() {
        let mut app = transcript_app("ses_test", vec![]);
        let objective = format!("first\n\n{}\n/other last", "sample 界 ".repeat(100));
        let action = submit_paste(&mut app, "/goal ", &objective.replace('\n', "\r\n"));
        assert!(!app.has_local_submissions(), "goal entered the chat outbox");
        let Action::Act(op) = action else {
            panic!("expected a goal operation");
        };
        assert_eq!(
            op,
            crate::actions::Op::GoalCommand(
                json!(objective),
                "Goal accepted",
                format!("/goal {objective}")
            )
        );
        assert_goal_request(&mut app, &op, "ses_test", &objective);
        let mut state = json!({"revision":1,"goalRequest":{"generation":1,"text":objective,"status":"accepted","maxNoProgress":3}});
        crate::actions::settle(&mut app, "ses_test", op, Ok(json!({"data":state})));
        assert!(app.draft.text().is_empty());
        let frame = image_frame(&app);
        assert!(!frame.contains("/goal") && !frame.contains("[Pasted"));
        assert!(app.transcript.messages.is_empty());
        state["revision"] = json!(2);
        state["goalRequest"]["status"] = json!("failed");
        state["goalRequest"]["failure"] = json!("calculation_failed");
        app.establish_autonomy(state);
        assert_eq!(app.draft.text(), format!("/goal {objective}"));
    }

    #[test]
    fn pasted_goal_on_landing_targets_only_the_created_session() {
        let mut app = transcript_app("ses_other", vec![]);
        app.landing();
        app.fresh = true;
        app.models = vec![json!({"providerID":"test","id":"test-model"})];
        let objective = "synthetic\n".repeat(95) + "end";
        let draft = format!("/goal {objective}");
        let action = submit_paste(&mut app, "", &draft);
        assert!(matches!(action, Action::Create(None)), "expected no prompt");
        assert!(!app.has_local_submissions());
        crate::actions::created(&mut app, "ses_new");
        assert!(crate::actions::due(&mut app).is_none());
        app.open_session("ses_new".into(), true);
        let op = crate::actions::due(&mut app).unwrap();
        assert!(matches!(&op, crate::actions::Op::GoalCommand(text, ..) if text == &objective));
        assert!(crate::actions::due(&mut app).is_none());
        assert_goal_request(&mut app, &op, "ses_new", &objective);
        crate::actions::settle(&mut app, "ses_new", op, Err("rejected".into()));
        assert_eq!(app.draft.text(), draft);
        assert!(!app.has_local_submissions());
    }

    #[test]
    fn pasted_goal_creation_failure_does_not_leak_to_a_later_session() {
        let mut app = transcript_app("ses_other", vec![]);
        app.landing();
        app.fresh = true;
        app.models = vec![json!({"providerID":"test","id":"test-model"})];
        let draft = "/goal\n  sample objective";
        assert!(matches!(
            submit_paste(&mut app, "/goal", "\n  sample objective"),
            Action::Create(None)
        ));
        app.busy = Some(Mutation::Create(create_identity(&app.location)));
        app.disconnected("fixture");
        assert_eq!(app.draft.text(), draft);
        crate::actions::created(&mut app, "ses_later");
        app.open_session("ses_later".into(), true);
        assert!(crate::actions::due(&mut app).is_none());
        assert!(!app.has_local_submissions());
    }

    #[test]
    fn pasted_goal_clipboard_and_explicit_delivery_keep_newer_edits() {
        for key in [Key::Ctrl('q'), Key::Char('d')] {
            let mut app = transcript_app("ses_test", vec![]);
            app.transcript.running = true;
            let size = (110, 30);
            assert!(matches!(app.edit(Key::PasteEvent, size), Action::Clipboard));
            let id = app.id.clone();
            let epoch = app.epoch.clone();
            app.clipboard_settled(
                &epoch,
                &id,
                Ok(crate::clipboard::Content::Text("/goal sample".into())),
            );
            if key == Key::Char('d') {
                app.edit(Key::Ctrl('x'), size);
            }
            let Action::Act(op) = app.edit(key, size) else {
                panic!("expected a goal operation");
            };
            assert_goal_request(&mut app, &op, "ses_test", "sample");
            app.draft.replace("new draft");
            crate::actions::settle(&mut app, "ses_test", op, Err("rejected".into()));
            assert_eq!(app.draft.text(), "new draft");
        }
    }

    #[test]
    fn pasted_goal_send_button_preserves_a_newer_draft_on_acceptance() {
        let mut app = transcript_app("ses_test", vec![]);
        let size = (110, 30);
        let objective = "sample text ".repeat(79) + "end";
        app.edit(Key::Paste(format!("/goal {objective}")), size);
        assert!(image_frame(&app).contains("[Pasted ~1 lines]"));
        let Action::Act(op) = app.perform_intent(crate::atelier::Intent::Send, size) else {
            panic!("expected a goal operation");
        };
        assert_goal_request(&mut app, &op, "ses_test", &objective);
        app.draft.replace("next draft");
        let receipt = json!({"data":{"revision":1,"goalRequest":{"generation":1,"text":objective,"status":"accepted","maxNoProgress":3}}});
        crate::actions::settle(&mut app, "ses_test", op, Ok(receipt));
        assert_eq!(app.draft.text(), "next draft");
        assert!(!app.has_local_submissions());
    }

    #[test]
    fn pasted_non_goals_and_attached_files_stay_on_the_prompt_path() {
        for literal in [
            "/goals sample",
            "/review notes",
            "/new sample",
            "note\n/goal sample",
        ] {
            let mut app = transcript_app("ses_test", vec![]);
            let Action::Send(prompt) = submit_paste(&mut app, "", literal) else {
                panic!("expected literal prompt: {literal}");
            };
            assert_eq!(prompt.text, literal);
            assert!(prompt.command.is_none() && prompt.skill.is_none());
        }
        let mut app = image_app("/goal sample ");
        let files = app.draft.attachments();
        let Action::Send(prompt) = app.edit(Key::Enter, (110, 30)) else {
            panic!("expected prompt with attachment");
        };
        assert_eq!(*prompt.files, files);
        assert_eq!(app.local_submissions().count(), 1);
    }

    #[test]
    fn custom_command_with_pasted_multiline_arguments_reaches_admission() {
        for selected in [false, true] {
            let mut app = App::new(
                Location {
                    directory: "/synthetic".into(),
                    workspace_id: None,
                },
                Selection::Exact("ses_test".into()),
            );
            app.online = true;
            app.fresh = true;
            app.transcript.info =
                json!({"agent":"build","model":{"providerID":"test","id":"test-model"}});
            app.agents = vec![json!({"id":"build","mode":"primary"})];
            app.models = vec![json!({"providerID":"test","id":"test-model","enabled":true})];
            app.catalog.settle(true, None);
            app.commands = vec![json!({"name":"tools:review"})];
            for character in "/tools:review".chars() {
                app.edit(Key::Char(character), (100, 30));
            }
            if selected {
                app.edit(Key::Tab, (100, 30));
            } else {
                app.edit(Key::Char(' '), (100, 30));
            }
            app.edit(
                Key::Paste("Intent: inspect\n\n# Details\nCheck this".into()),
                (100, 30),
            );
            let Action::Send(prompt) = app.edit(Key::Enter, (100, 30)) else {
                panic!("expected a submission, selected={selected}");
            };
            let receipt = Submission {
                id: "msg_test".into(),
                prompt,
                state: SendState::Admitting,
                epoch: "epoch".into(),
                admitted: None,
            };
            let call = receipt.admission("ses_test");
            assert_eq!(call.operation, "session.command");
            assert_eq!(call.request["payload"]["command"], "tools:review");
            assert_eq!(
                call.request["payload"]["arguments"],
                "Intent: inspect\n\n# Details\nCheck this"
            );
        }
    }

    #[test]
    fn invalid_member_sandbox_command_never_enters_prompt_outbox() {
        let mut app = transcript_app("ses_test", vec![]);
        app.draft.insert("/sandbox members full-access");

        let action = app.edit(Key::Enter, (80, 24));

        assert!(
            matches!(action, Action::None) && !app.has_local_submissions(),
            "invalid member sandbox command must not enter model admission"
        );
        assert!(app.notice.contains("/sandbox members"), "{}", app.notice);
    }

    #[test]
    fn unrecognized_slash_text_is_a_prompt() {
        let mut draft = Editor::default();
        draft.insert("/unknown argument");
        let prompt = Prompt::from_draft(&draft, Delivery::Steer, &[], &[]).unwrap();
        assert!(prompt.command.is_none());
        assert_eq!(prompt.text, "/unknown argument");
        draft.clear();
        draft.insert("/summarize now");
        let prompt =
            Prompt::from_draft(&draft, Delivery::Steer, &[json!({"name":"summarize"})], &[])
                .unwrap();
        assert_eq!(prompt.command, Some(("summarize".into(), "now".into())));
    }

    #[test]
    fn location_command_is_offered_and_inserts_its_arguments() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.commands = vec![json!({"name":"summarize", "description":"Summarize work"})];
        let size = (80, 24);
        for character in "/summarize".chars() {
            app.edit(Key::Char(character), size);
        }
        assert!(matches!(app.edit(Key::Enter, size), Action::None));
        assert_eq!(app.draft.text(), "/summarize ");
    }

    #[test]
    fn slash_enabled_skill_is_offered_and_invoked() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.skill_catalog = vec![
            json!({"id":"review", "slash":true, "description":"Review"}),
            json!({"id":"hidden", "slash":false}),
        ];
        let entries = crate::slash::catalog(&app);
        assert!(entries.iter().any(|entry| entry.name == "review"));
        assert!(!entries.iter().any(|entry| entry.name == "hidden"));
        let mut draft = Editor::default();
        draft.insert("/review notes");
        let prompt =
            Prompt::from_draft(&draft, Delivery::Steer, &app.commands, &app.skill_catalog).unwrap();
        let mut receipt = Submission {
            id: "msg_test".into(),
            prompt,
            state: SendState::Admitting,
            epoch: "epoch".into(),
            admitted: None,
        };
        let call = receipt.admission("ses_test");
        assert_eq!(call.operation, "session.skill");
        assert_eq!(
            call.request["payload"],
            json!({"id":"msg_test", "skill":"review"})
        );
        assert!(receipt.accept("ses_test", json!({"data":{}})));
        assert_eq!(receipt.state, SendState::Sent);
        assert!(receipt.wake("ses_test", "epoch").is_none());
        let mut pasted = Editor::default();
        pasted.edit(Key::Paste("/review notes".into()));
        let pasted = Prompt::from_draft(&pasted, Delivery::Steer, &[], &app.skill_catalog).unwrap();
        assert!(pasted.skill.is_none());
        app.commands = vec![json!({"name":"review"})];
        let prompt =
            Prompt::from_draft(&draft, Delivery::Steer, &app.commands, &app.skill_catalog).unwrap();
        assert!(prompt.skill.is_none());
        assert_eq!(prompt.command.unwrap().0, "review");
        assert_eq!(
            crate::slash::catalog(&app)
                .iter()
                .filter(|entry| entry.name == "review")
                .count(),
            1
        );
    }

    #[test]
    fn question_options_submit_without_json_entry() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        let request = decision::Pending::parse(decision::Kind::Question, "ses_test", &json!({"id":"qst_test","sessionID":"ses_test","questions":[{"question":"Choose","options":[{"label":"Alpha"},{"label":"Beta"}],"custom":false}]})).unwrap();
        app.decisions.push(request);
        app.modal = Modal::Decisions(0);
        let size = (80, 24);
        app.edit(Key::Enter, size);
        app.edit(Key::Down, size);
        assert!(matches!(app.edit(Key::Enter, size), Action::None));
        app.edit(Key::Tab, size);
        let Action::Control(_, call, _) = app.edit(Key::Enter, size) else {
            panic!("question reply was not submitted")
        };
        assert_eq!(call.operation, "session.question.reply");
        assert_eq!(call.request["payload"]["answers"], json!([["Beta"]]));
    }

    #[test]
    fn form_controls_submit_typed_conditional_fields() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        let request = decision::Pending::parse(decision::Kind::Form, "ses_test", &json!({"id":"form_test","sessionID":"ses_test","fields":[
            {"key":"ready","type":"boolean","required":true},
            {"key":"details","type":"string","required":true,"when":[{"key":"ready","op":"eq","value":true}]},
            {"key":"count","type":"integer","required":true}
        ]})).unwrap();
        app.decisions.push(request);
        app.modal = Modal::Decisions(0);
        let size = (80, 24);
        app.edit(Key::Enter, size);
        app.edit(Key::Char(' '), size);
        app.edit(Key::Ctrl('n'), size);
        for ch in "ready".chars() {
            app.edit(Key::Char(ch), size);
        }
        assert!(matches!(app.edit(Key::Enter, size), Action::None));
        app.edit(Key::Paste("now".into()), size);
        app.edit(Key::Ctrl('n'), size);
        app.edit(Key::Char('3'), size);
        app.edit(Key::Tab, size);
        let Action::Control(_, call, _) = app.edit(Key::Enter, size) else {
            panic!("form reply was not submitted")
        };
        assert_eq!(call.operation, "session.form.reply");
        assert_eq!(
            call.request["payload"]["answer"],
            json!({"ready":true,"details":"ready\nnow","count":3})
        );
    }

    #[test]
    fn form_prevents_out_of_range_numeric_submission() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        let request=decision::Pending::parse(decision::Kind::Form,"ses_test",&json!({"id":"form_test","sessionID":"ses_test","fields":[{"key":"count","type":"integer","minimum":3,"maximum":5,"required":true}]})).unwrap();
        app.decisions.push(request);
        app.modal = Modal::Decisions(0);
        let size = (80, 24);
        app.edit(Key::Enter, size);
        app.edit(Key::Char('2'), size);
        app.edit(Key::Tab, size);
        assert!(matches!(app.edit(Key::Enter, size), Action::None));
        app.edit(Key::Backspace, size);
        app.edit(Key::Char('4'), size);
        let Action::Control(_, call, _) = app.edit(Key::Enter, size) else {
            panic!("valid answer was not submitted")
        };
        assert_eq!(call.request["payload"]["answer"], json!({"count":4}));
    }

    #[test]
    fn form_validates_text_and_selection_lengths() {
        let request=decision::Pending::parse(decision::Kind::Form,"ses_test",&json!({"id":"form_test","sessionID":"ses_test","fields":[{"key":"name","type":"string","minLength":2,"maxLength":3},{"key":"items","type":"multiselect","minItems":1,"maxItems":1,"options":[{"label":"A","value":"a"},{"label":"B","value":"b"}]}]})).unwrap();
        let mut form = request.structured().unwrap();
        form.key(Key::Char('x'));
        assert!(form.answer().is_err());
        form.key(Key::Char('y'));
        form.key(Key::Ctrl('n'));
        form.key(Key::Char(' '));
        assert_eq!(
            serde_json::from_str::<Value>(&form.answer().unwrap()).unwrap(),
            json!({"name":"xy","items":["a"]})
        );
        form.key(Key::Down);
        form.key(Key::Char(' '));
        assert!(form.answer().is_err());
    }

    #[test]
    fn question_multiselect_keeps_choices_when_typing_other() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        let request = decision::Pending::parse(decision::Kind::Question, "ses_test", &json!({"id":"qst_test","sessionID":"ses_test","questions":[{"question":"Choose","multiple":true,"options":[{"label":"Alpha"}]}]})).unwrap();
        app.decisions.push(request);
        app.modal = Modal::Decisions(0);
        let size = (80, 24);
        app.edit(Key::Enter, size);
        app.edit(Key::Char(' '), size);
        app.edit(Key::Down, size);
        for ch in "Other value".chars() {
            app.edit(Key::Char(ch), size);
        }
        app.edit(Key::Tab, size);
        let Action::Control(_, call, _) = app.edit(Key::Enter, size) else {
            panic!("question reply was not submitted")
        };
        assert_eq!(
            call.request["payload"]["answers"],
            json!([["Alpha", "Other value"]])
        );
    }

    #[test]
    fn escape_dismisses_transcript_selection_before_other_actions() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.transcript.messages = vec![
            json!({"id":"msg_test","type":"assistant","content":[{"type":"text","text":"select me"}]}),
        ];
        let size = (100, 30);
        let frame = view::frame(&app, size);
        let (row, line) = frame
            .lines
            .iter()
            .enumerate()
            .find(|(_, line)| line.text.contains("select me"))
            .unwrap();
        let col = line.text.find("select me").unwrap();
        let drag = format!(
            "\x1b[<0;{};{}M\x1b[<32;{};{}M\x1b[<0;{};{}m",
            col + 1,
            row + 1,
            col + 5,
            row + 1,
            col + 5,
            row + 1
        );
        for key in crate::terminal::decode_input(drag.as_bytes()) {
            app.edit(key, size);
        }
        assert!(
            app.text_selection
                .as_ref()
                .is_some_and(|selection| selection.dragging)
        );
        assert!(matches!(app.edit(Key::Escape, size), Action::None));
        assert!(app.text_selection.is_none());
        assert!(matches!(app.edit(Key::CtrlCPress, size), Action::None));
        assert!(matches!(app.edit(Key::CtrlCPress, size), Action::Quit));
    }

    #[test]
    fn composer_mouse_click_places_cursor_in_visible_text() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.draft.insert("one 世界\ntwo");
        let size = (80, 24);
        let frame = view::frame(&app, size);
        let row = frame
            .lines
            .iter()
            .position(|line| line.text.contains("one 世界"))
            .unwrap();
        let col = terminal::cell_width(
            &frame.lines[row].text[..frame.lines[row].text.find("one 世界").unwrap()],
        ) + 4;
        let click = format!(
            "\x1b[<0;{};{}M\x1b[<0;{};{}m",
            col + 1,
            row + 1,
            col + 1,
            row + 1
        );
        for key in crate::terminal::decode_input(click.as_bytes()) {
            app.edit(key, size);
        }
        app.edit(Key::Char('X'), size);
        assert_eq!(app.draft.text(), "one X世界\ntwo");
    }

    #[test]
    fn session_mouse_drag_copies_chrome_without_invoking_controls() {
        let size = (120, 36);
        let mut app = crate::browse::sample();
        app.rail.open = true;
        app.draft.insert("retain draft");
        let expanded = app.rail.expanded.clone();
        for (text, mut rows) in [
            ("ready", 0..3),
            ("commands", size.1 - 3..size.1),
            ("CONTEXT", 3..size.1 - 3),
        ] {
            let frame = view::frame(&app, size);
            let (row, col) = rows
                .find_map(|row| Some((row, frame.lines[row].text.find(text)?)))
                .map(|(row, byte)| (row, terminal::cell_width(&frame.lines[row].text[..byte])))
                .unwrap_or_else(|| panic!("missing {text} in rendered chrome"));
            app.edit(Key::MouseDown { row, col }, size);
            let col = col + text.len() - 1;
            app.edit(Key::MouseDrag { row, col }, size);
            assert!(matches!(
                app.edit(Key::Click { row, col }, size),
                Action::None
            ));
            assert!(matches!(app.modal, Modal::None));
            assert_eq!(app.rail.expanded, expanded);
            assert!(matches!(app.edit(Key::Ctrl('c'), size), Action::Copy(copy) if copy == text));
        }
        assert_eq!(app.draft.text(), "retain draft");
    }

    #[test]
    fn sidebar_divider_is_not_selectable() {
        let size = (120, 36);
        let mut app = crate::browse::sample();
        app.rail.open = true;
        let placement = crate::rail::placement(&app, size.0).unwrap();
        let divider = size.0 - crate::rail::columns(placement, size.0);
        let row = 10;
        let frame = view::frame(&app, size);
        assert_eq!(terminal::cells(&frame.lines[row], size.0)[divider].1, "│");

        app.edit(Key::MouseDown { row, col: divider }, size);
        app.edit(
            Key::MouseDrag {
                row: row + 1,
                col: divider,
            },
            size,
        );
        app.edit(
            Key::Click {
                row: row + 1,
                col: divider,
            },
            size,
        );

        assert!(app.text_selection.is_none());
    }

    #[test]
    fn sidebar_selection_excludes_border_and_gutter() {
        for width in [120, 100] {
            let size = (width, 36);
            let mut app = crate::browse::sample();
            app.rail.open = true;
            let placement = crate::rail::placement(&app, size.0).unwrap();
            let divider = size.0 - crate::rail::columns(placement, size.0);
            let frame = view::frame(&app, size);
            let find = |text: &str| {
                (3..size.1 - 3)
                    .find(|row| frame.lines[*row].text.contains(text))
                    .unwrap_or_else(|| panic!("missing {text} in the sidebar"))
            };
            let (first, last) = (find("CONTEXT"), find("Step cache"));
            assert!(
                (first + 1..last).any(|row| terminal::cells(&frame.lines[row], size.0)
                    [divider + 1..]
                    .iter()
                    .all(|cell| cell.1.trim().is_empty())),
                "the selected span includes a blank sidebar row"
            );
            app.edit(
                Key::MouseDown {
                    row: first,
                    col: divider + 1,
                },
                size,
            );
            app.edit(
                Key::MouseDrag {
                    row: last,
                    col: size.0 - 1,
                },
                size,
            );
            let painted = view::frame(&app, size);
            for (row, line) in painted.lines.iter().enumerate().take(last + 1).skip(first) {
                let cells = terminal::cells(line, size.0);
                let highlighted = cells
                    .iter()
                    .enumerate()
                    .filter(|(_, cell)| cell.0.background_color == Some(crate::dialog::FOCUSED))
                    .map(|(column, cell)| (column, cell.1.as_str()))
                    .collect::<Vec<_>>();
                assert!(
                    highlighted.iter().all(|(column, _)| *column > divider + 1),
                    "row {row} at width {width} highlights the border or gutter: {highlighted:?}"
                );
                let blank = cells[divider + 1..]
                    .iter()
                    .all(|cell| cell.1.trim().is_empty());
                assert_eq!(highlighted.is_empty(), blank, "row {row} at width {width}");
            }
            app.edit(
                Key::Click {
                    row: last,
                    col: size.0 - 1,
                },
                size,
            );
            let Action::Copy(copy) = app.edit(Key::Ctrl('c'), size) else {
                panic!("expected the sidebar selection to copy at width {width}");
            };
            assert!(!copy.contains('│'), "{copy:?}");
            assert!(
                copy.lines()
                    .all(|line| !line.starts_with(char::is_whitespace)),
                "{copy:?}"
            );
            assert!(copy.starts_with("− CONTEXT"), "{copy:?}");
            assert!(copy.contains("Step cache"), "{copy:?}");
            assert!(copy.contains("unreported"), "{copy:?}");
        }
    }

    #[test]
    fn composer_mouse_drag_edits_unicode_draft_and_keeps_other_attachments() {
        let size = (50, 30);
        let mut app = image_app(&format!("{}B界Z\nnext", "a".repeat(44)));
        let frame = view::frame(&app, size);
        let row = frame
            .lines
            .iter()
            .position(|line| line.text.contains("B界Z"))
            .unwrap();
        let next = frame
            .lines
            .iter()
            .position(|line| line.text.contains("next"))
            .unwrap();
        let start = |row: usize, needle: &str| {
            let text = &frame.lines[row].text;
            terminal::cell_width(&text[..text.find(needle).unwrap()])
        };
        let (next_left, wide_left) = (start(next, "next"), start(row, "界Z"));
        let drag = |app: &mut App| {
            app.edit(
                Key::MouseDown {
                    row: next,
                    col: next_left + 1,
                },
                size,
            );
            app.edit(
                Key::MouseDrag {
                    row,
                    col: wide_left,
                },
                size,
            );
            assert!(matches!(
                app.edit(
                    Key::Click {
                        row,
                        col: wide_left
                    },
                    size
                ),
                Action::None
            ));
        };
        let files = app.draft.attachments();
        drag(&mut app);
        let Action::Copy(copied) = app.edit(Key::Ctrl('c'), size) else {
            panic!("the drag selects draft text");
        };
        assert_eq!(copied, "界Z\nne");
        drag(&mut app);
        app.edit(Key::Char('X'), size);
        assert!(app.draft.text().contains("BXxt"));
        assert_eq!(app.draft.attachments(), files);
    }

    #[test]
    fn home_and_compact_composers_paint_and_delete_the_pointer_range() {
        for (selection, size) in [
            (Selection::Home, (80, 24)),
            (Selection::Exact("ses_compact".into()), (80, 12)),
        ] {
            let mut app = App::new(crate::browse::sample().location, selection);
            app.system_light = false;
            app.draft.insert("a界z");
            let frame = view::frame(&app, size);
            let (row, col) = frame
                .lines
                .iter()
                .enumerate()
                .find_map(|(row, line)| {
                    line.text
                        .find('界')
                        .map(|at| (row, terminal::cell_width(&line.text[..at])))
                })
                .unwrap();
            app.edit(Key::MouseDown { row, col }, size);
            app.edit(Key::MouseDrag { row, col: col + 1 }, size);
            assert!(matches!(
                app.edit(Key::Click { row, col: col + 1 }, size),
                Action::None
            ));
            let frame = view::frame(&app, size);
            let cells = terminal::cells(&frame.lines[row], size.0);
            assert_eq!(cells[col].0.background_color, Some(crate::dialog::FOCUSED));
            assert_eq!(
                cells[col].0.foreground_color,
                Some(crate::dialog::FOCUSED_TEXT)
            );
            app.edit(Key::Backspace, size);
            assert_eq!(app.draft.text(), "az");
        }
    }

    #[test]
    fn clipboard_write_settlement_renders_top_right_info_only_on_success() {
        let mut app = crate::browse::sample();
        let size = (120, 36);
        let clip = crate::history::Clip {
            text: "sample message".into(),
            success: None,
            failure: "Failed to copy to clipboard",
        };
        assert!(app.actions.toast.is_none());
        crate::history::copied(&mut app, &clip, Ok(()));
        assert!(
            matches!(&app.actions.toast, Some(toast) if toast.variant == crate::actions::Variant::Info)
        );
        let frame = view::frame(&app, size);
        assert!(frame.lines[3..9].iter().any(|line| {
            line.text
                .find("Copied to clipboard")
                .is_some_and(|at| at > size.0 / 2)
        }));
        crate::history::copied(&mut app, &clip, Err(io::Error::other("write failed")));
        assert!(
            matches!(&app.actions.toast, Some(toast) if toast.variant == crate::actions::Variant::Error)
        );
    }

    #[test]
    fn composer_mouse_targets_scrolled_multiline_view() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        let text = (0..12)
            .map(|i| format!("line{i:02}"))
            .collect::<Vec<_>>()
            .join("\n");
        app.draft.insert(&text);
        let size = (80, 30);
        let frame = view::frame(&app, size);
        let (row, line) = frame
            .lines
            .iter()
            .enumerate()
            .find(|(_, line)| line.text.contains("line06"))
            .unwrap();
        let col = terminal::cell_width(&line.text[..line.text.find("line06").unwrap()]) + 3;
        let click = format!("\x1b[<0;{col};{}M\x1b[<0;{col};{}m", row + 1, row + 1);
        for key in crate::terminal::decode_input(click.as_bytes()) {
            app.edit(key, size);
        }
        app.edit(Key::Char('X'), size);
        assert_eq!(app.draft.text(), text.replace("line06", "liXne06"));
    }

    #[test]
    fn model_provider_shortcut_reuses_integrations_and_fences_catalog_completion() {
        let size = (80, 24);
        let mut app = crate::browse::sample();
        assert!(matches!(app.open_models(), Action::Models));
        assert!(matches!(
            app.edit(Key::Ctrl('a'),size),
            Action::Service(requests) if matches!(requests.as_slice(), [crate::services::Request::Connect(crate::connect::Request::Load)])
        ));
        assert!(
            matches!(&app.modal, Modal::Service(dialog) if matches!(dialog.as_ref(),
            crate::services::Dialog::Connect(connect) if connect.model_origin == Some(1)))
        );
        assert!(matches!(app.edit(Key::Escape, size), Action::None));
        assert!(matches!(
            app.modal,
            Modal::Models {
                stage: crate::model::Stage::List,
                ..
            }
        ));
        app.edit(Key::Ctrl('a'), size);
        crate::connect::connected(&mut app, "selected");
        assert_eq!(crate::model::pending_provider(&app.modal), Some(2));
        let catalog = || crate::model::ProviderCatalog {
            models: vec![
                json!({"id":"scoped","providerID":"provider","name":"Scoped model","enabled":true}),
            ],
            providers: vec![json!({"id":"provider","integrationID":"selected","name":"Provider"})],
        };
        app.apply_provider_models(1, Ok(catalog()));
        assert_eq!(crate::model::pending_provider(&app.modal), Some(2));
        app.apply_provider_models(2, Ok(catalog()));
        let frame = crate::view::frame(&app, size);
        assert!(
            frame
                .lines
                .iter()
                .any(|line| line.text.contains("Scoped model"))
        );
    }

    #[test]
    fn model_integration_cancellation_restores_filtered_picker_and_ignores_late_auth() {
        let mut app = crate::browse::sample();
        let size = (110, 30);
        app.open_models();
        app.edit(Key::Ctrl('a'), size);
        crate::connect::connected(&mut app, "integration");
        let catalog = crate::model::ProviderCatalog {
            models: vec![
                json!({"id":"one","providerID":"canonical","name":"Scoped model","enabled":true}),
            ],
            providers: vec![
                json!({"id":"canonical","integrationID":"integration","name":"Canonical"}),
            ],
        };
        app.apply_provider_models(1, Ok(catalog));
        app.edit(Key::Char('s'), size);
        app.edit(Key::Ctrl('a'), size);
        assert!(matches!(app.edit(Key::Escape, size), Action::None));
        assert!(
            matches!(&app.modal, Modal::Models { stage: crate::model::Stage::Provider { integration, loading: false, .. }, filter, .. }
            if integration == "integration" && filter.text() == "s")
        );
        crate::connect::settle(
            &mut app,
            crate::connect::Response::Key("other".into(), "Other".into(), Some(2), Ok(())),
        );
        assert!(
            matches!(&app.modal, Modal::Models { stage: crate::model::Stage::Provider { integration, loading: false, .. }, .. } if integration == "integration")
        );

        app.edit(Key::Ctrl('a'), size);
        if let Modal::Service(dialog) = &mut app.modal
            && let crate::services::Dialog::Connect(connect) = dialog.as_mut()
        {
            connect.stage = crate::connect::Stage::Key {
                integration: json!({"id":"later"}),
                method: json!({"type":"key"}),
                label: None,
                credential: None,
                input: Editor::default(),
                error: None,
            };
        } else {
            panic!("expected integration dialog");
        }
        app.epoch = "replacement-source".into();
        crate::connect::settle(
            &mut app,
            crate::connect::Response::Key("later".into(), "Later".into(), Some(3), Ok(())),
        );
        assert!(matches!(app.modal, Modal::Service(_)));
        assert_eq!(crate::model::pending_provider(&app.modal), None);
    }

    #[test]
    fn model_integration_without_provider_metadata_never_guesses_provider_identity() {
        let mut app = crate::browse::sample();
        app.open_models();
        app.edit(Key::Ctrl('a'), (110, 30));
        crate::connect::connected(&mut app, "unmapped");
        app.apply_provider_models(1, Ok(crate::model::ProviderCatalog {
            models: vec![json!({"id":"one","providerID":"somebody-else","name":"Unscoped","enabled":true})],
            providers: vec![json!({"id":"somebody-else","name":"unmapped"})],
        }));
        assert!(matches!(
            app.modal,
            Modal::Models {
                stage: crate::model::Stage::List,
                ..
            }
        ));
        assert_eq!(
            app.notice,
            "No model provider was reported for the connected integration"
        );
        assert!(app.preferred_models.is_empty());
    }

    #[test]
    fn composer_mouse_places_wrapped_cursor_and_preserves_attachment() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.draft.insert(&format!("{}B界Z\nnext", "a".repeat(44)));
        let size = (50, 30);
        let frame = view::frame(&app, size);
        let row = frame
            .lines
            .iter()
            .position(|line| line.text.contains("B界Z"))
            .unwrap();
        let text = &frame.lines[row].text;
        let col = terminal::cell_width(&text[..text.find("B界Z").unwrap()]) + 1;
        let click = format!(
            "\x1b[<0;{};{}M\x1b[<0;{};{}m",
            col + 1,
            row + 1,
            col + 1,
            row + 1
        );
        for key in crate::terminal::decode_input(click.as_bytes()) {
            app.edit(key, size);
        }
        app.edit(Key::Char('X'), size);
        assert_eq!(app.draft.text(), format!("{}BX界Z\nnext", "a".repeat(44)));
        let before = app.draft.cursor();
        let click = format!("\x1b[<0;1;{}M\x1b[<0;1;{}m", row + 1, row + 1);
        for key in crate::terminal::decode_input(click.as_bytes()) {
            app.edit(key, size);
        }
        assert_eq!(app.draft.cursor(), before);
        app.draft.clear();
        app.draft.insert("before ");
        app.draft.attach(vec![crate::clipboard::File {
            name: "test.png".into(),
            mime: "image/png",
            bytes: vec![1, 2, 3],
        }]);
        app.draft.insert("after");
        let frame = view::frame(&app, size);
        let row = frame
            .lines
            .iter()
            .position(|line| line.text.contains("[Image 1]"))
            .unwrap();
        let col = 3 + 7 + 4;
        let click = format!(
            "\x1b[<0;{};{}M\x1b[<0;{};{}m",
            col + 1,
            row + 1,
            col + 1,
            row + 1
        );
        for key in crate::terminal::decode_input(click.as_bytes()) {
            app.edit(key, size);
        }
        app.edit(Key::Char('X'), size);
        assert!(app.draft.text().contains("[Image 1]"));
        assert_eq!(app.draft.attachments()[0].bytes, [1, 2, 3]);
    }

    #[test]
    fn sidebar_wheel_reaches_bottom_and_keeps_transcript_and_draft() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.rail.open = true;
        app.transcript.info = json!({"title":"Synthetic session"});
        app.transcript.messages = (0..40)
            .map(|i| json!({"id":format!("msg_{i}"),"type":"user","text":format!("message {i}")}))
            .collect();
        app.todos = (0..30).map(|i| json!({"content":format!("task {i:02}"),"status":"pending","priority":"medium"})).collect();
        app.draft.insert("keep draft");
        let size = (140, 30);
        let before = app.transcript.anchor.clone();
        for _ in 0..60 {
            for key in crate::terminal::decode_input(b"\x1b[<65;130;7M") {
                app.edit(key, size);
            }
        }
        assert!(
            view::frame(&app, size)
                .lines
                .iter()
                .any(|line| line.text.contains("task 29"))
        );
        assert_eq!(app.transcript.anchor, before);
        assert_eq!(app.draft.text(), "keep draft");
        let mut hit = None;
        for _ in 0..50 {
            hit = (3..size.1 - 3).find_map(|row| match view::rail_hit(&app, size, row, 129) {
                Some(crate::rail::Target::Section(section)) => Some((row, section)),
                _ => None,
            });
            if hit.is_some() && app.rail.scroll > 0 {
                break;
            }
            for key in crate::terminal::decode_input(b"\x1b[<64;130;7M") {
                app.edit(key, size);
            }
        }
        let (row, section) = hit.expect("scrolled sidebar header");
        assert!(app.rail.scroll > 0);
        let was_expanded = app.rail.expanded.contains(&section);
        let click = format!("\x1b[<0;130;{}M\x1b[<0;130;{}m", row + 1, row + 1);
        for key in crate::terminal::decode_input(click.as_bytes()) {
            app.edit(key, size);
        }
        assert_ne!(app.rail.expanded.contains(&section), was_expanded);
        for _ in 0..60 {
            for key in crate::terminal::decode_input(b"\x1b[<64;130;7M") {
                app.edit(key, size);
            }
        }
        assert!(
            view::frame(&app, size)
                .lines
                .iter()
                .any(|line| line.text.contains("SESSION"))
        );
        assert_eq!(app.transcript.anchor, before);
    }

    #[test]
    fn subagent_rail_clicks_open_the_exact_child_and_page_the_resident_parent() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_parent".into()),
        );
        app.rail.open = true;
        app.transcript.info = json!({"id":"ses_parent","title":"Parent"});
        app.draft.insert("keep the ordinary draft");
        app.rail.toggle_section(crate::rail::Section::Subagents);
        let size = (140, 50);
        let col = 125;
        let apply = |app: &mut App, top: bool, cursor: Value| {
            crate::composer::apply(
                app,
                crate::composer::Outcome::Tasks(
                    "ses_parent".into(),
                    top,
                    0,
                    Ok((
                        json!({"data":[
                    {"sessionID":"ses_child_a","parentID":"ses_parent","agent":"worker","description":"First","state":"running"},
                    {"sessionID":"ses_child_b","parentID":"ses_parent","agent":"worker","description":"Second","state":"running"},
                ],"summary":{"total":3},"cursor":cursor}),
                        Default::default(),
                    )),
                ),
            )
        };
        let action_row = |app: &App, expected: crate::rail::Target| {
            (0..size.1)
                .find(|row| view::rail_hit(app, size, *row, col).as_ref() == Some(&expected))
                .unwrap()
        };
        apply(&mut app, true, json!({"next":"older"}));
        let target = crate::rail::Target::Child("ses_child_b".into());
        let row = action_row(&app, target);
        assert!(
            matches!(app.edit(Key::Click { row, col }, size), Action::Switch(id) if id == "ses_child_b")
        );
        let row = action_row(&app, crate::rail::Target::TaskPage { older: true });
        assert!(matches!(app.edit(Key::Click { row, col }, size),
            Action::Composer(crate::composer::Op::Tasks { parent, cursor: Some(cursor), top: false, .. })
                if parent == "ses_parent" && cursor == "older"));
        assert!(matches!(
            app.edit(Key::Click { row, col }, size),
            Action::None
        ));
        apply(&mut app, false, json!({"previous":"newer"}));
        let row = action_row(&app, crate::rail::Target::TaskPage { older: false });
        assert!(matches!(app.edit(Key::Click { row, col }, size),
            Action::Composer(crate::composer::Op::Tasks { parent, cursor: Some(cursor), top: false, .. })
                if parent == "ses_parent" && cursor == "newer"));
        assert_eq!(app.draft.text(), "keep the ordinary draft");
        assert!(view::rail_hit(&app, size, row, 5).is_none());
    }

    #[test]
    fn disabled_mouse_does_not_scroll_the_transcript() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_current".into()),
        );
        app.transcript.messages = (0..30)
            .map(|index| json!({"id":format!("msg_{index:02}"),"type":"user","text":format!("message {index}")}))
            .collect();
        app.apply_settings(crate::settings::Settings::with(json!({"mouse":false})));
        app.edit(
            Key::Wheel {
                up: true,
                row: 5,
                col: 0,
            },
            (80, 24),
        );
        assert!(app.transcript.anchor.is_none());
        app.apply_settings(crate::settings::Settings::with(json!({"mouse":true})));
        app.edit(
            Key::Wheel {
                up: true,
                row: 5,
                col: 0,
            },
            (80, 24),
        );
        assert!(app.transcript.anchor.is_some());
    }

    #[test]
    fn wheel_uses_configured_scroll_speed() {
        let create = |speed| {
            let mut app = App::new(
                Location {
                    directory: "/repo".into(),
                    workspace_id: None,
                },
                Selection::Exact("ses_test".into()),
            );
            app.transcript.messages=(0..80).map(|index|json!({"id":format!("msg_{index:02}"),"type":"user","text":format!("message {index}")})).collect();
            app.apply_settings(crate::settings::Settings::with(
                json!({"scroll":{"speed":speed}}),
            ));
            app
        };
        let mut slow = create(1);
        let mut fast = create(8);
        slow.edit(
            Key::Wheel {
                up: true,
                row: 5,
                col: 0,
            },
            (80, 24),
        );
        fast.edit(
            Key::Wheel {
                up: true,
                row: 5,
                col: 0,
            },
            (80, 24),
        );
        assert_ne!(slow.transcript.anchor, fast.transcript.anchor);
    }

    #[test]
    fn wheel_acceleration_increases_scrolling_for_rapid_events() {
        let create = |enabled| {
            let mut app = App::new(
                Location {
                    directory: "/repo".into(),
                    workspace_id: None,
                },
                Selection::Exact("ses_test".into()),
            );
            app.transcript.messages = (0..80).map(|index| json!({"id":format!("msg_{index:02}"),"type":"user","text":format!("message {index}")})).collect();
            app.apply_settings(crate::settings::Settings::with(
                json!({"scroll":{"speed":2,"acceleration":enabled}}),
            ));
            app
        };
        let mut normal = create(false);
        let mut accelerated = create(true);
        let mut accelerated_fast = create(true);
        accelerated_fast.apply_settings(crate::settings::Settings::with(
            json!({"scroll":{"speed":8,"acceleration":true}}),
        ));
        let now = Instant::now();
        for delay in [0, 20] {
            let at = now + Duration::from_millis(delay);
            normal.edit_at(
                Key::Wheel {
                    up: true,
                    row: 5,
                    col: 0,
                },
                (80, 24),
                at,
            );
            accelerated.edit_at(
                Key::Wheel {
                    up: true,
                    row: 5,
                    col: 0,
                },
                (80, 24),
                at,
            );
            accelerated_fast.edit_at(
                Key::Wheel {
                    up: true,
                    row: 5,
                    col: 0,
                },
                (80, 24),
                at,
            );
        }
        assert_ne!(normal.transcript.anchor, accelerated.transcript.anchor);
        assert_eq!(
            accelerated.transcript.anchor,
            accelerated_fast.transcript.anchor
        );
    }

    #[test]
    fn fractional_wheel_speed_accumulates_over_multiple_events() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.transcript.messages = (0..80)
            .map(|index| json!({"id":format!("msg_{index:02}"),"type":"user","text":"message"}))
            .collect();
        app.apply_settings(crate::settings::Settings::with(
            json!({"scroll":{"speed":0.5}}),
        ));
        app.edit(
            Key::Wheel {
                up: true,
                row: 5,
                col: 0,
            },
            (80, 24),
        );
        assert!(app.transcript.anchor.is_none());
        app.edit(
            Key::Wheel {
                up: true,
                row: 5,
                col: 0,
            },
            (80, 24),
        );
        assert!(app.transcript.anchor.is_some());
    }

    #[test]
    fn prompt_history_restores_an_unsent_draft_with_attachments() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_history".into()),
        );
        app.transcript.messages = vec![
            json!({"id":"msg_older","type":"user","text":"older","time":{"consumed":1}}),
            json!({"id":"msg_latest","type":"user","text":"latest","time":{"consumed":2}}),
            json!({"id":"msg_image","type":"user","text":"See [Image 1]","files":[{"mime":"image/png"}],"time":{"consumed":3}}),
            json!({"id":"msg_internal","type":"synthetic","text":"internal","time":{"consumed":4}}),
            json!({"id":"msg_pending","type":"user","text":"not yet consumed","time":{"created":5}}),
        ];
        let size = (80, 24);
        app.edit(Key::Up, size);
        assert_eq!(app.draft.text(), "latest");
        assert_eq!(app.draft.cursor(), 0);
        app.edit(Key::Up, size);
        assert_eq!(app.draft.text(), "older");
        app.edit(Key::Down, size);
        assert_eq!(app.draft.cursor(), "older".len());
        app.edit(Key::Down, size);
        assert_eq!(app.draft.text(), "latest");
        app.edit(Key::Down, size);
        assert!(app.draft.text().is_empty());

        app.draft.insert("unsent");
        app.draft.attach(vec![crate::clipboard::File {
            name: "sample.png".into(),
            mime: "image/png",
            bytes: vec![1, 2, 3],
        }]);
        let draft = app.draft.text();
        let files = app.draft.attachments();
        app.edit(Key::Up, size);
        app.edit(Key::Up, size);
        assert_eq!(app.draft.text(), "latest");
        app.edit(Key::Down, size);
        app.edit(Key::Down, size);
        assert_eq!(app.draft.text(), draft);
        assert_eq!(app.draft.attachments(), files);
        app.draft.clear();

        app.apply_settings(crate::settings::Settings::with(json!({"keybinds": {
            "history_previous": "ctrl+y",
            "history_next": "<leader>j",
        }})));
        app.edit(Key::Up, size);
        assert!(app.draft.text().is_empty());
        app.edit(Key::Ctrl('y'), size);
        assert_eq!(app.draft.text(), "latest");
        app.edit(Key::Ctrl('x'), size);
        app.edit(Key::Char('j'), size);
        assert_eq!(app.draft.cursor(), "latest".len());
        app.edit(Key::Ctrl('x'), size);
        app.edit(Key::Char('j'), size);
        assert!(app.draft.text().is_empty());

        app.edit(Key::Ctrl('p'), size);
        app.edit(Key::Ctrl('y'), size);
        assert!(matches!(app.modal, Modal::Commands(_)));
        assert!(app.draft.text().is_empty());
    }

    #[test]
    fn selected_completions_reach_prompt_admission_and_cancel_preserves_text() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.skill_catalog = vec![json!({"id":"review","name":"Review"})];
        app.agents = vec![json!({"id":"helper","name":"Helper","mode":"subagent"})];
        for ch in "$rev".chars() {
            app.edit(Key::Char(ch), (80, 24));
        }
        app.edit(Key::Enter, (80, 24));
        for ch in "@help".chars() {
            app.edit(Key::Char(ch), (80, 24));
        }
        app.edit(Key::Enter, (80, 24));
        let prompt =
            Prompt::from_draft(&app.draft, Delivery::Queue, &[], &app.skill_catalog).unwrap();
        let submission = Submission {
            id: "msg_test".into(),
            prompt,
            state: SendState::Admitting,
            epoch: "test".into(),
            admitted: None,
        };
        let payload = submission.admission("ses_test").request["payload"].clone();
        assert_eq!(
            payload["metadata"]["skills"],
            json!([{"id":"review","name":"Review"}])
        );
        assert_eq!(payload["agents"][0]["name"], "helper");
        assert_eq!(payload["agents"][0]["mention"]["text"], "@helper");
        app.draft.clear();
        for ch in "$rev".chars() {
            app.edit(Key::Char(ch), (80, 24));
        }
        app.edit(Key::Escape, (80, 24));
        assert_eq!(app.draft.text(), "$rev");
        assert!(app.completion.is_none());
    }

    #[test]
    fn completion_rejects_obsolete_results_and_settles_empty_search() {
        let location = Location {
            directory: "/repo".into(),
            workspace_id: None,
        };
        let mut app = App::new(location.clone(), Selection::Exact("ses_test".into()));
        for ch in "@one".chars() {
            app.edit(Key::Char(ch), (80, 24));
        }
        let old = app.completion.as_ref().unwrap().serial;
        app.edit(Key::Char('x'), (80, 24));
        let current = app.completion.as_ref().unwrap().serial;
        let file = crate::completion::Entry {
            display: "stale".into(),
            description: String::new(),
            kind: crate::completion::Kind::File {
                uri: "file:///repo/stale".into(),
                name: "stale".into(),
                description: None,
                directory: false,
            },
        };
        app.completion_settled(location.clone(), old, Ok(vec![file]), vec![]);
        assert!(app.completion.as_ref().unwrap().files.is_empty());
        app.completion_settled(location, current, Ok(vec![]), vec![]);
        let state = app.completion.as_ref().unwrap();
        assert!(state.settled && !state.pending && !state.failed && state.files.is_empty());
        app.edit(Key::Escape, (80, 24));
        assert!(app.completion.is_none());
    }

    #[test]
    fn directory_tab_drills_and_file_selection_sends_uri_metadata() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        for ch in "@sr".chars() {
            app.edit(Key::Char(ch), (80, 24));
        }
        app.completion.as_mut().unwrap().files = vec![crate::completion::Entry {
            display: "src/".into(),
            description: String::new(),
            kind: crate::completion::Kind::File {
                uri: "file:///repo/src/".into(),
                name: "src/".into(),
                description: None,
                directory: true,
            },
        }];
        app.edit(Key::Tab, (80, 24));
        assert_eq!(app.draft.text(), "@src/");
        assert!(app.draft.references().is_empty());
        app.completion.as_mut().unwrap().files = vec![crate::completion::Entry {
            display: "src/a.rs".into(),
            description: String::new(),
            kind: crate::completion::Kind::File {
                uri: "file:///repo/src/a.rs".into(),
                name: "src/a.rs".into(),
                description: None,
                directory: false,
            },
        }];
        app.edit(Key::Enter, (80, 24));
        assert_eq!(app.draft.text(), "@src/a.rs ");
        assert_eq!(app.draft.references()[0]["uri"], "file:///repo/src/a.rs");
        assert_eq!(app.draft.references()[0]["mention"]["text"], "@src/a.rs");
    }

    #[test]
    fn composer_visual_selection_uses_decoded_strokes_and_rendered_width() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        let size = (16, 24);
        let press = |app: &mut App, bytes: &[u8]| {
            for key in crate::terminal::decode_input(bytes) {
                app.edit(key, size);
            }
        };
        app.draft.replace("abcdefghi\nZ\n12345678");
        press(&mut app, b"\x1b[H\x1b[C\x1b[C\x1b[1;2B");
        assert_eq!(app.draft.cursor(), 9);
        press(&mut app, b"\x1b[1;2B");
        assert_eq!(app.draft.cursor(), 11);
        press(&mut app, b"\x1b[1;2B");
        assert_eq!(app.draft.cursor(), 14);
        press(&mut app, b"\x1b[1;2A");
        assert_eq!(app.draft.cursor(), 11);

        app.draft.replace("abcdefghij");
        press(&mut app, b"\x1b[H\x1b[C\x1b[C\x1b[101;4u");
        assert_eq!(app.draft.cursor(), 7);
        assert_eq!(app.draft.selected_columns(0, 8, 5), Some(2..8));
        press(&mut app, b"\x1b[97;4u");
        assert_eq!(app.draft.cursor(), 0);
        assert_eq!(app.draft.selected_columns(0, 8, 5), Some(0..3));

        app.apply_settings(crate::settings::Settings::with(json!({"keybinds": {
            "input_select_visual_line_end": "<leader>j"
        }})));
        app.edit(Key::Escape, size);
        press(&mut app, b"\x1b[101;4u");
        assert_eq!(app.draft.cursor(), 0);
        press(&mut app, b"\x18j");
        assert_eq!(app.draft.cursor(), 7);
        assert_eq!(app.draft.selected_columns(0, 8, 5), Some(0..8));
    }

    #[test]
    fn composer_word_selection_uses_decoded_aliases_and_isolated_overrides() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        let size = (80, 24);
        let press = |app: &mut App, bytes: &[u8]| {
            for key in crate::terminal::decode_input(bytes) {
                app.edit(key, size);
            }
        };
        app.draft.replace("abc---def");
        press(&mut app, b"\x1b[H\x1b[102;4u");
        assert_eq!(app.draft.selected_columns(0, 74, 5), Some(0..5));
        press(&mut app, b"\x1b[1;4C");
        assert_eq!(app.draft.selected_columns(0, 74, 5), Some(0..7));
        press(&mut app, b"\x1b[1;4D");
        assert_eq!(app.draft.selected_columns(0, 74, 5), Some(0..6));
        press(&mut app, b"\x1b[98;4u");
        assert_eq!(app.draft.selected_columns(0, 74, 5), Some(0..5));
        app.edit(Key::Escape, size);
        app.apply_settings(crate::settings::Settings::with(json!({"keybinds": {
            "input_select_word_forward": "ctrl+y",
            "input_select_word_backward": "<leader>j"
        }})));
        press(&mut app, b"\x1b[H\x1b[102;4u");
        assert_eq!(app.draft.cursor(), 0);
        press(&mut app, b"\x19");
        assert_eq!(app.draft.cursor(), 4);
        app.edit(Key::Escape, size);
        press(&mut app, b"\x18j");
        assert_eq!(app.draft.cursor(), 0);
        assert_eq!(app.draft.selected_columns(0, 74, 5), Some(0..5));
        press(&mut app, b"\x7f");
        assert_eq!(app.draft.text(), "-def");
    }

    #[test]
    fn composer_line_and_buffer_selection_use_decoded_defaults_and_remaps() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        let size = (80, 24);
        let press = |app: &mut App, bytes: &[u8]| {
            for key in crate::terminal::decode_input(bytes) {
                app.edit(key, size);
            }
        };
        let value = "abc\n雪xy\nend";
        app.draft.replace(value);
        press(&mut app, b"\x1b[H\x1b[101;6u");
        assert_eq!(app.draft.cursor(), 3);
        assert_eq!(app.draft.selected_columns(0, 74, 5), Some(0..3));
        press(&mut app, b"\x1b[101;6u");
        assert_eq!(app.draft.cursor(), 4);
        app.edit(Key::Escape, size);
        press(&mut app, b"\x1b[97;6u");
        assert_eq!(app.draft.cursor(), 3);
        assert_eq!(app.draft.selected_columns(1, 74, 5), Some(0..2));

        app.edit(Key::Escape, size);
        press(&mut app, b"\x1b[1;2F");
        assert_eq!(app.draft.cursor(), value.len());
        press(&mut app, b"\x7f");
        assert_eq!(app.draft.text(), "abc");
        press(&mut app, b"\x1b[45;5u");
        assert_eq!(app.draft.text(), value);
        press(&mut app, b"\x1b[1;2H");
        assert_eq!(app.draft.cursor(), 0);

        app.apply_settings(crate::settings::Settings::with(json!({"keybinds": {
            "input_select_buffer_end": "<leader>j"
        }})));
        app.edit(Key::Escape, size);
        press(&mut app, b"\x1b[1;2F");
        assert_eq!(app.draft.cursor(), 0);
        press(&mut app, b"\x18j");
        assert_eq!(app.draft.cursor(), value.len());
        press(&mut app, b"\x10");
        press(&mut app, b"\x1b[1;2H");
        assert!(matches!(app.modal, Modal::Commands(_)));
        assert_eq!(app.draft.cursor(), value.len());
    }

    #[test]
    fn composer_keyboard_selection_uses_bun_cell_edges_and_keeps_modal_scope() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        let size = (80, 24);
        let press = |app: &mut App, bytes: &[u8]| {
            for key in crate::terminal::decode_input(bytes) {
                app.edit(key, size);
            }
        };
        app.draft.replace("abc雪");
        press(&mut app, b"\x1b[H\x1b[C\x1b[1;2C");
        assert_eq!(app.draft.selected_columns(0, 74, 5), Some(1..3));
        assert!(view::frame(&app, size).lines.iter().any(|line| {
            line.spans.iter().any(|(style, text)| {
                style.background_color == Some(crate::dialog::FOCUSED) && text == "bc"
            })
        }));
        press(&mut app, b"x");
        assert_eq!(app.draft.text(), "ax雪");
        press(&mut app, b"\x1b[45;5u");
        assert_eq!(app.draft.text(), "a雪");
        press(&mut app, b"\x1b[45;5u");
        assert_eq!(app.draft.text(), "abc雪");
        assert_eq!(app.draft.selected_columns(0, 74, 5), None);

        press(&mut app, b"\x1b[97;9u\x7f");
        assert!(app.draft.text().is_empty());
        press(&mut app, b"\x1b[45;5u");
        assert_eq!(app.draft.text(), "abc雪");

        app.apply_settings(crate::settings::Settings::with(json!({"keybinds": {
            "input_select_left": "ctrl+y",
            "input_select_right": "<leader>j",
        }})));
        press(&mut app, b"\x1b[H\x1b[C\x18j");
        assert_eq!(app.draft.selected_columns(0, 74, 5), Some(1..3));
        press(&mut app, b"\x1b[C");
        assert_eq!(app.draft.cursor(), 3);
        assert_eq!(app.draft.selected_columns(0, 74, 5), None);

        press(&mut app, b"\x10\x19");
        assert!(matches!(app.modal, Modal::Commands(_)));
        assert_eq!(app.draft.selected_columns(0, 74, 5), None);
        app.edit(Key::Escape, size);
        press(&mut app, b"\x19");
        assert_eq!(app.draft.selected_columns(0, 74, 5), Some(2..5));
    }

    #[test]
    fn draft_undo_redo_uses_decoded_defaults_and_isolated_overrides() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        let size = (80, 24);
        let press = |app: &mut App, bytes: &[u8]| {
            for key in crate::terminal::decode_input(bytes) {
                app.edit(key, size);
            }
        };
        press(&mut app, "ab".as_bytes());
        press(&mut app, b"\x1b[45;5u");
        assert_eq!(app.draft.text(), "a");
        press(&mut app, b"\x1b[46;5u");
        assert_eq!(app.draft.text(), "ab");
        press(&mut app, b"\x1b[122;9u");
        assert_eq!(app.draft.text(), "a");
        press(&mut app, b"\x1b[122;10u");
        assert_eq!(app.draft.text(), "ab");

        app.apply_settings(crate::settings::Settings::with(json!({"keybinds": {
            "input_undo": "ctrl+y",
            "input_redo": "<leader>j",
        }})));
        press(&mut app, b"\x1b[45;5u");
        assert_eq!(app.draft.text(), "ab");
        press(&mut app, b"\x19");
        assert_eq!(app.draft.text(), "a");
        press(&mut app, b"\x18j");
        assert_eq!(app.draft.text(), "ab");
        crate::find::open(&mut app);
        press(&mut app, b"\x19");
        assert_eq!(app.draft.text(), "ab");
        app.edit(Key::Escape, size);
        press(&mut app, b"\x10\x19");
        assert!(matches!(app.modal, Modal::Commands(_)));
        assert_eq!(app.draft.text(), "ab");
        app.edit(Key::Escape, size);
        app.switch("ses_other".into());
        press(&mut app, b"\x19");
        assert_eq!(app.draft.text(), "ab");
    }

    #[test]
    fn composer_newline_bindings_preserve_terminal_strokes_and_modal_scope() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        let size = (80, 24);
        let press = |app: &mut App, bytes: &[u8]| {
            for key in crate::terminal::decode_input(bytes) {
                app.edit(key, size);
            }
        };
        app.draft.insert("a");
        for bytes in [&b"\x1b[13;2u"[..], b"\x1b[13;5u", b"\x1b\r", b"\n"] {
            press(&mut app, bytes);
        }
        assert_eq!(app.draft.text(), "a\n\n\n\n");
        app.apply_settings(crate::settings::Settings::with(json!({"keybinds": {
            "input_newline": "shift+return,<leader>j",
        }})));
        press(&mut app, b"\x1b[13;5u\x1b\r\n");
        assert_eq!(app.draft.text(), "a\n\n\n\n");
        press(&mut app, b"\x1b[27;2;13~");
        press(&mut app, b"\x18j");
        assert_eq!(app.draft.text(), "a\n\n\n\n\n\n");

        press(&mut app, b"\x10");
        press(&mut app, b"\x1b[13;2u\x18j");
        assert!(matches!(app.modal, Modal::Commands(_)));
        assert_eq!(app.draft.text(), "a\n\n\n\n\n\n");
    }

    #[test]
    fn composer_visual_edge_bindings_follow_the_current_input_width() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        let size = (16, 24);
        app.draft.insert("abcdefghijklmnopq");
        app.edit(Key::Home, size);
        for key in crate::terminal::decode_input(b"\x1be") {
            app.edit(key, size);
        }
        assert_eq!(app.draft.cursor(), 8);
        app.edit(Key::Right, size);
        for key in crate::terminal::decode_input(b"\x1ba") {
            app.edit(key, size);
        }
        assert_eq!(app.draft.cursor(), 8);
        app.apply_settings(crate::settings::Settings::with(json!({"keybinds": {
            "input_visual_line_home": "ctrl+y",
            "input_visual_line_end": "<leader>j",
        }})));
        app.edit(Key::Right, size);
        app.edit(Key::Ctrl('y'), size);
        assert_eq!(app.draft.cursor(), 8);
        app.edit(Key::Ctrl('x'), size);
        app.edit(Key::Char('j'), size);
        assert_eq!(app.draft.cursor(), 16);
    }

    #[test]
    fn composer_buffer_bindings_preserve_other_key_owners_and_allow_remapping() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        let size = (80, 24);
        app.draft.insert("one\n雪\nthree");
        app.edit(Key::Home, size);
        assert_eq!(app.draft.cursor(), 0);
        app.edit(Key::End, size);
        assert_eq!(app.draft.cursor(), "one\n雪\nthree".len());
        for key in crate::terminal::decode_input(b"\x1b[100;6u") {
            app.edit(key, size);
        }
        assert_eq!(app.draft.text(), "one\n雪");

        app.apply_settings(crate::settings::Settings::with(json!({"keybinds": {
            "input_buffer_home": "ctrl+g",
            "input_buffer_end": "<leader>j",
            "input_delete_line": "ctrl+y",
        }})));
        app.edit(Key::Home, size);
        assert_eq!(app.draft.cursor(), "one\n雪".len());
        app.edit(Key::Ctrl('g'), size);
        assert_eq!(app.draft.cursor(), 0);
        app.edit(Key::Ctrl('x'), size);
        app.edit(Key::Char('j'), size);
        assert_eq!(app.draft.cursor(), "one\n雪".len());

        app.edit(Key::Ctrl('p'), size);
        app.edit(Key::Ctrl('y'), size);
        assert!(matches!(app.modal, Modal::Commands(_)));
        assert_eq!(app.draft.text(), "one\n雪");
        app.edit(Key::Escape, size);
        app.edit(Key::Ctrl('y'), size);
        assert_eq!(app.draft.text(), "one");
    }

    #[test]
    fn composer_word_bindings_use_decoded_keys_and_allow_remapping() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        let size = (80, 24);
        let press = |app: &mut App, bytes: &[u8]| {
            for key in crate::terminal::decode_input(bytes) {
                app.edit(key, size);
            }
        };
        app.draft.insert("one-two 世界abc");
        press(&mut app, b"\x1bb");
        assert_eq!(app.draft.cursor(), "one-two 世界".len());
        press(&mut app, b"\x1b[1;5D");
        assert_eq!(app.draft.cursor(), "one-two ".len());
        press(&mut app, b"\x1bd");
        assert_eq!(app.draft.text(), "one-two abc");

        app.apply_settings(crate::settings::Settings::with(json!({"keybinds": {
            "input_word_forward": "<leader>j",
            "input_word_backward": "ctrl+h",
            "input_delete_word_forward": "alt+x",
        }})));
        app.draft.replace("one two three");
        press(&mut app, b"\x1bb");
        assert_eq!(app.draft.cursor(), "one two three".len());
        press(&mut app, b"\x1b[104;5u");
        assert_eq!(app.draft.cursor(), "one two ".len());
        press(&mut app, b"\x18j");
        assert_eq!(app.draft.cursor(), "one two three".len());
        press(&mut app, b"\x1b[104;5u\x1bx");
        assert_eq!(app.draft.text(), "one two ");
    }

    #[test]
    fn composer_honors_configured_cursor_binding() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.apply_settings(crate::settings::Settings::with(
            json!({"keybinds":{"input_move_left":"ctrl+h"}}),
        ));
        app.draft.insert("abc");
        let size = (80, 24);
        app.edit(Key::Left, size);
        app.edit(Key::Ctrl('h'), size);
        app.edit(Key::Char('X'), size);
        assert_eq!(app.draft.text(), "abXc");
    }

    #[test]
    fn model_without_variants_selects_without_an_extra_dialog() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_current".into()),
        );
        app.models = vec![
            json!({"id":"plain","providerID":"fixture","name":"Plain","enabled":true,"variants":[]}),
        ];
        let size = (80, 24);
        app.edit(Key::Ctrl('x'), size);
        assert!(matches!(app.edit(Key::Char('m'), size), Action::Models));
        assert!(matches!(app.edit(Key::Enter, size), Action::None));
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(
            app.preferred_models[&Some("ses_current".into())],
            json!({"id":"plain","providerID":"fixture"})
        );
    }

    #[test]
    fn model_picker_displays_favorites_before_other_providers() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.models = vec![
            json!({"providerID":"acme","id":"one","name":"One","enabled":true}),
            json!({"providerID":"other","id":"two","name":"Two","enabled":true}),
        ];
        app.actions.models = Some(crate::cycle::Preference {
            favorite: vec![json!({"providerID":"other","modelID":"two"})],
            ..Default::default()
        });
        app.open_models();
        let text = crate::model::panel(&app, (100, 42))
            .expect("model picker")
            .lines
            .into_iter()
            .map(|line| line.text)
            .collect::<Vec<_>>()
            .join("\n");
        let lines = text.lines().collect::<Vec<_>>();
        let favorites = lines
            .iter()
            .position(|line| line.trim() == crate::chrome::small_caps("Favorites"))
            .unwrap();
        let favorite = lines
            .iter()
            .position(|line| line.contains("other/Two"))
            .unwrap();
        let provider = lines
            .iter()
            .position(|line| line.trim() == crate::chrome::small_caps("acme"))
            .unwrap();
        let model = lines
            .iter()
            .position(|line| line.split_whitespace().find(|word| *word != "▌") == Some("One"))
            .unwrap_or_else(|| panic!("missing model row in picker: {text}"));
        assert!(
            favorites < favorite && favorite < provider && provider < model,
            "{text}"
        );
    }

    #[test]
    fn model_picker_toggles_the_selected_favorite() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.models = vec![json!({"providerID":"acme","id":"one","name":"One","enabled":true})];
        app.actions.models = Some(crate::cycle::Preference::default());
        app.open_models();
        app.edit(Key::Ctrl('f'), (100, 30));
        assert_eq!(
            app.actions.models.as_ref().unwrap().favorite,
            vec![json!({"providerID":"acme","modelID":"one"})]
        );
    }

    #[test]
    fn model_picker_reuses_a_valid_remembered_variant() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.models = vec![
            json!({"providerID":"acme","id":"one","name":"One","enabled":true,"variants":[{"id":"fast"},{"id":"careful"}]}),
        ];
        app.actions.models = Some(crate::cycle::Preference {
            variant: serde_json::from_value(json!({"acme/one":"careful"})).unwrap(),
            ..Default::default()
        });
        app.open_models();
        app.edit(Key::Enter, (100, 30));
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(
            app.preferred_models[&Some("ses_test".into())]["variant"],
            "careful"
        );
    }

    #[test]
    fn selecting_a_landing_model_updates_recent_preferences() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.models =
            vec![json!({"providerID":"acme","id":"one","name":"One","enabled":true,"variants":[]})];
        app.actions.models = Some(crate::cycle::Preference::default());
        app.open_models();
        app.edit(Key::Enter, (100, 30));
        assert_eq!(
            app.actions.models.as_ref().unwrap().recent,
            vec![json!({"providerID":"acme","modelID":"one"})]
        );
    }

    #[test]
    fn unconfirmed_model_switch_retains_prompt_and_never_replays() {
        let mut app = transcript_app("ses_model", Vec::new());
        let size = (160, 48);
        app.draft.insert("retain this ");
        app.draft.attach(vec![crate::clipboard::File {
            name: "one.pdf".into(),
            mime: "application/pdf",
            bytes: vec![1, 2, 3],
        }]);
        let model = json!({"providerID":"test","id":"next"});
        app.preferred_models.insert(app.id.clone(), model);
        assert!(matches!(app.edit(Key::Enter, size), Action::Send(_)));
        assert!(app.begin_model_switch("ses_model").is_some());
        app.disconnected("Connection lost");
        app.online = true;
        app.transcript.info = json!({"id":"ses_model"});
        app.establish_controls(SessionControls {
            pending: vec![],
            running: false,
        });
        assert!(matches!(
            app.prepare_retry_head(Instant::now()),
            OutboxDispatch::None
        ));
        assert!(app.draft.text().contains("retain this"));
        assert_eq!(app.draft.attachments()[0].bytes, [1, 2, 3]);
        assert!(!app.can_retry_send());
        assert!(matches!(app.edit(Key::Enter, size), Action::None));
        assert!(
            view::frame(&app, size)
                .lines
                .iter()
                .any(|row| row.text.contains("Model switch unconfirmed"))
        );
    }

    #[test]
    fn model_switch_error_preserves_newer_draft_and_stops_outbox_across_sessions() {
        for result in [
            Settlement::Unknown,
            Settlement::Rejected("unavailable model".into()),
            Settlement::Unsent,
        ] {
            let mut app = transcript_app("ses_model", Vec::new());
            let model = json!({"providerID":"test","id":"next"});
            app.preferred_models.insert(app.id.clone(), model.clone());
            app.draft.insert("queued for next model");
            assert!(matches!(app.send(Delivery::Steer), Action::Send(_)));
            let id = app.receipt.as_ref().unwrap().id.clone();
            assert!(app.begin_model_switch("ses_model").is_some());
            app.draft.insert("newer draft");
            app.settle_model_switch(Err(result));
            assert!(app.send_retry_at.is_none());
            assert!(app.model_switch_problem().is_some());
            app.switch("ses_other".into());
            assert!(app.model_switch_problem().is_none());
            app.switch("ses_model".into());
            app.establish_controls(SessionControls {
                pending: vec![],
                running: false,
            });
            assert_eq!(app.draft.text(), "newer draft");
            assert_eq!(app.receipt.as_ref().unwrap().id, id);
            assert_eq!(
                app.receipt.as_ref().unwrap().text(),
                "queued for next model"
            );
            assert!(matches!(
                app.prepare_retry_head(Instant::now()),
                OutboxDispatch::None
            ));
            assert!(!app.can_retry_send());
            app.establish_snapshot(
                json!({
                    "sourceEpoch":"epoch",
                    "session":{"id":"ses_model","model":model,"location":{"directory":"/synthetic"}},
                    "watermark":{"aggregateID":"ses_model","seq":1},
                    "messages":[]
                }),
                "epoch",
                "ses_model",
            ).unwrap();
            assert!(app.model_switch_problem().is_none());
            assert!(matches!(
                app.prepare_retry_head(Instant::now()),
                OutboxDispatch::AdmitHead(_)
            ));
            assert!(app.begin_model_switch("ses_model").is_none());
        }
    }

    #[test]
    fn model_settlement_records_the_accepted_model_without_discarding_a_newer_choice() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.actions.models = Some(crate::cycle::Preference::default());
        app.preferred_models
            .insert(app.id.clone(), json!({"providerID":"p","id":"new"}));
        app.switching_model = Some(json!({"providerID":"p","id":"old","variant":"fast"}));
        app.settle_model_switch(Ok(json!({"data":{}})));
        assert_eq!(app.preferred_models[&Some("ses_test".into())]["id"], "new");
        assert_eq!(
            app.actions.models.as_ref().unwrap().recent,
            vec![json!({"providerID":"p","modelID":"old"})]
        );
        assert_eq!(
            app.actions.models.as_ref().unwrap().variant["p/old"],
            "fast"
        );
    }

    #[cfg(target_os = "macos")]
    #[compio::test]
    async fn clipboard_file_and_image_reach_session_upload_and_prompt() {
        use std::{cell::RefCell, rc::Rc};
        use ycoding_client::Domain;
        let directory = std::env::temp_dir().join(new_id("tui-clipboard").unwrap());
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("synthetic file.pdf");
        std::fs::write(&path, b"synthetic pdf").unwrap();
        let uri = url::Url::from_file_path(&path).unwrap().to_string();
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.online = true;
        app.fresh = true;
        app.transcript.info = json!({"agent":"build","model":{"providerID":"test","id":"model"}});
        app.agents = vec![json!({"id":"build","mode":"primary"})];
        app.models = vec![json!({"providerID":"test","id":"model","enabled":true})];
        app.catalog.settle(true, None);
        for (raw, mut source) in [
            (
                b"\x1b[118;9u".as_slice(),
                crate::clipboard::Memory {
                    text: Some(uri),
                    ..Default::default()
                },
            ),
            (
                b"\x16".as_slice(),
                crate::clipboard::Memory {
                    image: Some(crate::clipboard::rgba(4, 4, vec![200; 64])),
                    ..Default::default()
                },
            ),
        ] {
            let key = crate::terminal::decode_input(raw).pop().unwrap();
            assert!(matches!(app.edit(key, (100, 30)), Action::Clipboard));
            let result = crate::clipboard::read_with(|| crate::clipboard::read_from(&mut source));
            let epoch = app.epoch.clone();
            let id = app.id.clone();
            app.clipboard_settled(&epoch, &id, result);
        }
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(directory).unwrap();
        let Action::Send(prompt) = app.edit(
            crate::terminal::decode_input(b"\r").pop().unwrap(),
            (100, 30),
        ) else {
            panic!("prompt not admitted")
        };
        assert_eq!(prompt.files.len(), 2);
        assert_eq!(prompt.files[0].bytes, b"synthetic pdf");
        assert!(prompt.files[1].bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(prompt.files[1].bytes.len() > 60);
        let expected_image = prompt.files[1].bytes.clone();
        let sent = Rc::new(RefCell::new(Vec::new()));
        let uploaded = crate::clipboard::upload_with(&prompt.files, |request| {
            let sent = sent.clone();
            async move {
                let Domain::Object(request) = request else {
                    panic!("request")
                };
                let Domain::Object(payload) = &request[0].1 else {
                    panic!("payload")
                };
                let field = |name: &str| {
                    &payload
                        .iter()
                        .find(|(key, _)| String::from_utf16_lossy(key) == name)
                        .unwrap()
                        .1
                };
                let Domain::Text(id) = field("uploadID") else {
                    panic!("id")
                };
                let Domain::Bytes(bytes) = field("data") else {
                    panic!("data")
                };
                sent.borrow_mut().push(bytes.clone());
                Ok(crate::wire::encode(
                    json!({"uri":format!("ycoding-upload://{}",String::from_utf16(id).unwrap())}),
                ))
            }
        })
        .await
        .unwrap();
        assert_eq!(
            *sent.borrow(),
            vec![b"synthetic pdf".to_vec(), expected_image]
        );
        let submission = Submission {
            id: "msg_test".into(),
            prompt,
            state: SendState::Admitting,
            epoch: app.epoch.clone(),
            admitted: None,
        };
        let epoch = submission.epoch.clone();
        let mut mentions = submission.prompt.mentions.clone();
        let mut submission = submission;
        submission.prompt.stage_files = true;
        submission.prompt.uploaded.clear();
        app.begin_submission(submission, true);
        let call = app
            .upload_settled(app.upload_attempt, Ok(uploaded))
            .unwrap();
        assert_eq!(call.operation, "session.prompt");
        assert_eq!(
            call.request["payload"]["files"].as_array().unwrap().len(),
            2
        );
        let receipt = app.receipt.as_mut().unwrap();
        let mut payload = call.request["payload"].clone();
        payload["files"] = json!([
            {"name":"synthetic file.pdf","mime":"application/pdf","mention":mentions.remove(0),"content":{"type":"managed","digest":"pdfdigest","bytes":13}},
            {"name":"clipboard.png","mime":"image/png","mention":mentions.remove(0),"content":{"type":"managed","digest":"imagedigest","bytes":68}}
        ]);
        assert!(receipt.accept("ses_test", json!({"data":{"id":"msg_test","sessionID":"ses_test","type":"user","delivery":"steer","admittedSeq":1,"timeCreated":1}})));
        assert!(receipt.accept_pending("ses_test", &json!({"id":"msg_test","sessionID":"ses_test","type":"user","delivery":"steer","data":payload})));
        let wake = receipt.wake("ses_test", &epoch).unwrap();
        assert_eq!(
            wake.request["payload"]["files"].as_array().unwrap().len(),
            2
        );
    }

    #[test]
    #[cfg(unix)]
    fn admitted_image_wake_uses_durable_attachment_reference() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.draft.insert("See image");
        let prompt = Prompt::from_draft(&app.draft, Delivery::Steer, &[], &[]).unwrap();
        let mut receipt = Submission {
            id: "msg_test".into(),
            prompt,
            state: SendState::Admitting,
            epoch: "epoch".into(),
            admitted: None,
        };
        assert!(receipt.accept("ses_test", json!({"data":{"id":"msg_test","sessionID":"ses_test","type":"user","delivery":"steer","admittedSeq":1,"timeCreated":1}})));
        assert!(receipt.accept_pending("ses_test", &json!({"id":"msg_test","sessionID":"ses_test","type":"user","delivery":"steer","data":{"text":"See image","files":[{"name":"image.png","mime":"image/png","content":{"digest":"abc123","bytes":4}}]}})));
        let wake = receipt.wake("ses_test", "epoch").unwrap();
        assert_eq!(
            wake.request["payload"]["files"],
            json!([{"name":"image.png","uri":"ycoding-attachment://sha256/abc123"}])
        );
    }

    #[test]
    fn plain_text_first_send_and_wake_preserve_input_id() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.draft.insert("hello");
        let prompt = Prompt::from_draft(&app.draft, Delivery::Steer, &[], &[]).unwrap();
        let mut receipt = Submission {
            id: "msg_original".into(),
            prompt,
            state: SendState::Admitting,
            epoch: "epoch".into(),
            admitted: None,
        };
        assert_eq!(
            receipt.admission("ses_test").request["payload"],
            json!({"id":"msg_original","text":"hello","delivery":"steer","resume":false})
        );
        assert!(receipt.accept("ses_test", json!({"data":{"id":"msg_original","sessionID":"ses_test","type":"user","delivery":"steer","admittedSeq":1,"timeCreated":1}})));
        assert!(receipt.accept_pending("ses_test", &json!({"id":"msg_original","sessionID":"ses_test","type":"user","delivery":"steer","data":{"text":"hello"}})));
        assert_eq!(
            receipt.wake("ses_test", "epoch").unwrap().request["payload"],
            json!({"id":"msg_original","text":"hello","delivery":"steer","resume":true})
        );
    }

    #[test]
    fn unconfirmed_retry_keeps_original_id_without_automatic_admission() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.epoch = "new".into();
        app.draft.insert("hello");
        let prompt = Prompt::from_draft(&app.draft, Delivery::Steer, &[], &[]).unwrap();
        app.receipt = Some(Submission {
            id: "msg_original".into(),
            prompt,
            state: SendState::Uncertain,
            epoch: "old".into(),
            admitted: None,
        });
        app.reconcile_receipt(true);
        assert_eq!(app.receipt.as_ref().unwrap().state, SendState::Uncertain);
        assert!(
            app.receipt
                .as_ref()
                .unwrap()
                .wake("ses_test", "new")
                .is_none()
        );
        let retry = app.retry_receipt().unwrap();
        assert_eq!(
            retry.admission("ses_test").request["payload"]["id"],
            "msg_original"
        );
        assert_eq!(
            retry.admission("ses_test").request["payload"]["resume"],
            false
        );
    }

    #[test]
    fn event_stream_resubscription_keeps_the_link_draft_and_in_flight_input() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.epoch = "epoch".into();
        app.transcript.info = json!({ "id": "ses_test", "title": "Fixture" });
        app.online = true;
        app.fresh = true;
        app.receipt_refreshed = true;
        app.draft.insert("hello");
        let prompt = Prompt::from_draft(&app.draft, Delivery::Steer, &[], &[]).unwrap();
        app.receipt = Some(Submission {
            id: "msg_in_flight".into(),
            prompt,
            state: SendState::Admitting,
            epoch: "epoch".into(),
            admitted: None,
        });
        app.busy = Some(Mutation::Admitted);
        app.draft.insert(" again");

        app.resubscribed();

        assert!(
            app.online,
            "a resubscribed event stream must keep the link online"
        );
        assert!(!app.fresh);
        assert!(!app.receipt_refreshed);
        assert_eq!(app.draft.text(), "hello again");
        assert_eq!(app.busy, Some(Mutation::Admitted));
        assert_eq!(app.receipt.as_ref().unwrap().state, SendState::Admitting);
        assert!(app.uncertain.is_empty());
        assert_eq!(
            view::session_status(&app, 0).label,
            "Synchronizing session…"
        );
        let frame = view::frame(&app, (100, 30));
        assert!(frame.lines.iter().all(|line| {
            !line.text.contains("Disconnected") && !line.text.contains("Reconnecting")
        }));
    }

    #[test]
    fn sync_backlog_overflow_requests_a_resnapshot_instead_of_a_reconnect() {
        let mut backlog = Backlog::default();
        for seq in 0..=EVENT_LIMIT {
            backlog.hold(json!({ "seq": seq }));
        }
        assert_eq!(backlog.release(), None);
        backlog.hold(json!({ "seq": 0 }));
        assert_eq!(backlog.release(), Some(vec![json!({ "seq": 0 })]));
        assert_eq!(backlog.release(), Some(Vec::new()));
    }

    #[test]
    fn lost_admission_ack_reconciles_only_matching_pending_input() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.epoch = "new".into();
        app.draft.insert("hello");
        let prompt = Prompt::from_draft(&app.draft, Delivery::Steer, &[], &[]).unwrap();
        app.receipt = Some(Submission {
            id: "msg_original".into(),
            prompt,
            state: SendState::Uncertain,
            epoch: "old".into(),
            admitted: None,
        });
        app.transcript.pending = vec![
            json!({"id":"other","sessionID":"ses_test","type":"user","delivery":"steer","data":{"text":"hello"}}),
        ];
        app.reconcile_receipt(false);
        assert_eq!(app.receipt.as_ref().unwrap().state, SendState::Uncertain);
        app.transcript.pending.push(json!({"id":"msg_original","sessionID":"ses_test","type":"user","delivery":"steer","data":{"text":"different"}}));
        app.reconcile_receipt(true);
        assert_eq!(app.receipt.as_ref().unwrap().state, SendState::Uncertain);
        app.transcript.pending.pop();
        app.transcript.pending.push(json!({"id":"msg_original","sessionID":"ses_test","type":"user","delivery":"steer","data":{"text":"hello"}}));
        app.reconcile_receipt(true);
        let receipt = app.receipt.as_ref().unwrap();
        assert_eq!(receipt.state, SendState::NeedWake);
        let wake = receipt.wake("ses_test", "new").unwrap();
        assert_eq!(wake.request["payload"]["id"], "msg_original");
        assert_eq!(wake.request["payload"]["resume"], true);
    }

    #[test]
    fn lost_wake_ack_requires_refreshed_matching_pending_before_explicit_retry() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.epoch = "new".into();
        app.draft.insert("hello");
        let prompt = Prompt::from_draft(&app.draft, Delivery::Steer, &[], &[]).unwrap();
        let admitted = json!({"id":"msg_original","sessionID":"ses_test","type":"user","delivery":"steer","data":{"text":"hello"}});
        app.receipt = Some(Submission {
            id: "msg_original".into(),
            prompt,
            state: SendState::Uncertain,
            epoch: "old".into(),
            admitted: Some(admitted.clone()),
        });
        app.transcript.pending = vec![admitted.clone()];
        app.reconcile_receipt(false);
        assert!(app.retry_receipt().is_none());
        app.transcript.pending = vec![
            json!({"id":"msg_original","sessionID":"ses_test","type":"user","delivery":"steer","data":{"text":"other"}}),
        ];
        app.transcript.messages =
            vec![json!({"id":"msg_original","type":"user","text":"other","time":{"consumed":1}})];
        app.reconcile_receipt(true);
        assert!(app.retry_receipt().is_none());
        assert!(app.receipt.is_some());
        app.transcript.messages.clear();
        app.transcript.pending = vec![admitted];
        app.reconcile_receipt(true);
        assert_eq!(app.receipt.as_ref().unwrap().state, SendState::Uncertain);
        assert!(
            app.receipt
                .as_ref()
                .unwrap()
                .wake("ses_test", "new")
                .is_none()
        );
        assert!(app.retry_receipt().is_none());
        let receipt = app.receipt.as_ref().unwrap();
        assert_eq!(receipt.state, SendState::NeedWake);
        assert_eq!(
            receipt.wake("ses_test", "new").unwrap().request["payload"]["id"],
            "msg_original"
        );
    }

    #[test]
    fn refused_image_retry_keeps_original_id_and_reuploads_bytes() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.online = true;
        app.epoch = "old".into();
        app.draft.insert("hello ");
        app.draft.attach(vec![crate::clipboard::File {
            name: "clipboard.png".into(),
            mime: "image/png",
            bytes: vec![1, 2, 3],
        }]);
        let prompt = Prompt::from_draft(&app.draft, Delivery::Steer, &[], &[]).unwrap();
        let mut submission = Submission {
            id: "msg_original".into(),
            prompt,
            state: SendState::Admitting,
            epoch: "old".into(),
            admitted: None,
        };
        submission.prompt.stage_files = true;
        submission.prompt.uploaded.clear();
        app.begin_submission(submission, true);
        assert!(
            app.upload_settled(app.upload_attempt, Err(io::Error::other("refused")))
                .is_none()
        );
        assert_eq!(
            app.receipt.as_ref().unwrap().prompt.files[0].bytes,
            vec![1, 2, 3]
        );
        assert_eq!(app.receipt.as_ref().unwrap().state, SendState::Rejected);
        app.receipt
            .as_mut()
            .unwrap()
            .prompt
            .uploaded
            .push(json!({"uri":"ycoding-upload://expired"}));
        app.epoch = "new".into();
        let retry = app.retry_receipt().unwrap();
        assert_eq!(retry.id, "msg_original");
        assert_eq!(retry.epoch, "new");
        assert!(retry.prompt.uploaded.is_empty());
        assert_eq!(retry.prompt.files[0].bytes, vec![1, 2, 3]);
        assert!(app.retry_receipt().is_none());
    }

    #[test]
    #[cfg(unix)]
    fn clipboard_paths_prefer_literal_and_preserve_url_escapes() {
        let directory = std::env::temp_dir().join(new_id("tui-clipboard").unwrap());
        std::fs::create_dir_all(&directory).unwrap();
        let literal = directory.join("literal\\ file.pdf");
        let unescaped = directory.join("literal file.pdf");
        let other = directory.join("unknownx.pdf");
        std::fs::write(&literal, b"literal").unwrap();
        std::fs::write(&unescaped, b"other").unwrap();
        std::fs::write(&other, b"wrong").unwrap();
        let uri = url::Url::from_file_path(&literal).unwrap().to_string();
        let results = [literal.to_string_lossy().into_owned(), uri]
            .map(|text| crate::clipboard::from_text(text).unwrap());
        let unknown = directory
            .join("unknown\\x.pdf")
            .to_string_lossy()
            .into_owned();
        let unknown_result = crate::clipboard::from_text(unknown.clone()).unwrap();
        std::fs::remove_file(literal).unwrap();
        std::fs::remove_file(unescaped).unwrap();
        std::fs::remove_file(other).unwrap();
        std::fs::remove_dir(directory).unwrap();
        for result in results {
            let crate::clipboard::Content::Files(files) = result else {
                panic!("file not attached")
            };
            assert_eq!(files[0].bytes, b"literal");
        }
        assert_eq!(unknown_result, crate::clipboard::Content::Text(unknown));
    }

    #[test]
    fn terminal_paste_handles_escaped_file_and_preserves_text() {
        use std::io::Write;
        let directory = std::env::temp_dir().join(new_id("tui-clipboard").unwrap());
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("synthetic image.png");
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap()
            .write_all(b"\x89PNG\r\n\x1a\nsynthetic image")
            .unwrap();
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        let escaped = path.to_string_lossy().replace(' ', "\\ ");
        let raw = format!("\x1b[200~{escaped}\x1b[201~");
        for key in crate::terminal::decode_input(raw.as_bytes()) {
            app.edit(key, (100, 30));
        }
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(directory).unwrap();
        assert_eq!(
            app.draft.attachments()[0].bytes,
            b"\x89PNG\r\n\x1a\nsynthetic image"
        );
        for key in crate::terminal::decode_input(b"\x1b[200~hello normal text\x1b[201~") {
            assert!(matches!(app.edit(key, (100, 30)), Action::None));
        }
        assert_eq!(app.draft.text().matches("hello normal text").count(), 1);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn mac_clipboard_gestures_route_from_terminal_input() {
        for raw in [
            &b"\x1b[118;9u"[..],
            &b"\x16"[..],
            &b"\x1b[200~\x1b[201~"[..],
        ] {
            let mut app = App::new(
                Location {
                    directory: "/repo".into(),
                    workspace_id: None,
                },
                Selection::Home,
            );
            let keys = crate::terminal::decode_input(raw);
            assert_eq!(keys.len(), 1);
            assert!(matches!(
                app.edit(keys.into_iter().next().unwrap(), (100, 30)),
                Action::Clipboard
            ));
            let mut image = crate::clipboard::Memory {
                image: Some(crate::clipboard::rgba(1, 1, vec![1, 2, 3, 4])),
                ..Default::default()
            };
            let content = crate::clipboard::read_with(|| crate::clipboard::read_from(&mut image));
            let epoch = app.epoch.clone();
            let id = app.id.clone();
            app.clipboard_settled(&epoch, &id, content);
            assert!(
                app.draft.attachments()[0]
                    .bytes
                    .starts_with(b"\x89PNG\r\n\x1a\n")
            );
            let before = app.draft.text().clone();
            let mut empty = crate::clipboard::Memory {
                text: Some(String::new()),
                ..Default::default()
            };
            app.clipboard_settled(&epoch, &id, crate::clipboard::read_from(&mut empty));
            assert_eq!(app.draft.text(), before);
        }
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn terminal_copy_and_paste_use_injected_clipboard_source() {
        let mut clipboard = crate::clipboard::Memory::default();
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.transcript.messages = vec![
            json!({"id":"msg_test","type":"assistant","content":[{"type":"text","text":"世界"}]}),
        ];
        let size = (100, 30);
        let frame = view::frame(&app, size);
        let (row, line) = frame
            .lines
            .iter()
            .enumerate()
            .find(|(_, line)| line.text.contains("世界"))
            .unwrap();
        let col = line.text.find("世界").unwrap();
        let drag = format!(
            "\x1b[<0;{};{}M\x1b[<32;{};{}M\x1b[<0;{};{}m",
            col + 2,
            row + 1,
            col + 3,
            row + 1,
            col + 3,
            row + 1
        );
        for key in crate::terminal::decode_input(drag.as_bytes()) {
            app.edit(key, size);
        }
        let frame = view::frame(&app, size);
        let cells = crate::terminal::cells(&frame.lines[row], size.0);
        assert_eq!(
            cells[col].0.background_color,
            Some(crate::style::Color::DarkGrey)
        );
        assert_eq!(
            cells[col + 1].0.background_color,
            Some(crate::style::Color::DarkGrey)
        );
        let mut copied = None;
        for key in crate::terminal::decode_input(b"\x03") {
            if let Action::Copy(text) = app.edit(key, size) {
                crate::clipboard::write_with(
                    &text,
                    |_| Ok(()),
                    |text| {
                        clipboard.text = Some(text.to_owned());
                        Ok(())
                    },
                )
                .unwrap();
                copied = Some(text);
            }
        }
        assert_eq!(copied.as_deref(), Some("世界"));
        assert_eq!(
            crate::clipboard::read_from(&mut clipboard).unwrap(),
            crate::clipboard::Content::Text("世界".into())
        );
        clipboard.image = Some(crate::clipboard::rgba(1, 1, vec![9, 8, 7, 255]));
        for key in crate::terminal::decode_input(b"\x16") {
            assert!(matches!(app.edit(key, size), Action::Clipboard));
            let epoch = app.epoch.clone();
            let id = app.id.clone();
            app.clipboard_settled(&epoch, &id, crate::clipboard::read_from(&mut clipboard));
        }
        let directory = std::env::temp_dir().join(new_id("ycoding-clipboard-test").unwrap());
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("synthetic file.pdf");
        std::fs::write(&path, b"file data").unwrap();
        clipboard.files = Some(vec![path.clone()]);
        for key in crate::terminal::decode_input(b"\x16") {
            assert!(matches!(app.edit(key, size), Action::Clipboard));
            let epoch = app.epoch.clone();
            let id = app.id.clone();
            app.clipboard_settled(&epoch, &id, crate::clipboard::read_from(&mut clipboard));
        }
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(directory).unwrap();
        assert!(
            app.draft.attachments()[0]
                .bytes
                .starts_with(b"\x89PNG\r\n\x1a\n")
        );
        assert_eq!(app.draft.attachments()[1].bytes, b"file data");
    }

    #[test]
    fn paste_event_then_bracketed_paste_attaches_the_clipboard_image_once() {
        let mut clipboard = crate::clipboard::Memory::default();
        clipboard.image = Some(crate::clipboard::rgba(1, 1, vec![9, 8, 7, 255]));
        clipboard.text = Some("ignored text".into());
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        let size = (100, 30);
        let mut reads = 0;
        for key in crate::terminal::decode_input(
            b"\x1b]5522;type=read:status=DONE\x1b\\\x1b[200~ignored text\x1b[201~",
        ) {
            if matches!(app.edit(key, size), Action::Clipboard) {
                reads += 1;
            }
        }
        assert_eq!(reads, 1);
        let epoch = app.epoch.clone();
        let id = app.id.clone();
        app.clipboard_settled(&epoch, &id, crate::clipboard::read_from(&mut clipboard));
        assert_eq!(app.draft.attachments().len(), 1);
        assert!(!app.draft.text().contains("ignored text"));
        for key in crate::terminal::decode_input(b"\x1b[200~typed\x1b[201~") {
            app.edit(key, size);
        }
        assert!(app.draft.text().ends_with("typed"));
        assert_eq!(app.draft.attachments().len(), 1);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn modified_mouse_selection_copies_utf8_at_writer_boundary() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.transcript.messages = vec![
            json!({"id":"msg_test","type":"assistant","content":[{"type":"text","text":"héllo 世界"}]}),
        ];
        let frame = view::frame(&app, (100, 30));
        let (row, line) = frame
            .lines
            .iter()
            .enumerate()
            .find(|(_, line)| line.text.contains("héllo 世界"))
            .unwrap();
        let col = line.text.find("héllo 世界").unwrap();
        let drag = format!(
            "\x1b[<4;{};{}M\x1b[<36;{};{}M\x1b[<4;{};{}m",
            col + 1,
            row + 1,
            col + 10,
            row + 1,
            col + 10,
            row + 1
        );
        for key in crate::terminal::decode_input(drag.as_bytes()) {
            assert!(!matches!(app.edit(key, (100, 30)), Action::Copy(_)));
        }
        let mut copied = String::new();
        for key in crate::terminal::decode_input(b"\x1b[99;9u") {
            if let Action::Copy(text) = app.edit(key, (100, 30)) {
                crate::clipboard::write_with(
                    &text,
                    |_| Ok(()),
                    |text| {
                        copied = text.to_owned();
                        Ok(())
                    },
                )
                .unwrap();
            }
        }
        assert_eq!(copied, "héllo 世界");
    }

    #[test]
    fn empty_paste_requests_clipboard_content() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        assert!(!matches!(
            app.edit(Key::Paste(String::new()), (100, 30)),
            Action::None
        ));
        assert!(app.draft.text().is_empty());
    }

    #[test]
    fn bracketed_file_drop_attaches_in_order_but_typing_stays_text() {
        let dir = std::env::temp_dir().join(new_id("tui-test").unwrap());
        std::fs::create_dir(&dir).unwrap();
        let first = dir.join("first file.pdf");
        let second = dir.join("two.png");
        std::fs::write(&first, b"first").unwrap();
        std::fs::write(&second, b"\x89PNG\r\n\x1a\n").unwrap();
        let drop = format!(
            "\"{}\" {} ",
            first.display(),
            url::Url::from_file_path(&second).unwrap()
        );
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        let size = (110, 30);
        for key in terminal::decode_input(drop.as_bytes()) {
            assert!(matches!(app.edit(key, size), Action::None));
        }
        assert!(app.draft.attachments().is_empty());
        assert_eq!(app.draft.text(), drop);
        app.draft = Editor::tracked();
        let paste = format!("\x1b[200~{drop}\x1b[201~");
        for key in terminal::decode_input(paste.as_bytes()) {
            assert!(matches!(app.edit(key, size), Action::None));
        }
        std::fs::remove_dir_all(dir).unwrap();
        let files = app.draft.attachments();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].name, "first file.pdf");
        assert_eq!(files[1].name, "two.png");
        assert!(
            view::frame(&app, size)
                .lines
                .iter()
                .any(|row| row.text.contains("two.png"))
        );
        assert!(app.receipt.is_none());
    }

    #[test]
    fn pasted_file_url_is_presented_as_an_attachment() {
        let path = std::env::temp_dir().join(format!("{}.png", new_id("tui-test").unwrap()));
        let bytes = [137, 80, 78, 71, 13, 10, 26, 10];
        use std::io::Write;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap()
            .write_all(&bytes)
            .unwrap();
        let uri = url::Url::from_file_path(&path).unwrap().to_string();
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.edit(Key::Paste(uri), (100, 30));
        let frame = view::frame(&app, (100, 30));
        let text = frame
            .lines
            .into_iter()
            .map(|line| line.text)
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::remove_file(path).unwrap();
        assert!(text.contains("[Image 1]"));
    }

    #[test]
    fn injected_clipboard_image_becomes_prompt_file() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        let content = crate::clipboard::read_with(|| {
            Ok(crate::clipboard::Content::Files(vec![
                crate::clipboard::File {
                    name: "clipboard.png".into(),
                    mime: "image/png",
                    bytes: vec![1, 2, 3],
                },
            ]))
        })
        .unwrap();
        app.paste_content(content);
        let mut prompt = Prompt::from_draft(&app.draft, Delivery::Steer, &[], &[]).unwrap();
        assert_eq!(prompt.files[0].bytes, vec![1, 2, 3]);
        prompt.uploaded = vec![json!({"uri":"ycoding-upload://test","name":"clipboard.png"})];
        let submission = Submission {
            id: "msg_test".into(),
            prompt,
            state: SendState::Admitting,
            epoch: "epoch".into(),
            admitted: None,
        };
        let call = submission.admission("ses_test");
        assert_eq!(call.operation, "session.prompt");
        assert_eq!(
            call.request["payload"]["files"][0]["uri"],
            "ycoding-upload://test"
        );
        assert_eq!(call.request["payload"]["text"], "[Image 1] ");
    }

    #[test]
    fn transcript_drag_copies_only_on_control_c() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.transcript.messages = vec![
            json!({"id":"msg_test","type":"assistant","content":[{"type":"text","text":"clipboard target"}]}),
        ];
        let frame = view::frame(&app, (100, 30));
        let (row, line) = frame
            .lines
            .iter()
            .enumerate()
            .find(|(_, line)| line.text.contains("clipboard target"))
            .unwrap();
        let col = line.text.find("clipboard target").unwrap();
        let drag = format!(
            "\x1b[<0;{};{}M\x1b[<32;{};{}M\x1b[<0;{};{}m",
            col + 1,
            row + 1,
            col + 16,
            row + 1,
            col + 16,
            row + 1
        );
        for key in crate::terminal::decode_input(drag.as_bytes()) {
            assert!(!matches!(app.edit(key, (100, 30)), Action::Copy(_)));
        }
        assert!(
            view::frame(&app, (100, 30)).lines[row]
                .spans
                .iter()
                .any(|(style, _)| style.background_color == Some(crate::style::Color::DarkGrey))
        );
        app.draft.insert("draft selection");
        app.draft.select_all();
        assert!(
            matches!(app.edit(Key::Ctrl('c'), (100, 30)), Action::Copy(text) if text == "clipboard target")
        );
        assert!(
            matches!(app.edit(Key::Ctrl('c'), (100, 30)), Action::Copy(text) if text == "draft selection")
        );
    }

    #[test]
    fn dialog_drag_copy_follows_setting() {
        for enabled in [false, true] {
            let mut app = App::new(
                Location {
                    directory: "/repo".into(),
                    workspace_id: None,
                },
                Selection::Home,
            );
            app.apply_settings(crate::settings::Settings::with(
                json!({"terminal":{"copy_on_select":enabled}}),
            ));
            app.modal = Modal::Help;
            let frame = view::frame(&app, (100, 30));
            let (row, line) = frame
                .lines
                .iter()
                .enumerate()
                .find(|(_, line)| line.text.contains("Keyboard shortcuts"))
                .unwrap();
            let col = line.text.find("Keyboard").unwrap();
            let drag = format!(
                "\x1b[<0;{};{}M\x1b[<32;{};{}M\x1b[<0;{};{}m",
                col + 1,
                row + 1,
                col + 8,
                row + 1,
                col + 8,
                row + 1
            );
            let mut copied = None;
            for key in crate::terminal::decode_input(drag.as_bytes()) {
                if let Action::Copy(text) = app.edit(key, (100, 30)) {
                    copied = Some(text);
                }
            }
            assert_eq!(
                copied.as_deref(),
                if enabled { Some("Keyboard") } else { None }
            );
            if !enabled {
                assert!(
                    matches!(app.edit(Key::Ctrl('c'), (100, 30)), Action::Copy(text) if text == "Keyboard")
                );
            }
        }
    }

    #[test]
    fn github_light_theme_renders_github_text() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.apply_settings(crate::settings::Settings::with(
            json!({"theme":{"name":"github","mode":"light"}}),
        ));
        let frame = view::frame(&app, (100, 30));
        let line = frame
            .lines
            .iter()
            .find(|line| line.ink == crate::terminal::Ink::Normal)
            .unwrap();
        let (style, _) = &crate::terminal::cells(line, frame.width)[0];
        assert_eq!(
            style.foreground_color,
            Some(crate::style::Color::Rgb {
                r: 36,
                g: 41,
                b: 47
            })
        );
    }

    #[test]
    fn light_mode_uses_ycoding_light_canvas_and_text() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.apply_settings(crate::settings::Settings::with(
            json!({"theme":{"name":"ycoding","mode":"light"}}),
        ));
        let frame = view::frame(&app, (100, 30));
        let line = frame
            .lines
            .iter()
            .find(|line| line.ink == crate::terminal::Ink::Normal)
            .unwrap();
        let (style, _) = &crate::terminal::cells(line, frame.width)[0];
        assert_eq!(
            style.background_color,
            Some(crate::style::Color::Rgb {
                r: 251,
                g: 249,
                b: 244
            })
        );
        assert_eq!(
            style.foreground_color,
            Some(crate::style::Color::Rgb {
                r: 27,
                g: 28,
                b: 25
            })
        );
    }

    #[test]
    fn system_theme_tracks_terminal_color_mode_reports() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.apply_settings(crate::settings::Settings::with(
            json!({"theme":{"mode":"system"}}),
        ));
        for key in crate::terminal::decode_input(b"\x1b[?997;2n") {
            app.edit(key, (100, 30));
        }
        assert_eq!(crate::system::mode(&app), "light");
        for key in crate::terminal::decode_input(b"\x1b[?997;1n") {
            app.edit(key, (100, 30));
        }
        assert_eq!(crate::system::mode(&app), "dark");
    }

    #[test]
    fn large_paste_is_compact_in_the_composer_without_changing_the_draft() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        let text = "first\nsecond\nthird";
        app.edit(Key::Paste(text.into()), (100, 30));
        let rendered = view::frame(&app, (100, 30))
            .lines
            .into_iter()
            .map(|line| line.text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("[Pasted ~3 lines]"));
        assert_eq!(app.draft.text(), text);
        app.edit(Key::Backspace, (100, 30));
        assert!(app.draft.text().is_empty());
        app.apply_settings(crate::settings::Settings::with(
            json!({"prompt":{"paste":"full"}}),
        ));
        app.edit(Key::Paste(text.into()), (100, 30));
        let rendered = view::frame(&app, (100, 30))
            .lines
            .into_iter()
            .map(|line| line.text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("first"));
        assert!(!rendered.contains("[Pasted ~3 lines]"));
        assert_eq!(app.draft.text(), text);
    }

    #[test]
    fn oversized_paste_stays_editable_and_is_not_submitted() {
        let mut app = image_app("Review ");
        let original_files = app.draft.attachments();
        let text = "x".repeat(20 * 1024 * 1024 + 1);
        app.paste_content(crate::clipboard::Content::Text(text.clone()));
        let original = app.draft.text();
        assert!(original.ends_with(&text));
        assert!(matches!(app.send(Delivery::Steer), Action::None));
        assert!(app.draft.text() == original);
        assert_eq!(app.draft.attachments(), original_files);
        assert!(app.receipt.is_none());
        assert!(image_frame(&app).contains("Message is too large or invalid to send"));
    }

    #[test]
    fn large_paste_uses_staged_text_without_changing_the_prompt() {
        let mut app = image_app("Review ");
        let text = "x".repeat(70_000);
        app.paste_content(crate::clipboard::Content::Text(text));
        let prompt = Prompt::from_draft(&app.draft, Delivery::Steer, &[], &[]).unwrap();
        assert!(prompt.stage_text);
        assert!(prompt.fits_admission("ses_test"));
        assert_eq!(prompt.text, app.draft.text());
    }

    #[test]
    fn context_breakdown_displays_session_diagnostics() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.diagnostics = Some(
            json!({"model":{"providerID":"p","id":"m"},"context":{"total":120,"limit":1000,"percent":12},"contextBreakdown":{"system":20,"tools":30,"user":70,"assistant":0,"reasoning":0,"toolCalls":0,"other":0}}),
        );
        app.run(Command::Context);
        let frame = view::frame(&app, (100, 40));
        let text = frame
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Context breakdown"));
        assert!(text.contains("System"));
        assert!(text.contains("120"));
        assert!(text.contains("1,000"));
        app.edit(Key::Escape, (100, 40));
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn antigravity_rail_keeps_its_live_reading_until_authoritative_settlement() {
        let new_app = || {
            App::new(
                Location {
                    directory: "/synthetic".into(),
                    workspace_id: None,
                },
                Selection::Exact("ses_test".into()),
            )
        };
        let mut app = new_app();
        let model = json!({"providerID":"antigravity","id":"gemini-4-neon"});
        app.transcript.info = json!({"model":model});
        let diagnostics = |used| json!({"model":model,"context":{"total":used,"limit":100_000}});
        let live = |used| json!({"type":"session.diagnostics.updated","data":{"sessionID":"ses_test","diagnostics":diagnostics(used)}});
        let terminal = |used: Option<u64>| json!({"type":"session.step.ended","metadata":{"ycoding.contextUsed":used},"data":{"sessionID":"ses_test"}});
        let assert_reading = |app: &App, expected: Option<&str>| {
            let text = crate::rail::render(app, 50, 50.0, 50)
                .lines
                .into_iter()
                .map(|line| line.text)
                .collect::<Vec<_>>()
                .join("\n");
            assert_eq!(text.contains("Last reported"), expected.is_some(), "{text}");
            if let Some(expected) = expected {
                assert!(text.contains(expected), "{text}");
            }
        };

        app.accounting_event(&live(42_000));
        app.accounting_event(&json!({"type":"session.tool.called","data":{"sessionID":"ses_test","callID":"call_mcp"}}));
        app.accept_accounting(app.diagnostics_revision, Some(Value::Null), None, None);
        assert_reading(&app, Some("42,000"));
        assert!(app.accounting_event(&terminal(Some(42_000))));
        app.accept_accounting(
            app.diagnostics_revision,
            Some(diagnostics(42_000)),
            None,
            None,
        );
        assert_reading(&app, Some("42,000"));

        let previous_revision = app.diagnostics_revision;
        app.accounting_event(&live(57_000));
        app.accept_accounting(previous_revision, Some(diagnostics(42_000)), None, None);
        assert_reading(&app, Some("57,000"));
        assert!(app.accounting_event(&terminal(Some(57_000))));

        let mut reconnected = new_app();
        reconnected.transcript.info = json!({"model":model});
        reconnected.accept_accounting(
            reconnected.diagnostics_revision,
            Some(diagnostics(57_000)),
            None,
            None,
        );
        assert_reading(&reconnected, Some("57,000"));
        assert!(reconnected.accounting_event(&terminal(None)));
        assert_reading(&reconnected, None);
        assert!(app.accounting_event(
            &json!({"type":"session.compaction.ended","data":{"sessionID":"ses_test"}})
        ));
        assert_reading(&app, None);
    }

    #[test]
    fn context_breakdown_renders_only_reported_cache_and_cost() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.transcript.info = json!({"cost":0,"tokens":{"input":100,"output":20,"reasoning":0,"cache":{"read":0,"write":0}}});
        app.diagnostics = Some(
            json!({"model":{"providerID":"antigravity","id":"gemini-4-neon"},"context":{"total":120,"limit":1000,"percent":12},"tokens":{"uncachedInput":100,"output":20,"reasoning":0,"cacheRead":0,"cacheWrite":0},"cache":{"readReported":true,"writeReported":false,"hitRatio":0}}),
        );
        app.usage = Some(
            json!({"scope":"session","logical":1,"tokens":{"input":100,"output":20,"reasoning":0,"cache":{"read":0,"write":0}}}),
        );
        app.run(Command::Context);
        let render = |app: &App| {
            view::frame(app, (100, 40))
                .lines
                .into_iter()
                .map(|line| line.text)
                .collect::<Vec<_>>()
                .join("\n")
        };
        let text = render(&app);
        assert!(
            text.lines()
                .any(|row| row.contains("Step cache read") && row.contains(" 0")),
            "{text}"
        );
        assert!(
            text.lines()
                .any(|row| row.contains("Step cache write") && row.contains("—")),
            "{text}"
        );
        assert!(
            text.lines()
                .any(|row| row.contains("Session estimated cost") && row.contains("—")),
            "{text}"
        );
        app.usage.as_mut().unwrap()["cost"] = json!(0);
        assert!(
            render(&app)
                .lines()
                .any(|row| row.contains("Session estimated cost") && row.contains("$0.00"))
        );
        app.usage.as_mut().unwrap()["cost"] = json!(0.004);
        assert!(
            render(&app)
                .lines()
                .any(|row| row.contains("Session estimated cost") && row.contains("<$0.01"))
        );
        app.diagnostics.as_mut().unwrap()["model"]["providerID"] = json!("anthropic");
        app.diagnostics.as_mut().unwrap()["cache"]["mechanism"] = json!("provider-reported");
        assert!(
            render(&app)
                .lines()
                .any(|row| row.contains("Total tokens") && row.contains("~120"))
        );
    }

    #[test]
    fn session_memory_pointer_respects_the_painted_dialog() {
        for size in [(100, 14), (56, 10)] {
            let mut app = App::new(
                Location {
                    directory: "/repo".into(),
                    workspace_id: None,
                },
                Selection::Exact("ses_memory".into()),
            );
            app.draft.insert("keep this draft");
            let panel = |app: &App| match &app.modal {
                Modal::SessionMemory(memory) => memory.panel(size),
                _ => panic!("expected Session memory"),
            };
            let rows = |app: &App| {
                panel(app)
                    .lines
                    .into_iter()
                    .map(|line| line.text)
                    .collect::<Vec<_>>()
            };
            app.run(Command::SessionMemory);
            let before = rows(&app);
            let bounds = panel(&app);
            let body = bounds.y + 3;
            app.edit(
                Key::Wheel {
                    up: false,
                    row: body,
                    col: bounds.x - 1,
                },
                size,
            );
            assert_eq!(rows(&app), before);
            app.edit(
                Key::Wheel {
                    up: false,
                    row: body,
                    col: bounds.x + 4,
                },
                size,
            );
            assert_ne!(rows(&app), before);
            app.edit(
                Key::Click {
                    row: body,
                    col: bounds.x + 4,
                },
                size,
            );
            assert!(matches!(app.modal, Modal::SessionMemory(_)));
            app.edit(
                Key::Click {
                    row: bounds.y + 1,
                    col: bounds.x + bounds.width - 7,
                },
                size,
            );
            assert!(matches!(app.modal, Modal::None));
            app.run(Command::SessionMemory);
            app.edit(
                Key::Click {
                    row: body,
                    col: bounds.x - 1,
                },
                size,
            );
            assert!(matches!(app.modal, Modal::None));
            assert_eq!(app.draft.text(), "keep this draft");
        }
    }

    #[test]
    fn session_memory_is_palette_scoped_and_refresh_preserves_the_draft() {
        let location = Location {
            directory: "/repo".into(),
            workspace_id: None,
        };
        let size = (110, 40);
        let home = App::new(location.clone(), Selection::Home);
        assert!(
            !crate::palette::options(&home)
                .1
                .contains(&Command::SessionMemory)
        );
        let mut app = App::new(location, Selection::Exact("ses_memory".into()));
        app.draft.insert("keep this draft");
        app.transcript
            .messages
            .push(json!({"type":"user","text":"first"}));
        assert_eq!(crate::palette::slash(&app, "memory"), None);
        app.edit(Key::Ctrl('p'), size);
        for c in "session memory".chars() {
            app.edit(Key::Char(c), size);
        }
        app.edit(Key::Enter, size);
        assert!(matches!(app.modal, Modal::SessionMemory(_)));
        let visible = |app: &App, requested| {
            view::frame(app, size)
                .lines
                .iter()
                .any(|line| line.text.contains(requested))
        };
        assert!(visible(&app, "Global process metrics (direct)"));
        assert!(visible(&app, "Estimated resident payload (approximate)"));
        assert!(visible(&app, "Messages 1"));
        assert!(view::frame(&app, size).cursor.is_none());
        app.transcript
            .messages
            .push(json!({"type":"synthetic","text":"second"}));
        assert!(visible(&app, "Messages 1"));
        app.edit(Key::Char('r'), size);
        assert!(visible(&app, "Messages 2"));
        let narrow = view::frame(&app, (80, 24));
        assert!(
            narrow
                .lines
                .iter()
                .any(|line| line.text.contains("Messages 2"))
        );
        assert!(narrow.cursor.is_none());
        app.edit(Key::Char('q'), size);
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(app.draft.text(), "keep this draft");
        assert!(view::frame(&app, size).cursor.is_some());
        app.run(Command::SessionMemory);
        app.edit(Key::Escape, size);
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn external_form_opens_only_a_current_http_link() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        let request=decision::Pending::parse(decision::Kind::Form,"ses_test",&json!({"id":"frm_test","sessionID":"ses_test","fields":[{"key":"auth","type":"external","url":"https://example.test/authorize"}]})).unwrap();
        app.decisions = vec![request.clone()];
        app.modal = Modal::Decision;
        app.decision_draft = Some(DecisionDraft {
            structured: request.structured(),
            feedback: None,
            request,
            answer: Editor::default(),
            selected: None,
            scroll: 0,
        });
        assert!(
            matches!(app.edit(Key::Ctrl('o'),(100,30)),Action::OpenUrl(url) if url=="https://example.test/authorize")
        );
        app.decisions.clear();
        assert!(matches!(app.edit(Key::Ctrl('o'), (100, 30)), Action::None));
        let request=decision::Pending::parse(decision::Kind::Form,"ses_test",&json!({"id":"form_other","sessionID":"ses_test","fields":[{"key":"auth","type":"external","url":"file:///tmp/unsafe"}]})).unwrap();
        app.decisions = vec![request.clone()];
        app.decision_draft = Some(DecisionDraft {
            structured: request.structured(),
            feedback: None,
            request,
            answer: Editor::default(),
            selected: None,
            scroll: 0,
        });
        assert!(matches!(app.edit(Key::Ctrl('o'), (100, 30)), Action::None));
    }

    #[test]
    fn attachment_export_lists_only_owned_session_attachments() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.transcript.messages = vec![
            json!({"type":"user","files":[{"name":"chart.png","content":{"digest":"abc123"}}]}),
            json!({"type":"assistant","files":[{"name":"other","content":{"digest":"ignored"}}]}),
        ];
        app.run(Command::ExportAttachment);
        let text = view::frame(&app, (100, 30))
            .lines
            .into_iter()
            .map(|line| line.text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("chart.png"));
        assert!(!text.contains("ignored"));
        assert!(
            matches!(app.edit(Key::Enter,(100,30)),Action::Attachment(digest,_) if digest=="abc123")
        );
    }

    #[test]
    fn admission_and_wake_preserve_id_delivery_and_canonical_command_text() {
        let mut receipt = Submission {
            id: "msg_exact".into(),
            prompt: Prompt {
                text: "/summarize now".into(),
                editor: Editor::default(),
                delivery: Delivery::Queue,
                command: Some(("summarize".into(), "now".into())),
                skill: None,
                files: Arc::new([]),
                mentions: Vec::new(),
                uploaded: Vec::new(),
                agents: Vec::new(),
                skills: Vec::new(),
                stage_files: false,
                stage_text: false,
                text_upload: None,
                editor_done: false,
            },
            state: SendState::Admitting,
            epoch: "epoch_a".into(),
            admitted: None,
        };
        let call = receipt.admission("ses_a");
        assert_eq!(call.operation, "session.command");
        assert_eq!(
            call.request["payload"],
            json!({"id":"msg_exact","command":"summarize","arguments":"now","delivery":"queue","resume":false})
        );
        assert!(receipt.wake("ses_a", "epoch_a").is_none());
        assert!(receipt.accept("ses_a",json!({"data":{"id":"msg_exact","sessionID":"ses_a","type":"user","delivery":"queue","admittedSeq":1,"timeCreated":1}})));
        assert!(receipt.wake("ses_a", "epoch_a").is_none());
        assert!(receipt.accept_pending("ses_a", &json!({"id":"msg_exact","sessionID":"ses_a","type":"user","delivery":"queue","data":{"text":"canonical","metadata":{"tag":"keep"}}})));
        assert!(receipt.wake("ses_a", "epoch_b").is_none());
        let wake = receipt.wake("ses_a", "epoch_a").unwrap();
        assert_eq!(wake.operation, "session.prompt");
        assert_eq!(
            wake.request["payload"],
            json!({"id":"msg_exact","text":"canonical","metadata":{"tag":"keep"},"delivery":"queue","resume":true})
        );
        receipt.state = SendState::Uncertain;
        assert!(receipt.wake("ses_a", "epoch_a").is_none());
    }

    #[test]
    fn command_receipt_waits_for_canonical_pending_projection_before_wake() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.epoch = "epoch_a".into();
        app.receipt = Some(Submission {
            id: "msg_exact".into(),
            prompt: Prompt {
                text: "/summarize now".into(),
                editor: Editor::default(),
                delivery: Delivery::Queue,
                command: Some(("summarize".into(), "now".into())),
                skill: None,
                files: Arc::new([]),
                mentions: Vec::new(),
                uploaded: Vec::new(),
                agents: Vec::new(),
                skills: Vec::new(),
                stage_files: false,
                stage_text: false,
                text_upload: None,
                editor_done: false,
            },
            state: SendState::Admitting,
            epoch: "epoch_a".into(),
            admitted: None,
        });
        let receipt = json!({"data":{"id":"msg_exact","sessionID":"ses_test","type":"user",
            "delivery":"queue","admittedSeq":1,"timeCreated":1}});
        assert!(app.receipt.as_mut().unwrap().accept("ses_test", receipt));
        assert!(
            app.receipt
                .as_ref()
                .unwrap()
                .wake("ses_test", "epoch_a")
                .is_none()
        );
        app.transcript.pending = vec![
            json!({"id":"msg_exact","sessionID":"ses_test","type":"user",
            "delivery":"queue","admittedSeq":1,"timeCreated":1,
            "data":{"text":"canonical","metadata":{"tag":"keep"}}}),
        ];
        app.reconcile_receipt(true);
        assert_eq!(
            app.receipt
                .as_ref()
                .unwrap()
                .wake("ses_test", "epoch_a")
                .unwrap()
                .request["payload"],
            json!({"id":"msg_exact","text":"canonical","metadata":{"tag":"keep"},"delivery":"queue","resume":true})
        );
    }

    #[test]
    fn command_receipt_reconciles_a_consumed_projection_without_recreating_text() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.receipt = Some(Submission {
            id: "msg_exact".into(),
            prompt: Prompt {
                text: "/summarize now".into(),
                editor: Editor::default(),
                delivery: Delivery::Queue,
                command: Some(("summarize".into(), "now".into())),
                skill: None,
                files: Arc::new([]),
                mentions: Vec::new(),
                uploaded: Vec::new(),
                agents: Vec::new(),
                skills: Vec::new(),
                stage_files: false,
                stage_text: false,
                text_upload: None,
                editor_done: false,
            },
            state: SendState::Admitting,
            epoch: String::new(),
            admitted: None,
        });
        assert!(app.receipt.as_mut().unwrap().accept(
            "ses_test",
            json!({"data":{
            "id":"msg_exact","sessionID":"ses_test","type":"user","delivery":"queue",
            "admittedSeq":1,"timeCreated":1}})
        ));
        app.transcript.messages = vec![json!({"id":"msg_exact","type":"user",
            "text":"canonical summary","time":{"consumed":2}})];
        app.reconcile_receipt(true);
        assert!(app.receipt.is_none());
    }

    #[test]
    fn autonomy_receipt_updates_dialog_and_footer_without_another_input() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.online = true;
        app.fresh = true;
        app.autonomy = json!({
            "revision": 1, "permissions": "manual", "guardrails": "manual", "answers": "manual",
            "effective": {"permissions": "manual", "guardrails": "manual", "answers": "manual", "execution": "sandboxed"}
        });
        app.open_approval();
        let Action::Control(_, call, _) = app.edit(Key::Right, (110, 34)) else {
            panic!("expected an autonomy change");
        };
        assert_eq!(
            call.request["payload"],
            json!({"permissions": "approve_for_me"})
        );
        app.establish_autonomy(json!({
            "revision": 2, "permissions": "approve_for_me", "guardrails": "manual", "answers": "manual",
            "effective": {"permissions": "approve_for_me", "guardrails": "manual", "answers": "manual", "execution": "sandboxed"}
        }));
        for size in [(110, 34), (80, 24)] {
            let frame = crate::testing::encode(&view::frame(&app, size), (0, 0, size.0, size.1));
            assert!(frame.contains("Approve for me"), "{frame}");
            assert!(frame.contains("Mixed"), "{frame}");
        }
    }

    #[test]
    fn scoped_bindings_edit_the_prompt_and_cycle_approval_modes() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.keymap = crate::keymap::Keymap::new(&json!({
            "input_move_up": "alt+u",
            "history_previous": "none",
            "input_backspace": "alt+b",
            "input_delete": "alt+d",
            "dialog.autonomous.mode_next": "n",
            "dialog.autonomous.all_auto": "a",
        }));
        let size = (80, 24);
        app.draft.insert("one\ntwo");
        app.edit(Key::Up, size);
        assert_eq!(app.draft.cursor(), 7);
        app.edit(crate::terminal::decode_input(b"\x1bu").pop().unwrap(), size);
        assert_eq!(app.draft.cursor(), 3);
        app.edit(Key::Backspace, size);
        assert_eq!(app.draft.text(), "one\ntwo");
        app.edit(crate::terminal::decode_input(b"\x1bb").pop().unwrap(), size);
        app.edit(crate::terminal::decode_input(b"\x1bd").pop().unwrap(), size);
        assert_eq!(app.draft.text(), "ontwo");

        app.open_approval();
        app.edit(Key::Right, size);
        assert!(matches!(app.modal, Modal::Approval(0)));
        assert_eq!(app.home_autonomy["permissions"], "manual");
        app.edit(Key::Char('n'), size);
        assert!(matches!(app.modal, Modal::Approval(0)));
        assert_eq!(app.home_autonomy["permissions"], "approve_for_me");
        assert_eq!(app.home_autonomy["guardrails"], "manual");
        app.edit(Key::Char('n'), size);
        assert_eq!(app.home_autonomy["permissions"], "auto");
        app.edit(Key::Char('n'), size);
        assert_eq!(app.home_autonomy["permissions"], "manual");
        app.edit(Key::Char('a'), size);
        assert_eq!(
            app.home_autonomy,
            json!({"permissions":"auto","guardrails":"auto","answers":"auto"})
        );
    }

    #[test]
    fn approve_for_me_cycles_directly_sets_via_slash_and_persists_from_landing() {
        let size = (110, 34);
        let mut home = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        home.online = true;
        home.fresh = true;
        assert_eq!(
            crate::palette::slash(&home, "approve-for-me"),
            Some(Command::ApprovalApproveForMe)
        );
        home.open_approval();
        home.edit(Key::Right, size);
        assert!(matches!(home.modal, Modal::Approval(0)));
        assert_eq!(home.home_autonomy["permissions"], "approve_for_me");
        home.edit(Key::Right, size);
        assert_eq!(home.home_autonomy["permissions"], "auto");
        home.edit(Key::Left, size);
        assert_eq!(home.home_autonomy["permissions"], "approve_for_me");
        home.edit(Key::Escape, size);

        assert!(matches!(
            home.run(Command::ApprovalApproveForMe),
            Action::None
        ));
        assert_eq!(
            home.home_autonomy,
            json!({"permissions":"approve_for_me","guardrails":"approve_for_me","answers":"approve_for_me"})
        );
        let landing_frame = crate::view::frame(&home, size);
        assert!(
            landing_frame
                .lines
                .iter()
                .any(|line| line.text.contains("Approve for me"))
        );
        let queued = home_autonomy_changes(&home.home_autonomy);
        assert_eq!(queued.len(), 1);
        assert_eq!(
            queued[0],
            json!({"permissions":"approve_for_me","guardrails":"approve_for_me","answers":"approve_for_me"})
        );

        let mut session = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_approve".into()),
        );
        session.online = true;
        session.fresh = true;
        session.autonomy = json!({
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
                "execution": "sandboxed"
            }
        });
        let Action::Control(_, call, _) = session.run(Command::ApprovalApproveForMe) else {
            panic!("expected session.autonomy.set for /approve-for-me");
        };
        assert_eq!(call.operation, "session.autonomy.set");
        assert_eq!(
            call.request["payload"],
            json!({"permissions":"approve_for_me","guardrails":"approve_for_me","answers":"approve_for_me"})
        );

        session.autonomy["permissions"] = json!("approve_for_me");
        session.autonomy["guardrails"] = json!("approve_for_me");
        session.autonomy["answers"] = json!("approve_for_me");
        session.autonomy["effective"]["permissions"] = json!("approve_for_me");
        session.autonomy["effective"]["guardrails"] = json!("approve_for_me");
        session.autonomy["effective"]["answers"] = json!("approve_for_me");
        assert_eq!(
            crate::chrome::approval_chip(&session.autonomy),
            ("Approve for me", Some(crate::chrome::Tone::ApproveForMe))
        );
        assert_eq!(
            crate::chrome::autonomy_accent(&session.autonomy),
            Some(crate::chrome::INFO)
        );
        let session_frame = crate::view::frame(&session, size);
        assert!(
            session_frame
                .lines
                .iter()
                .any(|line| line.text.contains("Approve for me"))
        );

        session.open_approval();
        let Action::Control(
            Identity::AutonomyDefault("permissions", "approve_for_me"),
            default_call,
            _,
        ) = session.edit(Key::Char('s'), size)
        else {
            panic!("expected approve_for_me machine default write");
        };
        assert_eq!(default_call.operation, "autonomyDefaults.set");
        assert_eq!(
            default_call.request,
            json!({"payload": {"permissions": "approve_for_me"}})
        );

        session.autonomy["effective"]["answers"] = json!("manual");
        assert_eq!(
            crate::chrome::approval_chip(&session.autonomy),
            ("Mixed", Some(crate::chrome::Tone::ApproveForMe))
        );
        session.autonomy["effective"]["guardrails"] = json!("auto");
        assert_eq!(
            crate::chrome::approval_chip(&session.autonomy),
            ("Mixed", Some(crate::chrome::Tone::Auto))
        );
        assert_eq!(
            crate::chrome::autonomy_accent(&session.autonomy),
            Some(crate::chrome::ERROR)
        );
    }

    #[test]
    fn shell_output_bindings_scope_kill_and_preserve_the_verify_gate() {
        let location = Location {
            directory: "/repo".into(),
            workspace_id: None,
        };
        let mut app = App::new(location.clone(), Selection::Exact("ses_shell".into()));
        let size = (80, 24);
        app.modal = Modal::ShellOutput {
            shell: shell::Shell {
                id: "pty_test".into(),
                owner: "ses_shell".into(),
                label: "Main chat".into(),
                location,
                info: json!({"status":"running"}),
            },
            text: String::new(),
            ansi: shell::EscapeState::default(),
            cursor: 0,
            back: 0,
        };
        assert!(matches!(app.edit(Key::Ctrl('d'), size), Action::VerifyKill));

        app.keymap = crate::keymap::Keymap::new(&json!({
            "shell_output_back": "b",
            "shell_output_kill": "x",
        }));
        assert!(matches!(app.edit(Key::Ctrl('d'), size), Action::None));
        app.edit(Key::Escape, size);
        assert!(matches!(app.modal, Modal::ShellOutput { .. }));
        assert!(matches!(app.edit(Key::Char('x'), size), Action::VerifyKill));
        let serial = app.shell_serial;
        app.edit(Key::Char('b'), size);
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(app.shell_serial, serial + 1);
    }

    #[test]
    fn approval_default_writes_are_machine_scoped_and_save_directly() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_defaults".into()),
        );
        app.online = true;
        app.fresh = true;
        app.autonomy = json!({"permissions":"auto","guardrails":"auto","answers":"manual"});
        app.autonomy_defaults =
            json!({"permissions":"manual","guardrails":"manual","answers":"auto"});
        app.apply_settings(crate::settings::Settings::with(json!({"keybinds": {
            "dialog.autonomous.default_save": "a",
            "dialog.autonomous.default_reset": "d",
        }})));
        let size = (110, 40);
        assert!(matches!(app.open_approval(), Action::Autonomy));
        assert!(matches!(app.edit(Key::Char('s'), size), Action::None));

        let assert_call = |action, payload| {
            let Action::Control(Identity::AutonomyDefault(..), call, _) = action else {
                panic!("expected a defaults write");
            };
            assert_eq!(call.operation, "autonomyDefaults.set");
            assert!(matches!(call.scope, Scope::Machine));
            assert_eq!(call.request, json!({"payload": payload}));
        };
        assert_call(
            app.edit(Key::Char('a'), size),
            json!({"permissions":"auto"}),
        );
        assert!(matches!(app.modal, Modal::Approval(0)));
        app.edit(Key::Down, size);
        assert_call(app.edit(Key::Char('a'), size), json!({"guardrails":"auto"}));
        assert_call(
            app.edit(Key::Char('d'), size),
            json!({"guardrails":"manual"}),
        );
        assert_eq!(app.autonomy["guardrails"], "auto");
        assert_eq!(app.autonomy_defaults["guardrails"], "manual");
    }

    #[test]
    fn home_approval_shortcuts_set_all_categories_without_confirmation() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        let size = (80, 24);
        app.open_approval();
        assert_eq!(app.home_autonomy["permissions"], "manual");
        app.edit(Key::Char('2'), size);
        assert!(matches!(app.modal, Modal::Approval(0)));
        assert_eq!(
            app.home_autonomy,
            json!({"permissions":"auto","guardrails":"auto","answers":"auto"})
        );
        app.edit(Key::Char('3'), size);
        assert_eq!(app.home_autonomy["answers"], "auto");
        app.edit(Key::Char('1'), size);
        assert!(matches!(app.modal, Modal::Approval(0)));
        assert_eq!(
            app.home_autonomy,
            json!({"permissions":"manual","guardrails":"manual","answers":"manual"})
        );
    }

    #[test]
    fn bounded_autonomous_dialog_routes_pointer_and_wheel_without_changing_draft() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.online = true;
        app.fresh = true;
        app.draft.insert("kept draft");

        for size in [(120, 36), (80, 20), (60, 12)] {
            app.modal = Modal::Approval(0);
            let (x, y, width, height) = view::legacy_dialog_geometry(&app, size).unwrap();
            let col = x + 1;
            let row = (y..y + height)
                .find(|row| view::legacy_dialog_index(&app, size, *row, col) == Some(1))
                .expect("second approval row is visible");
            assert!(matches!(
                app.edit(Key::Click { row, col }, size),
                Action::None
            ));
            assert!(matches!(app.modal, Modal::Approval(1)));
            app.edit(
                Key::Wheel {
                    up: false,
                    row: 0,
                    col: 0,
                },
                size,
            );
            assert!(matches!(app.modal, Modal::Approval(1)));
            app.edit(
                Key::Wheel {
                    up: false,
                    row,
                    col,
                },
                size,
            );
            assert!(matches!(app.modal, Modal::Approval(2)));
            let (close_row, close_col) = (y..y + height)
                .flat_map(|row| (x..x + width).map(move |col| (row, col)))
                .find(|(row, col)| view::legacy_dialog_close_hit(&app, size, *row, *col))
                .expect("the rendered close control is clickable");
            app.edit(
                Key::Click {
                    row: close_row,
                    col: close_col,
                },
                size,
            );
            assert!(matches!(app.modal, Modal::None));
            app.modal = Modal::Approval(0);
            app.edit(Key::Click { row: 0, col: 0 }, size);
            assert!(matches!(app.modal, Modal::None));
            assert_eq!(app.draft.text(), "kept draft");
        }
    }

    #[test]
    fn palette_and_slash_approval_shortcuts_apply_directly_to_the_composer() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        let size = (189, 69);
        app.edit(Key::Ctrl('p'), size);
        for c in "Set approval mode to Auto".chars() {
            app.edit(Key::Char(c), size);
        }
        app.edit(Key::Enter, size);
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(
            app.home_autonomy,
            json!({"permissions":"auto","guardrails":"auto","answers":"auto"})
        );
        app.draft.insert("/always-ask");
        app.edit(Key::Enter, size);
        assert!(app.draft.text().is_empty());
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(
            app.home_autonomy,
            json!({"permissions":"manual","guardrails":"manual","answers":"manual"})
        );
        app.draft.insert("/auto");
        app.edit(Key::Enter, size);
        assert!(app.draft.text().is_empty());
        assert_eq!(
            app.home_autonomy,
            json!({"permissions":"auto","guardrails":"auto","answers":"auto"})
        );
        app.draft.insert("/auto");
        app.edit(Key::Enter, size);
        assert!(matches!(app.modal, Modal::None), "already Auto is a no-op");
        assert!(
            crate::palette::options(&app)
                .0
                .iter()
                .all(|option| !option.title.to_lowercase().contains("yolo"))
        );
        app.draft.insert("/resume");
        assert!(matches!(app.edit(Key::Enter, size), Action::List));
        assert!(matches!(app.modal, Modal::Sessions(_)));
    }

    #[test]
    fn antigravity_picker_binds_home_and_session_targets() {
        for selection in [Selection::Home, Selection::Exact("ses_a".into())] {
            let mut app = App::new(
                Location {
                    directory: "/repo".into(),
                    workspace_id: None,
                },
                selection,
            );
            app.actions.models = Some(crate::cycle::Preference::default());
            app.catalog.ready = true;
            app.agents = vec![json!({"id":"build"})];
            app.models = vec![
                json!({"providerID":"antigravity","id":"neon","name":"Neon","enabled":false,"variants":[{"id":"low"},{"id":"high"}]}),
            ];
            let mut filter = Editor::default();
            filter.insert("Neon");
            app.modal = Modal::Models {
                selected: 0,
                filter,
                stage: crate::model::Stage::List,
            };
            app.edit(Key::Enter, (100, 30));
            app.edit(Key::Down, (100, 30));
            app.edit(Key::Enter, (100, 30));
            let selected = json!({"providerID":"antigravity","id":"neon","variant":"high"});
            assert_eq!(app.preferred_models[&app.id], selected);
            assert_eq!(crate::target::model(&app), Some(selected.clone()));
            assert!(crate::target::ready(&mut app));
            let mut filter = Editor::default();
            filter.insert("Neon");
            app.modal = Modal::Models {
                selected: 0,
                filter,
                stage: crate::model::Stage::List,
            };
            app.edit(Key::Enter, (100, 30));
            let panel = crate::model::panel(&app, (100, 30)).unwrap();
            let text = panel
                .lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                text.contains("✓")
                    && text.contains("low")
                    && text.contains("high")
                    && text.contains("cycle"),
                "{text}"
            );
            assert!(
                !text.contains("neon-low") && !text.contains("agy"),
                "{text}"
            );
            app.edit(Key::Ctrl('t'), (100, 30));
            let selected = json!({"providerID":"antigravity","id":"neon","variant":"low"});
            assert_eq!(app.preferred_models[&app.id], selected);
            app.online = true;
            app.fresh = true;
            app.transcript.info["agent"] = json!("build");
            app.draft.insert("third message");
            let action = app.edit(Key::Enter, (100, 30));
            assert!(matches!(action, Action::Create(Some(_)) | Action::Send(_)));
            assert!(app.draft.text().is_empty());
            if app.id.is_some() {
                app.transcript.info["model"] = selected.clone();
                app.preferred_models.clear();
            }
            app.models.clear();
            assert_eq!(crate::target::model(&app), Some(selected));
            assert!(!crate::target::ready(&mut app));
            app.draft.insert("blocked message");
            assert!(matches!(app.edit(Key::Enter, (100, 30)), Action::None));
            assert_eq!(app.draft.text(), "blocked message");
            assert!(app.outbox.is_empty());
        }
    }

    #[test]
    fn antigravity_picker_selects_backend_models_and_rejects_stale_choices() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_a".into()),
        );
        let size = (100, 30);
        app.actions.models = Some(crate::cycle::Preference::default());
        let models = vec![
            json!({"providerID":"antigravity","id":"single.v1:free_2","name":"Solo","enabled":true,"variants":[]}),
            json!({"providerID":"antigravity","id":"family","name":"Family","enabled":false,"variants":[{"id":"low"},{"id":"high"}]}),
        ];
        app.models = models.clone();
        let open = |app: &mut App, query: &str| {
            let mut filter = Editor::default();
            filter.insert(query);
            app.modal = Modal::Models {
                selected: 0,
                filter,
                stage: crate::model::Stage::List,
            };
        };
        open(&mut app, "Solo");
        assert!(matches!(app.edit(Key::Enter, size), Action::None));
        assert_eq!(
            app.preferred_models[&app.id],
            json!({"providerID":"antigravity","id":"single.v1:free_2"})
        );
        open(&mut app, "Family");
        assert!(matches!(app.edit(Key::Enter, size), Action::None));
        assert!(matches!(
            app.modal,
            Modal::Models {
                stage: crate::model::Stage::Variant(_, _),
                ..
            }
        ));
        assert!(matches!(app.edit(Key::Down, size), Action::None));
        assert!(matches!(app.edit(Key::Enter, size), Action::None));
        assert_eq!(
            app.preferred_models[&app.id],
            json!({"providerID":"antigravity","id":"family","variant":"high"})
        );
        open(&mut app, "Family");
        app.edit(Key::Enter, size);
        app.models[1]["variants"] = json!([{"id":"low"}]);
        app.edit(Key::Enter, size);
        assert_eq!(
            app.preferred_models[&app.id],
            json!({"providerID":"antigravity","id":"family","variant":"high"})
        );
        assert!(matches!(app.modal, Modal::Models { .. }));
        app.models = models;
        let grouped = app
            .models
            .iter_mut()
            .find(|model| model["name"] == "Family")
            .unwrap();
        grouped["variants"][0]["variant"] = json!("independent-setting");
        open(&mut app, "Family");
        app.edit(Key::Enter, size);
        app.edit(Key::Enter, size);
        assert_eq!(
            app.preferred_models[&app.id],
            json!({"providerID":"antigravity","id":"family","variant":"low"})
        );
    }

    #[test]
    fn session_model_selection_stages_profile_and_variant_without_prompting() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_a".into()),
        );
        let size = (80, 24);
        app.models = vec![
            json!({"id":"test","providerID":"fixture","name":"Test Model","enabled":false,"profiles":[{"name":"work","variants":["fast"]}],"variants":[{"id":"other"}]}),
        ];
        app.draft.insert("untouched");
        app.edit(Key::Ctrl('x'), size);
        assert!(matches!(app.edit(Key::Char('m'), size), Action::Models));
        for key in [Key::Enter, Key::Enter, Key::Down, Key::Enter] {
            assert!(matches!(app.edit(key, size), Action::None));
        }
        assert_eq!(
            app.preferred_models[&Some("ses_a".into())],
            json!({"id":"test","providerID":"fixture","profile":"work","variant":"fast"})
        );
        assert_eq!(app.draft.text(), "untouched");
        assert!(app.receipt.is_none());
    }

    #[test]
    fn landing_follows_the_atelier_layout_after_resize() {
        let app = App::new(
            Location {
                directory: "/landing".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        for (width, height) in [(189, 69), (220, 69), (80, 24), (60, 16)] {
            let frame = view::frame(&app, (width, height));
            let rows = &frame.lines;
            assert_eq!(rows.len(), height, "{width}x{height}");
            assert!(
                rows[crate::atelier::bar_rows(height) - 2]
                    .text
                    .starts_with(" YCoding   "),
                "{width}x{height}"
            );
            let index = |needle: &str| rows.iter().position(|line| line.text.contains(needle));
            let hero = index("Good evening.").expect("hero");
            let sheet = index("Message YCoding…").expect("composer card");
            assert!(hero < sheet, "{width}x{height}: hero above the composer");
            assert!(
                index("What should we build?").is_none() && index("██        ██").is_none(),
                "the legacy landing is gone"
            );
            assert!(
                rows.iter()
                    .all(|line| crate::terminal::cell_width(&line.text) <= width)
            );
        }
    }

    #[test]
    fn agent_selection_cells_match_the_bun_oracle() {
        use crate::testing::{compare, encode, fixture};
        let agent = |id: &str, name: &str, extra: Value| {
            let mut value = json!({"id": id, "name": name, "mode": "primary", "hidden": false});
            for (key, field) in extra.as_object().into_iter().flatten() {
                value[key] = field.clone();
            }
            value
        };
        let leader_a = [Key::Ctrl('x'), Key::Char('a')];
        type Case<'a> = (&'a str, (usize, usize), Vec<Key>, (usize, usize));
        let cases: Vec<Case> = vec![
            (
                "agents-dialog-110x50",
                (110, 50),
                leader_a.to_vec(),
                (7, usize::MAX),
            ),
            (
                "agents-dialog-80x24",
                (80, 24),
                leader_a.to_vec(),
                (7, usize::MAX),
            ),
            (
                "agents-dialog-down-110x50",
                (110, 50),
                [&leader_a[..], &[Key::Down]].concat(),
                (7, usize::MAX),
            ),
            (
                "agents-selected-110x50",
                (110, 50),
                [&leader_a[..], &[Key::Down, Key::Enter]].concat(),
                (0, usize::MAX),
            ),
            (
                "agents-filter-110x50",
                (110, 50),
                [
                    &leader_a[..],
                    &[Key::Char('r'), Key::Char('e'), Key::Char('v')],
                ]
                .concat(),
                (7, usize::MAX),
            ),
            (
                "agents-tab-110x50",
                (110, 50),
                vec![Key::Tab],
                (0, usize::MAX),
            ),
            (
                "agents-tab2-110x50",
                (110, 50),
                vec![Key::Tab, Key::Tab],
                (0, usize::MAX),
            ),
            (
                "agents-palette-110x50",
                (110, 50),
                [
                    &[Key::Ctrl('p')][..],
                    &"agent".chars().map(Key::Char).collect::<Vec<_>>(),
                ]
                .concat(),
                (0, usize::MAX),
            ),
        ];
        let mut failures = Vec::new();
        for (name, size, keys, (skip, take)) in cases {
            let mut app = App::new(
                Location {
                    directory: "/tmp/ycoding/palette-keyboard".into(),
                    workspace_id: None,
                },
                Selection::Exact("ses_palette_keyboard".into()),
            );
            app.online = true;
            app.fresh = true;
            app.transcript.info = json!({
                "id": "ses_palette_keyboard",
                "title": "Palette keyboard",
                "agent": "build",
                "model": {"providerID": "test", "id": "test-model"},
                "cost": 0,
            });
            app.models =
                vec![json!({"providerID": "test", "id": "test-model", "name": "Test Model"})];
            app.agents = vec![
                agent("build", "Build", json!({})),
                agent(
                    "plan",
                    "Plan",
                    json!({"description": "Read-only planning agent"}),
                ),
                agent(
                    "review",
                    "Review",
                    json!({"description": "Reviews the current diff"}),
                ),
                agent("helper", "Helper", json!({"mode": "subagent"})),
                agent("secret", "Secret", json!({"hidden": true})),
            ];
            app.branch = Some("main".into());
            app.autonomy = json!({
                "mode": "normal",
                "permissions": "manual",
                "guardrails": "manual",
                "answers": "manual",
                "effective": {"permissions": "manual", "guardrails": "manual", "answers": "manual", "inherited": {}, "deferred": false},
            });
            for key in keys {
                app.edit(key, size);
            }
            app.leader = None;
            let mut frame = view::session_frame(&app, size, "local", None, 0);
            match &app.modal {
                Modal::Agents(select) => {
                    crate::dialog::overlay(&mut frame, view::agents_panel(&app, select, size))
                }
                Modal::Commands(select) => {
                    crate::dialog::overlay(&mut frame, view::commands_panel(&app, select, size))
                }
                _ => {}
            }
            let actual = encode(&frame, (0, 0, size.0, size.1));
            let tail = |text: &str| {
                text.lines()
                    .take(take)
                    .skip(skip)
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let expected = fixture(&format!("{name}.panel"));
            if matches!(app.modal, Modal::Agents(_)) {
                failures.extend(compare(name, &expected, &actual));
            } else {
                failures.extend(compare(name, &tail(&expected), &tail(&actual)));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn configured_autocomplete_owns_its_keys_only_while_the_popup_is_open() {
        let mut app = App::new(
            Location {
                directory: "/landing".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.apply_settings(crate::settings::Settings::with(json!({"keybinds": {
            "prompt.autocomplete.prev": "ctrl+y",
            "prompt.autocomplete.next": "ctrl+n",
            "prompt.autocomplete.hide": "ctrl+g",
            "prompt.autocomplete.select": "ctrl+s",
            "prompt.autocomplete.complete": "<leader>f",
            "input_submit": "ctrl+o",
            "prompt_submit": "<leader>s",
        }})));
        let size = (110, 50);
        let open = |app: &mut App, text: &str| {
            for c in text.chars() {
                app.edit(Key::Char(c), size);
            }
        };
        open(&mut app, "/mo");
        app.edit(Key::Down, size);
        assert_eq!(app.slash, Some(0));
        app.edit(Key::Ctrl('n'), size);
        assert_eq!(app.slash, Some(1));
        app.edit(Key::Ctrl('y'), size);
        assert_eq!(app.slash, Some(0));
        app.edit(Key::Enter, size);
        assert_eq!(app.slash, Some(0));
        app.edit(Key::Ctrl('g'), size);
        assert_eq!(app.slash, None);

        open(&mut app, "/mo");
        assert!(matches!(app.edit(Key::Ctrl('s'), size), Action::Models));
        assert_eq!(app.slash, None);
        app.modal = Modal::None;
        open(&mut app, "/suggest");
        app.edit(Key::Ctrl('x'), size);
        app.edit(Key::Char('f'), size);
        assert_eq!(app.draft.text(), "/suggest ");
        assert_eq!(app.slash, None);

        app.draft.replace("/models");
        app.edit(Key::Enter, size);
        assert_eq!(app.draft.text(), "/models");
        app.edit(Key::Ctrl('x'), size);
        assert!(matches!(app.edit(Key::Char('s'), size), Action::Models));
        app.modal = Modal::None;
        app.draft.replace("/models");
        assert!(matches!(app.edit(Key::Ctrl('o'), size), Action::Models));

        app.modal = Modal::None;
        app.edit(Key::Ctrl('p'), size);
        app.edit(Key::Ctrl('s'), size);
        assert!(matches!(app.modal, Modal::Commands(_)));
    }

    #[test]
    fn slash_menu_opens_filters_hides_and_runs_like_the_oracle() {
        let mut app = App::new(
            Location {
                directory: "/landing".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        let size = (110, 50);
        for c in "/mo".chars() {
            app.edit(Key::Char(c), size);
        }
        assert_eq!(app.slash, Some(0));
        app.edit(Key::Char(' '), size);
        assert_eq!(app.slash, None);
        assert_eq!(app.draft.text(), "/mo ");
        app.edit(Key::Backspace, size);
        assert_eq!(app.slash, Some(0));
        app.edit(Key::Down, size);
        assert_eq!(app.slash, Some(1));
        app.edit(Key::Escape, size);
        assert_eq!(app.slash, None);
        assert_eq!(app.draft.text(), "");
        for c in "/mo".chars() {
            app.edit(Key::Char(c), size);
        }
        app.edit(Key::Up, size);
        app.edit(Key::Ctrl('n'), size);
        assert!(matches!(app.edit(Key::Enter, size), Action::Models));
        assert_eq!(app.slash, None);
        assert_eq!(app.draft.text(), "");
    }

    #[test]
    fn running_palette_interrupts_directly_and_preserves_the_draft() {
        let mut app = App::new(
            Location {
                directory: "/test".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_active".into()),
        );
        let size = (80, 24);
        let (_, available) = crate::palette::options(&app);
        assert!(!available.contains(&Command::Interrupt));
        assert!(!available.contains(&Command::Steer));
        app.autonomy = json!({"goal":{"status":"active"}});
        let (_, available) = crate::palette::options(&app);
        assert!(available.contains(&Command::Interrupt));
        assert!(!available.contains(&Command::Steer));
        app.autonomy =
            json!({"effective":{"permissions":"auto","guardrails":"auto","answers":"auto"}});
        assert!(!app.interruptible());
        app.autonomy = Value::Null;
        app.online = true;
        app.fresh = true;
        app.transcript.running = true;
        app.draft.insert("keep this draft");
        let (_, available) = crate::palette::options(&app);
        assert!(available.contains(&Command::Steer));
        app.edit(Key::Ctrl('p'), size);
        for c in "Interrupt session".chars() {
            app.edit(Key::Char(c), size);
        }
        assert!(matches!(
            app.edit(Key::Enter, size),
            Action::Control(Identity::Interrupt(id), call, _)
                if id == "ses_active" && call.operation == "session.interrupt"
        ));
        assert_eq!(app.draft.text(), "keep this draft");
    }

    #[test]
    fn composer_accepts_bun_word_backspace_alternatives() {
        let mut app = App::new(
            Location {
                directory: "/landing".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.draft.insert("first second third");
        for key in crate::terminal::decode_input(b"\x1b[127;5u") {
            app.edit(key, (110, 50));
        }
        assert_eq!(app.draft.text(), "first second ");
        for key in crate::terminal::decode_input(b"\x1b\x7f") {
            app.edit(key, (110, 50));
        }
        assert_eq!(app.draft.text(), "first ");
    }

    #[test]
    fn diff_help_returns_to_the_same_viewer_for_default_and_custom_keys() {
        for (configured, open) in [(false, '?'), (true, 'h')] {
            let mut app = App::new(
                Location {
                    directory: "/landing".into(),
                    workspace_id: None,
                },
                Selection::Home,
            );
            if configured {
                app.apply_settings(crate::settings::Settings::with(json!({
                    "keybinds":{"diff_help":"h","diff_next_hunk":"j"}
                })));
            }
            let size = (110, 50);
            app.draft.insert("/diff");
            assert!(matches!(app.edit(Key::Enter, size), Action::History(_)));
            let patch = format!(
                "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,90 +1,90 @@\n{}",
                " old line\n".repeat(90)
            );
            app.history.diff.as_mut().unwrap().loaded(Ok(json!({"data":[{
                "file":"src/lib.rs","patch":patch,"additions":0,"deletions":0,"status":"modified"
            }]})));
            app.edit(Key::PageDown, size);
            let scroll = app.history.diff.as_ref().unwrap().scroll;
            assert!(scroll > 0);
            let render =
                |app: &App| crate::testing::encode(&view::frame(app, size), (0, 0, size.0, size.1));
            let before = render(&app);
            if configured {
                app.edit(Key::Char('?'), size);
                assert_eq!(render(&app), before);
            }
            app.edit(Key::Char(open), size);
            let help = view::frame(&app, size);
            let lines = help
                .lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>();
            assert!(lines.iter().any(|row| row.contains("Diff shortcuts")));
            assert!(lines.iter().any(|row| row.contains("Key")
                && row.contains("Action")
                && row.contains("Description")));
            assert!(lines.iter().any(|row| row.contains("Mark reviewed")));
            assert!(
                lines
                    .iter()
                    .any(|row| row.contains("E    Expand all folders"))
            );
            assert!(lines.iter().any(|row| row.contains(if configured {
                "j    Next hunk"
            } else {
                "]    Next hunk"
            })));
            app.edit(Key::Char('q'), size);
            app.edit(Key::PageDown, size);
            app.edit(Key::Escape, size);
            assert_eq!(app.history.diff.as_ref().unwrap().scroll, scroll);
            assert_eq!(render(&app), before);
        }
    }

    #[test]
    fn diff_route_uses_named_keys_and_keeps_the_source_prompt_separate() {
        let mut app = App::new(
            Location {
                directory: "/landing".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.apply_settings(crate::settings::Settings::with(json!({
            "keybinds": {
                "diff_close": "x",
                "diff_toggle_file_tree": "f",
                "diff_switch_source": "g"
            }
        })));
        let size = (110, 50);
        app.draft.insert("/diff");
        assert!(matches!(app.edit(Key::Enter, size), Action::History(_)));
        assert!(crate::history::engaged(&app));
        let tree = app.settings.diff_viewer().0;
        app.edit(Key::Char('b'), size);
        assert_eq!(app.settings.diff_viewer().0, tree);
        app.edit(Key::Char('f'), size);
        assert_ne!(app.settings.diff_viewer().0, tree);
        app.edit(Key::Char('d'), size);
        let frame = view::frame(&app, size);
        assert!(
            !frame
                .lines
                .iter()
                .any(|line| line.text.contains("Switch source"))
        );
        app.edit(Key::Char('g'), size);
        let frame = view::frame(&app, size);
        assert!(
            frame
                .lines
                .iter()
                .any(|line| line.text.contains("Switch source"))
        );
        app.edit(Key::Escape, size);
        assert!(crate::history::engaged(&app));
        app.edit(Key::Char('q'), size);
        assert!(crate::history::engaged(&app));
        app.edit(Key::Char('x'), size);
        assert!(!crate::history::engaged(&app));
    }

    #[test]
    fn session_picker_uses_configured_keys_and_keeps_mutation_confirmations() {
        let mut app = App::new(
            Location {
                directory: "/landing".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.apply_settings(crate::settings::Settings::with(json!({
            "keybinds": {
                "session_archive": "ctrl+e",
                "session_delete": "ctrl+w",
                "session_pin_toggle": "ctrl+g"
            }
        })));
        app.list = vec![json!({"id":"ses_fixture","title":"Fixture","time":{"updated":1}})];
        let size = (110, 50);
        app.edit(Key::Ctrl('x'), size);
        app.edit(Key::Char('l'), size);
        assert!(matches!(app.modal, Modal::Sessions(_)));
        assert!(matches!(app.edit(Key::Ctrl('f'), size), Action::None));
        assert!(
            matches!(app.edit(Key::Ctrl('g'), size), Action::Manage(crate::switcher::Op::Pin(id)) if id == "ses_fixture")
        );
        assert!(matches!(app.edit(Key::Ctrl('a'), size), Action::None));
        app.edit(Key::Ctrl('e'), size);
        assert!(
            matches!(app.edit(Key::Enter, size), Action::Manage(crate::switcher::Op::Archive(id)) if id == "ses_fixture")
        );
        assert!(matches!(app.edit(Key::Ctrl('d'), size), Action::None));
        assert!(matches!(app.edit(Key::Ctrl('w'), size), Action::None));
        let frame = view::frame(&app, size);
        assert!(
            frame
                .lines
                .iter()
                .any(|line| line.text.contains("Press ctrl+w again"))
        );
        assert!(
            matches!(app.edit(Key::Ctrl('w'), size), Action::Manage(crate::switcher::Op::Delete(id)) if id == "ses_fixture")
        );
    }

    #[test]
    fn configured_frontend_shortcuts_dispatch_only_their_scoped_actions() {
        let mut app = App::new(
            Location {
                directory: "/landing".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.apply_settings(crate::settings::Settings::with(json!({
            "keybinds": {
                "editor_open": "<leader>j",
                "theme_list": "<leader>y",
                "status_view": "none",
                "debug_view": "<leader>z",
                "session_timeline": "<leader>i",
                "session_export": "<leader>h",
                "session_copy": "<leader>O"
            }
        })));
        let size = (110, 50);
        let chord = |app: &mut App, key| {
            assert!(matches!(app.edit(Key::Ctrl('x'), size), Action::None));
            app.edit(Key::Char(key), size)
        };
        app.draft.insert("keep this draft");
        assert!(matches!(chord(&mut app, 'e'), Action::None));
        assert!(matches!(chord(&mut app, 's'), Action::None));
        assert!(matches!(chord(&mut app, 'j'), Action::Editor));
        assert!(matches!(chord(&mut app, 'z'), Action::Service(_)));
        assert!(matches!(&app.modal, Modal::Service(dialog)
            if matches!(dialog.as_ref(), crate::services::Dialog::Debug { .. })));
        app.edit(Key::Escape, size);
        assert!(!crate::history::engaged(&app));
        chord(&mut app, 'y');
        assert!(crate::history::engaged(&app));
        app.edit(Key::Escape, size);
        chord(&mut app, 'i');
        chord(&mut app, 'h');
        assert!(!crate::history::engaged(&app));
        app.id = Some("ses_fixture".into());
        assert!(matches!(chord(&mut app, 'O'), Action::History(_)));
        chord(&mut app, 'i');
        assert!(crate::history::engaged(&app));
        app.edit(Key::Escape, size);
        chord(&mut app, 'h');
        assert!(crate::history::engaged(&app));
        assert_eq!(app.draft.text(), "keep this draft");
    }

    #[test]
    fn palette_honors_configured_navigation_and_submit_without_editing_the_draft() {
        let mut app = App::new(
            Location {
                directory: "/landing".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.apply_settings(crate::settings::Settings::with(json!({
            "keybinds": {
                "dialog.select.prev": "a",
                "dialog.select.next": "b",
                "dialog.select.page_up": "c",
                "dialog.select.page_down": "d",
                "dialog.select.home": "j",
                "dialog.select.end": "k",
                "dialog.select.submit": "ctrl+g"
            }
        })));
        let size = (110, 50);
        let selected = |app: &App| match &app.modal {
            Modal::Commands(select) => select.selected,
            _ => panic!("expected the command palette"),
        };
        app.draft.insert("keep the draft");
        app.edit(Key::Ctrl('p'), size);
        assert_eq!(selected(&app), 0);
        app.edit(Key::Down, size);
        app.edit(Key::Ctrl('n'), size);
        assert_eq!(selected(&app), 0);
        app.edit(Key::Char('b'), size);
        assert_eq!(selected(&app), 1);
        app.edit(Key::Char('a'), size);
        assert_eq!(selected(&app), 0);
        app.edit(Key::Char('d'), size);
        assert_eq!(selected(&app), 10);
        app.edit(Key::Char('c'), size);
        assert_eq!(selected(&app), 0);
        app.edit(Key::Char('k'), size);
        assert!(selected(&app) > 10);
        app.edit(Key::Char('j'), size);
        app.edit(Key::Enter, size);
        assert_eq!(selected(&app), 0);
        assert!(matches!(app.edit(Key::Ctrl('g'), size), Action::List));
        assert_eq!(app.draft.text(), "keep the draft");
    }

    #[test]
    fn picker_wheel_uses_the_painted_overlay_at_wide_and_narrow_sizes() {
        let selected = |app: &App| match &app.modal {
            Modal::Commands(select) | Modal::Agents(select) | Modal::Sessions(select) => {
                select.selected
            }
            Modal::Models { selected, .. } => *selected,
            _ => panic!("expected picker"),
        };
        for size in [(80, 24), (140, 55)] {
            for picker in 0..4 {
                let mut app = App::new(
                    Location {
                        directory: "/repo".into(),
                        workspace_id: None,
                    },
                    Selection::Home,
                );
                app.models = vec![
                    json!({"providerID":"acme","id":"one","enabled":true}),
                    json!({"providerID":"acme","id":"two","enabled":true}),
                ];
                app.agents = vec![
                    json!({"id":"one","mode":"primary","hidden":false}),
                    json!({"id":"two","mode":"primary","hidden":false}),
                ];
                app.list = vec![
                    json!({"id":"ses_one","title":"One","location":{"directory":"/repo"}}),
                    json!({"id":"ses_two","title":"Two","location":{"directory":"/repo"}}),
                ];
                match picker {
                    0 => app.modal = Modal::Commands(Default::default()),
                    1 => app.modal = Modal::Agents(Default::default()),
                    2 => app.modal = Modal::Sessions(Default::default()),
                    _ => {
                        app.open_models();
                    }
                }
                let panel = view::picker_panel(&app, size).unwrap();
                let initial = selected(&app);
                for (row, col) in [(panel.y + 2, 0), (panel.y.saturating_sub(1), panel.x)] {
                    app.edit(
                        Key::Wheel {
                            up: false,
                            row,
                            col,
                        },
                        size,
                    );
                    assert_eq!(selected(&app), initial, "picker {picker} at {size:?}");
                }
                app.edit(
                    Key::Wheel {
                        up: false,
                        row: panel.y + 2,
                        col: panel.x,
                    },
                    size,
                );
                assert_ne!(selected(&app), initial, "picker {picker} at {size:?}");
            }
        }
    }

    #[test]
    fn palette_filters_clicks_and_preserves_the_composer() {
        let mut app = App::new(
            Location {
                directory: "/landing".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        let size = (80, 24);
        app.draft.insert("restore me");
        app.edit(Key::Ctrl('p'), size);
        for c in "switch".chars() {
            app.edit(Key::Char(c), size);
        }
        let frame = view::frame(&app, size);
        let search = frame.lines[6].text.trim();
        assert!(
            search.starts_with("▌  switch") && search.ends_with("5 matches"),
            "{search}"
        );
        for title in ["Switch agent", "Switch model", "Switch theme"] {
            assert!(
                frame
                    .lines
                    .iter()
                    .any(|line| line.text.trim_start_matches([' ', '▌']).starts_with(title)),
                "{title} should match the palette filter"
            );
        }
        let heading = frame
            .lines
            .iter()
            .position(|line| line.text.trim() == crate::chrome::small_caps("Session"))
            .unwrap();
        let target = frame
            .lines
            .iter()
            .position(|line| {
                line.text
                    .trim_start_matches([' ', '▌'])
                    .starts_with("Switch session")
            })
            .unwrap();
        assert!(frame.lines[target].text.trim().ends_with("⌃x l"));
        assert_eq!(frame.cursor, Some((13, 6)));
        assert!(matches!(
            app.edit(
                Key::Click {
                    row: heading,
                    col: 8
                },
                size
            ),
            Action::None
        ));
        assert!(matches!(app.modal, Modal::Commands(_)));
        assert!(matches!(
            app.edit(
                Key::Click {
                    row: target,
                    col: 8
                },
                size
            ),
            Action::List
        ));
        assert!(matches!(app.modal, Modal::Sessions(_)));
        app.edit(Key::Escape, size);
        assert_eq!(app.draft.text(), "restore me");
    }

    #[test]
    fn captured_changes_refresh_failure_keeps_last_projection_until_success() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_root".into()),
        );
        app.transcript.messages = vec![
            json!({"id":"msg_launch","type":"assistant","content":[{"type":"text","text":"Ready"}]}),
        ];
        let change = |path: &str| json!({"path":path,"placementMessageID":"msg_launch","status":"created","additions":1,"files":[{"diff":"+created"}]});
        app.changes_result(Ok(vec![change("old.txt")]));
        let rendered = |app: &App| {
            view::frame(app, (100, 30))
                .lines
                .into_iter()
                .map(|line| line.text)
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(rendered(&app).contains("Captured changes 1 file"));
        let row = view::frame(&app, (100, 30))
            .lines
            .iter()
            .position(|line| line.text.contains("Captured changes 1 file"))
            .unwrap();
        let frame = view::frame(&app, (100, 30));
        assert!(frame.lines[row - 1].text.trim().is_empty());
        assert!(frame.lines[row - 1].hit.is_none());
        assert!(matches!(
            app.edit(Key::Click { row, col: 12 }, (100, 30)),
            Action::None
        ));
        assert!(rendered(&app).contains("old.txt"));
        app.changes_result(Err(io::Error::other("offline")));
        let failed = rendered(&app);
        assert!(failed.contains("Captured changes 1 file"));
        assert!(failed.contains("old.txt"));
        assert!(!failed.contains("Captured changes unavailable"));
        assert!(!failed.contains("Retry"));
        app.edit(Key::Char('x'), (100, 30));
        assert_eq!(app.draft.text(), "x");
        app.modal = Modal::Changes {
            selected: 0,
            detail: None,
        };
        assert!(rendered(&app).contains("Captured changes unavailable · offline"));
        assert!(matches!(
            app.edit(Key::Ctrl('r'), (100, 30)),
            Action::Changes
        ));
        app.modal = Modal::None;
        app.changes_result(Ok(vec![change("new.txt")]));
        assert_eq!(app.changes[0]["path"], "new.txt");
        assert!(rendered(&app).contains("new.txt"));
        assert!(!rendered(&app).contains("old.txt"));
        assert!(!rendered(&app).contains("Captured changes unavailable"));
        app.changes_result(Ok(vec![]));
        assert!(app.changes.is_empty());
        assert!(!rendered(&app).contains("Captured changes 1 file"));
    }

    #[test]
    fn captured_changes_expand_in_place_at_the_originating_message() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_root".into()),
        );
        app.transcript.messages = vec![
            json!({"id":"msg_launch","type":"assistant","content":[{"type":"text","text":"Ready"}]}),
        ];
        app.changes = vec![
            json!({"path":"child.txt","placementMessageID":"msg_launch","status":"created","additions":1,"files":[{"diff":"@@ -0,0 +1 @@\n+created"}]}),
        ];
        let size = (80, 24);
        let row = |app: &App, label: &str| {
            view::frame(app, size)
                .lines
                .iter()
                .position(|line| line.text.contains(label))
        };
        assert!(row(&app, "child.txt").is_none());
        for label in ["Captured changes 1 file", "child.txt"] {
            let clicked = row(&app, label).unwrap();
            assert!(matches!(
                app.edit(
                    Key::Click {
                        row: clicked,
                        col: 12
                    },
                    size
                ),
                Action::None
            ));
        }
        assert!(row(&app, "+ created").is_some());
    }

    #[test]
    fn captured_change_opens_file_diff_and_returns_to_group() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_root".into()),
        );
        let size = (80, 24);
        app.edit(Key::Ctrl('p'), size);
        for c in "captured".chars() {
            app.edit(Key::Char(c), size);
        }
        assert!(matches!(app.edit(Key::Enter, size), Action::Changes));
        app.changes = vec![
            json!({"path":"child.txt","placementMessageID":"msg_launch","additions":1,"deletions":0,"files":[{"path":"child.txt","diff":"@@ -0,0 +1 @@\n+new"}]}),
        ];
        assert!(
            view::frame(&app, size)
                .lines
                .iter()
                .any(|line| line.text.contains("child.txt  +1 -0"))
        );
        app.edit(Key::Enter, size);
        assert!(
            view::frame(&app, size)
                .lines
                .iter()
                .any(|line| line.text.contains("+ new"))
        );
        app.edit(Key::Escape, size);
        assert!(matches!(
            app.modal,
            Modal::Changes {
                selected: 0,
                detail: None
            }
        ));
    }

    #[test]
    fn captured_file_picker_keeps_exact_evidence_and_reverses_at_the_scroll_boundary() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_root".into()),
        );
        let size = (123, 24);
        let first = json!({"path":"a.txt","placementMessageID":"msg_a","files":[
            {"path":"a.txt","diff":"@@ -1 +1 @@\n-before\n+first"}
        ]});
        let patch = format!(
            "@@ -0,0 +1,32 @@\n{}",
            (0..32)
                .map(|index| format!("+target {index}\n"))
                .collect::<String>()
        );
        let second = json!({"path":"b.txt","placementMessageID":"msg_b","files":[
            {"path":"b.txt","diff":patch},
            {"path":"foreign.txt","diff":"@@ -0,0 +1 @@\n+unrelated"}
        ]});
        app.changes = vec![first.clone(), second.clone()];
        app.modal = Modal::Changes {
            selected: 0,
            detail: None,
        };
        app.edit(Key::Down, size);
        app.edit(Key::Enter, size);
        let opened = view::frame(&app, size);
        assert!(
            opened
                .lines
                .iter()
                .any(|line| line.text.contains("+ target 0"))
        );
        assert!(
            !opened
                .lines
                .iter()
                .any(|line| line.text.contains("@@") || line.text.contains("unrelated"))
        );
        for _ in 0..5 {
            app.edit(Key::PageDown, size);
        }
        let Modal::Changes {
            detail: Some(bottom),
            ..
        } = app.modal
        else {
            panic!("detail retained")
        };
        assert!(bottom > 0);
        assert!(
            view::frame(&app, size)
                .lines
                .iter()
                .any(|line| line.text.contains("target 31"))
        );
        app.edit(Key::Up, size);
        assert!(
            matches!(app.modal, Modal::Changes { detail: Some(offset), .. } if offset + 1 == bottom)
        );
        app.changes_result(Ok(vec![second.clone(), first.clone()]));
        assert!(
            matches!(app.modal, Modal::Changes { selected: 0, detail: Some(offset) } if offset + 1 == bottom)
        );
        let mut unavailable = second;
        unavailable["files"] = json!([{"path":"b.txt","diff":"","unavailable":true}]);
        app.changes_result(Ok(vec![first, unavailable]));
        assert!(matches!(
            app.modal,
            Modal::Changes {
                selected: 1,
                detail: Some(0)
            }
        ));
        assert!(
            view::frame(&app, size)
                .lines
                .iter()
                .any(|line| line.text.contains("Diff unavailable"))
        );
        app.edit(Key::Escape, size);
        assert!(matches!(
            app.modal,
            Modal::Changes {
                selected: 1,
                detail: None
            }
        ));
    }

    #[test]
    fn review_delete_reaches_dispatch_without_a_decision_editor() {
        let mut app = transcript_app("ses_root", Vec::new());
        app.establish_decisions(
            decision::Kind::Review,
            vec![decision::Pending::parse(
                decision::Kind::Review,
                "ses_root",
                &json!({"itemID":"rvw_pending", "sessionID":"ses_child", "rootSessionID":"ses_root",
                    "kind":"permission", "payload":{"type":"permission","action":"shell"}}),
            ).unwrap()],
        );
        crate::composer::open_reviews(&mut app);
        let Action::Control(identity, mut call, _) = app.edit(Key::Delete, (100, 30)) else {
            panic!("expected a deferred review deletion");
        };
        assert!(app.decision_draft.is_none());
        assert!(app.control_ready(&identity, &call));
        assert_eq!(call.operation, "session.review.decide");
        assert_eq!(
            call.request["params"],
            json!({"sessionID":"ses_child","itemID":"rvw_pending"})
        );
        app.fresh = false;
        assert!(!app.control_ready(&identity, &call));
        app.fresh = true;
        call.request["payload"]["decision"]["reply"] = json!("once");
        assert!(!app.control_ready(&identity, &call));
    }

    #[test]
    fn home_can_open_the_location_decision_picker() {
        let mut app = App::new(
            Location {
                directory: "/workspace".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.edit(Key::Ctrl('x'), (80, 24));
        app.edit(Key::Char('r'), (80, 24));
        assert!(matches!(app.modal, Modal::Decisions(0)));
    }

    #[test]
    fn pending_picker_never_operates_on_replacement_at_the_same_index() {
        let mut app = App::new(
            Location {
                directory: "/workspace".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_a".into()),
        );
        app.online = true;
        app.fresh = true;
        app.transcript.pending = vec![
            json!({"id":"msg_a","type":"user"}),
            json!({"id":"msg_b","type":"user"}),
        ];
        app.open_pending();
        app.transcript.pending.remove(0);
        assert!(matches!(app.edit(Key::Char('d'), (80, 24)), Action::None));
        app.edit(Key::Down, (80, 24));
        let Action::Control(_, call, _) = app.edit(Key::Char('s'), (80, 24)) else {
            panic!("expected a steer for the newly selected input");
        };
        assert_eq!(call.operation, "session.pending.steer");
        assert_eq!(
            call.request,
            json!({"params":{"sessionID":"ses_a","messageID":"msg_b"}})
        );
    }

    #[test]
    fn disconnect_retains_editor_and_view_but_fences_admission() {
        let mut app = App::new(
            Location {
                directory: "/workspace".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_a".into()),
        );
        app.online = true;
        app.fresh = true;
        app.transcript.info =
            json!({"agent":"build","model":{"providerID":"test","id":"test-model"}});
        app.agents = vec![json!({"id":"build","mode":"primary"})];
        app.models = vec![json!({"providerID":"test","id":"test-model","enabled":true})];
        app.catalog.settle(true, None);
        app.draft.insert("unfinished draft");
        app.transcript
            .messages
            .push(json!({"id":"msg_1","type":"user","text":"visible"}));
        app.disconnected("Offline");
        assert_eq!(app.draft.text(), "unfinished draft");
        assert!(app.transcript.find("msg_1").is_some());
        assert!(!app.can_write());
        assert!(matches!(app.edit(Key::Enter, (80, 24)), Action::Send(_)));
        assert!(app.draft.text().is_empty());
        assert_eq!(
            app.receipt.as_ref().map(|receipt| receipt.state),
            Some(SendState::Queued)
        );
        assert!(matches!(
            app.prepare_retry_head(Instant::now()),
            OutboxDispatch::None
        ));
        assert!(app.transcript.find("msg_1").is_some());
        assert!(matches!(app.edit(Key::Ctrl('q'), (80, 24)), Action::None));
        app.online = true;
        app.fresh = true;
        assert!(app.can_write());
        assert!(matches!(
            app.prepare_retry_head(Instant::now()),
            OutboxDispatch::AdmitHead(ref id) if id == "ses_a"
        ));
    }

    #[test]
    fn family_refresh_publishes_shells_during_repeated_unrelated_changes() {
        let location = Location {
            directory: "/workspace".into(),
            workspace_id: None,
        };
        let mut app = App::new(location.clone(), Selection::Exact("ses_root".into()));
        app.fresh = true;
        app.id = Some("ses_root".into());
        app.observe_event(&json!({"type":"shell.created"}));
        for id in ["sh_a", "sh_b", "sh_c"] {
            let read = app.due_shells().unwrap().1;
            app.observe_event(&json!({"type":"shell.created"}));
            app.observe_event(&json!({"type":"shell.exited","data":{"id":"sh_other"}}));
            assert!(app.due_shells().is_none());
            app.settle_shells(
                read,
                Ok(vec![shell::Shell {
                    id: id.into(),
                    owner: "ses_root".into(),
                    label: "Main chat".into(),
                    location: location.clone(),
                    info: json!({"id":id,"status":"running"}),
                }]),
            );
            assert_eq!(app.shells.first().map(|shell| shell.id.as_str()), Some(id));
        }
        let last = app.due_shells().unwrap().1;
        app.settle_shells(last, Ok(Vec::new()));
        assert!(app.shells.is_empty() && app.due_shells().is_none());
    }

    #[test]
    fn recovered_shell_inventory_clears_only_its_own_list_failure() {
        let mut app = crate::browse::sample();
        let refresh = |app: &mut App| {
            app.observe_event(&json!({"type":"shell.created"}));
            app.due_shells().unwrap().1
        };
        let timeout = || {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "session.list timed out",
            ))
        };
        let shows = |app: &App, message: &str| {
            view::frame(app, (160, 40))
                .lines
                .iter()
                .any(|line| line.text.contains(message))
        };
        let failed = refresh(&mut app);
        app.settle_shells(failed, timeout());
        assert!(shows(&app, "● session.list timed out"));
        assert_eq!(view::top_status(&app, 0).color, crate::chrome::ERROR);
        let next = refresh(&mut app);
        app.settle_shells(failed, Ok(Vec::new()));
        assert!(shows(&app, "● session.list timed out"));
        app.settle_shells(next, Ok(Vec::new()));
        assert!(!shows(&app, "session.list timed out"));
        assert!(shows(&app, "● ready"));

        let again = refresh(&mut app);
        app.settle_shells(again, timeout());
        let pending = refresh(&mut app);
        app.status("Unrelated read failed", true);
        app.settle_shells(pending, Ok(Vec::new()));
        assert!(shows(&app, "● Unrelated read failed"));
    }

    #[compio::test]
    async fn recovered_session_picker_and_shell_inventory_report_independent_failures() {
        let mut app = crate::browse::sample();
        let (client, mut peer) = crate::testing::peer().await;
        let id = app.id.clone().unwrap();
        let directory = app.location.directory.clone();
        let rejection = json!({"_tag":"InvalidRequestError","kind":"unavailable","message":"Inventory unavailable"});
        let (roots, request) = futures_util::join!(
            sessions(&client, &app.location, None),
            peer.reject("ycoding.v5.InvalidRequestError", rejection.clone())
        );
        assert_eq!(
            request,
            (
                "session.list".into(),
                json!({"query":{
                    "directory": directory, "parentID": null, "background": "exclude", "limit": 50
                }})
            )
        );
        app.settle_sessions(roots);
        assert!(
            view::top_status(&app, 0)
                .label
                .contains("Inventory unavailable")
        );
        app.shell_sync.mark();
        let (_, generation) = app.due_shells().unwrap();
        app.settle_shells(generation, Ok(Vec::new()));
        assert!(app.danger);
        app.settle_sessions(Ok(Vec::new()));
        assert!(!app.danger);

        app.shell_sync.mark();
        let (_, generation) = app.due_shells().unwrap();
        let (shells, ()) = futures_util::join!(shell::list(&client, &id), async {
            let info = json!({
                "id": id, "projectID": "prj_inventory", "scope": "bound", "title": "Inventory",
                "location": {"directory": directory}, "time": {"created": 1, "updated": 1},
                "cost": 0, "tokens": {"input": 0, "output": 0, "reasoning": 0, "cache": {"read": 0, "write": 0}}
            });
            assert_eq!(
                peer.answer(json!({"data":info})).await,
                ("session.get".into(), json!({"params":{"sessionID": id}}))
            );
            assert_eq!(
                peer.reject("ycoding.v5.InvalidRequestError", rejection)
                    .await,
                (
                    "session.list".into(),
                    json!({"query":{"parentID": id, "limit": 200}})
                )
            );
        });
        app.settle_shells(generation, shells);
        app.settle_sessions(Ok(Vec::new()));
        assert!(
            view::top_status(&app, 0)
                .label
                .contains("Inventory unavailable")
        );
        assert!(app.danger);
        client.shutdown().await.unwrap();
    }

    #[test]
    fn recovered_shell_tab_distinguishes_a_failed_list_from_an_empty_one() {
        let mut app = crate::browse::sample();
        app.composer.tab = Some(crate::composer::Tab::Shell);
        let size = (80, 24);
        let shows = |app: &App, message: &str| {
            view::frame(app, size)
                .lines
                .iter()
                .any(|line| line.text.contains(message))
        };
        app.shell_sync.mark();
        let (_, failed) = app.due_shells().unwrap();
        app.settle_shells(failed, Err(io::Error::other("session.list timed out")));
        assert!(shows(&app, "session.list timed out"));
        assert!(shows(&app, "r retry"));
        assert!(!shows(&app, "No shell commands"));
        assert!(matches!(app.edit(Key::Char('r'), size), Action::Shells));
        app.shell_sync.invalidate();
        let (_, retry) = app.due_shells().unwrap();
        app.settle_shells(retry, Ok(Vec::new()));
        assert!(shows(&app, "No shell commands"));
        assert!(!shows(&app, "session.list timed out"));
        assert!(!shows(&app, "r retry"));
    }

    #[test]
    fn recovered_shell_list_does_not_hide_an_outstanding_picker_failure() {
        let mut app = crate::browse::sample();
        app.settle_sessions(Err(io::Error::other("Picker unavailable")));
        app.shell_sync.mark();
        let (_, failed) = app.due_shells().unwrap();
        app.settle_shells(failed, Err(io::Error::other("Shells unavailable")));
        assert_eq!(view::top_status(&app, 0).label, "Shells unavailable");
        app.shell_sync.mark();
        let (_, retry) = app.due_shells().unwrap();
        app.settle_shells(retry, Ok(Vec::new()));
        assert_eq!(view::top_status(&app, 0).label, "Picker unavailable");
        app.settle_sessions(Ok(Vec::new()));
        assert_eq!(view::top_status(&app, 0).label, "ready");
    }

    #[test]
    fn footer_shell_count_follows_shell_lifecycle_with_team_view_closed() {
        let location = Location {
            directory: "/workspace".into(),
            workspace_id: None,
        };
        let mut app = App::new(location.clone(), Selection::Exact("ses_root".into()));
        app.online = true;
        app.epoch = "epoch_a".into();
        let sync = |app: &mut App| {
            let snapshot = json!({
                "sourceEpoch": "epoch_a",
                "session": {"id": "ses_root", "location": {"directory": "/workspace"}},
                "watermark": {"aggregateID": "ses_root", "seq": 1},
                "messages": [],
            });
            app.establish_snapshot(snapshot, "epoch_a", "ses_root")
                .unwrap();
            app.establish_controls(SessionControls {
                pending: Vec::new(),
                running: false,
            });
        };
        let listed = |status: &str| {
            Ok(vec![shell::Shell {
                id: "sh_1".into(),
                owner: "ses_root".into(),
                label: "Main chat".into(),
                location: location.clone(),
                info: json!({
                    "id": "sh_1",
                    "status": status,
                    "command": "sleep 60",
                    "metadata": {"sessionID": "ses_root"},
                    "time": {"started": 1},
                }),
            }])
        };
        let event = |kind: &str| json!({"type": kind, "sourceEpoch": "epoch_a", "data": {"id": "sh_1", "status": "exited"}});
        let chip = |app: &App, width: usize| {
            crate::view::frame(app, (width, 30))
                .lines
                .iter()
                .find_map(|line| {
                    let words = line.text.split_whitespace().collect::<Vec<_>>();
                    words.windows(2).find_map(|pair| {
                        (pair[0] == "shells")
                            .then(|| pair[1].parse::<usize>().ok())
                            .flatten()
                    })
                })
        };
        let shows = |app: &App, count: usize| {
            let expected = (count > 0).then_some(count);
            chip(app, 120) == expected && chip(app, 90) == expected
        };
        sync(&mut app);
        let hydrate = app
            .due_shells()
            .expect("a synced Session reads its shells")
            .1;
        app.settle_shells(hydrate, Ok(Vec::new()));
        assert!(shows(&app, 0));
        app.observe_event(&event("shell.created"));
        let started = app.due_shells().expect("a started shell triggers a read").1;
        app.settle_shells(started, listed("running"));
        assert!(shows(&app, 1));
        app.observe_event(&event("shell.exited"));
        let exited = app.due_shells().expect("an exited shell triggers a read").1;
        app.observe_event(&event("shell.deleted"));
        app.settle_shells(exited, listed("running"));
        assert!(
            shows(&app, 1),
            "the last confirmed count remains until the trailing read"
        );
        let latest = app
            .due_shells()
            .expect("the overtaking event triggers a read")
            .1;
        app.settle_shells(latest, listed("killed"));
        assert!(shows(&app, 0));
        app.observe_event(&event("shell.created"));
        let restarted = app.due_shells().unwrap().1;
        app.settle_shells(restarted, listed("running"));
        assert!(shows(&app, 1));
        app.resubscribed();
        sync(&mut app);
        let reconnected = app.due_shells().expect("a reconnect rereads shells").1;
        app.settle_shells(reconnected, listed("exited"));
        assert!(shows(&app, 0));
        app.observe_event(&event("shell.created"));
        let outgoing = app.due_shells().unwrap().1;
        app.reset();
        app.settle_shells(outgoing, listed("running"));
        assert!(shows(&app, 0), "a read for the previous view is dropped");
        sync(&mut app);
        let switched = app.due_shells().expect("a Session switch rereads shells").1;
        app.settle_shells(switched, listed("running"));
        assert!(shows(&app, 1));
        assert_eq!(app.composer.tab, None);
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn every_session_sync_rereads_subagents_with_the_picker_closed() {
        use crate::composer::{Op, Outcome};
        let size = (120, 30);
        let mut app = App::new(
            Location {
                directory: "/workspace".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_root".into()),
        );
        app.online = true;
        app.epoch = "epoch_a".into();
        let sync = |app: &mut App| {
            let snapshot = json!({
                "sourceEpoch": "epoch_a",
                "session": {"id": "ses_root", "location": {"directory": "/workspace"}},
                "watermark": {"aggregateID": "ses_root", "seq": 1},
                "messages": [],
            });
            app.establish_snapshot(snapshot, "epoch_a", "ses_root")
                .unwrap();
            app.establish_controls(SessionControls {
                pending: Vec::new(),
                running: false,
            });
        };
        let read = |app: &mut App| {
            let Some(Op::Tasks {
                parent,
                cursor,
                top,
                generation,
            }) = crate::composer::due(app)
            else {
                panic!("expected a subagent page read");
            };
            assert_eq!(parent, "ses_root");
            assert!(top);
            assert_eq!(
                crate::composer::tasks_request(&parent, cursor.as_deref()),
                json!({"params":{"parentID":"ses_root"},"query":{"limit":10}})
            );
            generation
        };
        let page = |running: usize, total: usize| {
            let tasks = (0..total)
                .map(|at| {
                    json!({
                        "sessionID": format!("ses_child_{at}"),
                        "description": format!("Task {at}"),
                        "agent": "explore",
                        "state": if at < running { "running" } else { "completed" },
                        "time": {"created": at},
                    })
                })
                .collect::<Vec<_>>();
            Ok((
                json!({
                    "data": tasks,
                    "summary": {"total": total, "active": running, "running": running, "waiting": 0},
                    "cursor": {},
                }),
                BTreeMap::new(),
            ))
        };
        let footer = |app: &App| {
            crate::view::frame(app, size)
                .lines
                .iter()
                .any(|line| line.text.contains(&format!("subagents {}", app.subagents)))
        };
        let rail = |app: &App| {
            crate::rail::render(app, 50, 50.0, 60)
                .lines
                .into_iter()
                .find(|line| line.text.contains("SUBAGENTS"))
                .map(|line| line.text.trim_end().to_owned())
        };
        assert_eq!(app.composer.tab, None);
        assert!(crate::composer::due(&mut app).is_none());
        sync(&mut app);
        let generation = read(&mut app);
        crate::composer::apply(
            &mut app,
            Outcome::Tasks("ses_root".into(), true, generation, page(2, 3)),
        );
        assert_eq!(app.composer.tab, None);
        assert_eq!(app.subagents, 2);
        assert!(footer(&app));
        assert!(rail(&app).is_some_and(|line| line.ends_with("2/3 running")));
        app.composer.dirty = true;
        let lost = read(&mut app);
        app.disconnected("Connection lost");
        assert!(crate::composer::due(&mut app).is_none());
        sync(&mut app);
        let generation = read(&mut app);
        assert_ne!(generation, lost);
        crate::composer::apply(
            &mut app,
            Outcome::Tasks("ses_root".into(), true, lost, page(5, 5)),
        );
        assert_eq!(app.subagents, 2);
        crate::composer::apply(
            &mut app,
            Outcome::Tasks("ses_root".into(), true, generation, page(1, 4)),
        );
        assert_eq!(app.subagents, 1);
        assert!(footer(&app));
        assert!(rail(&app).is_some_and(|line| line.ends_with("1/4 running")));
        sync(&mut app);
        read(&mut app);
    }

    #[test]
    fn workspaces_route_honors_scoped_bindings_and_keeps_write_confirmation() {
        let mut app = App::new(
            Location {
                directory: "/landing".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.online = true;
        app.fresh = true;
        let size = (110, 50);
        let entries = || {
            vec![
                crate::workspaces::Entry::parse(&json!({
                    "projectID":"proj","projectWorktree":"/srv/app","directory":"/srv/copy",
                    "strategy":"git_worktree","sessions":0,"timeActive":0,"available":true
                }))
                .unwrap(),
            ]
        };
        let settle = |app: &mut App, action| {
            let Action::Workspaces(crate::workspaces::Load {
                page: Some(page), ..
            }) = action
            else {
                panic!("expected workspace load");
            };
            let Modal::Workspaces(state) = &mut app.modal else {
                panic!("expected workspace route");
            };
            state.apply_page(page.generation, false, Ok((entries(), None)), false);
        };
        app.draft.insert("/workspaces");
        let load = app.edit(Key::Enter, size);
        settle(&mut app, load);
        assert!(matches!(app.edit(Key::Ctrl('x'), size), Action::None));
        assert!(app.leader.is_none());
        assert!(matches!(&app.modal, Modal::Workspaces(state) if state.forgetting.is_some()));
        app.edit(Key::Escape, size);
        app.apply_settings(crate::settings::Settings::with(json!({
            "keybinds": {
                "workspaces.back": "ctrl+b",
                "workspaces.open": "ctrl+g",
                "workspaces.delete": "ctrl+w",
                "workspaces.forget": "<leader>f",
                "workspaces.refresh": "ctrl+e"
            }
        })));
        let frame = view::frame(&app, size);
        assert!(
            frame
                .lines
                .iter()
                .any(|line| line.text.contains("ctrl+g open"))
        );
        assert!(matches!(app.edit(Key::Enter, size), Action::None));
        assert!(matches!(app.edit(Key::Escape, size), Action::None));
        assert!(matches!(app.edit(Key::Ctrl('r'), size), Action::None));
        let load = app.edit(Key::Ctrl('e'), size);
        settle(&mut app, load);
        assert!(matches!(app.edit(Key::Ctrl('g'), size), Action::Home(dir) if dir == "/srv/copy"));
        assert!(matches!(app.edit(Key::Ctrl('d'), size), Action::None));
        assert!(matches!(app.edit(Key::Ctrl('w'), size), Action::None));
        assert!(matches!(
            app.edit(Key::Ctrl('w'), size),
            Action::WorkspaceWrite(crate::workspaces::Write::DeleteCopy, project, dir)
                if project == "proj" && dir == "/srv/copy"
        ));
        app.edit(Key::Ctrl('x'), size);
        app.edit(Key::Char('f'), size);
        assert!(matches!(&app.modal, Modal::Workspaces(state) if state.forgetting.is_some()));
        assert!(matches!(app.edit(Key::Ctrl('g'), size), Action::None));
        assert!(matches!(
            app.edit(Key::Enter, size),
            Action::WorkspaceWrite(crate::workspaces::Write::Forget, project, dir)
                if project == "proj" && dir == "/srv/copy"
        ));
        app.edit(Key::Ctrl('b'), size);
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn inline_project_roster_uses_recorded_roles_and_preserves_ordinary_draft() {
        let size = (80, 44);
        let participant = |id: &str, title: &str, owner: Option<&str>| {
            json!({
                "sessionID":id,"title":title,"state":{"type":"idle"},
                "location":{"directory":"/repo"},"lastActivity":0,
                "owner":owner.map(|owner| json!({"sessionID":owner,"title":"Supervisor"})),
            })
        };
        let snapshot = |owner| {
            crate::projects::Snapshot { projects: vec![crate::projects::Project::parse(&json!({
            "id":"project_alpha","name":"Alpha","active":true,
            "master":participant("ses_master","Master chat",None),
            "members":[participant("ses_one","First member",owner),participant("ses_two","Second member",None),
                participant("ses_three","Third member",None),participant("ses_four","Fourth member",None)],
            "settings":{"concurrency":2},"revision":1
        })).unwrap()], ..Default::default() }
        };
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_one".into()),
        );
        app.transcript.info = json!({"id":"ses_one","title":"First member"});
        app.transcript.messages =
            vec![json!({"id":"msg_open","type":"user","text":"Opening note","time":{"created":1}})];
        app.apply_inline_projects(&snapshot(Some("ses_supervisor")));
        assert!(matches!(app.edit(Key::Up, size), Action::Switch(id) if id == "ses_master"));
        assert!(matches!(app.edit(Key::Right, size), Action::Switch(id) if id == "ses_two"));
        app.draft.insert("Keep my Project draft");
        app.edit(Key::Ctrl('x'), size);
        app.edit(Key::Char('p'), size);
        assert_eq!(
            crate::composer::visible(&app),
            Some(crate::composer::Tab::Projects)
        );
        let lines = view::frame(&app, size).lines;
        assert!(
            lines
                .iter()
                .all(|line| crate::terminal::cell_width(&line.text) <= size.0)
        );
        for expected in [
            "Projects",
            "Master chat",
            "First member",
            "Second member",
            "Fourth member",
            "Keep my Project draft",
            "Opening note",
        ] {
            assert!(
                lines.iter().any(|line| line.text.contains(expected)),
                "missing {expected}"
            );
        }
        app.edit(Key::Escape, size);
        assert!(app.composer.tab.is_none());
        assert_eq!(app.draft.text(), "Keep my Project draft");
        app.run(Command::ProjectMembers);
        let click_action = |app: &mut App, label| {
            let frame = view::frame(app, size);
            let (row, col) = frame
                .lines
                .iter()
                .enumerate()
                .find_map(|(row, line)| {
                    let offset = line.text.find(label)?;
                    Some((row, crate::terminal::cell_width(&line.text[..offset])))
                })
                .unwrap();
            app.edit(Key::Click { row, col }, size)
        };
        assert!(matches!(click_action(&mut app, "a add"), Action::None));
        assert!(
            view::frame(&app, size)
                .lines
                .iter()
                .any(|line| line.text.contains("ADD SESSION"))
        );
        app.edit(Key::Escape, size);
        assert!(matches!(click_action(&mut app, "x remove"), Action::None));
        assert!(crate::composer::project_confirmation(&app).is_some());
        app.edit(Key::Escape, size);
        app.edit(Key::Up, size);
        assert!(
            !view::frame(&app, size)
                .lines
                .iter()
                .any(|line| line.text.contains("D delete"))
        );
        assert!(matches!(
            click_action(&mut app, "n new session"),
            Action::None
        ));
        let frame = view::frame(&app, size);
        let cursor_row = usize::from(frame.cursor.expect("Project form has an editing caret").1);
        assert!(frame.lines[cursor_row].text.contains("Directory"));
        app.edit(Key::Escape, size);
        app.edit(Key::Escape, size);
        let member_row = view::frame(&app, size)
            .lines
            .iter()
            .position(|line| line.text.contains("Second member"))
            .unwrap();
        assert!(matches!(
            app.edit(Key::Click { row: member_row, col: 8 }, size),
            Action::Switch(id) if id == "ses_two"
        ));
        assert_eq!(app.draft.text(), "Keep my Project draft");
        app.switch("ses_supervisor".into());
        app.transcript.info =
            json!({"id":"ses_supervisor","parentID":"ses_master","title":"Supervisor"});
        app.apply_inline_projects(&snapshot(Some("ses_supervisor")));
        app.run(Command::ProjectMembers);
        assert_eq!(
            crate::composer::visible(&app),
            Some(crate::composer::Tab::Projects)
        );
        assert!(
            crate::composer::project_identity(&app)
                .unwrap()
                .0
                .contains("Supervisor in Alpha")
        );
        app.apply_inline_projects(&snapshot(None));
        assert!(app.inline_projects.is_none());
        assert_eq!(
            crate::composer::visible(&app),
            Some(crate::composer::Tab::Subagents)
        );
    }

    fn live_project(now: u64, second: &str) -> crate::projects::Snapshot {
        let participant = |id: &str, title: &str, state: &str, activity: u64| {
            json!({
                "sessionID":id,"title":title,"state":state,
                "location":{"directory":"/repo"},"lastActivity":activity
            })
        };
        crate::projects::Snapshot {
            projects: vec![
                crate::projects::Project::parse(&json!({
                    "id":"project_live","name":"Live","active":true,
                    "master":participant("ses_master","Master chat","idle",now),
                    "members":[
                        participant("ses_one","First member","idle",now),
                        participant("ses_two","Second member",second,now - 40 * 60_000)
                    ],
                    "settings":{"concurrency":2},"revision":1
                }))
                .unwrap(),
            ],
            ..Default::default()
        }
    }

    fn fresh(row: &str) -> bool {
        (row.contains(" now ") || row.contains("s ago")) && !row.contains("m ago")
    }

    fn member_row(lines: &[crate::terminal::Line], title: &str) -> String {
        lines
            .iter()
            .find(|line| line.text.contains(title))
            .map(|line| line.text.clone())
            .unwrap_or_else(|| panic!("missing {title}"))
    }

    #[test]
    fn projects_tab_follows_member_activity_and_settlement_while_open() {
        let size = (120, 44);
        let now = epoch_millis();
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_one".into()),
        );
        app.transcript.info = json!({"id":"ses_one","title":"First member"});
        app.apply_inline_projects(&live_project(now, "running"));
        app.edit(Key::Ctrl('x'), size);
        app.edit(Key::Char('p'), size);
        assert_eq!(
            crate::composer::visible(&app),
            Some(crate::composer::Tab::Projects)
        );
        let row = member_row(&view::frame(&app, size).lines, "Second member");
        assert!(row.contains("running") && row.contains("40m ago"), "{row}");

        let step = json!({
            "id":"evt_step","type":"session.step.ended","created":now,
            "durable":{"aggregateID":"ses_two","seq":9,"version":1},
            "data":{"sessionID":"ses_two"}
        });
        assert_eq!(app.project_event(&step), ProjectReads::default());
        let row = member_row(&view::frame(&app, size).lines, "Second member");
        assert!(
            fresh(&row),
            "a durable member event advances its activity age: {row}"
        );

        let settled = json!({
            "id":"evt_settled","type":"session.execution.succeeded","created":now,
            "durable":{"aggregateID":"ses_two","seq":10,"version":1},
            "data":{"sessionID":"ses_two"}
        });
        assert!(
            app.project_event(&settled).attention,
            "a member settling re-reads the inline Projects tab"
        );
        app.apply_inline_projects(&live_project(now, "idle"));
        let row = member_row(&view::frame(&app, size).lines, "Second member");
        assert!(
            row.contains("idle") && fresh(&row),
            "a re-read keeps the newest observed activity: {row}"
        );

        let elsewhere = json!({
            "id":"evt_other","type":"session.execution.started","created":now,
            "durable":{"aggregateID":"ses_other","seq":1,"version":1},
            "data":{"sessionID":"ses_other"}
        });
        assert!(app.project_event(&elsewhere).attention);
        app.inline_projects = None;
        assert!(!app.project_event(&elsewhere).attention);
        assert!(
            app.project_event(&json!({"type":"server.connected","data":{}}))
                .attention
        );
    }

    #[test]
    fn project_home_keeps_drafts_and_uses_the_scoped_binding_and_master_focus() {
        let size = (140, 40);
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_one".into()),
        );
        app.draft.insert("Unsent draft");
        app.keymap = crate::keymap::Keymap::new(&json!({"projects.home":"<leader>h"}));
        assert!(matches!(app.run(Command::Projects), Action::Projects));
        let Modal::Projects(projects) = &mut app.modal else {
            panic!("expected Projects");
        };
        projects.apply(Ok(live_project(epoch_millis(), "running")), epoch_millis());
        let screen = |app: &App| {
            crate::testing::grid(&view::frame(app, size))
                .rows()
                .join("\n")
        };
        assert!(screen(&app).contains("Project home"));
        assert_eq!(
            app.project_event(&json!({"type":"message.part.delta","data":{"sessionID":"ses_one"}})),
            ProjectReads::default()
        );
        assert!(matches!(app.edit(Key::Escape, size), Action::None));
        assert!(matches!(app.edit(Key::Tab, size), Action::None));
        assert!(screen(&app).contains("[⌃x h] Project home"));
        assert!(matches!(app.edit(Key::Ctrl('x'), size), Action::None));
        assert!(matches!(app.edit(Key::Char('h'), size), Action::None));
        assert!(screen(&app).contains("Master conversation"));
        assert!(
            app.project_event(&json!({"type":"coordination.updated"}))
                .route
        );
        assert!(matches!(app.edit(Key::Enter, size), Action::None));
        assert!(screen(&app).contains("Refreshing Project"));
        assert!(!screen(&app).contains("Master conversation"));
        assert_eq!(app.draft.text(), "Unsent draft");
        app.disconnected("Connection closed");
        assert!(screen(&app).contains("Connection closed"));
        assert!(matches!(app.edit(Key::Enter, size), Action::None));
        assert!(matches!(app.edit(Key::Char('r'), size), Action::Projects));
        let Modal::Projects(projects) = &mut app.modal else {
            panic!("expected Projects");
        };
        projects.apply(Ok(live_project(epoch_millis(), "idle")), epoch_millis());
        let Action::Switch(target) = app.edit(Key::Enter, size) else {
            panic!("expected navigation");
        };
        assert_eq!(target, "ses_master");
        app.switch(target);
        app.sheets.adapt(size.0);
        assert_eq!(app.sheets.view, crate::sheet::View::Focus);
        assert!(app.draft.text().is_empty());
        app.switch("ses_one".into());
        assert_eq!(app.draft.text(), "Unsent draft");
    }

    #[test]
    fn projects_route_rereads_on_member_questions_and_advances_activity() {
        let size = (120, 40);
        let now = epoch_millis();
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_one".into()),
        );
        let mut state = crate::projects::Projects::new(Some("ses_one".into()), now);
        state.apply(Ok(live_project(now, "running")), now);
        state.open_members(crate::project_members::Mode::Members);
        app.modal = Modal::Projects(Box::new(state));
        let row = member_row(&view::frame(&app, size).lines, "Second member");
        assert!(row.contains("40m ago"), "{row}");

        let question = json!({
            "id":"evt_question","type":"question.asked","created":now,
            "durable":{"aggregateID":"ses_two","seq":11,"version":1},
            "data":{"sessionID":"ses_two"}
        });
        assert!(
            app.project_event(&question).route,
            "a member question re-reads the Projects route"
        );
        let row = member_row(&view::frame(&app, size).lines, "Second member");
        assert!(fresh(&row), "{row}");
        assert!(
            !app.project_event(&question).route,
            "a scheduled read coalesces later events"
        );
    }

    #[test]
    fn swarm_page_follows_feed_events_and_rereads_after_resubscription() {
        let size = (120, 30);
        let mut app = swarm_app();
        app.run(Command::Swarm);
        let page = swarm_lines(&app, size).join("\n");
        assert!(page.contains("4 running"), "{page}");
        let settled = json!({
            "id":"evt_api","type":"session.execution.succeeded","created":5,
            "durable":{"aggregateID":"ses_api","seq":3,"version":1},
            "data":{"sessionID":"ses_api"}
        });
        app.project_event(&settled);
        let page = swarm_lines(&app, size).join("\n");
        assert!(
            page.contains("3 running") && page.contains("2 idle"),
            "the page applies main-feed events: {page}"
        );
        app.resubscribed();
        let swarm = app.rail_swarm.as_ref().unwrap();
        assert!(
            swarm.dirty && swarm.read.is_none(),
            "a feed resubscription schedules a board snapshot read"
        );
        assert!(
            swarm_lines(&app, size).join("\n").contains("3 running"),
            "the page keeps its board while the reread is pending"
        );
        assert!(
            app.project_event(&json!({"type":"server.connected","data":{}}))
                .attention
        );
    }

    #[test]
    fn projects_and_workspaces_routes_open_from_palette_and_slash() {
        let mut app = App::new(
            Location {
                directory: "/landing".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_current".into()),
        );
        let size = (110, 30);
        app.edit(Key::Ctrl('p'), size);
        for c in "projects".chars() {
            app.edit(Key::Char(c), size);
        }
        assert!(matches!(app.edit(Key::Enter, size), Action::Projects));
        let Modal::Projects(state) = &mut app.modal else {
            panic!("Projects route opens");
        };
        state.apply(
            Ok(crate::projects::Snapshot {
                projects: vec![
                    crate::projects::Project::parse(&json!({
                        "id":"cgrp_one","name":"One","active":true,"settings":{"concurrency":null},
                        "master":{"sessionID":"ses_master","title":"Lead","state":"idle","location":{"directory":"/a"}},
                        "members":[]
                    }))
                    .unwrap(),
                ],
                ..Default::default()
            }),
            0,
        );
        assert!(matches!(app.edit(Key::Char('r'), size), Action::Projects));
        assert!(matches!(app.edit(Key::Enter, size), Action::Switch(id) if id == "ses_master"));
        app.edit(Key::Escape, size);
        assert!(matches!(app.modal, Modal::None));
        app.draft.insert("/workspaces");
        assert!(matches!(
            app.edit(Key::Enter, size),
            Action::Workspaces(crate::workspaces::Load { page: Some(_), .. })
        ));
        let Modal::Workspaces(state) = &mut app.modal else {
            panic!("Workspaces route opens");
        };
        let entry = crate::workspaces::Entry::parse(&json!({
            "projectID":"proj","projectWorktree":"/srv/app","directory":"/srv/app",
            "sessions":1,"timeActive":0,"available":true
        }))
        .unwrap();
        state.apply_page(1, false, Ok((vec![entry], None)), false);
        assert!(
            matches!(app.edit(Key::Enter, size), Action::Home(directory) if directory == "/srv/app")
        );
        app.home("/srv/app".into());
        assert_eq!(app.id, None);
        assert_eq!(app.location.directory, "/srv/app");
        assert_eq!(app.selection, Selection::Home);
        assert!(matches!(app.modal, Modal::None));
        app.draft.insert("/projects");
        app.edit(Key::Enter, size);
        app.edit(Key::Escape, size);
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn initial_open_retries_only_transient_transport_errors() {
        assert!(!retry_initial_open(&io::Error::other(
            "session.get was not available"
        )));
        assert!(!retry_initial_open(&io::Error::other(
            "the backend returned a different workspace"
        )));
        for kind in [
            io::ErrorKind::ConnectionRefused,
            io::ErrorKind::ConnectionReset,
            io::ErrorKind::ConnectionAborted,
            io::ErrorKind::BrokenPipe,
            io::ErrorKind::TimedOut,
            io::ErrorKind::WouldBlock,
            io::ErrorKind::UnexpectedEof,
        ] {
            assert!(
                retry_initial_open(&io::Error::new(kind, "transient")),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn turn_startup_failure_surfaces_error_and_retry_instead_of_stalling_at_ready() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.online = true;
        app.fresh = true;
        app.epoch = "epoch".into();
        app.transcript.info = json!({
            "id": "ses_test",
            "agent": "build",
            "model": {"providerID": "anthropic", "id": "claude-haiku"}
        });
        app.draft.insert("ping");
        let prompt = Prompt::from_draft(&app.draft, Delivery::Steer, &[], &[]).unwrap();
        let submission = Submission {
            id: "msg_ping".into(),
            prompt,
            state: SendState::Admitting,
            epoch: app.epoch.clone(),
            admitted: None,
        };
        app.begin_submission(submission, true);
        app.busy = None;
        assert!(app.settle_prompt(
            false,
            Ok(json!({"data":{"id":"msg_ping","sessionID":"ses_test","type":"user","delivery":"steer","admittedSeq":5,"timeCreated":100}})),
        ));
        app.transcript.pending = vec![json!({
            "id": "msg_ping",
            "sessionID": "ses_test",
            "type": "user",
            "delivery": "steer",
            "admittedSeq": 5,
            "timeCreated": 100,
            "data": {"text": "ping"}
        })];
        app.reconcile_receipt(true);
        assert_eq!(app.receipt.as_ref().unwrap().state, SendState::NeedWake);
        assert!(app.settle_prompt(
            true,
            Ok(json!({"data":{"id":"msg_ping","sessionID":"ses_test","type":"user","delivery":"steer","admittedSeq":5,"timeCreated":100}})),
        ));
        assert_eq!(app.receipt.as_ref().unwrap().state, SendState::Sent);

        app.transcript
            .latest(
                "ses_test",
                "epoch",
                json!({
                    "sourceEpoch": "epoch",
                    "session": app.transcript.info,
                    "watermark": {"aggregateID": "ses_test", "seq": 7},
                    "messages": []
                }),
            )
            .unwrap();
        let mut needs_sync = false;
        assert!(apply_event(
            &mut app,
            &json!({
                "type": "session.execution.failed",
                "sourceEpoch": "epoch",
                "created": 110,
                "durable": {"aggregateID": "ses_test", "seq": 7},
                "data": {
                    "sessionID": "ses_test",
                    "error": {"type": "model.unavailable", "message": "Selected model is unavailable"}
                }
            }),
            &mut needs_sync,
        ));
        app.fresh = true;

        let toast = app.actions.toast.as_ref().expect("execution failure toast");
        assert_eq!(toast.variant, crate::actions::Variant::Error);
        assert_eq!(toast.title.as_deref(), Some("Session failed"));
        assert_eq!(toast.message, "Selected model is unavailable");
        let frame = crate::testing::encode(&view::frame(&app, (110, 30)), (0, 0, 110, 30));
        assert!(
            frame.contains("Session failed") && frame.contains("Selected model is unavailable"),
            "{frame}"
        );
        app.actions.toast = None;
        assert!(apply_event(
            &mut app,
            &json!({
                "type": "session.execution.failed",
                "sourceEpoch": "epoch",
                "created": 110,
                "durable": {"aggregateID": "ses_test", "seq": 7},
                "data": {
                    "sessionID": "ses_test",
                    "error": {"type": "model.unavailable", "message": "Selected model is unavailable"}
                }
            }),
            &mut needs_sync,
        ));
        assert!(app.actions.toast.is_none());

        assert_eq!(app.receipt.as_ref().unwrap().state, SendState::Sent);
        let receipt = crate::message::receipt(
            &app,
            &json!({"id":"msg_ping","type":"user","text":"ping","time":{"created":100}}),
            0,
            false,
        );
        assert_eq!(receipt.label, "✓");
        assert!(!receipt.retry);
        let status = view::session_status(&app, 0);
        assert_eq!(status.label, "ready");

        assert!(apply_event(
            &mut app,
            &json!({
                "type": "session.input.promoted",
                "sourceEpoch": "epoch",
                "created": 120,
                "durable": {"aggregateID": "ses_test", "seq": 8},
                "data": {"sessionID": "ses_test", "inputID": "msg_ping"}
            }),
            &mut needs_sync,
        ));
        assert!(apply_event(
            &mut app,
            &json!({
                "type": "session.input.consumed",
                "sourceEpoch": "epoch",
                "created": 130,
                "durable": {"aggregateID": "ses_test", "seq": 9},
                "data": {"sessionID": "ses_test", "inputIDs": ["msg_ping"]}
            }),
            &mut needs_sync,
        ));
        app.fresh = true;
        assert!(app.receipt.is_none());
        let consumed =
            crate::message::receipt(&app, app.transcript.find("msg_ping").unwrap(), 0, false);
        assert_eq!(consumed.label, "✓✓");
        assert!(!consumed.retry);
        assert_eq!(view::session_status(&app, 0).label, "ready");
    }

    #[test]
    fn wake_failure_keeps_subdued_loading_spinner_and_auto_retries_wake() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.online = true;
        app.fresh = true;
        app.epoch = "epoch".into();
        app.transcript.info = json!({"id": "ses_test"});
        app.draft.insert("ping");
        let prompt = Prompt::from_draft(&app.draft, Delivery::Steer, &[], &[]).unwrap();
        let submission = Submission {
            id: "msg_wake_fail".into(),
            prompt,
            state: SendState::Admitting,
            epoch: app.epoch.clone(),
            admitted: None,
        };
        app.begin_submission(submission, true);
        app.busy = None;
        assert!(app.settle_prompt(
            false,
            Ok(json!({"data":{"id":"msg_wake_fail","sessionID":"ses_test","type":"user","delivery":"steer","admittedSeq":1,"timeCreated":10}})),
        ));
        app.transcript.pending = vec![json!({
            "id": "msg_wake_fail",
            "sessionID": "ses_test",
            "type": "user",
            "delivery": "steer",
            "admittedSeq": 1,
            "timeCreated": 10,
            "data": {"text": "ping"}
        })];
        app.reconcile_receipt(true);
        assert!(app.settle_prompt(true, Err(Settlement::Unknown)));
        app.fresh = true;
        app.reconcile_receipt(true);
        assert_eq!(app.receipt.as_ref().unwrap().state, SendState::Uncertain);
        assert!(app.can_retry_send());
        assert_ne!(view::session_status(&app, 0).label, "send error");
        let receipt = crate::message::receipt(
            &app,
            &json!({"id":"msg_wake_fail","type":"user","text":"ping","time":{"created":10}}),
            160,
            false,
        );
        assert!(!receipt.retry);
        assert_eq!(receipt.label, ".●.");
        assert!(matches!(
            app.prepare_retry_head(Instant::now()),
            OutboxDispatch::None
        ));
        let OutboxDispatch::Wake(call) =
            app.prepare_retry_head(Instant::now() + Duration::from_secs(1))
        else {
            panic!("expected automatic wake retry after backoff");
        };
        assert_eq!(call.operation, "session.prompt");
        assert_eq!(call.request["payload"]["id"], "msg_wake_fail");
        assert_eq!(call.request["payload"]["resume"], true);
    }

    #[test]
    fn promoted_before_sync_does_not_wedge_need_wake_receipt() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.online = true;
        app.fresh = true;
        app.epoch = "epoch".into();
        app.transcript.info = json!({"id": "ses_test"});
        app.draft.insert("ping");
        let prompt = Prompt::from_draft(&app.draft, Delivery::Steer, &[], &[]).unwrap();
        let submission = Submission {
            id: "msg_promoted".into(),
            prompt,
            state: SendState::Admitting,
            epoch: app.epoch.clone(),
            admitted: None,
        };
        app.begin_submission(submission, true);
        app.busy = None;
        assert!(app.settle_prompt(
            false,
            Ok(json!({"data":{"id":"msg_promoted","sessionID":"ses_test","type":"user","delivery":"steer","admittedSeq":2,"timeCreated":20}})),
        ));
        app.transcript.messages = vec![json!({
            "id": "msg_promoted",
            "type": "user",
            "text": "ping",
            "time": {"created": 21}
        })];
        app.reconcile_receipt(true);
        assert_eq!(app.receipt.as_ref().unwrap().state, SendState::Sent);
        assert_eq!(
            app.receipt.as_ref().unwrap().admitted.as_ref().unwrap()["data"]["text"],
            "ping"
        );
    }

    #[test]
    fn visible_sessions_include_dots_executor_and_exclude_dots_unattributed() {
        let location = Location {
            directory: "/srv/repo".into(),
            workspace_id: None,
        };
        let items = [
            json!({
                "id": "ses_dots_exec",
                "title": "Dots thread",
                "origin": "dots-executor",
                "location": {"directory": "/srv/repo"},
            }),
            json!({
                "id": "ses_unattributed",
                "title": "Ordinary title",
                "origin": "dots-unattributed",
                "location": {"directory": "/srv/repo"},
            }),
            json!({
                "id": "ses_plain_titled",
                "title": "Dots · unattributed",
                "location": {"directory": "/srv/repo"},
            }),
            json!({
                "id": "ses_other_dir",
                "title": "Other dir",
                "origin": "dots-executor",
                "location": {"directory": "/srv/other"},
            }),
        ];
        let ids: Vec<_> = visible_sessions(&items, &location)
            .iter()
            .filter_map(|item| wire::field(item, "id").map(str::to_owned))
            .collect();
        assert_eq!(ids, ["ses_dots_exec", "ses_plain_titled"]);
    }

    #[test]
    fn btw_creating_flag_resets_on_disconnect_and_session_switch() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_parent".into()),
        );
        app.drafting.creating = true;
        app.disconnected("Connection lost");
        assert!(!app.drafting.creating);

        app.drafting.creating = true;
        app.switch("ses_other".into());
        assert!(!app.drafting.creating);
    }

    #[test]
    fn prompt_submitted_offline_syncing_or_busy_clears_draft_and_shows_animated_spinner() {
        let size = (100, 30);
        for (case, online, fresh, catalog_ready, busy) in [
            ("offline", false, false, false, false),
            ("syncing", true, false, true, false),
            ("catalog_loading", true, true, false, false),
            ("busy", true, true, true, true),
        ] {
            let mut app = App::new(
                Location {
                    directory: "/synthetic".into(),
                    workspace_id: None,
                },
                Selection::Exact("ses_test".into()),
            );
            app.online = online;
            app.fresh = fresh;
            app.epoch = "epoch".into();
            app.transcript.info = json!({
                "id": "ses_test",
                "agent": "build",
                "model": {"providerID": "test", "id": "test-model"}
            });
            app.agents = vec![json!({"id": "build", "mode": "primary"})];
            app.models = vec![json!({"providerID": "test", "id": "test-model", "enabled": true})];
            if catalog_ready {
                app.catalog.settle(true, None);
            }
            if busy {
                app.busy = Some(Mutation::Admitted);
            }
            app.draft.insert("hello queued");
            let _ = app.edit(Key::Enter, size);
            assert!(
                app.draft.text().is_empty(),
                "{case}: draft must clear immediately on submit"
            );
            app.transcript.still = false;
            app.transcript.clock = Some(0);
            let frame0 = image_frame(&app);
            assert!(frame0.contains("hello queued"), "{case}: {frame0}");
            assert!(frame0.contains("..●"), "{case}: {frame0}");
            assert!(!frame0.contains("send error"), "{case}: {frame0}");
            assert!(!frame0.contains("Send not confirmed"), "{case}: {frame0}");

            app.transcript.clock = Some(250);
            let frame1 = image_frame(&app);
            assert!(frame1.contains(".●."), "{case}: {frame1}");

            app.transcript.clock = Some(500);
            let frame2 = image_frame(&app);
            assert!(frame2.contains("●.."), "{case}: {frame2}");

            app.transcript.still = true;
            let still_frame = image_frame(&app);
            assert!(still_frame.contains("⋯"), "{case}: {still_frame}");
        }
    }

    #[test]
    fn uncertain_send_never_renders_red_error_text_or_send_error_status() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.online = true;
        app.fresh = true;
        app.epoch = "epoch".into();
        app.transcript.info = json!({"id": "ses_test"});
        app.draft.insert("timeout check");
        let prompt = Prompt::from_draft(&app.draft, Delivery::Steer, &[], &[]).unwrap();
        let submission = Submission {
            id: "msg_timeout".into(),
            prompt,
            state: SendState::Admitting,
            epoch: app.epoch.clone(),
            admitted: None,
        };
        app.begin_submission(submission, true);
        app.busy = None;
        assert!(app.settle_prompt(false, Err(Settlement::Unknown)));
        app.fresh = true;
        app.reconcile_receipt(true);

        assert_ne!(view::session_status(&app, 0).label, "send error");
        app.transcript.still = false;
        app.transcript.clock = Some(250);
        let rendered = image_frame(&app);
        assert!(rendered.contains("timeout check"), "{rendered}");
        assert!(rendered.contains(".●."), "{rendered}");
        assert!(!rendered.contains("Send not confirmed"), "{rendered}");
        assert!(!rendered.contains("Retry send"), "{rendered}");
        assert!(!rendered.contains("send error"), "{rendered}");
    }

    #[test]
    fn rapid_multiple_prompts_queue_in_order_and_render_optimistically() {
        let size = (100, 30);
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.online = false;
        app.fresh = false;
        app.transcript.info = json!({"id": "ses_test"});
        app.draft.insert("first queued message");
        let _ = app.edit(Key::Enter, size);
        assert!(app.draft.text().is_empty());

        app.draft.insert("second queued message");
        let _ = app.edit(Key::Enter, size);
        assert!(app.draft.text().is_empty());

        app.transcript.still = true;
        let rendered = image_frame(&app);
        let first_pos = rendered.find("first queued message").expect("first bubble");
        let second_pos = rendered
            .find("second queued message")
            .expect("second bubble");
        assert!(first_pos < second_pos, "{rendered}");
        assert_eq!(rendered.matches('⋯').count(), 2, "{rendered}");
    }

    #[test]
    fn uncertain_and_transient_send_failures_auto_retry_with_same_id_and_backoff() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.online = true;
        app.fresh = true;
        app.epoch = "epoch".into();
        app.transcript.info = json!({"id": "ses_test"});
        app.draft.insert("idempotent retry");
        let _ = app.edit(Key::Enter, (100, 30));
        let original_id = app.receipt.as_ref().unwrap().id.clone();

        app.receipt.as_mut().unwrap().state = SendState::Admitting;
        assert!(!app.settle_prompt(false, Err(Settlement::Unsent)));
        assert_eq!(app.receipt.as_ref().unwrap().state, SendState::Queued);
        assert!(matches!(
            app.prepare_retry_head(Instant::now()),
            OutboxDispatch::None
        ));
        assert!(matches!(
            app.prepare_retry_head(Instant::now() + Duration::from_secs(1)),
            OutboxDispatch::AdmitHead(ref session) if session == "ses_test"
        ));
        assert_eq!(app.receipt.as_ref().unwrap().id, original_id);

        app.receipt.as_mut().unwrap().state = SendState::Admitting;
        assert!(app.settle_prompt(false, Err(Settlement::Unknown)));
        assert_eq!(app.receipt.as_ref().unwrap().state, SendState::Uncertain);
        app.fresh = true;
        assert!(matches!(
            app.prepare_retry_head(Instant::now()),
            OutboxDispatch::Sync
        ));
        app.reconcile_receipt(true);
        assert!(matches!(
            app.prepare_retry_head(Instant::now()),
            OutboxDispatch::None
        ));
        assert!(matches!(
            app.prepare_retry_head(Instant::now() + Duration::from_secs(2)),
            OutboxDispatch::AdmitHead(ref session) if session == "ses_test"
        ));
        assert_eq!(app.receipt.as_ref().unwrap().id, original_id);
        assert_eq!(app.receipt.as_ref().unwrap().state, SendState::Queued);
    }

    #[test]
    fn landing_prompt_accepts_offline_and_transfers_outbox_to_created_session() {
        let size = (100, 30);
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.online = false;
        app.fresh = false;
        app.draft.insert("landing first");
        assert!(matches!(
            app.edit(Key::Enter, size),
            Action::Create(Some(_))
        ));
        assert!(app.draft.text().is_empty());
        assert!(app.reconnect_overlay_age(Instant::now()).is_none());

        app.draft.insert("landing second");
        assert!(matches!(
            app.edit(Key::Enter, size),
            Action::Create(Some(_))
        ));
        assert!(app.draft.text().is_empty());

        let created_id = app.pending_create_id.clone().expect("stable create id");
        let first_id = app.receipt.as_ref().unwrap().id.clone();
        let second_id = app.outbox.front().unwrap().id.clone();

        app.transcript.still = false;
        app.transcript.clock = Some(0);
        let rendered = image_frame(&app);
        assert!(rendered.contains("landing first"), "{rendered}");
        assert!(rendered.contains("landing second"), "{rendered}");
        assert!(rendered.contains("..●"), "{rendered}");

        app.switch(created_id);
        assert_eq!(
            app.receipt.as_ref().map(|r| r.id.as_str()),
            Some(first_id.as_str())
        );
        assert_eq!(
            app.outbox.front().map(|r| r.id.as_str()),
            Some(second_id.as_str())
        );
    }

    #[test]
    fn rapid_prompts_advance_in_order_from_outbox_to_sent_and_consumed() {
        let size = (100, 30);
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_test".into()),
        );
        app.online = true;
        app.fresh = true;
        app.epoch = "epoch".into();
        app.transcript.info = json!({"id": "ses_test"});

        for text in ["prompt one", "prompt two", "prompt three"] {
            app.draft.insert(text);
            let _ = app.edit(Key::Enter, size);
            assert!(app.draft.text().is_empty());
        }
        let id1 = app.receipt.as_ref().unwrap().id.clone();
        let id2 = app.outbox[0].id.clone();
        let id3 = app.outbox[1].id.clone();

        app.receipt.as_mut().unwrap().state = SendState::Admitting;
        assert!(app.settle_prompt(
            false,
            Ok(json!({"data":{"id":id1,"sessionID":"ses_test","type":"user","delivery":"steer","admittedSeq":1,"timeCreated":10}})),
        ));
        app.transcript.pending = vec![json!({
            "id": id1,
            "sessionID": "ses_test",
            "type": "user",
            "delivery": "steer",
            "admittedSeq": 1,
            "timeCreated": 10,
            "data": {"text": "prompt one"}
        })];
        app.reconcile_receipt(true);
        assert!(app.settle_prompt(
            true,
            Ok(json!({"data":{"id":id1,"sessionID":"ses_test","type":"user","delivery":"steer","admittedSeq":1,"timeCreated":10}})),
        ));

        assert_eq!(
            app.receipt.as_ref().map(|r| r.id.as_str()),
            Some(id2.as_str())
        );
        assert_eq!(app.outbox.len(), 1);
        assert_eq!(app.outbox[0].id, id3);

        let r1 = crate::message::receipt(
            &app,
            &json!({"id": id1, "type": "user", "text": "prompt one", "time": {}}),
            0,
            false,
        );
        assert_eq!(r1.label, "✓");
        let r2 = crate::message::receipt(
            &app,
            &json!({"id": id2, "type": "user", "text": "prompt two", "time": {}}),
            0,
            false,
        );
        assert_eq!(r2.label, "..●");

        app.transcript.messages.push(json!({
            "id": id1,
            "type": "user",
            "text": "prompt one",
            "time": {"created": 10, "consumed": 11}
        }));
        let consumed = crate::message::receipt(&app, &app.transcript.messages[0], 0, false);
        assert_eq!(consumed.label, "✓✓");
        assert_eq!(
            consumed.color,
            crate::style::Color::Rgb {
                r: 173,
                g: 198,
                b: 255
            }
        );
    }

    #[test]
    fn disconnect_preserves_running_and_hides_assistant_closing_footer_while_reconnecting() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_run".into()),
        );
        app.online = true;
        app.fresh = true;
        app.epoch = "epoch_live".into();
        let snapshot = json!({
            "sourceEpoch": "epoch_live",
            "session": {
                "id": "ses_run",
                "location": {"directory": "/synthetic"},
                "agent": "God",
                "model": {"providerID": "p", "id": "m"}
            },
            "watermark": {"aggregateID": "ses_run", "seq": 2},
            "messages": [
                {"id": "msg_1", "type": "user", "text": "Hello", "time": {"created": 1000, "consumed": 1001}},
                {
                    "id": "msg_2",
                    "type": "assistant",
                    "agent": "God",
                    "model": {"providerID": "p", "id": "m"},
                    "content": [{"type": "text", "text": "Working on it"}],
                    "time": {"created": 1000, "completed": 25000}
                }
            ]
        });
        app.establish_snapshot(snapshot, "epoch_live", "ses_run")
            .unwrap();
        app.establish_controls(SessionControls {
            pending: vec![],
            running: true,
        });
        let running_frame = image_frame(&app);
        assert!(running_frame.contains("cooking"), "{running_frame}");
        assert!(!running_frame.contains("24s"), "{running_frame}");

        app.disconnected("Connection lost · retaining this view and draft");
        assert!(app.transcript.running);
        let reconnecting_frame = image_frame(&app);
        assert!(
            reconnecting_frame.contains("Reconnecting…"),
            "{reconnecting_frame}"
        );
        assert!(!reconnecting_frame.contains("24s"), "{reconnecting_frame}");

        app.resubscribed();
        assert!(app.transcript.running);
        app.establish_controls(SessionControls {
            pending: vec![],
            running: true,
        });
        assert!(app.transcript.running);

        app.establish_controls(SessionControls {
            pending: vec![],
            running: false,
        });
        assert!(!app.transcript.running);
        app.online = true;
        let idle_frame = image_frame(&app);
        assert!(idle_frame.contains("God · p/M · 24s"), "{idle_frame}");
    }

    #[test]
    fn reconnect_preserves_projects_swarm_usage_and_switch_clears_recall() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_master".into()),
        );
        app.online = true;
        app.fresh = true;
        app.epoch = "epoch_same".into();
        app.branch = Some("main".into());
        app.usage = Some(json!({"cost": 1.25}));
        app.mcp = vec![json!({"name": "docs", "status": "connected"})];
        app.recall.entries.push(json!({
            "id": "rec_1",
            "time": {"created": 10},
            "data": {"items": [{"kind": "memory", "title": "Remembered"}]}
        }));
        assert!(!app.recall.entries.is_empty());

        app.accept_accounting(app.diagnostics_revision, None, None, None);
        assert_eq!(app.usage, Some(json!({"cost": 1.25})));

        let project = crate::projects::Snapshot {
            projects: vec![
                crate::projects::Project::parse(&json!({
                    "id": "grp_1",
                    "name": "Alpha",
                    "active": true,
                    "master": {
                        "sessionID": "ses_master",
                        "title": "Lead",
                        "state": {"type": "idle"},
                        "location": {"directory": "/synthetic"},
                        "lastActivity": 0
                    },
                    "members": [],
                    "settings": {"concurrency": 2},
                    "revision": 1
                }))
                .unwrap(),
            ],
            ..Default::default()
        };
        app.apply_inline_projects(&project);
        app.rail_swarm = Some(crate::board::RailSwarm::new(
            "grp_1".into(),
            "ses_master".into(),
            "ses_master".into(),
        ));
        assert!(app.inline_projects.is_some());
        assert!(crate::browse::owned(&app));
        assert!(app.rail_swarm.is_some());

        app.disconnected("Connection lost");
        app.bind_connection(app.location.clone(), "epoch_same");
        assert!(app.inline_projects.is_some());
        assert!(crate::browse::owned(&app));
        assert!(app.rail_swarm.is_some());

        app.bind_connection(app.location.clone(), "epoch_new");
        assert!(app.inline_projects.is_none());
        assert!(!crate::browse::owned(&app));
        assert!(app.rail_swarm.is_none());

        app.switch("ses_other".into());
        assert!(app.recall.entries.is_empty());

        app.landing();
        assert!(!app.mcp.is_empty());

        app.home("/other".into());
        assert!(app.mcp.is_empty());
    }

    #[test]
    fn task_index_refreshes_only_the_owning_parent_without_inventing_a_question() {
        let mut app = swarm_app();
        app.composer.dirty = false;
        let task = |parent: &str, action: &str| {
            normalize_index_notice(
                &json!({
                    "kind": "INDEX_NOTICE_TASK",
                    "event_type": "session.task.updated.1",
                    "session_id": "ses_scout",
                    "parent_id": parent,
                    "detail": action,
                    "durable_seq": 5
                }),
                "epoch_1",
            )
        };
        app.project_event(&task("ses_other", "question_asked"));
        assert!(!app.composer.dirty);
        let question = task("ses_lead", "question_asked");
        app.project_event(&question);
        assert!(app.composer.dirty);
        assert_eq!(question["data"]["parentID"], "ses_lead");
        assert_eq!(question["data"]["change"]["parentID"], "ses_lead");
        assert!(app.decisions.is_empty());
        let board = &app.rail_swarm.as_ref().unwrap().data;
        assert_eq!(board["nodes"][1]["state"], "waiting");
        app.project_event(&task("ses_lead", "lost"));
        let board = &app.rail_swarm.as_ref().unwrap().data;
        assert_eq!(board["nodes"][1]["state"], "lost");
    }

    #[test]
    fn desired_sessions_and_index_notice_normalization_cover_background_and_focused_targets() {
        let mut app = App::new(
            Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_active".into()),
        );
        app.child_answer_owner = Some(ChildAnswerOwner {
            epoch: "epoch_1".into(),
            session: "ses_active".into(),
            question: crate::composer::ChildQuestion {
                target: crate::composer::ChildTarget {
                    parent: "ses_active".into(),
                    child: "ses_child".into(),
                    question: "q_1".into(),
                },
                agent: "worker".into(),
                text: "Proceed?".into(),
            },
        });
        assert_eq!(
            desired_sessions(&app),
            BTreeSet::from(["ses_active".into(), "ses_child".into()])
        );

        let completed_notice = json!({
            "kind": "INDEX_NOTICE_SESSION_STATE",
            "session_id": "ses_bg",
            "state": "INDEX_SESSION_STATE_IDLE",
            "event_type": "session.execution.succeeded.1",
            "task_completed": true,
            "updated_ms": 500,
            "durable_seq": 9
        });
        assert!(is_index_notice(&completed_notice));
        let normalized = normalize_index_notice(&completed_notice, "epoch_1");
        assert_eq!(normalized["type"], "session.execution.succeeded");
        assert_eq!(normalized["data"]["sessionID"], "ses_bg");
        assert_eq!(normalized["data"]["taskCompleted"], true);
        assert_eq!(normalized["durable"]["aggregateID"], "ses_bg");
        assert_eq!(normalized["durable"]["seq"], 9);

        let global_form = json!({
            "kind": "INDEX_NOTICE_GLOBAL_FORM",
            "event_type": "form.created",
            "request_id": "frm_global",
            "title": "Confirm workspace",
            "directory": "/synthetic",
            "workspace_id": "wrk_1"
        });
        assert!(is_index_notice(&global_form));
        let normalized_form = normalize_index_notice(&global_form, "epoch_1");
        assert!(decision::location_form_changed(
            &normalized_form,
            &Location {
                directory: "/synthetic".into(),
                workspace_id: Some("wrk_1".into()),
            }
        ));
        assert_eq!(normalized_form["data"]["form"]["id"], "frm_global");
        assert_eq!(normalized_form["location"]["directory"], "/synthetic");
        assert_eq!(normalized_form["location"]["workspaceID"], "wrk_1");

        let legacy_event = json!({
            "type": "session.execution.started",
            "sourceEpoch": "epoch_1",
            "data": {"sessionID": "ses_active"}
        });
        assert!(!is_index_notice(&legacy_event));

        let status_running = json!({
            "kind": "INDEX_NOTICE_SESSION_STATE",
            "session_id": "ses_bg",
            "root_session_id": "ses_bg",
            "state": "INDEX_SESSION_STATE_RUNNING",
            "event_type": "session.status",
            "updated_ms": 501
        });
        let normalized_status = normalize_index_notice(&status_running, "epoch_1");
        assert_eq!(normalized_status["type"], "session.status");
        assert_eq!(normalized_status["data"]["status"]["type"], "busy");
        assert_eq!(normalized_status["data"]["rootSessionID"], "ses_bg");
    }

    #[test]
    fn switch_preserves_session_identity_staged_data_and_never_renders_stale_state_as_live() {
        let mut app = staged_prompt_app();
        app.online = true;
        app.fresh = true;
        app.epoch = "epoch_live".into();
        app.id = Some("ses_a".into());
        app.transcript.info = json!({
            "id": "ses_a",
            "title": "Alpha session",
            "location": {"directory": "/synthetic"},
            "agent": "God",
            "model": {"providerID": "p", "id": "m"}
        });
        app.draft.insert("keep alpha draft");
        app.list = vec![
            json!({"id": "ses_a", "title": "Alpha session", "time": {"updated": 10}}),
            json!({"id": "ses_b", "title": "Beta session", "time": {"updated": 20}}),
        ];
        if let Some(upload) = &mut app.upload {
            upload.session = "ses_a".into();
        }
        let staged_id = app.receipt.as_ref().unwrap().id.clone();

        app.switch("ses_b".into());
        assert_eq!(app.id.as_deref(), Some("ses_b"));
        assert!(!app.fresh);
        assert!(!app.can_write());
        let loading_frame = image_frame(&app);
        assert!(
            loading_frame.contains("Loading session…"),
            "{loading_frame}"
        );
        assert!(!loading_frame.contains("ready"), "{loading_frame}");
        assert!(!loading_frame.contains("Alpha session"), "{loading_frame}");

        let mismatched = json!({
            "sourceEpoch": "epoch_live",
            "session": {
                "id": "ses_a",
                "title": "Alpha session",
                "location": {"directory": "/synthetic"}
            },
            "watermark": {"aggregateID": "ses_a", "seq": 1},
            "messages": []
        });
        assert!(
            app.establish_snapshot(mismatched, "epoch_live", "ses_b")
                .is_err()
        );
        assert_eq!(app.id.as_deref(), Some("ses_b"));
        assert!(!app.fresh);

        let beta_snapshot = json!({
            "sourceEpoch": "epoch_live",
            "session": {
                "id": "ses_b",
                "title": "Beta session",
                "location": {"directory": "/synthetic"},
                "agent": "God",
                "model": {"providerID": "p", "id": "m"}
            },
            "watermark": {"aggregateID": "ses_b", "seq": 3},
            "messages": [
                {"id": "msg_b1", "type": "user", "text": "Hello beta", "time": {"created": 1000, "consumed": 1001}}
            ]
        });
        app.establish_snapshot(beta_snapshot, "epoch_live", "ses_b")
            .unwrap();
        let syncing_frame = image_frame(&app);
        assert!(
            syncing_frame.contains("Synchronizing session…"),
            "{syncing_frame}"
        );
        assert!(!syncing_frame.contains("ready"), "{syncing_frame}");

        app.establish_controls(SessionControls {
            pending: vec![],
            running: false,
        });
        assert!(app.fresh);
        assert!(app.can_write());
        let beta_frame = image_frame(&app);
        assert!(beta_frame.contains("ready"), "{beta_frame}");
        assert!(beta_frame.contains("Hello beta"), "{beta_frame}");

        app.switch("ses_a".into());
        assert_eq!(app.id.as_deref(), Some("ses_a"));
        assert!(!app.fresh);
        assert!(app.draft.text().contains("keep alpha draft"));
        let alpha_snapshot = json!({
            "sourceEpoch": "epoch_live",
            "session": {
                "id": "ses_a",
                "title": "Alpha session",
                "location": {"directory": "/synthetic"},
                "agent": "God",
                "model": {"providerID": "p", "id": "m"}
            },
            "watermark": {"aggregateID": "ses_a", "seq": 2},
            "messages": []
        });
        app.establish_snapshot(alpha_snapshot, "epoch_live", "ses_a")
            .unwrap();
        assert_eq!(
            app.receipt.as_ref().map(|receipt| receipt.id.as_str()),
            Some(staged_id.as_str())
        );

        crate::switcher::observe(
            &mut app,
            &normalize_index_notice(
                &json!({
                    "kind": "INDEX_NOTICE_SESSION_STATE",
                    "session_id": "ses_b",
                    "root_session_id": "ses_b",
                    "state": "INDEX_SESSION_STATE_RUNNING",
                    "event_type": "session.status",
                    "updated_ms": 1000
                }),
                "epoch_live",
            ),
        );
        crate::switcher::open(&mut app);
        let open_running = crate::switcher::options(&app, "", 1000);
        assert!(
            open_running
                .iter()
                .any(|option| option.title == "Beta session" && option.category == "Running")
        );

        app.disconnected("Connection lost · retaining this view and draft");
        assert!(!app.online);
        assert!(!app.fresh);
        assert_eq!(app.id.as_deref(), Some("ses_a"));
        assert!(app.draft.text().contains("keep alpha draft"));
        assert_eq!(
            app.receipt.as_ref().map(|receipt| receipt.id.as_str()),
            Some(staged_id.as_str())
        );
        let offline_switcher = crate::switcher::options(&app, "", 1000);
        assert!(
            offline_switcher
                .iter()
                .all(|option| option.category != "Running"),
            "disconnected switcher must not show stale Running as live"
        );
        app.modal = Modal::None;
        let offline_frame = image_frame(&app);
        assert!(offline_frame.contains("Reconnecting…"), "{offline_frame}");
        assert!(!offline_frame.contains("ready"), "{offline_frame}");

        app.online = true;
        let resync_frame = image_frame(&app);
        assert!(
            resync_frame.contains("Synchronizing session…"),
            "{resync_frame}"
        );
        assert!(!app.can_write());
        app.establish_controls(SessionControls {
            pending: vec![],
            running: false,
        });
        assert!(app.fresh);
        assert!(app.can_write());
        let recovered_frame = image_frame(&app);
        assert!(recovered_frame.contains("ready"), "{recovered_frame}");
    }

    #[test]
    fn returning_to_a_recent_session_shows_its_last_view_while_it_synchronizes() {
        let snapshot = |id: &str, title: &str, texts: &[&str], seq: u64| {
            json!({
                "sourceEpoch": "epoch_live",
                "session": {"id": id, "title": title, "location": {"directory": "/synthetic"}},
                "watermark": {"aggregateID": id, "seq": seq},
                "messages": texts.iter().enumerate().map(|(at, text)| json!({
                    "id": format!("msg_{id}_{at}"),
                    "type": "user",
                    "text": text,
                    "time": {"created": 1000 + at as u64, "consumed": 1001 + at as u64}
                })).collect::<Vec<_>>()
            })
        };
        let footer = |app: &App| {
            crate::view::frame(app, (110, 50))
                .lines
                .iter()
                .map(|line| line.text.clone())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let location = Location {
            directory: "/synthetic".into(),
            workspace_id: None,
        };
        let mut app = App::new(location.clone(), Selection::Home);
        app.online = true;
        app.epoch = "epoch_live".into();
        app.switch("ses_main".into());
        app.establish_snapshot(
            snapshot("ses_main", "Main session", &["Hello from main"], 4),
            "epoch_live",
            "ses_main",
        )
        .unwrap();
        app.establish_autonomy(json!({
            "revision": 3,
            "effective": {
                "permissions": "approve_for_me",
                "guardrails": "approve_for_me",
                "answers": "approve_for_me",
                "deferred": false
            }
        }));
        app.establish_controls(SessionControls {
            pending: vec![],
            running: false,
        });
        app.subagents = 2;
        app.shells = vec![shell::Shell {
            id: "sh_main".into(),
            owner: "ses_main".into(),
            label: "Main chat".into(),
            location: location.clone(),
            info: json!({"id": "sh_main", "command": "sleep 60", "status": "running"}),
        }];
        app.todos = vec![json!({"content": "Ship the fix", "status": "in_progress"})];
        let main = footer(&app);
        assert!(main.contains("Approve for me"), "{main}");
        assert!(main.contains("subagents 2"), "{main}");
        assert!(main.contains("shells 1"), "{main}");

        app.switch("ses_child".into());
        let child = footer(&app);
        assert!(child.contains("Loading session…"), "{child}");
        assert!(!child.contains("Hello from main"), "{child}");
        app.establish_snapshot(
            snapshot("ses_child", "Child session", &["Hello from child"], 2),
            "epoch_live",
            "ses_child",
        )
        .unwrap();

        app.switch("ses_main".into());
        let returned = footer(&app);
        assert!(returned.contains("Hello from main"), "{returned}");
        assert!(!returned.contains("Hello from child"), "{returned}");
        assert!(returned.contains("Approve for me"), "{returned}");
        assert!(!returned.contains("Unknown"), "{returned}");
        assert!(returned.contains("subagents 2"), "{returned}");
        assert!(returned.contains("shells 1"), "{returned}");
        assert!(returned.contains("Synchronizing session…"), "{returned}");
        assert!(!returned.contains("Loading session…"), "{returned}");
        assert_eq!(app.todos.len(), 1);
        assert!(!app.fresh);
        assert!(!app.can_write());

        app.establish_snapshot(
            snapshot(
                "ses_main",
                "Main session",
                &["Hello from main", "Newer main prompt"],
                6,
            ),
            "epoch_live",
            "ses_main",
        )
        .unwrap();
        app.establish_controls(SessionControls {
            pending: vec![],
            running: false,
        });
        let synced = footer(&app);
        assert!(synced.contains("Hello from main"), "{synced}");
        assert!(synced.contains("Newer main prompt"), "{synced}");
        assert!(synced.contains("ready"), "{synced}");

        app.disconnected("Connection lost · retaining this view and draft");
        let offline = footer(&app);
        assert!(offline.contains("Reconnecting…"), "{offline}");
        assert!(offline.contains("Newer main prompt"), "{offline}");
        assert!(offline.contains("Approve for me"), "{offline}");
        assert!(offline.contains("subagents 2"), "{offline}");
        assert!(offline.contains("shells 1"), "{offline}");
        app.online = true;

        for at in 0..VIEW_CACHE + 1 {
            app.switch(format!("ses_other_{at}"));
            app.establish_snapshot(
                snapshot(&format!("ses_other_{at}"), "Other", &["Other text"], 1),
                "epoch_live",
                &format!("ses_other_{at}"),
            )
            .unwrap();
        }
        assert!(app.views.len() <= VIEW_CACHE);
        app.switch("ses_main".into());
        let evicted = footer(&app);
        assert!(evicted.contains("Loading session…"), "{evicted}");
        assert!(!evicted.contains("Hello from main"), "{evicted}");

        app.switch("ses_other_8".into());
        app.bind_connection(location, "epoch_restarted");
        app.switch("ses_other_7".into());
        let restarted = footer(&app);
        assert!(restarted.contains("Loading session…"), "{restarted}");
    }

    #[test]
    fn openai_speed_picker_and_saved_specialty_session_preserve_identity_on_escape_and_send() {
        let size = (110, 50);
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_specialty".into()),
        );
        app.online = true;
        app.fresh = true;
        app.agents = vec![json!({"id":"build","name":"Build","mode":"primary","hidden":false})];
        app.providers = vec![json!({"id":"openai","name":"OpenAI"})];
        app.models = vec![
            json!({"providerID":"openai","id":"gpt-6.2-sol","name":"GPT-6.2 Sol","enabled":true,"time":{"released":2},"variants":[{"id":"high"}]}),
            json!({"providerID":"openai","id":"gpt-6.2-sol-fast","name":"GPT-6.2 Sol Fast","enabled":true,"time":{"released":2},"variants":[{"id":"low"}],"speed":{"base":"gpt-6.2-sol","tier":"fast"}}),
            json!({"providerID":"openai","id":"gpt-6.2-sol-ultrafast","name":"GPT-6.2 Sol Ultrafast","enabled":false,"time":{"released":2},"variants":[],"speed":{"base":"gpt-6.2-sol","tier":"ultrafast"}}),
        ];
        app.catalog.settle(
            true,
            Some(json!({"providerID":"openai","id":"gpt-6.2-sol"})),
        );
        let saved = json!({
            "providerID": "openai",
            "id": "gpt-6.2-sol-healthcare",
            "profile": "work",
            "variant": "high",
        });
        app.transcript.info = json!({
            "id": "ses_specialty",
            "agent": "build",
            "model": saved.clone(),
        });

        for c in "hello".chars() {
            app.edit(Key::Char(c), size);
        }
        assert!(matches!(app.edit(Key::Enter, size), Action::None));
        assert_eq!(app.draft.text(), "hello");
        assert_eq!(app.transcript.info["model"], saved);
        assert!(app.preferred_models.is_empty());
        assert!(
            app.actions
                .toast
                .as_ref()
                .unwrap()
                .message
                .contains("openai/gpt-6.2-sol-healthcare")
        );

        app.modal = Modal::Models {
            selected: 0,
            filter: Default::default(),
            stage: crate::model::Stage::List,
        };
        assert!(matches!(app.edit(Key::Enter, size), Action::None));
        assert!(matches!(
            app.modal,
            Modal::Models {
                stage: crate::model::Stage::Speed(_),
                ..
            }
        ));
        assert!(matches!(app.edit(Key::Escape, size), Action::None));
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(app.transcript.info["model"], saved);
        assert!(app.preferred_models.is_empty());

        app.modal = Modal::Models {
            selected: 0,
            filter: Default::default(),
            stage: crate::model::Stage::List,
        };
        assert!(matches!(app.edit(Key::Enter, size), Action::None));
        assert!(matches!(app.edit(Key::Down, size), Action::None));
        assert!(matches!(app.edit(Key::Enter, size), Action::None));
        assert!(matches!(
            app.modal,
            Modal::Models {
                stage: crate::model::Stage::Profile(_),
                ..
            }
        ));
    }

    #[test]
    fn uncertain_autonomy_reconciles_only_from_matching_authoritative_state() {
        let mut app = image_app("");
        app.id = Some("ses_owner".into());
        app.epoch = "source-one".into();
        app.autonomy = json!({"revision":7,"permissions":"manual"});
        let identity = Identity::Autonomy("ses_owner".into(), r#"{"permissions":"auto"}"#.into());
        app.track_autonomy_write(&identity);
        app.mark_autonomy_uncertain(&identity);
        app.status("Autonomy was not confirmed", true);
        let frame =
            |app: &App| crate::testing::encode(&view::frame(app, (110, 30)), (0, 0, 110, 30));
        assert!(frame(&app).contains("Autonomy was not confirmed"));

        app.reconcile_autonomy(&json!({"revision":6,"permissions":"auto"}));
        app.reconcile_autonomy(
            &json!({"revision":8,"permissions":"manual","effective":{"permissions":"auto"}}),
        );
        assert!(app.uncertain.contains(&identity));

        app.epoch = "source-two".into();
        let requested =
            json!({"revision":8,"permissions":"auto","effective":{"permissions":"manual"}});
        app.reconcile_autonomy(&requested);
        assert!(app.uncertain.contains(&identity));

        app.epoch = "source-one".into();
        app.id = Some("ses_other".into());
        app.reconcile_autonomy(&requested);
        assert!(app.uncertain.contains(&identity));

        app.id = Some("ses_owner".into());
        app.reconcile_autonomy(&requested);
        assert!(!app.uncertain.contains(&identity));
        assert!(app.auto_prompt.is_none());
        assert!(!frame(&app).contains("Autonomy was not confirmed"));
    }

    #[test]
    fn uncertain_autonomy_default_requires_current_source_and_requested_category() {
        let mut app = image_app("");
        let identity = Identity::AutonomyDefault("answers", "auto");
        app.track_autonomy_write(&identity);
        app.mark_autonomy_uncertain(&identity);
        assert!(app.read_autonomy_defaults);

        app.reconcile_autonomy_defaults(&json!({"permissions":"auto","answers":"manual"}));
        let source = std::mem::replace(&mut app.epoch, "different-source".into());
        let requested = json!({"permissions":"manual","answers":"auto"});
        app.reconcile_autonomy_defaults(&requested);
        assert!(app.uncertain.contains(&identity));

        app.epoch = source;
        app.reconcile_autonomy_defaults(&requested);
        assert!(!app.uncertain.contains(&identity));
    }

    #[test]
    fn parallel_session_sync_waits_for_snapshot_before_settling_controls() {
        let mut sync = SessionSync::default();
        let autonomy = json!({
            "mode": "normal",
            "permissions": "auto",
            "guardrails": "manual",
            "answers": "manual",
            "revision": 2,
            "effective": {
                "permissions": "auto",
                "guardrails": "manual",
                "answers": "manual",
                "deferred": false,
                "guardrailsEnabled": true,
            },
        });
        sync.controls = Some(Ok(SessionControls {
            pending: Vec::new(),
            running: true,
        }));
        sync.autonomy = Some(Ok(autonomy));
        assert!(sync.settlement().is_none());

        let mut app = App::new(
            Location {
                directory: "/workspace".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_child".into()),
        );
        assert!(app.autonomy.is_null());

        sync.snapshot = true;
        assert_eq!(
            sync.ready_autonomy()
                .and_then(|value| value["permissions"].as_str()),
            Some("auto")
        );
        let (autonomy, controls) = sync
            .settlement()
            .expect("sync should settle once snapshot, autonomy, and controls arrive")
            .unwrap();
        app.establish_autonomy(autonomy);
        assert_eq!(app.autonomy["permissions"], "auto");
        assert!(controls.running);
        assert!(sync.settlement().is_none());
    }

    #[test]
    fn ready_autonomy_is_available_before_controls_settle() {
        let mut sync = SessionSync::default();
        let autonomy = json!({
            "mode": "normal",
            "permissions": "auto",
            "guardrails": "auto",
            "answers": "auto",
            "revision": 1,
            "effective": {
                "permissions": "auto",
                "guardrails": "auto",
                "answers": "auto",
                "execution": "sandboxed",
                "deferred": false,
                "guardrailsEnabled": true,
            },
        });
        sync.autonomy = Some(Ok(autonomy));
        assert!(sync.ready_autonomy().is_none());
        sync.snapshot = true;
        assert_eq!(
            sync.ready_autonomy()
                .and_then(|value| value["permissions"].as_str()),
            Some("auto")
        );
        assert!(sync.settlement().is_none());
    }

    #[test]
    fn superseded_sync_cannot_receive_late_autonomy_or_control_replies() {
        let mut sync = Some(SessionSync {
            serial: 2,
            ..SessionSync::default()
        });
        assert!(SessionSync::accepts(&mut sync, 1).is_none());
        assert!(SessionSync::accepts(&mut sync, 2).is_some());
        sync = None;
        assert!(SessionSync::accepts(&mut sync, 2).is_none());
    }

    #[test]
    fn local_switch_target_and_warm_composer_carry_across_parent_and_child() {
        let location = Location {
            directory: "/workspace".into(),
            workspace_id: None,
        };
        let mut app = App::new(location.clone(), Selection::Exact("ses_parent".into()));
        app.online = true;
        app.fresh = true;
        app.agents = vec![
            json!({"id": "god", "name": "God", "mode": "primary", "hidden": false}),
            json!({"id": "explore", "name": "Explore", "mode": "subagent", "hidden": false}),
        ];
        app.models = vec![json!({"providerID": "test", "id": "m1", "name": "Model 1"})];
        app.transcript.info = json!({
            "id": "ses_parent",
            "title": "Main chat",
            "agent": "god",
            "model": {"providerID": "test", "id": "m1"},
            "location": {"directory": "/workspace"},
        });
        crate::composer::apply(
            &mut app,
            crate::composer::Outcome::Tasks(
                "ses_parent".into(),
                true,
                0,
                Ok((
                    json!({
                        "data": [
                            {
                                "sessionID": "ses_child_1",
                                "parentID": "ses_parent",
                                "agent": "explore",
                                "description": "Inspect code",
                                "model": {"providerID": "test", "id": "m1"},
                                "state": "running",
                            },
                            {
                                "sessionID": "ses_child_2",
                                "parentID": "ses_parent",
                                "agent": "worker",
                                "description": "Run checks",
                                "state": "running",
                            }
                        ],
                        "summary": {"total": 2, "active": 2},
                        "cursor": {},
                    }),
                    BTreeMap::from([("ses_child_1".into(), 0.8)]),
                )),
            ),
        );

        let child_preview = local_switch_target(&app, "ses_child_1", &location)
            .expect("child task should resolve locally without session.get")
            .expect("child preview should be seeded from task metadata");
        assert_eq!(wire::field(&child_preview, "agent"), Some("explore"));
        assert_eq!(wire::field(&child_preview, "parentID"), Some("ses_parent"));

        app.switch("ses_child_1".into());
        app.session_preview = Some(child_preview);
        assert!(app.composer.page.is_some());
        assert!(crate::composer::siblings(&app, 110).is_some());
        let child_identity = view::session_identity(&app);
        assert_eq!(
            child_identity.agent.as_ref().map(|(name, _)| name.as_str()),
            Some("Explore")
        );
        assert_eq!(child_identity.model.as_deref(), Some("test/Model 1"));

        let sibling_preview = local_switch_target(&app, "ses_child_2", &location)
            .expect("sibling task should resolve locally from warm composer page")
            .expect("sibling preview should be populated");
        assert_eq!(wire::field(&sibling_preview, "agent"), Some("worker"));

        let parent_preview = local_switch_target(&app, "ses_parent", &location)
            .expect("parent should resolve locally without session.get")
            .expect("parent preview should be restored from saved previews");
        assert_eq!(wire::field(&parent_preview, "agent"), Some("god"));

        app.switch("ses_parent".into());
        app.session_preview = Some(parent_preview);
        assert!(app.composer.page.is_some());
        assert_eq!(app.subagents, 2);
        let parent_identity = view::session_identity(&app);
        assert_eq!(
            parent_identity
                .agent
                .as_ref()
                .map(|(name, _)| name.as_str()),
            Some("God")
        );
    }

    #[test]
    fn ephemeral_deltas_do_not_overflow_sync_backlog_into_resync_loop() {
        let mut backlog = Backlog::default();
        for ordinal in 0..(EVENT_LIMIT * 2) {
            backlog.hold(json!({
                "type": "session.text.delta",
                "data": {"sessionID": "ses_child", "ordinal": ordinal, "delta": "chunk"}
            }));
        }
        let durable = json!({
            "type": "session.step.ended",
            "durable": {"aggregateID": "ses_child", "seq": 42},
            "data": {"sessionID": "ses_child"}
        });
        backlog.hold(durable.clone());
        let released = backlog
            .release()
            .expect("ephemeral deltas must not trigger a backlog gap");
        assert_eq!(released.len(), EVENT_LIMIT + 1);
        assert_eq!(released.last(), Some(&durable));
    }
}

#[cfg(test)]
mod render_telemetry_tests {
    use super::RenderTelemetry;
    use std::time::{Duration, Instant};

    #[test]
    fn requires_consent_and_a_free_rate_limited_slot() {
        let now = Instant::now();
        let mut telemetry = RenderTelemetry::default();
        assert!(!telemetry.ready(false, now));
        assert!(telemetry.ready(true, now));
        telemetry.pending = true;
        assert!(!telemetry.ready(true, now));
        telemetry.pending = false;
        telemetry.next = Some(now + Duration::from_secs(60));
        assert!(!telemetry.ready(true, now + Duration::from_secs(59)));
        assert!(telemetry.ready(true, now + Duration::from_secs(60)));
        assert!(!telemetry.ready(false, now + Duration::from_secs(60)));
    }

    #[test]
    fn reconnect_backoff_scales_and_jitters_within_bounds() {
        assert_eq!(super::reconnect_backoff_with(0, 0), super::RECONNECT);
        assert_eq!(
            super::reconnect_backoff_with(0, 10_000),
            super::RECONNECT + super::RECONNECT / 4
        );
        assert_eq!(
            super::reconnect_backoff_with(10, 0),
            super::MAX_RECONNECT_BACKOFF
        );
        assert_eq!(
            super::reconnect_backoff_with(10, 10_000),
            super::MAX_RECONNECT_BACKOFF + super::MAX_RECONNECT_BACKOFF / 4
        );
    }
}
