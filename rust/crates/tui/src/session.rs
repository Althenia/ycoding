use crate::palette::Command;
use crate::{
    decision::{self, Call},
    launch::{Selection, Target, random_hex},
    shell,
    terminal::{Editor, Key, Terminal},
    transcript::{Event, PAGE, Transcript},
    view, wire,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    io,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    task::JoinSet,
    time::{Interval, MissedTickBehavior, interval, sleep, timeout},
};
use ycoding_client::{Client, Error, Location, Scope, Subscription};

const RECONNECT: Duration = Duration::from_secs(1);
const EVENT_LIMIT: usize = 1024;
const YOLO_RISK: &str = "Each YOLO category disables its blockers. With all categories in YOLO, all blockers are disabled: hard, catastrophic and destructive guardrails, permission blocks, and all questions, including free-text and open questions. Progression is aggressive. You accept full responsibility for its actions.";

pub(crate) struct App {
    pub location: Location,
    pub id: Option<String>,
    pub transcript: Transcript,
    pub draft: Editor,
    pub modal: Modal,
    pub online: bool,
    pub fresh: bool,
    pub notice: String,
    pub danger: bool,
    pub paging: bool,
    pub list: Vec<Value>,
    pub autonomy: Value,
    pub home_autonomy: Value,
    setup_autonomy: BTreeMap<String, Value>,
    pub models: Vec<Value>,
    pub providers: Vec<Value>,
    pub agents: Vec<Value>,
    pub branch: Option<String>,
    pub subagents: usize,
    pub mcp: Vec<Value>,
    pub todos: Vec<Value>,
    pub rail: crate::rail::State,
    pub slash: Option<usize>,
    pub diagnostics: Option<Value>,
    pub usage: Option<Value>,
    pub preferred_models: BTreeMap<Option<String>, Value>,
    pub preferred_agents: BTreeMap<Option<String>, String>,
    pub catalog: crate::target::Catalog,
    pub terminals: Vec<Value>,
    pub shells: Vec<shell::Shell>,
    pub shell_notice: String,
    pub shell_serial: u64,
    pub changes: Vec<Value>,
    pub expanded_changes: BTreeSet<crate::terminal::Hit>,
    pub changes_status: String,
    pub pending_target: Option<String>,
    pub decisions: Vec<decision::Pending>,
    forms_fresh: bool,
    pub decision_draft: Option<DecisionDraft>,
    pub receipt: Option<Submission>,
    pub leader: Option<Instant>,
    pub settings: crate::settings::Settings,
    pub keymap: crate::keymap::Keymap,
    pub services: crate::services::State,
    pub interrupt: Option<Instant>,
    epoch: String,
    busy: Option<Mutation>,
    auto_prompt: Option<(String, String, Prompt)>,
    uncertain: BTreeSet<Identity>,
    saved: BTreeMap<String, Editor>,
    selection: Selection,
    pub actions: crate::actions::State,
    pub composer: crate::composer::State,
    pub drafting: crate::drafting::State,
    pub history: crate::history::State,
    pub navigation: crate::navigate::State,
    pub find: crate::find::State,
    pub skills: crate::skills::State,
    pub browse: crate::browse::State,
    pub switcher: crate::switcher::State,
}

#[derive(Default)]
pub(crate) enum Modal {
    #[default]
    None,
    Commands(crate::dialog::Select),
    Agents(crate::dialog::Select),
    Mcp(crate::mcp::Dialog),
    Approval(usize),
    ConfirmYolo(Value, Option<usize>, crate::confirm::Confirm),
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
    Decisions(usize),
    Decision,
    Pending(usize),
    Help,
    Chrome(usize),
    Projects(Box<crate::projects::Projects>),
    Workspaces(crate::workspaces::Workspaces),
    Usage(Box<crate::usage::Usage>),
    Service(Box<crate::services::Dialog>),
}

pub(crate) struct DecisionDraft {
    pub request: decision::Pending,
    pub answer: Editor,
    pub selected: Option<usize>,
    pub scroll: usize,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Identity {
    Decision(decision::Identity),
    Pending(String, String),
    Create(String),
    Interrupt(String),
    KillShell(String, String),
    Model(String, String),
    Agent(String, String),
    Autonomy(String, String),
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
    delivery: Delivery,
    command: Option<(String, String)>,
}

impl Prompt {
    fn from_draft(draft: &Editor, delivery: Delivery) -> Option<Self> {
        let text = draft.text.trim();
        if text.is_empty() {
            return None;
        }
        let command = (!draft.pasted)
            .then(|| text.strip_prefix('/'))
            .flatten()
            .and_then(|rest| rest.split_once(char::is_whitespace).or(Some((rest, ""))))
            .filter(|(name, _)| !name.is_empty())
            .map(|(name, args)| (name.to_owned(), args.trim_start().to_owned()));
        Some(Self {
            text: draft.text.clone(),
            delivery,
            command,
        })
    }
}

pub(crate) struct Submission {
    pub id: String,
    prompt: Prompt,
    pub state: SendState,
    epoch: String,
    admitted: Option<Value>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SendState {
    Admitting,
    NeedWake,
    Waking,
    Sent,
    Uncertain,
    Rejected,
}

impl Submission {
    pub fn text(&self) -> &str {
        &self.prompt.text
    }
    pub fn label(&self) -> &'static str {
        match self.state {
            SendState::Admitting => "Sending",
            SendState::NeedWake | SendState::Waking => "Admitted · waking Session",
            SendState::Sent if self.prompt.delivery == Delivery::Queue => "✓ Queued",
            SendState::Sent => "✓ Admitted",
            SendState::Uncertain => "Send not confirmed · not retried",
            SendState::Rejected => "Send refused · draft retained in receipt",
        }
    }

    fn admission(&self, session: &str) -> Call {
        let mut payload =
            json!({"id":self.id,"resume":false,"delivery":self.prompt.delivery.as_str()});
        let operation = if let Some((name, args)) = &self.prompt.command {
            payload["command"] = json!(name);
            payload["arguments"] = json!(args);
            "session.command"
        } else {
            payload["text"] = json!(self.prompt.text);
            "session.prompt"
        };
        session_call(operation, session, payload)
    }

    fn accept(&mut self, session: &str, result: Value) -> bool {
        let item = &result["data"];
        if wire::field(item, "id") != Some(self.id.as_str())
            || wire::field(item, "sessionID") != Some(session)
            || item["type"] != "user"
            || item["delivery"].as_str() != Some(self.prompt.delivery.as_str())
            || !item["data"]["text"].is_string()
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
        let mut payload = canonical.clone();
        payload["id"] = json!(self.id);
        payload["resume"] = json!(true);
        payload["delivery"] = json!(self.prompt.delivery.as_str());
        Some(session_call("session.prompt", session, payload))
    }
}

#[derive(Clone, Debug)]
enum Mutation {
    Create(Identity),
    Admitted,
    Woken,
    Control(Identity, &'static str),
}

#[derive(Clone, Copy)]
enum Settlement {
    Unsent,
    Rejected,
    Unknown,
}

impl Settlement {
    fn description(self) -> &'static str {
        match self {
            Self::Unsent => "was not sent",
            Self::Rejected => "was refused",
            Self::Unknown => "was not confirmed and will not be retried",
        }
    }
}

enum Reply {
    Sync(io::Result<Synchronized>),
    Forms(io::Result<Vec<decision::Pending>>),
    Older(String, io::Result<Value>),
    List(io::Result<Vec<Value>>),
    Changes(io::Result<Vec<Value>>),
    Autonomy(io::Result<Value>),
    Models(io::Result<Vec<Value>>),
    Terminals(io::Result<Vec<Value>>),
    Shells(u64, io::Result<Vec<shell::Shell>>),
    Output(u64, io::Result<shell::Output>),
    VerifyKill(u64, shell::Shell, io::Result<Value>),
    Write(Mutation, Result<Value, Settlement>),
    Chrome(Chrome),
    Accounting(String, Option<Value>, Option<Value>),
    Projects(Result<crate::projects::Snapshot, String>),
    ProjectWrite(crate::projects::Write, Result<Option<String>, String>),
    Inventory(u64, bool, Result<InventoryPage, String>),
    Recent(u64, String, Result<Vec<String>, String>),
    Act(String, crate::actions::Op, Result<Value, String>),
    Composer(crate::composer::Outcome),
    Drafting(crate::drafting::Outcome),
    Usage(crate::usage::Response),
    Mcp(Result<Vec<Value>, String>),
    McpToggle(String, Result<(), String>),
    Service(crate::services::Response),
    History(crate::history::Done),
    Todos(String, io::Result<Value>),
    WorkspaceWrite(crate::workspaces::Write, String, String, Result<(), String>),
    Navigate(crate::navigate::Outcome),
    System(crate::system::Outcome),
    Skills(crate::skills::Outcome),
    Owner(Option<crate::browse::Owner>),
    Switcher(crate::switcher::Outcome),
    Integrations(io::Result<Value>),
}

type InventoryPage = (Vec<crate::workspaces::Entry>, Option<String>);

struct Chrome {
    branch: Option<String>,
    agents: Option<Vec<Value>>,
    providers: Option<Vec<Value>>,
    models: Option<Vec<Value>>,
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
    let (branch, agents, providers, models, default) = tokio::join!(
        list("vcs.branch"),
        list("agent.list"),
        list("provider.list"),
        list("model.list"),
        list("model.default"),
    );
    let items = |value: Option<Value>| {
        value.and_then(|mut value| value["data"].as_array_mut().map(std::mem::take))
    };
    Chrome {
        branch: branch.and_then(|value| wire::field(&value["data"], "current").map(str::to_owned)),
        agents: items(agents),
        providers: items(providers),
        models: items(models),
        default: default.map(|mut value| value["data"]["selection"].take()),
    }
}

async fn accounting(client: &Client, id: String) -> Reply {
    let read = |operation: &'static str| {
        let client = client.clone();
        let id = id.clone();
        async move {
            wire::read(
                &client,
                operation,
                Scope::Session(id.clone()),
                json!({"params":{"sessionID":id}}),
            )
            .await
            .ok()
            .map(|mut value| value["data"].take())
            .filter(Value::is_object)
        }
    };
    let (diagnostics, usage) = tokio::join!(read("session.diagnostics"), read("session.usage"));
    Reply::Accounting(id, diagnostics, usage)
}

struct Synchronized {
    snapshot: Value,
    autonomy: Value,
    pending: Vec<Value>,
    decisions: Vec<decision::Pending>,
    running: bool,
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
    Create(Option<Prompt>),
    Send(Prompt),
    Control(Identity, Call, &'static str),
    Projects,
    ProjectWrite(crate::projects::Write),
    Workspaces(crate::workspaces::Load),
    WorkspaceWrite(crate::workspaces::Write, String, String),
    Home(String),
    Act(crate::actions::Op),
    Composer(crate::composer::Op),
    Drafting(crate::drafting::Op),
    Editor,
    Usage(Vec<crate::usage::Request>),
    Mcp,
    McpToggle(String, &'static str),
    Copy(String),
    Service(Vec<crate::services::Request>),
    History(crate::history::Op),
    Clip(crate::history::Clip),
    Navigate(crate::navigate::Op),
    System(crate::system::Op),
    Skills(crate::skills::Op),
    Manage(crate::switcher::Op),
    Integrations,
    Suspend,
}

impl App {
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
            _ => "other",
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
            draft: Editor::default(),
            modal: Modal::None,
            online: false,
            fresh: false,
            notice: "Connecting".into(),
            danger: false,
            paging: false,
            list: Vec::new(),
            autonomy: Value::Null,
            home_autonomy: json!({"permissions":"manual","guardrails":"manual","answers":"manual"}),
            setup_autonomy: BTreeMap::new(),
            models: Vec::new(),
            providers: Vec::new(),
            agents: Vec::new(),
            branch: None,
            subagents: 0,
            mcp: Vec::new(),
            todos: Vec::new(),
            rail: crate::rail::State::default(),
            slash: None,
            diagnostics: None,
            usage: None,
            preferred_models: BTreeMap::new(),
            preferred_agents: BTreeMap::new(),
            catalog: crate::target::Catalog::default(),
            terminals: Vec::new(),
            shells: Vec::new(),
            shell_notice: String::new(),
            shell_serial: 0,
            changes: Vec::new(),
            expanded_changes: BTreeSet::new(),
            changes_status: String::new(),
            pending_target: None,
            decisions: Vec::new(),
            forms_fresh: false,
            decision_draft: None,
            receipt: None,
            leader: None,
            settings: crate::settings::Settings::default(),
            keymap: crate::keymap::Keymap::default(),
            services: crate::services::State::default(),
            interrupt: None,
            epoch: String::new(),
            busy: None,
            auto_prompt: None,
            uncertain: BTreeSet::new(),
            saved: BTreeMap::new(),
            selection,
            actions: crate::actions::State::default(),
            composer: crate::composer::State::default(),
            drafting: crate::drafting::State::default(),
            history: crate::history::State::default(),
            navigation: crate::navigate::State::load(),
            find: crate::find::State::default(),
            skills: crate::skills::State::default(),
            browse: crate::browse::State::default(),
            switcher: crate::switcher::State::default(),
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

    fn change_approval(&mut self, change: Value, row: Option<usize>, confirmed: bool) -> Action {
        if !confirmed
            && ["permissions", "guardrails", "answers"]
                .iter()
                .any(|&cat| change[cat] == "yolo" && self.approval()[cat] != "yolo")
        {
            let confirm =
                crate::confirm::Confirm::new("Enable YOLO", "Accept risk & enable YOLO", YOLO_RISK);
            self.modal = Modal::ConfirmYolo(
                change,
                row,
                crate::confirm::Confirm {
                    preserve: true,
                    ..confirm
                },
            );
            return Action::None;
        }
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

    fn open_approval(&mut self) -> Action {
        self.modal = Modal::Approval(0);
        if self.id.is_some() {
            Action::Autonomy
        } else {
            Action::None
        }
    }

    fn open_models(&mut self) -> Action {
        self.modal = Modal::Models {
            selected: 0,
            filter: Editor::default(),
            stage: crate::model::Stage::List,
        };
        Action::Models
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

    pub(crate) fn current_agent(&self) -> Option<String> {
        self.preferred_agents
            .get(&self.id)
            .cloned()
            .or_else(|| wire::field(&self.transcript.info, "agent").map(str::to_owned))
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
                    status: false,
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
    }

    fn switch(&mut self, id: String) {
        if self.id.as_ref() == Some(&id) {
            self.modal = Modal::None;
            return;
        }
        if let Some(previous) = self.id.replace(id.clone()) {
            self.saved.insert(previous, std::mem::take(&mut self.draft));
        }
        if let Some(draft) = self.saved.remove(&id) {
            self.draft = draft;
        }
        self.reset();
        self.selection = Selection::Exact(id);
    }

    fn home(&mut self, directory: String) {
        if let Some(previous) = self.id.take() {
            self.saved.insert(previous, std::mem::take(&mut self.draft));
        }
        self.location = Location {
            directory,
            workspace_id: None,
        };
        self.mcp.clear();
        self.reset();
        self.selection = Selection::Home;
    }

    fn reset(&mut self) {
        self.autonomy = Value::Null;
        self.todos.clear();
        self.terminals.clear();
        self.shells.clear();
        self.shell_notice.clear();
        self.changes.clear();
        self.expanded_changes.clear();
        self.changes_status.clear();
        self.transcript = Transcript::default();
        self.pending_target = None;
        self.modal = Modal::None;
        self.decisions.clear();
        self.decision_draft = None;
        self.receipt = None;
        self.paging = false;
        self.fresh = false;
        self.interrupt = None;
        self.subagents = 0;
    }

    fn disconnected(&mut self, reason: &str) {
        self.online = false;
        self.fresh = false;
        self.forms_fresh = false;
        self.paging = false;
        self.interrupt = None;
        let operation = self.busy.take();
        if let Some(submission) = &mut self.receipt
            && matches!(submission.state, SendState::Admitting | SendState::Waking)
        {
            submission.state = SendState::Uncertain;
        }
        if let Some(Mutation::Control(identity, _) | Mutation::Create(identity)) = operation {
            self.uncertain.insert(identity);
            self.auto_prompt = None;
        }
        self.status(reason, true);
    }

    fn can_write(&self) -> bool {
        self.online && self.fresh && self.busy.is_none()
    }

    fn edit(&mut self, key: Key, dimensions: (usize, usize)) -> Action {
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
        // Only consume wheel and button events in the body of the active surface.
        let key = match key {
            Key::Wheel { up, row } if (2..dimensions.1.saturating_sub(1)).contains(&row) => {
                if matches!(self.modal, Modal::None) {
                    if row >= 3 + view::chat_rows(self, dimensions) {
                        return Action::None;
                    }
                    if view::scroll(self, dimensions, up, Some(3))
                        && self.transcript.before.is_some()
                    {
                        return Action::Older;
                    }
                    return Action::None;
                }
                if up { Key::Up } else { Key::Down }
            }
            Key::Click { .. } if matches!(self.modal, Modal::Usage(_)) => key,
            Key::Click { .. } if crate::connect::clickable(self) => key,
            Key::Click { .. } if crate::services::clickable(self) => key,
            Key::Click { row, col } => {
                if matches!(self.modal, Modal::None) {
                    use crate::terminal::Hit;
                    if let Some(section) = view::rail_hit(self, dimensions, row, col) {
                        self.rail.toggle_section(section);
                        return Action::None;
                    }
                    let frame = view::frame(self, dimensions);
                    if let Some(hit) = frame.lines.get(row).and_then(|line| line.hit.clone()) {
                        match hit {
                            Hit::RetryChanges => return Action::Changes,
                            Hit::Change { .. } | Hit::Toggle { .. } => {
                                if !self.expanded_changes.remove(&hit) {
                                    self.expanded_changes.insert(hit);
                                }
                            }
                        }
                    } else if self.id.is_none()
                        && let Some(text) = frame.lines.get(row).map(|line| line.text.as_str())
                    {
                        if text.contains("goal off") && (21..35).contains(&col) {
                            return self.open_approval();
                        }
                        if text.contains("⌃p commands") && col >= dimensions.0.saturating_sub(14)
                        {
                            self.modal = Modal::Commands(crate::dialog::Select::default());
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
                if let Modal::Commands(select) = &self.modal {
                    let (x, y, width, _) = crate::dialog::palette_geometry(dimensions);
                    if !(x..x + width).contains(&col) || row < y {
                        return Action::None;
                    }
                    let (options, promoted, _) = crate::palette::options(self, dimensions.0);
                    let view = crate::dialog::View::new(&options, &select.filter.text, &promoted);
                    let viewport = crate::dialog::palette_viewport(dimensions.1);
                    let Some(index) = select.hit(&view, row - y, viewport) else {
                        return Action::None;
                    };
                    if let Modal::Commands(select) = &mut self.modal {
                        select.selected = index;
                    }
                    return self.edit(Key::Enter, dimensions);
                }
                let body = dimensions.1.saturating_sub(3);
                let (selected, count) = match &mut self.modal {
                    Modal::Models {
                        selected,
                        filter,
                        stage,
                    } => (
                        selected,
                        crate::model::options(&self.models, stage, &filter.text).len(),
                    ),
                    Modal::Terminals(selected) => (selected, self.terminals.len()),
                    Modal::Shells(selected) => (selected, self.shells.len()),
                    Modal::Decisions(selected) => (selected, self.decisions.len()),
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
        if self.exits(&key) {
            return Action::Quit;
        }
        if crate::find::engaged(self)
            && matches!(self.modal, Modal::None)
            && self.leader.is_none()
            && self.slash.is_none()
            && crate::find::key(self, &key)
        {
            return Action::None;
        }
        if self
            .leader
            .is_some_and(|when| when.elapsed() > self.settings.leader_timeout())
        {
            self.leader = None;
        }
        if self.keymap.leader(&key) {
            self.leader = Some(Instant::now());
            return Action::None;
        }
        if self.leader.take().is_some() {
            let commands = self.keymap.commands(true, &key);
            let child = commands.contains(&"session_child_first");
            if matches!(self.modal, Modal::None)
                && (child || key != Key::Down)
                && let Some(next) =
                    crate::composer::leader(self, if child { &Key::Down } else { &key })
            {
                return self.compose(next);
            }
            if let Some(action) = self.bound(&commands, true, dimensions) {
                return action;
            }
            return match key {
                Key::Char('k') if matches!(&self.modal, Modal::ShellOutput {shell,..} if shell.status()=="running") => {
                    Action::VerifyKill
                }
                Key::Char('e') if matches!(self.modal, Modal::None) => {
                    self.run(Command::Editor, dimensions.0)
                }
                Key::Char('s') => self.run(Command::Status, dimensions.0),
                Key::Char('U') => {
                    let (usage, requests) = crate::usage::Usage::open();
                    self.modal = Modal::Usage(Box::new(usage));
                    Action::Usage(requests)
                }
                Key::Char('r') => {
                    self.modal = Modal::Decisions(0);
                    Action::None
                }
                Key::Char('g') if self.id.is_some() && matches!(self.modal, Modal::None) => {
                    self.run(Command::Timeline, dimensions.0)
                }
                Key::Char('x') if self.id.is_some() && matches!(self.modal, Modal::None) => {
                    self.run(Command::Export, dimensions.0)
                }
                Key::Char('t') if matches!(self.modal, Modal::None) => {
                    self.run(Command::Themes, dimensions.0)
                }
                _ => Action::None,
            };
        }
        let commands = self.keymap.commands(false, &key);
        if self.slash.is_some() && matches!(self.modal, Modal::None) {
            let entries = crate::slash::catalog(crate::palette::slash_entries(self));
            let shown = crate::slash::matches(
                &entries,
                crate::slash::search(&self.draft.text, self.draft.cursor()),
            );
            let selected = self.slash.unwrap_or_default();
            match key {
                Key::Up | Key::Ctrl('p') => {
                    if !shown.is_empty() {
                        self.slash = Some(selected.checked_sub(1).unwrap_or(shown.len() - 1));
                    }
                    return Action::None;
                }
                Key::Down | Key::Ctrl('n') => {
                    if !shown.is_empty() {
                        self.slash = Some((selected + 1) % shown.len());
                    }
                    return Action::None;
                }
                Key::Escape => {
                    self.hide_slash();
                    return Action::None;
                }
                Key::Enter | Key::Tab => {
                    let Some(entry) = shown
                        .get(selected.min(shown.len().saturating_sub(1)))
                        .map(|index| entries[*index].clone())
                    else {
                        return Action::None;
                    };
                    self.hide_slash();
                    return match entry.command {
                        Some(command)
                            if !crate::drafting::arguments(command)
                                && !crate::history::arguments(command) =>
                        {
                            self.run(command, dimensions.0)
                        }
                        _ => {
                            self.draft.clear();
                            self.draft.insert(&format!("/{} ", entry.name));
                            Action::None
                        }
                    };
                }
                _ => {}
            }
        }
        if matches!(self.modal, Modal::None)
            && let Some(next) = crate::composer::key(self, &key)
        {
            return self.compose(next);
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
                        && !self.receipt.as_ref().is_some_and(|item| {
                            matches!(item.state, SendState::Uncertain | SendState::NeedWake)
                        })
                        && let Some(id) = crate::switcher::chosen(self, &select.filter.text, index)
                    {
                        return Action::Switch(id);
                    }
                    Action::None
                }
            };
        }
        if matches!(self.modal, Modal::Agents(_)) {
            let options = self.agent_options();
            let Modal::Agents(select) = &mut self.modal else {
                unreachable!()
            };
            let view = crate::dialog::View::new(&options, &select.filter.text, &[]);
            let viewport =
                crate::dialog::viewport(crate::dialog::Layout::Dialog, dimensions, &view);
            match select.key(key, &view, viewport) {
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
            return match crate::mcp::key(&self.mcp, state, key, dimensions) {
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
            let (options, promoted, commands) = crate::palette::options(self, dimensions.0);
            let Modal::Commands(select) = &mut self.modal else {
                unreachable!()
            };
            let view = crate::dialog::View::new(&options, &select.filter.text, &promoted);
            let viewport = crate::dialog::palette_viewport(dimensions.1);
            match select.key(key, &view, viewport) {
                crate::dialog::Outcome::Close => self.modal = Modal::None,
                crate::dialog::Outcome::Submit(index) => {
                    self.modal = Modal::None;
                    return self.run(commands[index], dimensions.0);
                }
                crate::dialog::Outcome::None => {}
            }
            return Action::None;
        }
        if let Some(action) = self.route(&key, dimensions.0) {
            return action;
        }
        match &mut self.modal {
            Modal::Commands(_)
            | Modal::Agents(_)
            | Modal::Sessions(_)
            | Modal::Mcp(_)
            | Modal::Service(_)
            | Modal::Projects(_)
            | Modal::Workspaces(_) => {
                unreachable!()
            }
            Modal::ConfirmYolo(change, row, confirm) => {
                let (value, row) = (change.clone(), *row);
                let Some(accepted) = confirm.key(&key) else {
                    return Action::None;
                };
                self.modal = row.map_or(Modal::None, Modal::Approval);
                if accepted {
                    return self.change_approval(value, row, true);
                }
                return Action::None;
            }
            Modal::Approval(row) => {
                let index = *row;
                let category = ["permissions", "guardrails", "answers"][index];
                match key {
                    Key::Escape => self.modal = Modal::None,
                    Key::Up => *row = row.saturating_sub(1),
                    Key::Down => *row = row.saturating_add(1).min(2),
                    Key::Char('1' | '2' | '3') => {
                        let mode = match key {
                            Key::Char('1') => "manual",
                            Key::Char('2') => "yolo",
                            _ => "auto",
                        };
                        return self.change_approval(
                            json!({"permissions":mode,"guardrails":mode,"answers":mode}),
                            Some(index),
                            false,
                        );
                    }
                    Key::Left | Key::Right => {
                        let modes = ["manual", "yolo", "auto"];
                        if let Some(at) = modes
                            .iter()
                            .position(|mode| self.approval()[category] == *mode)
                        {
                            let mode = modes[(at + if key == Key::Left { 2 } else { 1 }) % 3];
                            return self.change_approval(
                                json!({(category):mode}),
                                Some(index),
                                false,
                            );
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
                use crate::model::{Pick, Stage, options};
                let choices = options(&self.models, stage, &filter.text);
                match key {
                    Key::Escape => self.modal = Modal::None,
                    Key::Up => *selected = selected.saturating_sub(1),
                    Key::Down => {
                        *selected = selected
                            .saturating_add(1)
                            .min(choices.len().saturating_sub(1))
                    }
                    Key::Enter if self.busy.is_none() => {
                        if let Some((_, choice)) = choices.into_iter().nth(*selected) {
                            let selection = match choice {
                                Pick::Model(m)
                                    if m["profiles"].as_array().is_some_and(|p| !p.is_empty()) =>
                                {
                                    *stage = Stage::Profile(m);
                                    None
                                }
                                Pick::Model(m) => {
                                    *stage = Stage::Variant(m, None);
                                    None
                                }
                                Pick::Profile(m, p) => {
                                    *stage = Stage::Variant(m, p);
                                    None
                                }
                                Pick::Selection(r) => Some(r),
                            };
                            *selected = 0;
                            filter.clear();
                            if let Some(value) = &selection
                                && let Some(op) = crate::drafting::chosen(self, value)
                            {
                                self.modal = Modal::None;
                                return Action::Drafting(op);
                            }
                            if let Some(value) = selection {
                                self.preferred_models.insert(self.id.clone(), value);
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
            Modal::ShellOutput { back, text, .. } => {
                let rows = dimensions.1.saturating_sub(7).max(1);
                match key {
                    Key::Escape => {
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
                let step = dimensions.1.saturating_sub(4).max(1);
                match key {
                    Key::Escape if detail.is_some() => *detail = None,
                    Key::Escape => self.modal = Modal::None,
                    Key::Ctrl('r') => return Action::Changes,
                    Key::Enter if detail.is_none() && *selected < self.changes.len() => {
                        *detail = Some(0)
                    }
                    Key::Down | Key::PageDown => {
                        let n = if key == Key::PageDown { step } else { 1 };
                        if let Some(offset) = detail {
                            *offset = offset.saturating_add(n);
                        } else {
                            *selected = selected
                                .saturating_add(n)
                                .min(self.changes.len().saturating_sub(1));
                        }
                    }
                    Key::Up | Key::PageUp => {
                        let n = if key == Key::PageUp { step } else { 1 };
                        if let Some(offset) = detail {
                            *offset = offset.saturating_sub(n);
                        } else {
                            *selected = selected.saturating_sub(n);
                        }
                    }
                    _ => {}
                }
                return Action::None;
            }
            Modal::Help => {
                if key == Key::Escape {
                    self.modal = Modal::None;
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
                return match usage.key(key) {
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
                    Key::Down => {
                        *selected = (*selected + 1).min(self.decisions.len().saturating_sub(1))
                    }
                    Key::Enter => {
                        if let Some(request) = self.decisions.get(*selected).cloned() {
                            if !self
                                .decision_draft
                                .as_ref()
                                .is_some_and(|draft| draft.request.identity == request.identity)
                            {
                                self.decision_draft = Some(DecisionDraft {
                                    request,
                                    answer: Editor::default(),
                                    selected: None,
                                    scroll: 0,
                                });
                            }
                            self.modal = Modal::Decision;
                        }
                    }
                    Key::Ctrl('r') => return Action::Refresh,
                    _ => {}
                }
                return Action::None;
            }
            Modal::Decision => return self.edit_decision(key, dimensions.1),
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
            Modal::None => {}
        }
        match key {
            Key::Ctrl('d') if self.draft.text.is_empty() && commands.contains(&"app_exit") => {
                Action::Quit
            }
            Key::Enter => {
                if !self.draft.pasted {
                    if let Some(next) = crate::actions::submit(self) {
                        return self.act(next);
                    }
                    if let Some(next) = crate::drafting::submit(self) {
                        return self.drafted(next);
                    }
                    if let Some(next) = crate::history::submit(self) {
                        return self.history(next);
                    }
                    if let Some(command) = self
                        .draft
                        .text
                        .trim()
                        .strip_prefix('/')
                        .and_then(|name| crate::palette::slash(self, name))
                    {
                        self.draft.clear();
                        return self.run(command, dimensions.0);
                    }
                    match self.draft.text.trim() {
                        "/autonomous" => {
                            self.draft.clear();
                            return self.open_approval();
                        }
                        "/review" => {
                            self.draft.clear();
                            self.modal = Modal::Decisions(0);
                            return Action::None;
                        }
                        "/pending" => {
                            self.draft.clear();
                            self.open_pending();
                            return Action::None;
                        }
                        "/discard-send" if self.busy.is_none() => {
                            if let Some(receipt) = self.receipt.take()
                                && self.draft.text.trim() == "/discard-send"
                            {
                                self.draft.clear();
                                self.draft.insert(receipt.text());
                            } else {
                                self.draft.clear();
                            }
                            self.status(
                                "Local send tracking cleared; backend work was not cancelled",
                                false,
                            );
                            return Action::None;
                        }
                        _ => {}
                    }
                }
                self.send(Delivery::Steer)
            }
            Key::Ctrl('q') => self.send(Delivery::Queue),
            _ if self.id.is_some() && commands.contains(&"session_child_first") => {
                if crate::composer::prompt_moves(&mut self.draft, &key) {
                    return Action::None;
                }
                let next = crate::composer::toggle(self);
                self.compose(next)
            }
            Key::Ctrl('r') => Action::Refresh,
            _ if commands.contains(&"session_interrupt")
                && self.transcript.running
                && self.can_write() =>
            {
                self.interrupt = Some(Instant::now());
                self.status("Ctrl+G confirms interruption of this Session", false);
                Action::None
            }
            Key::Ctrl('g')
                if self
                    .interrupt
                    .take()
                    .is_some_and(|time| time.elapsed() <= Duration::from_secs(5))
                    && self.transcript.running =>
            {
                if let Some(id) = &self.id {
                    Action::Control(
                        Identity::Interrupt(id.clone()),
                        Call {
                            operation: "session.interrupt",
                            scope: Scope::Session(id.clone()),
                            request: json!({"params":{"sessionID":id}}),
                        },
                        "Interrupt",
                    )
                } else {
                    Action::None
                }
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
                self.interrupt = None;
                let before = self.draft.text.clone();
                self.draft.edit(if key == Key::Ctrl('d') {
                    Key::Delete
                } else {
                    key
                });
                self.sync_slash(before != self.draft.text);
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
                "session_list" => self.run(Command::Sessions, dimensions.0),
                "help_show" => self.run(Command::Help, dimensions.0),
                "session_new" if idle => Action::Create(None),
                "session_queued_prompts" if session => self.run(Command::Pending, dimensions.0),
                "app_exit" if leader && idle => Action::Quit,
                "messages_redo" if idle && crate::actions::reverted(self) => {
                    self.run(Command::Redo, dimensions.0)
                }
                "session_compact" if session && idle => self.run(Command::Compact, dimensions.0),
                "messages_undo" if session && idle => self.run(Command::Undo, dimensions.0),
                "sidebar_toggle" if session && idle => self.run(Command::Sidebar, dimensions.0),
                "session_child_first" if leader && idle => {
                    self.run(Command::Subagents, dimensions.0)
                }
                "session_rename" if session && idle && self.fresh => {
                    self.run(Command::Rename, dimensions.0)
                }
                "prompt_steer" if idle => self.send(Delivery::Steer),
                "command_list" if idle => {
                    self.modal = Modal::Commands(crate::dialog::Select::default());
                    Action::None
                }
                "messages_first" | "messages_last" | "messages_last_user"
                    if session
                        && idle
                        && self.interrupt.is_none()
                        && self.draft.text.is_empty() =>
                {
                    match crate::keymap::command(name) {
                        Some(command) => self.run(command, dimensions.0),
                        None => continue,
                    }
                }
                "session_parent" | "session_child_cycle" | "session_child_cycle_reverse"
                    if idle && self.draft.text.is_empty() =>
                {
                    match crate::keymap::command(name) {
                        Some(command)
                            if crate::palette::options(self, dimensions.0)
                                .2
                                .contains(&command) =>
                        {
                            self.run(command, dimensions.0)
                        }
                        _ => continue,
                    }
                }
                name if idle && name.starts_with("session_quick_switch_") => {
                    match crate::keymap::command(name) {
                        Some(command) => self.run(command, dimensions.0),
                        None => continue,
                    }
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
                    Some(command)
                        if crate::palette::options(self, dimensions.0)
                            .2
                            .contains(&command) =>
                    {
                        self.run(command, dimensions.0)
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
            Next::Switch(id) => Action::Switch(id),
            Next::Op(op) => Action::Composer(op),
            Next::Draft(op) => Action::Drafting(op),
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

    fn hide_slash(&mut self) {
        if self.draft.text.starts_with('/') && !self.draft.text.ends_with(' ') {
            self.draft.clear();
        }
        self.slash = None;
    }

    fn sync_slash(&mut self, changed: bool) {
        let cursor = self.draft.cursor();
        let before = &self.draft.text[..cursor];
        if self.slash.is_some() {
            if cursor == 0
                || before.contains(char::is_whitespace)
                || crate::slash::hidden_text(&self.draft.text)
            {
                self.hide_slash();
            } else if changed {
                self.slash = Some(0);
            }
            return;
        }
        if changed
            && cursor > 0
            && self.draft.text.starts_with('/')
            && !before.contains(char::is_whitespace)
        {
            self.slash = Some(0);
        }
    }

    fn run(&mut self, command: Command, width: usize) -> Action {
        match command {
            Command::Sessions => {
                crate::switcher::open(self);
                Action::List
            }
            Command::New => Action::Create(None),
            Command::Reviews => {
                self.modal = Modal::Decisions(0);
                Action::None
            }
            Command::RetryChanges => Action::Changes,
            Command::Approval => self.open_approval(),
            Command::ApprovalManual | Command::ApprovalAuto | Command::ApprovalYolo => {
                let mode = match command {
                    Command::ApprovalManual => "manual",
                    Command::ApprovalAuto => "auto",
                    _ => "yolo",
                };
                let before = self.approval();
                let categories = ["permissions", "guardrails", "answers"];
                if before.is_null() || categories.iter().all(|&cat| before[cat] == mode) {
                    return Action::None;
                }
                self.change_approval(
                    json!({"permissions":mode,"guardrails":mode,"answers":mode}),
                    None,
                    false,
                )
            }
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
                self.shells.clear();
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
                crate::rail::toggle(self, width);
                Action::None
            }
            Command::Help => {
                self.modal = Modal::Help;
                Action::None
            }
            Command::Chrome => {
                self.modal = Modal::Chrome(0);
                Action::None
            }
            Command::Exit => Action::Quit,
            Command::Projects => {
                self.modal = Modal::Projects(Box::new(crate::projects::Projects::new(
                    self.id.clone(),
                    epoch_millis(),
                )));
                Action::Projects
            }
            Command::Workspaces => {
                let (state, load) = crate::workspaces::Workspaces::new();
                self.modal = Modal::Workspaces(state);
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
            | Command::Pair
            | Command::Debug
            | Command::Dots
            | Command::KeepAwake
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
            Command::NextMessage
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
            crate::services::Next::Copy(text) => Action::Copy(text),
            crate::services::Next::Mcp => {
                self.modal = Modal::Mcp(crate::mcp::Dialog::default());
                Action::Mcp
            }
        }
    }

    fn route(&mut self, key: &Key, width: usize) -> Option<Action> {
        use crate::{projects, workspaces};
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
            },
            Modal::Workspaces(state) => match state.key(key, width, &self.location.directory) {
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
                workspaces::Outcome::Forget(project, directory) => {
                    Action::WorkspaceWrite(workspaces::Write::Forget, project, directory)
                }
            },
            _ => return None,
        })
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

    fn edit_decision(&mut self, key: Key, height: usize) -> Action {
        let Some(draft) = self.decision_draft.as_mut() else {
            self.modal = Modal::None;
            return Action::None;
        };
        match key {
            Key::Escape => self.modal = Modal::Decisions(0),
            Key::PageUp => draft.scroll = draft.scroll.saturating_sub((height / 4).max(1)),
            Key::PageDown => draft.scroll = draft.scroll.saturating_add((height / 4).max(1)),
            Key::Tab => {
                draft.selected = Some(
                    draft
                        .selected
                        .map_or(0, |i| (i + 1) % draft.request.actions.len()),
                )
            }
            Key::Ctrl('g') => {
                let identity = draft.request.identity.clone();
                let Some(current) = self
                    .decisions
                    .iter()
                    .find(|entry| entry.identity == identity)
                else {
                    self.status("That request is not pending in the current view", true);
                    return Action::None;
                };
                if current.location.is_some() && !self.forms_fresh {
                    self.status("Waiting for fresh Location Forms; nothing was sent", false);
                    return Action::None;
                }
                let action = draft.selected.and_then(|i| draft.request.actions.get(i));
                let Some(selected) = current
                    .actions
                    .iter()
                    .position(|candidate| Some(candidate) == action)
                else {
                    self.status("Choose an action with Tab before confirming", true);
                    return Action::None;
                };
                return match current.control(selected, &draft.answer.text) {
                    Ok(call) => Action::Control(Identity::Decision(identity), call, "Decision"),
                    Err(error) => {
                        self.status(error.to_string(), true);
                        Action::None
                    }
                };
            }
            key if draft.request.input_hint.is_some() => {
                draft
                    .answer
                    .edit(if key == Key::Enter { Key::Newline } else { key })
            }
            _ => {}
        }
        Action::None
    }

    fn send(&mut self, delivery: Delivery) -> Action {
        if !self.can_write() {
            self.status("Waiting for current Session state; draft retained", false);
            return Action::None;
        }
        if !self.decisions.is_empty() {
            self.modal = Modal::Decisions(0);
            self.status("Review the pending request before sending a prompt", false);
            return Action::None;
        }
        if self
            .receipt
            .as_ref()
            .is_some_and(|receipt| !matches!(receipt.state, SendState::Sent))
        {
            self.status(
                "Previous send is unresolved; inspect its receipt or use /discard-send",
                true,
            );
            return Action::None;
        }
        if self.transcript.info["time"]["archived"].is_number() {
            self.status("This Session is archived", true);
            return Action::None;
        }
        let Some(prompt) = Prompt::from_draft(&self.draft, delivery) else {
            return Action::None;
        };
        if !crate::target::ready(self) {
            if self.id.is_none() && self.catalog.ready && crate::target::agent(self).is_none() {
                return Action::Integrations;
            }
            return Action::None;
        }
        if self.id.is_none() {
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

    fn establish(&mut self, synchronized: Synchronized, epoch: &str, id: &str) -> io::Result<()> {
        if !matches_location(&synchronized.snapshot["session"], &self.location) {
            return Err(io::Error::other(
                "the selected Session does not belong to this Location",
            ));
        }
        self.transcript.latest(id, epoch, synchronized.snapshot)?;
        self.transcript.pending = synchronized.pending;
        self.transcript.running = synchronized.running;
        self.autonomy = synchronized.autonomy;
        self.decisions.retain(|request| request.location.is_some());
        self.decisions.extend(synchronized.decisions);
        if let Some(draft) = &mut self.decision_draft
            && let Some(current) = self
                .decisions
                .iter()
                .find(|p| p.identity == draft.request.identity)
        {
            let action = draft
                .selected
                .and_then(|index| draft.request.actions.get(index));
            draft.selected = current
                .actions
                .iter()
                .position(|candidate| Some(candidate) == action);
            draft.request = current.clone();
        }
        self.reconcile_receipt();
        self.fresh = true;
        crate::composer::invalidate(self);
        Ok(())
    }

    fn reconcile_receipt(&mut self) {
        if let Some(receipt) = &mut self.receipt {
            if self
                .transcript
                .find(&receipt.id)
                .is_some_and(|message| message["time"]["consumed"].is_number())
            {
                self.receipt = None;
            } else if receipt.state == SendState::NeedWake && receipt.epoch != self.epoch {
                receipt.state = SendState::Uncertain;
            }
        }
    }
}

pub(crate) async fn run(
    target: &mut Target,
    location: Location,
    selection: Selection,
) -> io::Result<()> {
    let mut terminal = Terminal::open()?;
    let mut app = App::new(location, selection);
    app.apply_settings(crate::settings::Settings::load());
    let mut ticks = interval(Duration::from_millis(35));
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        let Some(client) =
            while_waiting(&mut terminal, &mut ticks, &mut app, target.connect()).await?
        else {
            return Ok(());
        };
        let client = match client {
            Ok(client) => {
                app.services.info.password = client.password().unwrap_or_default().into();
                client
            }
            Err(error) => {
                app.disconnected(&error.to_string());
                if while_waiting(&mut terminal, &mut ticks, &mut app, sleep(RECONNECT))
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
        let opened = while_waiting(
            &mut terminal,
            &mut ticks,
            &mut app,
            open(&client, requested, exact, latest),
        )
        .await;
        let (location, id, subscription) = match opened {
            Ok(Some(Ok(result))) => result,
            Ok(Some(Err(error))) => {
                let _ = client.shutdown().await;
                app.disconnected(&error.to_string());
                if while_waiting(&mut terminal, &mut ticks, &mut app, sleep(RECONNECT))
                    .await?
                    .is_none()
                {
                    return Ok(());
                }
                continue;
            }
            Ok(None) => {
                let _ = client.shutdown().await;
                return Ok(());
            }
            Err(error) => {
                let _ = client.shutdown().await;
                return Err(error);
            }
        };
        app.location = location;
        if app.selection == Selection::Latest {
            if let Some(id) = id {
                app.switch(id)
            } else {
                app.selection = Selection::Home;
            }
        }
        app.epoch = client.source_epoch().to_owned();
        app.online = true;
        app.fresh = app.id.is_none();
        app.status(
            if app.fresh {
                "Connected"
            } else {
                "Synchronizing Session"
            },
            false,
        );
        let flow = connected(&mut terminal, &mut ticks, &mut app, &client, subscription).await;
        let _ = client.shutdown().await;
        match flow? {
            Flow::Resume => {}
            Flow::Quit => return Ok(()),
            Flow::Switch(id) => {
                app.switch(id);
                crate::actions::arrive(&mut app);
            }
            Flow::Home(directory) => app.home(directory),
            Flow::Lost => {
                app.disconnected("Connection lost · retaining this view and draft");
                if while_waiting(&mut terminal, &mut ticks, &mut app, sleep(RECONNECT))
                    .await?
                    .is_none()
                {
                    return Ok(());
                }
            }
        }
    }
}

async fn while_waiting<F: Future>(
    terminal: &mut Terminal,
    ticks: &mut Interval,
    app: &mut App,
    future: F,
) -> io::Result<Option<F::Output>> {
    tokio::pin!(future);
    loop {
        tokio::select! {
            output=&mut future=>return Ok(Some(output)),
            _=ticks.tick()=>{
                let dimensions=terminal.size()?;
                for key in terminal.keys()? {
                    if matches!(app.edit(key,dimensions),Action::Quit) {return Ok(None);}
                }
                terminal.title(crate::system::terminal_title(app).as_deref())?;
                terminal.draw(view::frame(app,dimensions))?;
            }
        }
    }
}

async fn open(
    client: &Client,
    location: Location,
    mut id: Option<String>,
    latest: bool,
) -> io::Result<(Location, Option<String>, Subscription)> {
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
    if latest {
        id = sessions(client, &backend, None)
            .await?
            .iter()
            .find(|item| item["time"]["archived"].is_null())
            .and_then(|item| wire::field(item, "id"))
            .map(str::to_owned);
    }
    let scope = match id.as_ref() {
        Some(id) => json!({"session":id}),
        None => json!({"global":{}}),
    };
    let subscription = timeout(
        wire::READ_TIMEOUT,
        client.subscribe(
            "event.subscribe",
            Scope::Global,
            wire::encode(json!({"scope":scope})),
        ),
    )
    .await
    .map_err(|_| io::Error::other("event subscription timed out"))?
    .map_err(|_| io::Error::other("could not subscribe to the selected Session"))?;
    Ok((backend, id, subscription))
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
    Ok(items
        .iter()
        .filter(|item| matches_location(item, location) && item["origin"] != "dots-executor")
        .cloned()
        .collect())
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

async fn snapshot(client: &Client, id: &str, before: Option<&str>) -> io::Result<Value> {
    let mut query = json!({"limit":PAGE});
    if let Some(before) = before {
        query["before"] = json!(before);
    }
    let mut result = wire::read(
        client,
        "session.snapshot",
        Scope::Session(id.into()),
        json!({"params":{"sessionID":id},"query":query}),
    )
    .await?;
    Ok(result["data"].take())
}

async fn synchronize(client: &Client, id: &str) -> io::Result<Synchronized> {
    let snapshot = snapshot(client, id, None).await?;
    let (mut pending, decisions, running, mut autonomy) = tokio::try_join!(
        wire::read(
            client,
            "session.pending.list",
            Scope::Session(id.into()),
            json!({"params":{"sessionID":id}})
        ),
        decision::read(client, id),
        wire::read(
            client,
            "session.outstanding",
            Scope::Machine,
            json!({"query":{}})
        ),
        wire::read(
            client,
            "session.autonomy.get",
            Scope::Session(id.into()),
            json!({"params":{"sessionID":id}})
        ),
    )?;
    let pending = pending["data"]
        .as_array_mut()
        .map(std::mem::take)
        .ok_or_else(|| io::Error::other("invalid pending input list"))?;
    let running = running["running"]
        .as_array()
        .ok_or_else(|| io::Error::other("invalid Session activity list"))?
        .iter()
        .any(|value| value.as_str() == Some(id));
    Ok(Synchronized {
        snapshot,
        autonomy: autonomy["data"].take(),
        pending,
        decisions,
        running,
    })
}

fn session_call(operation: &'static str, id: &str, payload: Value) -> Call {
    Call {
        operation,
        scope: Scope::Session(id.into()),
        request: json!({"params":{"sessionID":id},"payload":payload}),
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

fn write(jobs: &mut JoinSet<Reply>, client: &Client, mutation: Mutation, call: Call) {
    let client = client.clone();
    jobs.spawn(async move {
        let result = match timeout(
            Duration::from_secs(5),
            client.call(call.operation, call.scope, wire::encode(call.request)),
        )
        .await
        {
            Ok(Ok(value)) => wire::decode(value).map_err(|_| Settlement::Unknown),
            Ok(Err(Error::Server { .. })) => Err(Settlement::Rejected),
            Ok(Err(
                Error::Unsent
                | Error::RequestRejected(_)
                | Error::UnknownOperation(_)
                | Error::Domain(_)
                | Error::WrongMethod { .. },
            )) => Err(Settlement::Unsent),
            _ => Err(Settlement::Unknown),
        };
        Reply::Write(mutation, result)
    });
}

fn admit(
    app: &mut App,
    jobs: &mut JoinSet<Reply>,
    client: &Client,
    prompt: Prompt,
) -> io::Result<()> {
    let Some(session) = &app.id else {
        return Ok(());
    };
    if let Some(agent) = app.preferred_agents.get(&app.id) {
        if wire::field(&app.transcript.info, "agent") != Some(agent.as_str()) {
            let identity = Identity::Agent(session.clone(), agent.clone());
            if app.uncertain.contains(&identity) {
                app.status("Agent switch is unresolved; refresh before sending", true);
                return Ok(());
            }
            let call = session_call("session.switchAgent", session, json!({"agent":agent}));
            let mutation = Mutation::Control(identity, "Switch agent");
            app.busy = Some(mutation.clone());
            app.auto_prompt = Some((app.epoch.clone(), session.clone(), prompt));
            write(jobs, client, mutation, call);
            return Ok(());
        }
        app.preferred_agents.remove(&app.id);
    }
    if let Some(model) = app.preferred_models.get(&app.id) {
        if app.transcript.info["model"] != *model {
            let identity = Identity::Model(session.clone(), model.to_string());
            if app.uncertain.contains(&identity) {
                app.status("Model switch is unresolved; refresh before sending", true);
                return Ok(());
            }
            let call = session_call("session.switchModel", session, json!({"model":model}));
            let mutation = Mutation::Control(identity, "Switch model");
            app.busy = Some(mutation.clone());
            app.auto_prompt = Some((app.epoch.clone(), session.clone(), prompt));
            write(jobs, client, mutation, call);
            return Ok(());
        }
        app.preferred_models.remove(&app.id);
    }
    let submission = Submission {
        id: new_id("msg")?,
        prompt,
        state: SendState::Admitting,
        epoch: app.epoch.clone(),
        admitted: None,
    };
    let call = submission.admission(session);
    if app.draft.text == submission.prompt.text {
        app.draft.clear();
    }
    app.receipt = Some(submission);
    app.busy = Some(Mutation::Admitted);
    write(jobs, client, Mutation::Admitted, call);
    Ok(())
}

enum Flow {
    Resume,
    Quit,
    Switch(String),
    Home(String),
    Lost,
}

async fn connected(
    terminal: &mut Terminal,
    ticks: &mut Interval,
    app: &mut App,
    client: &Client,
    mut stream: Subscription,
) -> io::Result<Flow> {
    let mut jobs = JoinSet::new();
    let mut needs_sync = app.id.is_some();
    let mut syncing = false;
    let mut buffered = Vec::new();
    let mut listing = false;
    let mut loading_shell: Option<u64> = None;
    let mut next_output = Instant::now();
    let mut reading_changes = false;
    let mut changes_dirty = true;
    let mut needs_forms = true;
    let mut reading_forms = false;
    app.forms_fresh = false;
    let mut next_refresh = Instant::now() + Duration::from_secs(10);
    let mut needs_chrome = true;
    let mut reading_chrome = false;
    let mut needs_accounting = false;
    let mut reading_accounting = false;
    let mut needs_mcp = true;
    let mut reading_mcp = false;
    service_jobs(&mut jobs, client, &app.location, crate::services::startup());
    {
        let client = client.clone();
        jobs.spawn(async move {
            Reply::System(crate::system::perform(&client, crate::system::startup()).await)
        });
    }
    if let Some(id) = app.id.clone() {
        let client = client.clone();
        jobs.spawn(async move { Reply::Owner(crate::browse::owner(&client, id).await) });
    }
    loop {
        if needs_mcp && !reading_mcp {
            let client = client.clone();
            let location = app.location.clone();
            jobs.spawn(async move { Reply::Mcp(crate::mcp::list(&client, &location).await) });
            needs_mcp = false;
            reading_mcp = true;
        }
        if needs_accounting
            && !reading_accounting
            && let Some(id) = app.id.clone()
        {
            let client = client.clone();
            jobs.spawn(async move { accounting(&client, id).await });
            needs_accounting = false;
            reading_accounting = true;
        }
        if needs_chrome && !reading_chrome {
            let client = client.clone();
            let location = app.location.clone();
            jobs.spawn(async move { Reply::Chrome(chrome(&client, &location).await) });
            needs_chrome = false;
            reading_chrome = true;
        }
        if let Modal::ShellOutput { shell, cursor, .. } = &app.modal
            && loading_shell != Some(app.shell_serial)
            && Instant::now() >= next_output
            && let Some(id) = app.id.clone()
        {
            let owner = app.shell_serial;
            let shell = shell.clone();
            let cursor = *cursor;
            let client = client.clone();
            jobs.spawn(async move {
                Reply::Output(owner, shell::output(&client, &id, &shell, cursor).await)
            });
            loading_shell = Some(owner);
        }
        if app.fresh
            && changes_dirty
            && !reading_changes
            && let Some(id) = app.id.clone()
        {
            let client = client.clone();
            app.changes_status = "Loading captured changes".into();
            jobs.spawn(async move { Reply::Changes(captured_changes(&client, &id).await) });
            changes_dirty = false;
            reading_changes = true;
        }
        if let Some(request) = crate::connect::due(app) {
            service_jobs(&mut jobs, client, &app.location, vec![request]);
        }
        if let Some(op) = crate::composer::due(app) {
            let client = client.clone();
            jobs.spawn(async move { Reply::Composer(crate::composer::perform(&client, op).await) });
        }
        if needs_forms && !reading_forms {
            let client = client.clone();
            let location = app.location.clone();
            jobs.spawn(
                async move { Reply::Forms(decision::read_location(&client, &location).await) },
            );
            reading_forms = true;
            needs_forms = false;
        }
        if needs_sync
            && !syncing
            && !app.paging
            && let Some(id) = app.id.clone()
        {
            let client = client.clone();
            jobs.spawn(async move { Reply::Sync(synchronize(&client, &id).await) });
            needs_sync = false;
            syncing = true;
            app.fresh = false;
        }
        if app.can_write() {
            if let Some(id) = app.id.clone()
                && let Some(change) = app.setup_autonomy.remove(&id)
            {
                let identity = Identity::Autonomy(id.clone(), change.to_string());
                let call = session_call("session.autonomy.set", &id, change);
                let mutation = Mutation::Control(identity, "Autonomy");
                app.busy = Some(mutation.clone());
                write(&mut jobs, client, mutation, call);
            } else if let Some(op) = crate::actions::due(app)
                && let Some(id) = app.id.clone()
            {
                let client = client.clone();
                jobs.spawn(async move {
                    let result = crate::actions::perform(&client, &id, &op).await;
                    Reply::Act(id, op, result)
                });
            } else if let Some((epoch, session, prompt)) = app.auto_prompt.as_ref()
                && app.decisions.is_empty()
            {
                let current = epoch == &app.epoch && app.id.as_ref() == Some(session);
                let prompt = prompt.clone();
                app.auto_prompt = None;
                if current {
                    admit(app, &mut jobs, client, prompt)?;
                }
            } else if let (Some(session), Some(receipt)) = (&app.id, &mut app.receipt)
                && let Some(call) = receipt.wake(session, &app.epoch)
            {
                receipt.state = SendState::Waking;
                app.busy = Some(Mutation::Woken);
                write(&mut jobs, client, Mutation::Woken, call);
            }
        }
        if let Modal::Projects(state) = &mut app.modal
            && app.id.is_some()
            && !state.listening
        {
            state.listening = true;
            state.events = crate::projects::subscribe(client).await;
        }
        tokio::select! {
            biased;
            kind=async {match &mut app.modal {Modal::Projects(state)=>crate::projects::next(&mut state.events).await,_=>None}}, if matches!(&app.modal,Modal::Projects(state) if state.events.is_some())=>{
                if let (Modal::Projects(state),Some(kind))=(&mut app.modal,kind) && crate::projects::refreshes(&kind) && !state.scheduled {
                    state.scheduled=true;
                    let client=client.clone();
                    jobs.spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                        Reply::Projects(crate::projects::load(&client).await)
                    });
                }
            }
            event=stream.next()=>{
                let event=match event {Ok(Some(value))=>wire::decode(value),_=>return Ok(Flow::Lost)};
                let Ok(event)=event else {return Ok(Flow::Lost);};
                if wire::field(&event,"sourceEpoch").is_some_and(|source|source!=app.epoch) {return Ok(Flow::Lost);}
                if matches!(wire::field(&event,"type"),Some("vcs.branch.updated" | "agent.updated")) {
                    needs_chrome = true;
                }
                if matches!(wire::field(&event,"type"),Some("mcp.status.changed" | "mcp.tools.changed")) {
                    needs_mcp = true;
                }
                if let (Modal::Usage(usage),Some(kind))=(&mut app.modal,wire::field(&event,"type"))
                    && let Some(request) = usage.event(kind) {
                    let client=client.clone();let location=app.location.clone();
                    jobs.spawn(async move {Reply::Usage(crate::usage::read(&client,&location,request).await)});
                }
                if let (Modal::Projects(state),Some(kind))=(&mut app.modal,wire::field(&event,"type"))
                    && crate::projects::refreshes(kind) && !state.scheduled {
                    state.scheduled=true;
                    let client=client.clone();
                    jobs.spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                        Reply::Projects(crate::projects::load(&client).await)
                    });
                }
                if app.id.is_none() { continue; }
                if wire::field(&event["data"],"sessionID")==app.id.as_deref() {
                    match wire::field(&event,"type") {
                        Some("session.diagnostics.updated")=>app.diagnostics=Some(event["data"]["diagnostics"].clone()).filter(Value::is_object),
                        Some("session.usage.updated")=>{
                            if app.transcript.info.is_object() {
                                app.transcript.info["cost"]=event["data"]["cost"].clone();
                                app.transcript.info["tokens"]=event["data"]["tokens"].clone();
                            }
                            needs_accounting=true;
                        }
                        Some("session.step.ended"|"session.revert.staged"|"session.revert.cleared"|"session.compaction.ended")=>needs_accounting=true,
                        Some("todo.updated")=>if let Some(todos)=event["data"]["todos"].as_array() {app.todos=todos.clone();},
                        _=>{}
                    }
                }
                if matches!(wire::field(&event,"type"),Some("session.tool.success" | "session.task.updated")) {
                    changes_dirty = true;
                }
                if wire::field(&event,"type")==Some("session.task.updated") {
                    app.composer.dirty = true;
                }
                if syncing {
                    if buffered.len()>=EVENT_LIMIT {return Ok(Flow::Lost);}
                    buffered.push(event);
                } else if !apply_event(app,&event,&mut needs_sync) {return Ok(Flow::Lost);}
            }
            result=jobs.join_next(), if !jobs.is_empty()=>{
                let Some(Ok(result))=result else {return Ok(Flow::Lost);};
                match result {
                    Reply::Accounting(id,diagnostics,usage)=>{
                        reading_accounting=false;
                        if app.id.as_deref()==Some(id.as_str()) {
                            app.diagnostics=diagnostics;
                            app.usage=usage;
                        }
                    }
                    Reply::Mcp(result)=>{
                        reading_mcp=false;
                        match result {
                            Ok(servers)=>app.mcp=servers,
                            Err(error)=>if matches!(app.modal,Modal::Mcp(_)) {crate::actions::toast(app,crate::actions::Variant::Error,None,error,5000);},
                        }
                    }
                    Reply::Service(response)=>crate::services::settle(app,response),
                    Reply::McpToggle(server,result)=>{
                        if let Modal::Mcp(state)=&mut app.modal && state.loading.as_deref()==Some(server.as_str()) {state.loading=None;}
                        if let Err(error)=result {crate::actions::toast(app,crate::actions::Variant::Error,None,error,5000);}
                        needs_mcp=true;
                    }
                    Reply::Todos(id,result)=>if app.id.as_deref()==Some(id.as_str()) && let Ok(mut value)=result && let Some(todos)=value["data"].as_array_mut() {
                        app.todos=std::mem::take(todos);
                    },
                    Reply::Chrome(data)=>{
                        reading_chrome = false;
                        app.branch = data.branch;
                        app.catalog.settle(data.agents.is_some() && data.models.is_some() && data.default.is_some(), data.default);
                        if let Some(agents) = data.agents { app.agents = agents; }
                        if let Some(providers) = data.providers { app.providers = providers; }
                        if let Some(models) = data.models { app.models = models; }
                    }
                    Reply::Projects(result)=>if let Modal::Projects(state)=&mut app.modal {
                        state.scheduled=false;
                        state.apply(result,epoch_millis());
                        crate::browse::focus(app);
                    },
                    Reply::ProjectWrite(write,result)=>{
                        let open=if let Modal::Projects(state)=&mut app.modal {state.settle(&write,result)} else {None};
                        let client=client.clone();
                        jobs.spawn(async move {Reply::Projects(crate::projects::load(&client).await)});
                        if let Some(id)=open {
                            app.modal=Modal::None;
                            if app.id.as_ref()!=Some(&id) {return Ok(Flow::Switch(id));}
                        }
                    }
                    Reply::Inventory(generation,more,result)=>if let Modal::Workspaces(state)=&mut app.modal {
                        let details=terminal.size()?.0>=120;
                        if let Some(recent)=state.apply_page(generation,more,result,details) {
                            workspace_jobs(&mut jobs,client,crate::workspaces::Load{page:None,recent:Some(recent)});
                        }
                    },
                    Reply::Recent(generation,directory,result)=>if let Modal::Workspaces(state)=&mut app.modal {
                        state.apply_recent(generation,directory,result);
                    },
                    Reply::Usage(response)=>if let Modal::Usage(usage)=&mut app.modal {
                        for request in usage.apply(response) {
                            let client=client.clone();let location=app.location.clone();
                            jobs.spawn(async move {Reply::Usage(crate::usage::read(&client,&location,request).await)});
                        }
                    },
                    Reply::WorkspaceWrite(write,project,directory,result)=>crate::workspaces::settle(app,write,(&project,&directory),result),
                    Reply::Autonomy(result)=>{
                        match result {Ok(value)=>app.autonomy=value,Err(error)=>app.status(error.to_string(),true)}
                    }
                    Reply::Models(result)=>if matches!(app.modal,Modal::Models{..}) {
                        match result {Ok(items)=>app.models=items,Err(error)=>app.status(error.to_string(),true)}
                    },
                    Reply::Terminals(result)=>if matches!(app.modal,Modal::Terminals(_)) {
                        match result {Ok(items)=>app.terminals=items,Err(error)=>app.status(error.to_string(),true)}
                    },
                    Reply::Shells(owner,result)=>{
                        if owner!=app.shell_serial || !(matches!(app.modal,Modal::Shells(_)) || crate::composer::visible(app)==Some(crate::composer::Tab::Shell)) {continue;}
                        match result {
                            Ok(shells)=>{app.shells=shells;app.shell_notice.clear();}
                            Err(error)=>{app.shells.clear();app.shell_notice=format!("{error} · r retry");}
                        }
                    }
                    Reply::VerifyKill(owner,shell,result)=>{
                        if owner!=app.shell_serial || !matches!(&app.modal,Modal::ShellOutput{shell:current,..} if current.id==shell.id && current.owner==shell.owner) {continue;}
                        if !app.can_write() {app.status("Shell stop was not sent",true);continue;}
                        let Ok(info)=result else {app.status("Shell ownership could not be verified",true);continue;};
                        if wire::field(&info,"status")!=Some("running") {next_output=Instant::now();continue;}
                        let identity=Identity::KillShell(shell.owner.clone(),shell.id.clone());
                        if app.uncertain.contains(&identity) {app.status("Shell stop was not confirmed",true);continue;}
                        app.shell_serial+=1;
                        let mutation=Mutation::Control(identity,"Stop shell");
                        app.busy=Some(mutation.clone());
                        write(&mut jobs,client,mutation,Call { operation:"shell.remove",scope:Scope::Location(shell.location),request:json!({"query":{},"params":{"id":shell.id}}) });
                    }
                    Reply::Output(owner,result)=>{
                        if loading_shell==Some(owner) {loading_shell=None;}
                        if owner!=app.shell_serial {continue;}
                        if let Modal::ShellOutput{shell,text,ansi,cursor,..}=&mut app.modal {
                            match result {
                                Ok(page)=>{
                                    shell.info=page.info;
                                    shell::append_tail(text,&ansi.plain(&page.text));
                                    *cursor=page.cursor;
                                    app.shell_notice.clear();
                                    next_output=Instant::now()+if page.more {Duration::ZERO} else if shell.status()=="running" {Duration::from_secs(1)} else {Duration::from_secs(86400)};
                                }
                                Err(error)=>{app.shell_notice=format!("{error} · r retry");next_output=Instant::now()+Duration::from_secs(86400);}
                            }
                        }
                    }
                    Reply::Changes(result)=>{
                        reading_changes=false;
                        match result {
                            Ok(groups)=>{
                                if let Modal::Changes { selected, detail } = &mut app.modal {
                                    let old=app.changes.get(*selected);
                                    let index=old.and_then(|old| groups.iter().position(|item| item["path"]==old["path"] && item["placementMessageID"]==old["placementMessageID"]));
                                    *selected=index.unwrap_or(0);
                                    if index.is_none() { *detail=None; }
                                }
                                app.changes=groups;
                                app.changes_status.clear();
                            }
                            Err(error)=>{app.changes.clear(); app.changes_status=format!("Captured changes unavailable · {error}");}
                        }
                    }
                    Reply::Sync(result)=>{
                        syncing=false;
                        let Some(id)=app.id.clone() else {return Ok(Flow::Lost);};
                        let epoch=app.epoch.clone();
                        match result.and_then(|value|app.establish(value,&epoch,&id)) {
                            Ok(())=>{
                                needs_accounting=true;
                                let client=client.clone();
                                jobs.spawn(async move {
                                    let result=wire::read(&client,"session.todo.list",Scope::Session(id.clone()),json!({"params":{"sessionID":id}})).await;
                                    Reply::Todos(id,result)
                                });
                                if app.notice=="Synchronizing Session" || app.notice.starts_with("Connection lost") {app.status("Connected",false);}
                                for event in buffered.drain(..) {
                                    if !apply_event(app,&event,&mut needs_sync) {return Ok(Flow::Lost);}
                                }
                            }
                            Err(error)=>{
                                app.fresh=false;
                                app.status(format!("{error} · Ctrl+R to refresh"),true);
                                buffered.clear();
                            }
                        }
                    }
                    Reply::Forms(result)=>{
                        reading_forms=false;
                        match result {
                            Ok(forms)=>{
                                app.decisions.retain(|request|request.location.is_none());
                                app.decisions.extend(forms);
                                app.forms_fresh = !needs_forms;
                            }
                            Err(error)=>{
                                app.forms_fresh=false;
                                app.status(format!("Could not refresh Location Forms: {error}"),true);
                            }
                        }
                    }
                    Reply::Older(cursor,result)=>{
                        app.paging=false;
                        let mut loaded=false;
                        if let Some(id)=&app.id {
                            match result.and_then(|page|app.transcript.older(id,&app.epoch,&cursor,page)) {
                                Ok(true)=>{loaded=true;crate::browse::paged(app,true);app.status("Older messages loaded",false)},
                                Ok(false)=>{},
                                Err(error)=>{crate::browse::paged(app,false);app.status(format!("{error} · Page Up to retry the read"),true)},
                            }
                        }
                        match crate::actions::paged(app,loaded) {
                            crate::actions::Next::Act(op)=>if let Some(id)=app.id.clone() {
                                let client=client.clone();
                                jobs.spawn(async move {let result=crate::actions::perform(&client,&id,&op).await;Reply::Act(id,op,result)});
                            },
                            crate::actions::Next::Older=>if let (Some(id),Some(cursor))=(app.id.clone(),app.transcript.before.clone()) {
                                let client=client.clone(); app.paging=true;
                                jobs.spawn(async move {let result=snapshot(&client,&id,Some(&cursor)).await;Reply::Older(cursor,result)});
                            },
                            _=>{}
                        }
                        if crate::navigate::paged(app,loaded) && !app.paging && let (Some(id),Some(cursor))=(app.id.clone(),app.transcript.before.clone()) {
                            let client=client.clone(); app.paging=true;
                            jobs.spawn(async move {let result=snapshot(&client,&id,Some(&cursor)).await;Reply::Older(cursor,result)});
                        }
                    }
                    Reply::Navigate(outcome)=>if let Some(id)=crate::navigate::apply(app,outcome) {return Ok(Flow::Switch(id));},
                    Reply::System(outcome)=>needs_chrome|=crate::system::apply(app,outcome),
                    Reply::Skills(outcome)=>crate::skills::apply(app,outcome),
                    Reply::Owner(owner)=>crate::browse::settle_owner(app,owner),
                    Reply::Switcher(outcome)=>if crate::switcher::apply(app,outcome) {
                        if !listing {
                            let client=client.clone(); let location=app.location.clone();
                            listing=true;
                            jobs.spawn(async move {Reply::List(sessions(&client,&location,None).await)});
                        }
                        for op in crate::switcher::follow(app) {
                            let client=client.clone(); let location=app.location.clone();
                            jobs.spawn(async move {Reply::Switcher(crate::switcher::perform(&client,&location,op).await)});
                        }
                    },
                    Reply::Integrations(result)=>if let Some(requests)=app.integrations(result) {
                        service_jobs(&mut jobs,client,&app.location,requests);
                    },
                    Reply::Composer(outcome)=>crate::composer::apply(app,outcome),
                    Reply::Drafting(outcome)=>{
                        crate::drafting::apply(app,outcome);
                        if let Some(id)=crate::drafting::destination(app) {return Ok(Flow::Switch(id));}
                    }
                    Reply::History(done)=>if let Some(clip)=crate::history::settle(app,done) {
                        let result=terminal.copy(&clip.text);
                        crate::history::copied(app,&clip,result);
                    },
                    Reply::Act(id,op,result)=>{
                        needs_sync|=crate::actions::settle(app,&id,op,result);
                        if let Some(id)=crate::actions::destination(app) {return Ok(Flow::Switch(id));}
                    }
                    Reply::List(result)=>{
                        listing=false;
                        match result {Ok(items)=>crate::switcher::reload(app,items),Err(error)=>app.status(error.to_string(),true)}
                    }
                    Reply::Write(mutation,result)=>{
                        app.busy=None;
                        if app.id.is_some() {needs_sync|=!matches!(mutation,Mutation::Admitted)&&result.is_ok();}
                        if matches!(&mutation,Mutation::Control(Identity::Decision(_),_)) {
                            app.forms_fresh=false;
                            needs_forms=true;
                        }
                        match (mutation,result) {
                            (Mutation::Create(_),Ok(result))=>{
                                if matches_location(&result["data"],&app.location) && let Some(id)=wire::field(&result["data"],"id") {
                                    if app.id.is_none() && ["permissions","guardrails","answers"].iter().any(|&cat|app.home_autonomy[cat]!="manual"){
                                        app.setup_autonomy.insert(id.into(),app.home_autonomy.clone());
                                    }
                                    crate::actions::created(app,id);
                                    return Ok(Flow::Switch(id.to_owned()));
                                }
                                app.uncertain.insert(create_identity(&app.location));
                                app.auto_prompt=None;
                                app.status("Session creation was not confirmed; inspect the Session list",true);
                            }
                            (Mutation::Create(identity),Err(error))=>{
                                if matches!(error,Settlement::Unknown) {app.uncertain.insert(identity);}
                                app.auto_prompt=None;
                                app.status(format!("Session creation {}",error.description()),true);
                            }
                            (Mutation::Admitted,Ok(result))=>{
                                if let (Some(id),Some(receipt))=(&app.id,&mut app.receipt)
                                    && receipt.accept(id,result) && let Some(admitted)=&receipt.admitted {
                                    app.transcript.record_pending(admitted.clone());
                                }
                            }
                            (Mutation::Woken,Ok(result))=>{
                                if let (Some(id),Some(receipt))=(&app.id,&mut app.receipt) && receipt.accept(id,result) {
                                    receipt.state=SendState::Sent;
                                }
                                app.reconcile_receipt();
                            }
                            (Mutation::Admitted|Mutation::Woken,Err(error))=>{
                                if let Some(receipt)=&mut app.receipt {
                                    receipt.state=if matches!(error,Settlement::Unknown){SendState::Uncertain}else{SendState::Rejected};
                                }
                                app.status(format!("Prompt {}",error.description()),true);
                            }
                            (Mutation::Control(identity,label),Ok(result))=>{
                                if matches!(&identity,Identity::Autonomy(..)) {app.autonomy=result["data"].clone();}
                                if matches!(identity,Identity::Decision(_)) {app.modal=Modal::Decisions(0);app.decision_draft=None;}
                                if matches!(&identity,Identity::Model(..)) {app.preferred_models.remove(&app.id);}
                                if matches!(&identity,Identity::Agent(..)) {app.preferred_agents.remove(&app.id);}
                                app.status(format!("{label} accepted"),false);
                            }
                            (Mutation::Control(identity,label),Err(error))=>{
                                if matches!(&identity,Identity::Model(..)|Identity::Agent(..)|Identity::Autonomy(..)) {app.auto_prompt=None;}
                                if matches!(error,Settlement::Unknown) {app.uncertain.insert(identity);}
                                needs_sync|=app.id.is_some();
                                app.status(format!("{label} {}",error.description()),true);
                            }
                        }
                    }
                }
            }
            _=ticks.tick()=>{
                let dimensions=terminal.size()?;
                if Instant::now()>=next_refresh {
                    next_refresh=Instant::now()+Duration::from_secs(10);
                    needs_forms|=!reading_forms;
                    if app.transcript.running {changes_dirty=true;}
                    if !app.fresh && app.busy.is_none() {needs_sync|=!syncing;}
                    if matches!(app.modal,Modal::Decisions(_)|Modal::Decision) {needs_sync|=!syncing;}
                    if matches!(app.modal,Modal::Sessions(_)) {
                        let client=client.clone(); let location=app.location.clone();
                        jobs.spawn(async move {Reply::Switcher(crate::switcher::perform(&client,&location,crate::switcher::Op::Activity).await)});
                    }
                }
                for key in terminal.keys()? {
                    let action=app.edit(key,dimensions);
                    match action {
                        Action::Quit=>return Ok(Flow::Quit),
                        Action::Switch(id) if app.id.as_ref()!=Some(&id)=>return Ok(Flow::Switch(id)),
                        Action::Switch(_)=>app.modal=Modal::None,
                        Action::List if !listing=>{
                            listing=true;
                            {let client=client.clone(); let location=app.location.clone();
                            jobs.spawn(async move {Reply::List(sessions(&client,&location,None).await)});}
                            for op in crate::switcher::follow(app) {
                                let client=client.clone(); let location=app.location.clone();
                                jobs.spawn(async move {Reply::Switcher(crate::switcher::perform(&client,&location,op).await)});
                            }
                        }
                        Action::Manage(op)=>{
                            let client=client.clone(); let location=app.location.clone();
                            jobs.spawn(async move {Reply::Switcher(crate::switcher::perform(&client,&location,op).await)});
                        }
                        Action::Integrations=>{
                            let client=client.clone(); let location=app.location.clone();
                            jobs.spawn(async move {Reply::Integrations(wire::read(&client,"integration.list",Scope::Location(location),json!({"query":{}})).await)});
                        }
                        Action::Autonomy=>if let Some(owner)=app.id.clone() {
                            let client=client.clone();
                            jobs.spawn(async move {Reply::Autonomy(wire::read(&client,"session.autonomy.get",Scope::Session(owner.clone()),json!({"params":{"sessionID":owner}})).await.map(|mut result|result["data"].take()))});
                        },
                        Action::Models=>{
                            let client=client.clone();let place=app.location.clone();
                            jobs.spawn(async move {Reply::Models(wire::read(&client,"model.list",Scope::Location(place),json!({"query":{}})).await.and_then(|mut v|v["data"].as_array_mut().map(std::mem::take).ok_or_else(||io::Error::other("Invalid model catalog"))))});
                        }
                        Action::Terminals=>if let Some(owner)=app.id.clone(){
                            let location=app.location.clone();let client=client.clone();
                            jobs.spawn(async move {Reply::Terminals(crate::inspector::list(&client,&owner,&location).await)});
                        },
                        Action::Inspect(pty)=>if let Some(owner)=app.id.clone(){
                            match crate::inspector::run(terminal,ticks,client,&app.location,&owner,&pty).await {
                                Ok(())=>{app.modal=Modal::None;return Ok(Flow::Resume);}
                                Err(error)=>app.status(error.to_string(),true),
                            }
                        },
                        Action::Shells=>if let Some(id)=app.id.clone() {
                            app.shell_serial+=1; let owner=app.shell_serial;let client=client.clone();
                            jobs.spawn(async move {Reply::Shells(owner,shell::list(&client,&id).await)});
                        },
                        Action::VerifyKill if app.can_write()=>if let (Some(id),Modal::ShellOutput{shell,..})=(app.id.clone(),&app.modal) {
                            let owner=app.shell_serial;
                            let shell=shell.clone();
                            let client=client.clone();
                            jobs.spawn(async move {let verified=shell::verify(&client,&id,&shell).await; Reply::VerifyKill(owner,shell,verified)});
                        },
                        Action::Output=>next_output=Instant::now(),
                        Action::Usage(requests)=>for request in requests {
                            let client=client.clone();let location=app.location.clone();
                            jobs.spawn(async move {Reply::Usage(crate::usage::read(&client,&location,request).await)});
                        },
                        Action::Changes=>changes_dirty=true,
                        Action::Mcp=>needs_mcp=true,
                        Action::Service(requests)=>service_jobs(&mut jobs,client,&app.location,requests),
                        Action::McpToggle(server,operation)=>{
                            let client=client.clone();let location=app.location.clone();
                            jobs.spawn(async move {
                                let result=crate::mcp::toggle_server(&client,&location,&server,operation).await;
                                Reply::McpToggle(server,result)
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
                        Action::Copy(text)=>match terminal.copy(&text) {
                            Ok(())=>if let Modal::Mcp(state)=&mut app.modal {state.copied=true;},
                            Err(error)=>crate::actions::toast(app,crate::actions::Variant::Error,None,error.to_string(),5000),
                        },
                        Action::Refresh=>{needs_sync|=app.id.is_some();needs_forms=true;app.forms_fresh=false;}
                        Action::Older if !app.paging && !syncing && app.fresh=>{
                            if let (Some(id),Some(cursor))=(app.id.clone(),app.transcript.before.clone()) {
                                let client=client.clone(); app.paging=true;
                                jobs.spawn(async move {let result=snapshot(&client,&id,Some(&cursor)).await;Reply::Older(cursor,result)});
                            }
                        }
                        Action::Send(prompt) if app.can_write()=>admit(app,&mut jobs,client,prompt)?,
                        Action::Create(prompt) if app.can_write()=>{
                            let identity=create_identity(&app.location);
                            if app.uncertain.contains(&identity) {app.status("Session creation is uncertain; inspect the Session list before starting again",true);continue;}
                            if app.receipt.as_ref().is_some_and(|item|matches!(item.state,SendState::Uncertain|SendState::NeedWake)) {
                                app.status("Resolve the current send receipt before switching Sessions",true);continue;
                            }
                            let mut location=json!({"directory":app.location.directory});
                            if let Some(workspace)=&app.location.workspace_id {location["workspaceID"]=json!(workspace);}
                            let id=new_id("ses")?;
                            let mut payload=json!({"id":id,"location":location});
                            if let Some(model)=crate::target::model(app) {payload["model"]=model;}
                            if let Some(agent)=crate::target::agent(app).and_then(|agent|wire::field(agent,"id")) {payload["agent"]=json!(agent);}
                            let call=Call{operation:"session.create",scope:Scope::Location(app.location.clone()),request:json!({"payload":payload})};
                            app.auto_prompt=prompt.map(|prompt|(app.epoch.clone(),id,prompt));
                            let mutation=Mutation::Create(identity);app.busy=Some(mutation.clone());
                            write(&mut jobs,client,mutation,call);
                        }
                        Action::Control(identity,call,label)=>{
                            if !app.can_write() {app.status("Waiting for fresh state; nothing was sent",false);continue;}
                            if app.uncertain.contains(&identity) {app.status("Outcome is uncertain; this operation will not be repeated",true);continue;}
                            let mutation=Mutation::Control(identity,label);app.busy=Some(mutation.clone());
                            write(&mut jobs,client,mutation,call);
                        }
                        Action::Composer(op)=>{
                            let client=client.clone();
                            jobs.spawn(async move {Reply::Composer(crate::composer::perform(&client,op).await)});
                        }
                        Action::Drafting(op)=>{
                            let client=client.clone();
                            jobs.spawn(async move {Reply::Drafting(crate::drafting::perform(&client,op).await)});
                        }
                        Action::Editor=>crate::drafting::edit_draft(app,terminal),
                        Action::Act(op)=>if let Some(id)=app.id.clone() {
                            let client=client.clone();
                            jobs.spawn(async move {let result=crate::actions::perform(&client,&id,&op).await;Reply::Act(id,op,result)});
                        },
                        Action::Create(_)=>app.status("Waiting for Location or Session state; no Session was created",false),
                        Action::Home(directory)=>return Ok(Flow::Home(directory)),
                        Action::Projects=>{
                            let client=client.clone();
                            jobs.spawn(async move {Reply::Projects(crate::projects::load(&client).await)});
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
                            jobs.spawn(async move {Reply::Navigate(crate::navigate::perform(&client,op).await)});
                        }
                        Action::System(op)=>{
                            let client=client.clone();
                            jobs.spawn(async move {Reply::System(crate::system::perform(&client,op).await)});
                        }
                        Action::Skills(op)=>{
                            let client=client.clone();
                            jobs.spawn(async move {Reply::Skills(crate::skills::perform(&client,op).await)});
                        }
                        Action::Suspend=>terminal.background()?,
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
                terminal.title(crate::system::terminal_title(app).as_deref())?;
                terminal.draw(view::frame(app,dimensions))?;
            }
        }
    }
}

pub(crate) fn epoch_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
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

fn apply_event(app: &mut App, event: &Value, needs_sync: &mut bool) -> bool {
    let Some(id) = app.id.as_deref() else {
        return true;
    };
    let kind = wire::field(event, "type").unwrap_or_default();
    let result = app.transcript.event(id, &app.epoch, event);
    match result {
        Event::WrongEpoch => return false,
        Event::RecheckDecisions | Event::Resnapshot => {
            *needs_sync = true;
            app.fresh = false;
        }
        Event::Applied if kind.starts_with("session.execution.") => app.interrupt = None,
        _ => {}
    }
    if result != Event::Ignored && kind.starts_with("session.execution.") {
        app.interrupt = None;
        if kind == "session.execution.started" {
            app.uncertain.remove(&Identity::Interrupt(id.to_owned()));
        }
    }
    app.reconcile_receipt();
    true
}

fn create_identity(location: &Location) -> Identity {
    Identity::Create(format!(
        "{}\0{}",
        location.directory,
        location.workspace_id.as_deref().unwrap_or_default()
    ))
}

#[cfg(test)]
mod oracle;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admission_and_wake_preserve_id_delivery_and_canonical_command_text() {
        let mut receipt = Submission {
            id: "msg_exact".into(),
            prompt: Prompt {
                text: "/summarize now".into(),
                delivery: Delivery::Queue,
                command: Some(("summarize".into(), "now".into())),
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
        assert!(receipt.accept("ses_a",json!({"data":{"id":"msg_exact","sessionID":"ses_a","type":"user","delivery":"queue","data":{"text":"canonical","metadata":{"tag":"keep"}}}})));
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
    fn home_approval_requires_yolo_confirmation_and_cancellation_preserves_settings() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        let size = (80, 24);
        app.open_approval();
        app.edit(Key::Char('2'), size);
        assert!(matches!(app.modal, Modal::ConfirmYolo(..)));
        assert_eq!(app.home_autonomy["permissions"], "manual");
        app.edit(Key::Escape, size);
        assert!(matches!(app.modal, Modal::Approval(0)));
        assert_eq!(app.home_autonomy["permissions"], "manual");
        app.edit(Key::Char('2'), size);
        app.edit(Key::Ctrl('g'), size);
        assert!(matches!(app.modal, Modal::ConfirmYolo(..)));
        app.edit(Key::Left, size);
        app.edit(Key::Enter, size);
        assert!(matches!(app.modal, Modal::Approval(0)));
        assert_eq!(app.home_autonomy["permissions"], "manual");
        app.edit(Key::Char('2'), size);
        app.edit(Key::Up, size);
        app.edit(Key::Down, size);
        app.edit(Key::Enter, size);
        assert_eq!(
            app.home_autonomy,
            json!({"permissions":"yolo","guardrails":"yolo","answers":"yolo"})
        );
    }

    #[test]
    fn palette_and_slash_approval_shortcuts_confirm_yolo_and_cancel_to_the_composer() {
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        let size = (189, 69);
        app.edit(Key::Ctrl('p'), size);
        for c in "yolo".chars() {
            app.edit(Key::Char(c), size);
        }
        app.edit(Key::Enter, size);
        assert!(matches!(app.modal, Modal::ConfirmYolo(_, None, _)));
        app.edit(Key::Escape, size);
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(app.home_autonomy["permissions"], "manual");
        app.draft.insert("/auto");
        app.edit(Key::Enter, size);
        assert!(app.draft.text.is_empty());
        assert_eq!(
            app.home_autonomy,
            json!({"permissions":"auto","guardrails":"auto","answers":"auto"})
        );
        app.draft.insert("/yolo");
        app.edit(Key::Enter, size);
        app.edit(Key::Right, size);
        app.edit(Key::Enter, size);
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(app.home_autonomy["answers"], "auto");
        app.draft.insert("/yolo");
        app.edit(Key::Enter, size);
        app.edit(Key::Enter, size);
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(app.home_autonomy["answers"], "yolo");
        app.draft.insert("/yolo");
        app.edit(Key::Enter, size);
        assert!(matches!(app.modal, Modal::None), "already YOLO is a no-op");
        app.draft.insert("/resume");
        assert!(matches!(app.edit(Key::Enter, size), Action::List));
        assert!(matches!(app.modal, Modal::Sessions(_)));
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
        assert_eq!(app.draft.text, "untouched");
        assert!(app.receipt.is_none());
    }

    #[test]
    fn landing_cells_follow_bun_screen_fixtures_after_resize() {
        let app = App::new(
            Location {
                directory: "/landing".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        // The fixture spans every cell between the three-row header and footer.
        for (width, height, expected_body) in [
            (189, 69, crate::testing::fixture("landing-body-189x69.txt")),
            (220, 69, crate::testing::fixture("landing-body-220x69.txt")),
            (80, 24, crate::testing::fixture("landing-body-80x24.txt")),
        ] {
            let frame = view::frame(&app, (width, height));
            let rows = &frame.lines;
            let actual_body = rows[3..height - 3]
                .iter()
                .map(|row| format!("|{}", row.text.trim_end()))
                .collect::<Vec<_>>()
                .join("\n")
                + "\n";
            assert_eq!(actual_body, expected_body, "{width}x{height}");
            let index = |needle: &str| {
                rows.iter()
                    .position(|line| line.text.contains(needle))
                    .unwrap()
            };
            let mark = index("██        ██");
            let heading = index("What should we build?");
            assert_eq!(rows.len(), height);
            assert_eq!(heading, mark + 8);
            assert_eq!(rows[mark].ink, crate::terminal::Ink::Mint);
            assert_eq!(index("Describe a goal"), heading + 3);
            let heading_line = &rows[heading].text;
            let left = heading_line.len() - heading_line.trim_start().len();
            assert!(left.abs_diff(width - heading_line.len()) <= 1);
            let rule = index("────");
            assert_eq!(rows[rule].text, "─".repeat(width));
            assert_eq!(index("Message YCoding…"), rule + 2);
            assert!(index("goal off") > rule + 2);
            assert_eq!(rows[index("goal off")].text.find("main"), Some(3));
            assert!(!rows.iter().any(|line| line.text.contains("Enter send")));
            assert!(
                rows.iter()
                    .all(|line| crate::terminal::cell_width(&line.text) <= width)
            );
        }
    }

    #[test]
    fn agent_selection_cells_match_the_bun_oracle() {
        use crate::testing::{compare, encode, fixture};
        let hints = [("⌃x ⇧u", "usage"), ("⌃p", "commands")];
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
            let mut frame = view::session_frame(&app, size, "local", None, &hints, 0);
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
            failures.extend(compare(
                name,
                &tail(&fixture(&format!("{name}.panel"))),
                &tail(&actual),
            ));
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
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
        assert_eq!(app.draft.text, "/mo ");
        app.edit(Key::Backspace, size);
        assert_eq!(app.slash, Some(0));
        app.edit(Key::Down, size);
        assert_eq!(app.slash, Some(1));
        app.edit(Key::Escape, size);
        assert_eq!(app.slash, None);
        assert_eq!(app.draft.text, "");
        for c in "/mo".chars() {
            app.edit(Key::Char(c), size);
        }
        app.edit(Key::Up, size);
        app.edit(Key::Ctrl('n'), size);
        assert!(matches!(app.edit(Key::Enter, size), Action::Models));
        assert_eq!(app.slash, None);
        assert_eq!(app.draft.text, "");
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
        assert_eq!(frame.lines[5].text.trim(), "switch");
        assert_eq!(frame.lines[8].text.trim(), "Agent");
        assert!(frame.lines[10].text.trim().starts_with("Switch agent"));
        assert!(frame.lines[11].text.trim().starts_with("Switch model"));
        assert_eq!(frame.lines[13].text.trim(), "System");
        assert!(frame.lines[15].text.trim().starts_with("Switch theme"));
        assert_eq!(frame.lines[17].text.trim(), "Session");
        assert!(frame.lines[19].text.trim().starts_with("Switch session"));
        assert!(frame.lines[19].text.trim().ends_with("⌃x l"));
        assert_eq!(frame.cursor, Some((12, 5)));
        assert!(matches!(
            app.edit(Key::Click { row: 18, col: 8 }, size),
            Action::None
        ));
        assert!(matches!(app.modal, Modal::Commands(_)));
        assert!(matches!(
            app.edit(Key::Click { row: 19, col: 8 }, size),
            Action::List
        ));
        assert!(matches!(app.modal, Modal::Sessions(_)));
        app.edit(Key::Escape, size);
        assert_eq!(app.draft.text, "restore me");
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
            json!({"path":"child.txt","placementMessageID":"msg_launch","status":"created","additions":1,"files":[{"diff":"+created"}]}),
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
        assert!(row(&app, "+created").is_some());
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
                .any(|line| line.text.trim() == "+new")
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
        assert!(matches!(app.edit(Key::Enter, (80, 24)), Action::None));
        assert_eq!(app.draft.text, "unfinished draft");
        assert!(app.transcript.find("msg_1").is_some());
        assert!(matches!(app.edit(Key::Ctrl('q'), (80, 24)), Action::None));
        app.online = true;
        app.fresh = true;
        assert!(matches!(app.edit(Key::Enter, (80, 24)), Action::Send(_)));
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
            app.establish(
                Synchronized {
                    snapshot,
                    autonomy: Value::Null,
                    pending: Vec::new(),
                    decisions: Vec::new(),
                    running: false,
                },
                "epoch_a",
                "ses_root",
            )
            .unwrap();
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
}
