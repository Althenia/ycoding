use super::{Action, App, Modal};
use crate::{
    palette::Command,
    switcher,
    tool_page::{Kind, Page},
};

pub(crate) const SCREENS: &[(&str, &str, &str)] = &[
    ("sessions", "Session library", "Workspace"),
    ("projects", "Projects", "Workspace"),
    ("project", "Project overview", "Workspace"),
    ("members", "Project members", "Workspace"),
    ("newproject", "Create project", "Workspace"),
    ("projectsettings", "Project settings", "Workspace"),
    ("spaces", "Workspaces", "Workspace"),
    ("location", "Chat location", "Workspace"),
    ("directory", "Change directory", "Workspace"),
    ("manage", "Manage session", "Conversation"),
    ("archive", "Archived sessions", "Conversation"),
    ("rename", "Rename session", "Conversation"),
    ("fork", "Fork session", "Conversation"),
    ("newfork", "New fork", "Conversation"),
    ("share", "Share session", "Conversation"),
    ("move", "Move session", "Conversation"),
    ("export", "Export transcript", "Conversation"),
    ("find", "Find in conversation", "Conversation"),
    ("message", "Message actions", "Conversation"),
    ("editor", "Draft editor", "Conversation"),
    ("attach", "Attach context", "Conversation"),
    ("mention", "Mention", "Conversation"),
    ("more", "More tools", "Conversation"),
    ("prompt", "Generate prompt", "Conversation"),
    ("suggest", "Suggested reply", "Conversation"),
    ("stash", "Stashed drafts", "Conversation"),
    ("side", "Side chats", "Conversation"),
    ("btw", "Side chat", "Conversation"),
    ("pending", "Pending prompts", "Conversation"),
    ("retry", "Recover draft", "Conversation"),
    ("goal", "Autonomous goal", "Conversation"),
    ("setgoal", "Set autonomous goal", "Conversation"),
    ("terminal", "Session terminal", "Conversation"),
    ("team", "Team & shells", "Team & work"),
    ("tasks", "Running tasks", "Team & work"),
    ("swarm", "Swarm", "Team & work"),
    ("office", "Office", "Team & work"),
    ("subagents", "Subagents", "Team & work"),
    ("agent", "Agent details", "Team & work"),
    ("shells", "Shells", "Team & work"),
    ("shellarchive", "Archived shells", "Team & work"),
    ("shell", "Shell output", "Team & work"),
    ("tool", "Tool details", "Team & work"),
    ("changes", "Captured changes", "Team & work"),
    ("diff", "Compare revisions", "Team & work"),
    ("files", "Files & artifacts", "Team & work"),
    ("artifacts", "Artifacts", "Team & work"),
    ("artifact", "Artifact viewer", "Team & work"),
    ("image", "Image viewer", "Team & work"),
    ("answer", "Interactive answer", "Team & work"),
    ("undo", "Undo changes?", "Team & work"),
    ("reviews", "Pending decisions", "Review & decisions"),
    ("decisions", "Decision history", "Review & decisions"),
    ("autonomy", "Autonomy", "Review & decisions"),
    ("approve", "Allow this edit?", "Review & decisions"),
    ("guard", "Guardrail review", "Review & decisions"),
    ("question", "Choose a target", "Review & decisions"),
    ("form", "Answer form", "Review & decisions"),
    ("settled", "Decision receipt", "Review & decisions"),
    (
        "delete",
        "Delete session permanently?",
        "Review & decisions",
    ),
    ("unlink", "Remove from workspace?", "Review & decisions"),
    ("remove", "Remove project?", "Review & decisions"),
    ("discard", "Discard this draft?", "Review & decisions"),
    ("stop", "Stop this task?", "Review & decisions"),
    ("restore", "Restore three files?", "Review & decisions"),
    ("exit", "Leave YCoding?", "Review & decisions"),
    ("meet", "Meetings", "Meetings & voice"),
    ("live", "Live meeting", "Meetings & voice"),
    ("meetmenu", "Meeting controls", "Meetings & voice"),
    ("source", "Audio source", "Meetings & voice"),
    ("link", "Join meeting", "Meetings & voice"),
    ("transcript", "Live transcript", "Meetings & voice"),
    ("notes", "Meeting notes", "Meetings & voice"),
    ("activity", "Meeting activity", "Meetings & voice"),
    ("speech", "Speech", "Meetings & voice"),
    ("ask", "Ask about meeting", "Meetings & voice"),
    ("end", "End meeting?", "Meetings & voice"),
    ("recaps", "Meeting history", "Meetings & voice"),
    ("recap", "Meeting recap", "Meetings & voice"),
    (
        "meetingactions",
        "Review meeting actions",
        "Meetings & voice",
    ),
    ("voice", "Voice conversation", "Meetings & voice"),
    ("voicemenu", "Voice controls", "Meetings & voice"),
    ("control", "Live control", "Meetings & voice"),
    ("browser", "Isolated browser", "Meetings & voice"),
    ("chrome", "Connect Chrome", "Meetings & voice"),
    ("usage", "Usage", "Insights"),
    ("cost", "Model costs", "Insights"),
    ("quota", "Provider quotas", "Insights"),
    ("incidents", "Incidents", "Insights"),
    ("incident", "Incident details", "Insights"),
    ("context", "Context window", "Insights"),
    ("recall", "Cue & Recall", "Insights"),
    ("memory", "Session memory", "Insights"),
    ("summary", "Conversation summary", "Insights"),
    ("monitor", "Runtime monitor", "Insights"),
    ("models", "Model picker", "Tools & connections"),
    ("variants", "Model variant", "Tools & connections"),
    ("profile", "Model profile", "Tools & connections"),
    ("providers", "Provider registry", "Tools & connections"),
    ("agents", "Agent picker", "Tools & connections"),
    ("skills", "Skills", "Tools & connections"),
    ("skill", "Skill details", "Tools & connections"),
    ("sessionSkills", "Session skills", "Tools & connections"),
    ("mcp", "MCP servers", "Tools & connections"),
    ("connect", "Connect integration", "Tools & connections"),
    ("plugins", "Plugins", "Tools & connections"),
    ("dots", "Dots connection", "Tools & connections"),
    ("threads", "Dot threads", "Tools & connections"),
    ("thread", "Dot thread", "Tools & connections"),
    ("system", "System overview", "Tools & connections"),
    ("machines", "Machine manager", "Tools & connections"),
    ("remote", "Remote connection", "Tools & connections"),
    ("start", "Start YCoding", "Tools & connections"),
    ("pair", "Pair a device", "Tools & connections"),
    ("account", "Account & devices", "Tools & connections"),
    ("signin", "Sign in", "Tools & connections"),
    ("invite", "Workspace invitation", "Tools & connections"),
    ("code", "Manual sign-in", "Tools & connections"),
    ("status", "Connection status", "Tools & connections"),
    ("debug", "Diagnostics", "Tools & connections"),
    ("scrap", "Debug log", "Tools & connections"),
    ("update", "Update YCoding", "Tools & connections"),
    ("repair", "Runtime recovery", "Tools & connections"),
    ("settings", "Settings", "Preferences"),
    ("setappearance", "Appearance", "Preferences"),
    ("setworkspace", "Workspace", "Preferences"),
    ("setnotifications", "Notifications", "Preferences"),
    ("setshortcuts", "Keyboard shortcuts", "Preferences"),
    ("setoffice", "Office layout", "Preferences"),
    ("setmodels", "Models & providers", "Preferences"),
    ("setagents", "Agents & skills", "Preferences"),
    ("setvoice", "Voice & audio", "Preferences"),
    ("setmeet", "Meeting defaults", "Preferences"),
    ("setcontrol", "Live control settings", "Preferences"),
    ("setmachine", "Machine & pairing", "Preferences"),
    ("setintegrations", "Integrations", "Preferences"),
    ("setprivacy", "Privacy & permissions", "Preferences"),
    ("setapp", "App & diagnostics", "Preferences"),
    ("setaccount", "Profile & devices", "Preferences"),
    ("themes", "Theme", "Preferences"),
    ("binding", "Edit shortcut", "Preferences"),
    ("help", "Keyboard guide", "Reference"),
    ("docs", "Documentation", "Reference"),
    ("components", "Component library", "Reference"),
    ("buttons", "Actions & feedback", "Reference"),
    ("inputs", "Inputs & selectors", "Reference"),
    ("recovery", "Loading & recovery", "Reference"),
    ("overlays", "Overlays & sheets", "Reference"),
    ("composers", "Composer states", "Reference"),
    ("motion", "Type & motion", "Reference"),
    ("blocks", "Transcript blocks", "Reference"),
    ("charts", "Signals & charts", "Reference"),
    ("farewell", "Session closed", "Reference"),
];

mod conversation;
mod insights;
mod meeting;
#[cfg(test)]
mod overlay_tests;
mod preferences;
pub(crate) use preferences::preference_id;
mod presentation;
mod reference;
pub(crate) mod transfer;
mod work;

use crate::{
    atelier, decision,
    keymap::SelectAction,
    pages::PageId,
    terminal::{Editor, Key},
    wire::field,
};
use serde_json::{Value, json};
use std::{ops::Range, time::Instant};
use ycoding_client::Location;

pub(crate) fn title(id: &str) -> &'static str {
    SCREENS
        .iter()
        .find(|row| row.0 == id)
        .map_or("YCoding", |row| row.1)
}

pub(crate) fn fingerprint(bytes: &[u8]) -> String {
    use std::hash::Hasher;
    let mut hash = std::hash::DefaultHasher::new();
    hash.write(bytes);
    format!("{:016x}", hash.finish())
}

impl Kind {
    pub(crate) fn destination(self) -> &'static str {
        match self {
            Self::Attach => "attach",
            Self::More => "more",
            Self::Location => "location",
            Self::Manage => "manage",
            Self::Goal => "goal",
            Self::Profile => "profile",
            Self::ToolDetails => "tool",
            Self::Recall => "recall",
            Self::SideChats => "side",
            Self::VoiceMenu => "voicemenu",
            Self::MeetingMenu => "meetmenu",
            Self::Destination(id) => id,
        }
    }
}

fn scoped(id: &str) -> bool {
    matches!(
        id,
        "manage"
            | "rename"
            | "fork"
            | "newfork"
            | "share"
            | "move"
            | "export"
            | "find"
            | "message"
            | "suggest"
            | "side"
            | "btw"
            | "pending"
            | "retry"
            | "goal"
            | "terminal"
            | "team"
            | "subagents"
            | "agent"
            | "shellarchive"
            | "shell"
            | "tool"
            | "changes"
            | "artifacts"
            | "artifact"
            | "image"
            | "answer"
            | "undo"
            | "reviews"
            | "decisions"
            | "approve"
            | "guard"
            | "question"
            | "form"
            | "settled"
            | "delete"
            | "unlink"
            | "discard"
            | "stop"
            | "restore"
            | "control"
            | "browser"
            | "context"
            | "recall"
            | "memory"
            | "summary"
            | "sessionSkills"
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Origin {
    session: Option<String>,
    location: Location,
    epoch: String,
}

impl Origin {
    fn capture(app: &App) -> Self {
        Self {
            session: app.id.clone(),
            location: app.location.clone(),
            epoch: app.backend_epoch().to_owned(),
        }
    }

    fn current(&self, app: &App) -> bool {
        self.session == app.id
            && self.location == app.location
            && self.epoch == app.backend_epoch()
            && self
                .session
                .as_deref()
                .is_none_or(|id| !switcher::suppressed(app, id))
    }

    fn verified<'a>(&'a self, app: &App) -> Result<&'a str, &'static str> {
        if !self.current(app) {
            return Err("This Session or runtime changed. Choose the Session again.");
        }
        let id = self.session.as_deref().ok_or("Choose a Session")?;
        if !app.online {
            return Err("Offline · reconnect before continuing.");
        }
        let info = &app.transcript.info;
        if !app.fresh || field(info, "id") != Some(id) || self.epoch.is_empty() {
            return Err("Loading Session · wait for the current record.");
        }
        if super::session_location(info).as_ref() != Some(&self.location)
            || info["time"]["archived"].is_number()
            || switcher::is_removed(info)
        {
            return Err("This Session is no longer available here. Choose a Session.");
        }
        Ok(id)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Review {
    Archive,
    Unlink,
    Delete,
    Discard(Option<super::DraftTarget>),
    Exit,
    Control(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Draft,
    Text,
    Filter,
    Specimen,
    Search,
    Criteria,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Device {
    Microphone,
    Output,
}

enum Inspection {
    Detail(String),
    Device(Device),
}

#[derive(Clone, Debug, PartialEq)]
enum Do {
    Open(&'static str),
    Command(Command),
    Account(crate::account::Start),
    Preferences(PageId),
    Advanced,
    Shortcut(atelier::Intent),
    Finder,
    Back,
    Choose,
    Inspect(Option<Device>),
    Edit(Field),
    Preference(&'static [&'static str], Value),
    Theme(&'static str, &'static str),
    Specimen(usize),
    Review(Review),
    Confirm(Review),
    Transfer(transfer::Intent),
    Chat(conversation::Intent),
    Work(work::Intent),
    Insights(insights::Intent),
    Meeting(meeting::Intent),
}

struct Row {
    label: String,
    value: String,
    description: String,
    action: Do,
    identity: String,
}

impl Row {
    fn new(label: impl Into<String>, value: impl Into<String>, action: Do) -> Self {
        let label = label.into();
        let identity = format!(
            "{}:{}",
            fingerprint(label.as_bytes()),
            fingerprint(format!("{action:?}").as_bytes())
        );
        Self {
            label,
            value: value.into(),
            description: String::new(),
            action,
            identity,
        }
    }

    fn link(label: impl Into<String>, value: impl Into<String>, id: &'static str) -> Self {
        Self::new(label, value, Do::Open(id))
    }

    fn go(id: &'static str) -> Self {
        Self::link(title(id), "Open", id)
    }

    fn command(label: impl Into<String>, value: impl Into<String>, command: Command) -> Self {
        Self::new(label, value, Do::Command(command))
    }

    fn fact(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self::new(label, value, Do::Inspect(None))
    }

    fn describe(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    fn key(mut self, id: impl Into<String>) -> Self {
        self.identity = id.into();
        self
    }
}

struct Content {
    note: String,
    rows: Vec<Row>,
    gate: Option<&'static str>,
}

impl Content {
    fn new(note: impl Into<String>, rows: impl Into<Vec<Row>>) -> Self {
        Self {
            note: note.into(),
            rows: rows.into(),
            gate: None,
        }
    }

    fn gate(title: &'static str, note: impl Into<String>, rows: impl Into<Vec<Row>>) -> Self {
        Self {
            note: note.into(),
            rows: rows.into(),
            gate: Some(title),
        }
    }

    fn choose() -> Self {
        Self::new(
            "No Session selected",
            [Row::new("Choose a Session", "Open library", Do::Choose)
                .describe("Select the conversation to work with. Your current draft stays here.")],
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Hit {
    Row(usize),
    Control(Do),
    Editor,
}

struct Area {
    row: usize,
    cols: Range<usize>,
    hit: Hit,
}

pub(crate) struct Detail {
    id: &'static str,
    origin: Origin,
    selected: usize,
    selected_key: Option<String>,
    edit: Option<Field>,
    text: Editor,
    previous: Option<Editor>,
    query: Editor,
    prefixed: Option<Instant>,
    notice: Option<(String, bool)>,
    inspect: Option<Inspection>,
    review: Option<Review>,
    sample: reference::Sample,
    transfer: transfer::State,
    chat: conversation::State,
    meeting: meeting::State,
    work: work::State,
    skill: Option<String>,
    scroll: usize,
}

fn actions_goal(app: &App) -> Option<&str> {
    let request = &app.autonomy["goalRequest"];
    if matches!(field(request, "status"), Some("accepted" | "generating")) {
        field(request, "text")
    } else {
        field(&app.autonomy["goal"], "text")
    }
}

impl Detail {
    fn new(app: &App, id: &'static str) -> Self {
        let mut text = Editor::default();
        let value = match id {
            "rename" => field(app.session_info(), "title"),
            "setgoal" => actions_goal(app),
            "directory" => Some(app.session_directory()),
            _ => None,
        };
        if let Some(value) = value {
            text.insert(value);
        }
        let review = match id {
            "delete" => Some(Review::Delete),
            "unlink" => Some(Review::Unlink),
            "discard" => Some(Review::Discard(app.discard_target())),
            "exit" => Some(Review::Exit),
            _ => None,
        };
        Self {
            id,
            origin: Origin::capture(app),
            selected: 0,
            selected_key: None,
            edit: None,
            text,
            previous: None,
            query: Editor::default(),
            prefixed: None,
            notice: None,
            inspect: None,
            review,
            sample: Default::default(),
            transfer: Default::default(),
            chat: conversation::State::new(app, id),
            meeting: meeting::State::new(app),
            work: Default::default(),
            skill: None,
            scroll: 0,
        }
    }

    pub(crate) fn title(&self) -> &'static str {
        title(self.id)
    }

    pub(crate) fn editing(&self) -> bool {
        self.edit.is_some() || self.inspection_open() || self.transfer.owns_keys()
    }

    fn inspection_open(&self) -> bool {
        self.inspect.is_some() || self.sample.overlay.is_some()
    }

    fn close_inspection(&mut self) {
        self.inspect = None;
        self.sample.overlay = None;
        self.scroll = 0;
        self.prefixed = None;
    }

    fn filtered(&self, app: &App) -> Content {
        let mut content = self.content(app);
        if self.edit == Some(Field::Filter) {
            let query = self.query.text().trim().to_lowercase();
            if !query.is_empty() {
                content.rows.retain(|row| {
                    [&row.label, &row.value, &row.description]
                        .iter()
                        .any(|text| text.to_lowercase().contains(&query))
                });
            }
        }
        content
    }

    fn index(&self, rows: &[Row]) -> usize {
        self.selected_key
            .as_ref()
            .and_then(|key| rows.iter().position(|row| row.identity == *key))
            .unwrap_or(self.selected)
            .min(rows.len().saturating_sub(1))
    }

    fn select(&mut self, rows: &[Row], at: usize) {
        self.selected = at.min(rows.len().saturating_sub(1));
        self.selected_key = rows.get(self.selected).map(|row| row.identity.clone());
        self.scroll = 0;
        self.notice = None;
    }

    fn reset(&mut self) {
        self.select(&[], 0);
        self.edit = None;
        self.close_inspection();
    }

    fn fail(&mut self, message: impl Into<String>) {
        self.notice = Some((message.into(), true));
    }

    fn content(&self, app: &App) -> Content {
        if scoped(self.id)
            && app.id.is_none()
            && !matches!(self.review, Some(Review::Discard(Some(_))))
        {
            return Content::choose();
        }
        if !self.origin.current(app) {
            return if scoped(self.id) {
                Content::new(
                    "Session or connection changed",
                    [Row::new("Choose a Session", "Reload", Do::Choose)],
                )
            } else {
                Content::new("Connection changed", [Row::new("Return", "Esc", Do::Back)])
            };
        }
        if let Some(review) = &self.review {
            return self.confirmation(app, review);
        }
        match self.id {
            "share" | "export" => self.transfer.content(self, app),
            "settings" | "setappearance" | "setworkspace" | "setnotifications" | "setshortcuts"
            | "setoffice" | "setmodels" | "setagents" | "setvoice" | "setmeet" | "setcontrol"
            | "setmachine" | "setintegrations" | "setprivacy" | "setapp" | "setaccount"
            | "themes" | "binding" => preferences::content(self, app),
            "help" | "docs" | "components" | "buttons" | "inputs" | "recovery" | "overlays"
            | "composers" | "motion" | "blocks" | "charts" | "farewell" => {
                reference::content(self, app)
            }
            "meet" | "live" | "meetmenu" | "source" | "link" | "transcript" | "notes"
            | "activity" | "speech" | "ask" | "end" | "recaps" | "recap" | "meetingactions"
            | "voice" | "voicemenu" | "control" | "browser" | "chrome" => {
                meeting::content(self, app)
            }
            "project" | "members" | "newproject" | "projectsettings" | "location" | "directory"
            | "manage" | "rename" | "fork" | "newfork" | "move" | "find" | "message" | "editor"
            | "attach" | "mention" | "more" | "prompt" | "suggest" | "stash" | "btw" | "retry"
            | "setgoal" | "remove" => conversation::content(self, app),
            "team" | "tasks" | "subagents" | "agent" | "shells" | "shellarchive" | "shell"
            | "changes" | "diff" | "artifacts" | "artifact" | "image" | "answer" | "undo"
            | "reviews" | "decisions" | "autonomy" | "approve" | "guard" | "question" | "form"
            | "settled" | "stop" | "restore" => work::content(self, app),
            _ => insights::content(self, app),
        }
    }
}

impl App {
    pub(crate) fn visible_destination(&self) -> Option<&'static str> {
        use crate::project_views::View;
        use crate::services::Dialog;
        if self.more_tools.is_some() {
            return Some("more");
        }
        if self.message_menu.is_some() {
            return Some("message");
        }
        if let Some(prompt) = self.actions.prompt.as_ref() {
            return Some(match prompt.form {
                crate::actions::Form::Goal => "setgoal",
                crate::actions::Form::Rename => "rename",
            });
        }
        if self.actions.fork.is_some() {
            return Some("fork");
        }
        if let Some(id) = crate::drafting::visible(self)
            .or_else(|| crate::history::visible(self))
            .or_else(|| crate::skills::visible(self))
        {
            return Some(id);
        }
        if crate::navigate::engaged(self) {
            return Some("stash");
        }
        Some(match &self.modal {
            Modal::Tool(page) => page.kind.destination(),
            Modal::Sessions(_) if switcher::heading(self) == "Archived sessions" => "archive",
            Modal::Sessions(_) => "sessions",
            Modal::Projects(page) => match page.view {
                View::List => "projects",
                View::New => "newproject",
                View::Home => "project",
                View::Members => "members",
                View::Settings => "projectsettings",
            },
            Modal::Workspaces(_) => "spaces",
            Modal::Files(page) => page.destination(),
            Modal::Undo(_) => "undo",
            Modal::Scrap => "scrap",
            Modal::Shortcuts(_) => "binding",
            Modal::Agents(_) => "agents",
            Modal::Mcp(_) => "mcp",
            Modal::Approval(_) => "autonomy",
            Modal::Models { .. } => "models",
            Modal::Terminals(_) => "terminal",
            Modal::Shells(_) => "shells",
            Modal::ShellOutput { .. } => "shell",
            Modal::Changes { .. } => "changes",
            Modal::DotThreads(_) => "threads",
            Modal::Decisions(_) => "reviews",
            Modal::DecisionHistory(_) => "decisions",
            Modal::Decision => self
                .decision_draft
                .as_ref()
                .map_or("reviews", |draft| decision_id(&draft.request)),
            Modal::Pending(_) | Modal::PendingEdit => "pending",
            Modal::Help | Modal::Keys(_) => "help",
            Modal::MemberExecution { .. } => "members",
            Modal::Update(_) => "update",
            Modal::Context(_) => "context",
            Modal::SessionMemory(_) => "memory",
            Modal::Attachments(_) | Modal::AttachmentLoading(_) => "attach",
            Modal::Image(_) => "image",
            Modal::Answer(_) => "answer",
            Modal::Chrome(_) => "chrome",
            Modal::Voice => "voice",
            Modal::Interaction => "control",
            Modal::Swarm(page) if page.is_office() => "office",
            Modal::Swarm(_) => "swarm",
            Modal::Operations(page) => page.destination(),
            Modal::Meeting => self.meeting.destination(),
            Modal::Usage(page) => page.destination(),
            Modal::Service(dialog) => match dialog.as_ref() {
                Dialog::Status(_) => "status",
                Dialog::Monitor(_) => "monitor",
                Dialog::Plugins(_) => "plugins",
                Dialog::Debug { .. } => "debug",
                Dialog::Settings { .. } => "settings",
                Dialog::Dots(_) => "dots",
                Dialog::Pair(_) => "pair",
                Dialog::Account(page) => page.destination(),
                Dialog::Controls(page) => page.destination(),
                Dialog::Manage(page) => match page.view {
                    crate::manage::View::Overview => "system",
                    crate::manage::View::Machines => "machines",
                },
                Dialog::IsolatedBrowser(_) => "browser",
                Dialog::Connect(_) => "connect",
                Dialog::States(_) | Dialog::Examples(_) => "components",
            },
            Modal::None if self.dot_thread.is_some() => "thread",
            Modal::None | Modal::Commands(_) => return None,
        })
    }

    pub(super) fn open_destination(&mut self, id: &str) -> Action {
        let Some(&(id, _, _)) = SCREENS.iter().find(|row| row.0 == id) else {
            self.status("Screen not found", true);
            return Action::None;
        };
        if scoped(id)
            && self
                .id
                .as_deref()
                .is_none_or(|session| switcher::suppressed(self, session))
        {
            return self.detail(id);
        }
        match id {
            "sessions" => self.run(Command::Sessions),
            "archive" => {
                switcher::open_archive(self);
                Action::List
            }
            "projects" => self.run(Command::Projects),
            "spaces" => self.run(Command::Workspaces),
            "pending" => self.run(Command::Pending),
            "terminal" => self.run(Command::Terminals),
            "team" => self.run(Command::Team),
            "tasks" if self.online => self.run(Command::Running),
            "subagents" => {
                let mut page = crate::operations::Page::open(crate::operations::View::Tasks);
                page.filtered(1);
                self.modal = Modal::Operations(Box::new(page));
                Action::None
            }
            "swarm" => self.run(Command::Swarm),
            "office" => {
                self.open_office();
                Action::None
            }
            "shells" if self.id.is_some() => self.run(Command::Shells),
            "changes" => self.run(Command::Changes),
            "files" => self.run(Command::Files),
            "answer" if crate::answer::open(self) => Action::None,
            "side" => {
                let action = self.open_tool_page(Kind::SideChats);
                self.composer.tab = Some(crate::composer::Tab::SideChats);
                action
            }
            "goal" => self.open_tool_page(Kind::Goal),
            "tool" => self.open_tool_page(Kind::ToolDetails),
            "recall" => self.open_tool_page(Kind::Recall),
            "profile" => self.open_tool_page(Kind::Profile),
            "autonomy" => self.run(Command::Approval),
            "decisions" => self.run(Command::DecisionHistory),
            "reviews" => self.run(Command::Reviews),
            "browser" if self.online && self.fresh => self.run(Command::IsolatedBrowser),
            "chrome" => self.run(Command::Chrome),
            "usage" | "incidents" => self.usage_destination(id),
            "quota" | "cost" if self.online => self.usage_destination(id),
            "context" if self.online && self.fresh => self.run(Command::Context),
            "monitor" if self.online => {
                let next = crate::services::open_monitor(self);
                self.service(next)
            }
            "models" => self.run(Command::Models),
            "agents" => self.run(Command::Agents),
            "sessionSkills" if self.online && self.fresh => self.run(Command::SessionSkills),
            "mcp" => self.run(Command::Mcp),
            "connect" => self.run(Command::Connect),
            "plugins" => self.run(Command::Plugins),
            "dots" => self.run(Command::Dots),
            "threads" => self.run(Command::DotThreads),
            "system" => self.run(Command::Overview),
            "status" => self.run(Command::Status),
            "debug" => self.run(Command::Debug),
            "start" => self.run(Command::StartSource),
            "binding" => {
                self.modal = Modal::Shortcuts(Default::default());
                Action::None
            }
            _ => self.detail(id),
        }
    }

    fn usage_destination(&mut self, id: &str) -> Action {
        let Action::Usage(mut requests) = self.run(Command::Usage) else {
            return Action::None;
        };
        if let Modal::Usage(usage) = &mut self.modal {
            requests.extend(usage.open_destination(id));
        }
        Action::Usage(requests)
    }

    pub(super) fn open_voice_input(&mut self) -> Action {
        let action = self.show_destination("setvoice");
        let input = Device::Microphone.row(self);
        if let Modal::Tool(page) = &mut self.modal
            && let Some(detail) = page.detail.as_deref_mut().filter(|d| d.id == "setvoice")
        {
            detail.selected_key = Some(input.identity);
            detail.inspect = Some(Inspection::Device(Device::Microphone));
            detail.scroll = 0;
        }
        action
    }

    fn detail(&mut self, id: &'static str) -> Action {
        let mut page = Page::open(Kind::Destination(id));
        let mut detail = Detail::new(self, id);
        let action = match id {
            "location" => Action::List,
            "remote" | "machines" | "account" | "pair" if self.online => {
                Action::Service(self.services.remote.refresh())
            }
            "scrap" if self.online => Action::Service(vec![crate::services::Request::Diagnostics]),
            "shell" | "stop" if self.online && detail.origin.verified(self).is_ok() => {
                Action::Shells
            }
            "directory" if self.online => detail.folder_read(self),
            "settled" if self.id.is_some() && self.online => {
                self.decision_history.begin_load();
                Action::DecisionHistory
            }
            "control" => {
                crate::interaction::invalidate(self, None);
                Action::None
            }
            "voice" | "setvoice" => {
                self.voice.output = ycoding_client::voice_device::output_device_name();
                Action::None
            }
            "recaps" => detail.read_history(self),
            "meet" | "live" | "source" | "link" | "transcript" | "notes" | "activity"
            | "speech" | "ask" | "end" | "meetingactions" | "recap" => {
                crate::meeting::inspect(self, id);
                Action::None
            }
            _ => Action::None,
        };
        page.detail = Some(Box::new(detail));
        self.modal = Modal::Tool(Box::new(page));
        action
    }

    pub(super) fn detail_key(&mut self, key: Key, size: (usize, usize)) -> Action {
        let Modal::Tool(mut page) = std::mem::take(&mut self.modal) else {
            return Action::None;
        };
        let Some(detail) = page.detail.as_deref_mut() else {
            self.modal = Modal::Tool(page);
            return Action::None;
        };
        let next = detail.input(self, key, size);
        let id = detail.id;
        self.modal = Modal::Tool(page);
        match next {
            Next::Stay => Action::None,
            Next::Dispatch(action) => *action,
            Next::Close => {
                self.modal = Modal::None;
                Action::None
            }
            Next::Open(id) => self.show_destination(id),
            Next::Choose => self.choose_session_for(id),
            Next::Finder => self.show_finder(),
            Next::Use(intent) => self.invoke_detail(intent, size),
        }
    }

    fn invoke_detail(&mut self, intent: Do, size: (usize, usize)) -> Action {
        match intent {
            Do::Shortcut(intent) => {
                self.modal = Modal::None;
                self.back_page();
                self.perform_intent(intent, size)
            }
            Do::Command(Command::Commands) => self.open_command_search(),
            Do::Command(command) => {
                if (command == Command::Update
                    && matches!(self.updates, crate::updates::Updates::Available(_))
                    || matches!(
                        command,
                        Command::Machines
                            | Command::Pair
                            | Command::Models
                            | Command::Agents
                            | Command::Skills
                            | Command::Move
                            | Command::StashList
                            | Command::Find
                            | Command::Variants
                            | Command::Btw
                            | Command::SessionMemory
                            | Command::Connect
                            | Command::Scrap
                            | Command::Interaction
                            | Command::Meetings
                            | Command::Files
                            | Command::Diff
                            | Command::Undo
                            | Command::Chrome
                            | Command::Voice
                            | Command::IsolatedBrowser
                            | Command::Terminals
                            | Command::ProjectSettings
                            | Command::ProjectMembers
                    ))
                    && crate::palette::route_enabled(self, command)
                {
                    self.remember_page();
                    return self.run(command);
                }
                if !crate::palette::route_enabled(self, command) {
                    self.status(
                        "This action is disabled in the current configuration.",
                        true,
                    );
                    return Action::None;
                }
                let previous = std::mem::take(&mut self.modal);
                let action = self.run(command);
                if matches!(self.modal, Modal::None)
                    && self.visible_destination().is_none()
                    && matches!(
                        action,
                        Action::None | Action::Service(_) | Action::System(_)
                    )
                {
                    self.modal = previous;
                }
                action
            }
            Do::Account(start) => {
                self.remember_page();
                let next = crate::account::open(self, start);
                self.service(next)
            }
            Do::Preferences(page) => {
                self.remember_page();
                let next = crate::controls::open_page(self, page);
                self.service(next)
            }
            Do::Advanced => {
                self.remember_page();
                let next = crate::services::open(self, Command::Settings);
                self.service(next)
            }
            Do::Confirm(review) => self.confirm_detail(review),
            Do::Chat(intent) => self.chat_intent(intent, size),
            Do::Work(intent) => self.work_intent(intent),
            Do::Insights(intent) => self.insight_intent(intent),
            Do::Meeting(intent) => self.meeting_intent(intent),
            _ => Action::None,
        }
    }
}

fn decision_id(item: &decision::Pending) -> &'static str {
    match item.category() {
        "guardrail" => "guard",
        "permission" => "approve",
        "form" => "form",
        _ => "question",
    }
}

enum Next {
    Stay,
    Dispatch(Box<Action>),
    Close,
    Open(&'static str),
    Choose,
    Finder,
    Use(Do),
}

impl Next {
    fn dispatch(action: Action) -> Self {
        match action {
            Action::None => Self::Stay,
            action => Self::Dispatch(Box::new(action)),
        }
    }
}

impl Detail {
    fn input(&mut self, app: &mut App, key: Key, size: (usize, usize)) -> Next {
        if let Key::Repeat(repeated) = &key {
            if matches!(
                repeated.as_ref(),
                Key::Up
                    | Key::Down
                    | Key::PageUp
                    | Key::PageDown
                    | Key::Left
                    | Key::Right
                    | Key::Backspace
                    | Key::Delete
            ) {
                return self.input(app, *repeated.clone(), size);
            }
            return Next::Stay;
        }
        if matches!(
            key,
            Key::MouseMove { .. }
                | Key::MouseDown { .. }
                | Key::MouseDrag { .. }
                | Key::MenuClick { .. }
                | Key::Focus(_)
                | Key::ThemeMode(_)
        ) {
            return Next::Stay;
        }
        if matches!(key, Key::Escape | Key::Ctrl('c') | Key::CtrlCPress) {
            if self.inspection_open() {
                self.close_inspection();
                return Next::Stay;
            }
            if self.edit.take().is_some() {
                if let Some(previous) = self.previous.take() {
                    self.text = previous;
                }
                self.query.clear();
                self.prefixed = None;
                return Next::Stay;
            }
            if self.transfer.back() {
                self.reset();
                return Next::Stay;
            }
            if matches!(self.review, Some(Review::Archive | Review::Control(_))) {
                self.review = None;
                self.reset();
                return Next::Stay;
            }
            if self.work.back() || self.chat.back() {
                self.reset();
                return Next::Stay;
            }
            return Next::Close;
        }
        if !self.origin.current(app) {
            self.transfer = Default::default();
            self.close_inspection();
            self.edit = None;
            self.review = None;
        }
        let (width, height) = atelier::page_body(size, 0);
        if width == 0 || height == 0 {
            return Next::Stay;
        }
        if matches!(self.edit, Some(Field::Text | Field::Criteria)) {
            let action = if let Key::Click { row, col } = key {
                let bounds = presentation::FieldBox::new(app, size);
                if bounds.cancel(row, col) {
                    return self.input(app, Key::Escape, size);
                }
                if bounds.input(row, col) {
                    self.text.place_cursor(0, col - bounds.left, bounds.room, 1);
                    return Next::Stay;
                }
                bounds.apply(row, col)
            } else {
                if app.keymap.uses_leader(crate::keymap::DIALOG_PROMPT_SUBMIT)
                    && app.keymap.leader(&key)
                {
                    self.prefixed = Some(Instant::now());
                    return Next::Stay;
                }
                let prefixed = self
                    .prefixed
                    .take()
                    .is_some_and(|t| t.elapsed() <= app.settings.leader_timeout());
                if app.keymap.dialog_prompt_submit(&key, prefixed) {
                    true
                } else {
                    if !prefixed {
                        self.text.edit(key.semantic_newline());
                    }
                    false
                }
            };
            if action {
                let value = self.text.text();
                if matches!(self.id, "rename" | "directory" | "link")
                    && (value.trim().is_empty() || value.chars().any(char::is_control))
                {
                    self.fail("Enter one nonempty line.");
                    return Next::Stay;
                }
                self.text.clear_selection();
                if self.edit == Some(Field::Criteria) {
                    self.chat.criteria = std::mem::take(&mut self.text);
                    self.text = self.previous.take().unwrap_or_default();
                }
                self.edit = None;
                self.previous = None;
                self.notice = None;
                if self.id == "directory" {
                    return Next::dispatch(self.folder_read(app));
                }
            }
            return Next::Stay;
        }
        if let Some(field) = self.edit.filter(|field| *field != Field::Filter) {
            let Some(editor) = self.editor_mut(app, field) else {
                return Next::Stay;
            };
            if let Key::Click { col, row } = key {
                if let (Some(x), Some(y)) = (
                    atelier::page_col(col, size),
                    atelier::page_row(row, size, 0),
                ) {
                    let (left, top, w, h) = presentation::editor_bounds(width, height);
                    if (left..left + w).contains(&x) && (top..top + h).contains(&y) {
                        editor.place_cursor(y - top, x - left, w, h);
                    }
                }
            } else if key == Key::Enter && matches!(field, Field::Specimen | Field::Search) {
                self.edit = None;
            } else {
                editor.edit(if key == Key::Enter {
                    Key::Newline
                } else {
                    key.semantic_newline()
                });
            }
            return Next::Stay;
        }
        if self.inspection_open() {
            if app.keymap.select_uses_leader() && app.keymap.leader(&key) {
                self.prefixed = Some(Instant::now());
                return Next::Stay;
            }
            let prefixed = self
                .prefixed
                .take()
                .is_some_and(|time| time.elapsed() <= app.settings.leader_timeout());
            let movement = match key {
                Key::Wheel { up: true, .. } => Some(SelectAction::Previous),
                Key::Wheel { up: false, .. } => Some(SelectAction::Next),
                _ => app.keymap.select_in_scope(prefixed, &key),
            };
            if let Some(sheet) = self.overlay(app, (width, height)) {
                if let Key::Click { row, col } = key {
                    if sheet.dismiss(
                        atelier::page_col(col, size),
                        atelier::page_row(row, size, 0),
                    ) {
                        self.close_inspection();
                    }
                } else if let Some(action) = movement {
                    let first = self.scroll.min(sheet.last());
                    self.scroll = match action {
                        SelectAction::Previous => first.saturating_sub(1),
                        SelectAction::Next => (first + 1).min(sheet.last()),
                        SelectAction::PageUp => first.saturating_sub(sheet.room),
                        SelectAction::PageDown => (first + sheet.room).min(sheet.last()),
                        SelectAction::Home => 0,
                        SelectAction::End => sheet.last(),
                        SelectAction::Submit => {
                            self.close_inspection();
                            return Next::Stay;
                        }
                    };
                }
            }
            return Next::Stay;
        }
        if self.id == "settings" && self.edit.is_none() {
            if key == Key::Char('/') {
                self.edit = Some(Field::Filter);
                return Next::Stay;
            }
            if key == Key::Ctrl('f') {
                return Next::Use(Do::Advanced);
            }
        }
        if let Some(next) = self.meeting_key(app, &key) {
            return next;
        }
        if self.edit.is_none()
            && let Some(next) = reference::keys(self, &key)
        {
            return next;
        }
        if app.keymap.select_uses_leader() && app.keymap.leader(&key) {
            self.prefixed = Some(Instant::now());
            return Next::Stay;
        }
        let prefixed = self
            .prefixed
            .take()
            .is_some_and(|time| time.elapsed() <= app.settings.leader_timeout());
        let movement = match key {
            Key::Wheel { up: true, .. } | Key::BackTab => Some(SelectAction::Previous),
            Key::Wheel { up: false, .. } | Key::Tab => Some(SelectAction::Next),
            Key::Left if self.edit.is_none() => Some(SelectAction::Previous),
            Key::Right if self.edit.is_none() => Some(SelectAction::Next),
            _ => app.keymap.select_in_scope(prefixed, &key),
        };
        if self.edit == Some(Field::Filter)
            && movement.is_none()
            && !matches!(key, Key::Click { .. })
        {
            if !prefixed {
                self.query.edit(key);
                self.select(&[], 0);
            }
            return Next::Stay;
        }
        let content = self.filtered(app);
        let rows = &content.rows;
        let at = self.index(rows);
        let last = rows.len().saturating_sub(1);
        let step = presentation::capacity(height, rows.len());
        let hit = match key {
            Key::Click { row, col } => {
                let (Some(x), Some(y)) = (
                    atelier::page_col(col, size),
                    atelier::page_row(row, size, 0),
                ) else {
                    return Next::Stay;
                };
                let Some(hit) = self
                    .draw(app, &content, (width, height))
                    .areas
                    .into_iter()
                    .find(|area| area.row == y && area.cols.contains(&x))
                    .map(|area| area.hit)
                else {
                    return Next::Stay;
                };
                hit
            }
            _ => match movement {
                Some(SelectAction::Submit) => {
                    if self.selected_key.as_ref().is_some_and(|selected| {
                        rows.get(at).is_none_or(|row| row.identity != *selected)
                    }) {
                        self.select(rows, at);
                        self.fail("The selection changed. Review it before continuing.");
                        return Next::Stay;
                    }
                    Hit::Row(at)
                }
                Some(action) => {
                    let index = match action {
                        SelectAction::Previous if at == 0 && !matches!(key, Key::Wheel { .. }) => {
                            last
                        }
                        SelectAction::Next if at == last && !matches!(key, Key::Wheel { .. }) => 0,
                        SelectAction::Previous => at.saturating_sub(1),
                        SelectAction::Next => (at + 1).min(last),
                        SelectAction::PageUp => at.saturating_sub(step),
                        SelectAction::PageDown => (at + step).min(last),
                        SelectAction::Home => 0,
                        SelectAction::End => last,
                        SelectAction::Submit => unreachable!(),
                    };
                    self.select(rows, index);
                    return Next::Stay;
                }
                None => return Next::Stay,
            },
        };
        let action = match hit {
            Hit::Row(index) => {
                let Some(row) = rows.get(index) else {
                    return Next::Stay;
                };
                self.select(rows, index);
                if let Do::Inspect(device) = row.action {
                    self.inspect = Some(match device {
                        Some(device) => Inspection::Device(device),
                        None => Inspection::Detail(
                            [
                                row.label.as_str(),
                                row.value.as_str(),
                                row.description.as_str(),
                            ]
                            .into_iter()
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join("\n\n"),
                        ),
                    });
                    return Next::Stay;
                }
                row.action.clone()
            }
            Hit::Control(action) => action,
            Hit::Editor => return Next::Stay,
        };
        self.activate(app, action)
    }

    fn editor_mut<'a>(&'a mut self, app: &'a mut App, field: Field) -> Option<&'a mut Editor> {
        match field {
            Field::Draft if self.origin.current(app) => Some(&mut app.draft),
            Field::Draft => None,
            Field::Text | Field::Criteria => Some(&mut self.text),
            Field::Filter => Some(&mut self.query),
            Field::Specimen => Some(&mut self.sample.text),
            Field::Search => Some(&mut self.sample.search),
        }
    }

    fn activate(&mut self, app: &mut App, action: Do) -> Next {
        match action {
            Do::Open(id) => return Next::Open(id),
            Do::Choose => return Next::Choose,
            Do::Finder => return Next::Finder,
            Do::Back => {
                if self
                    .review
                    .as_ref()
                    .is_some_and(|r| matches!(r, Review::Archive | Review::Control(_)))
                {
                    self.review = None;
                    self.reset();
                } else if self.work.back() {
                    self.reset();
                } else {
                    return Next::Close;
                }
            }
            Do::Edit(field) => {
                self.edit = Some(field);
                if matches!(field, Field::Text | Field::Criteria) {
                    self.previous = Some(self.text.clone());
                    if field == Field::Criteria {
                        self.text = self.chat.criteria.clone();
                    }
                    self.text.select_all();
                }
            }
            Do::Preference(path, value) => self.preference(app, path, value),
            Do::Theme(name, mode) => self.theme(app, name, mode),
            Do::Specimen(index) => self.specimen(index),
            Do::Review(review) => {
                self.review = Some(review);
                self.reset();
            }
            Do::Transfer(intent) => return self.transfer_action(app, intent),
            Do::Chat(intent) => return self.chat_action(app, intent),
            Do::Work(intent) => return self.work_action(app, intent),
            Do::Insights(intent) => return self.insight_action(app, intent),
            Do::Meeting(intent) => return self.meeting_action(app, intent),
            other => return Next::Use(other),
        }
        Next::Stay
    }

    fn confirmation(&self, app: &App, review: &Review) -> Content {
        let name = switcher::title(app.session_info());
        let id = app.id.as_deref().unwrap_or_default();
        let (heading, note, verb) = match review {
            Review::Exit => (
                self.title(),
                "Close this terminal? Your saved Sessions remain available.".into(),
                "Leave",
            ),
            Review::Archive => (
                "Archive session?",
                format!("Archive {name} ({id})? Restore it from Archived sessions."),
                "Archive",
            ),
            Review::Delete => (
                self.title(),
                format!(
                    "Delete {name} ({id}) and its recorded descendants everywhere? This cannot be undone."
                ),
                "Delete session",
            ),
            Review::Unlink => (
                self.title(),
                format!("Remove {name} ({id}) from this workspace? Its history is kept."),
                "Remove from workspace",
            ),
            Review::Discard(target) => {
                let preview = target
                    .as_ref()
                    .and_then(|target| app.submission(&target.id))
                    .map(|item| {
                        let title = item.text().split_whitespace().collect::<Vec<_>>().join(" ");
                        if title.is_empty() {
                            "Attachment draft".to_owned()
                        } else {
                            crate::terminal::trim_cells(&title, 56)
                        }
                    })
                    .unwrap_or_default();
                (
                    self.title(),
                    format!(
                        "Discard “{preview}” from {name}? Other drafts and admitted prompts stay."
                    ),
                    "Discard draft",
                )
            }
            Review::Control(generation) => {
                let label = crate::interaction::verified_grant(app)
                    .filter(|(current, _)| *current == generation)
                    .map_or_else(|| "unconfirmed grant".to_owned(), |(_, label)| label);
                (
                    "Stop live control?",
                    format!("Stop {label} for {name} ({id})?"),
                    "Stop control",
                )
            }
        };
        let invalid = match review {
            Review::Exit => None,
            Review::Control(generation)
                if crate::interaction::verified_grant(app)
                    .is_none_or(|(current, _)| current != generation) =>
            {
                Some("This grant changed. Review the current surface.")
            }
            Review::Discard(target) => (target.is_none() || *target != app.discard_target())
                .then_some("No matching draft is waiting for recovery."),
            _ => self.origin.verified(app).err(),
        };
        let mut rows = vec![Row::new("Cancel", "Esc", Do::Back)];
        if invalid.is_none() {
            rows.push(
                Row::new(verb, "Confirm", Do::Confirm(review.clone()))
                    .key(format!("{id}:{verb}:{}", fingerprint(note.as_bytes()))),
            );
        }
        Content::gate(heading, invalid.map_or(note, str::to_owned), rows)
    }
}

impl App {
    fn confirm_detail(&mut self, review: Review) -> Action {
        let Modal::Tool(page) = &self.modal else {
            return Action::None;
        };
        let Some(detail) = page
            .detail
            .as_deref()
            .filter(|d| d.review.as_ref() == Some(&review) && d.origin.current(self))
        else {
            return Action::None;
        };
        if review == Review::Exit {
            return Action::Quit;
        }
        if let Review::Discard(Some(target)) = &review {
            self.modal = Modal::None;
            self.discard_draft(target);
            return Action::None;
        }
        let Ok(id) = detail.origin.verified(self).map(str::to_owned) else {
            return Action::None;
        };
        match review {
            Review::Archive | Review::Unlink | Review::Delete => {
                let op = match review {
                    Review::Archive => switcher::Op::Archive(id),
                    Review::Unlink => switcher::Op::RemoveWorkspace(id),
                    _ => switcher::Op::Delete(id),
                };
                if let switcher::Next::Op(op) = switcher::manage_active(self, op) {
                    return Action::Manage(op);
                }
            }
            Review::Control(ref generation)
                if crate::interaction::verified_grant(self)
                    .is_some_and(|(current, _)| current == generation) =>
            {
                self.modal = Modal::None;
                return self.run(Command::InteractionStop);
            }
            _ => self.status("The target changed. Nothing was sent.", true),
        }
        Action::None
    }
}
