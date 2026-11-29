use crate::{
    decision::{self, Call},
    launch::{Selection, Target, random_hex},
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
    pub pending_target: Option<String>,
    pub decisions: Vec<decision::Pending>,
    forms_fresh: bool,
    pub decision_draft: Option<DecisionDraft>,
    pub receipt: Option<Submission>,
    pub leader: Option<Instant>,
    pub interrupt: Option<Instant>,
    epoch: String,
    busy: Option<Mutation>,
    auto_prompt: Option<(String, Prompt)>,
    uncertain: BTreeSet<Identity>,
    saved: BTreeMap<String, Editor>,
    selection: Selection,
}

#[derive(Default)]
pub(crate) enum Modal {
    #[default]
    None,
    Sessions(usize),
    Decisions(usize),
    Decision,
    Pending(usize),
    Help,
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
    Write(Mutation, Result<Value, Settlement>),
}

struct Synchronized {
    snapshot: Value,
    pending: Vec<Value>,
    decisions: Vec<decision::Pending>,
    running: bool,
}

enum Action {
    None,
    Quit,
    Switch(String),
    List,
    Older,
    Refresh,
    Create(Option<Prompt>),
    Send(Prompt),
    Control(Identity, Call, &'static str),
}

impl App {
    fn new(location: Location, selection: Selection) -> Self {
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
            pending_target: None,
            decisions: Vec::new(),
            forms_fresh: false,
            decision_draft: None,
            receipt: None,
            leader: None,
            interrupt: None,
            epoch: String::new(),
            busy: None,
            auto_prompt: None,
            uncertain: BTreeSet::new(),
            saved: BTreeMap::new(),
            selection,
        }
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
        self.transcript = Transcript::default();
        self.pending_target = None;
        self.modal = Modal::None;
        self.decisions.clear();
        self.decision_draft = None;
        self.receipt = None;
        self.paging = false;
        self.fresh = false;
        self.interrupt = None;
        self.selection = Selection::Exact(id);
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
        if key == Key::Ctrl('c') {
            return Action::Quit;
        }
        if self
            .leader
            .is_some_and(|when| when.elapsed() > Duration::from_secs(2))
        {
            self.leader = None;
        }
        if key == Key::Ctrl('x') {
            self.leader = Some(Instant::now());
            return Action::None;
        }
        if self.leader.take().is_some() {
            return match key {
                Key::Char('l') => {
                    self.modal = Modal::Sessions(0);
                    Action::List
                }
                Key::Char('n') if matches!(self.modal, Modal::None) => Action::Create(None),
                Key::Char('q') if self.id.is_some() => {
                    self.open_pending();
                    Action::None
                }
                Key::Char('r') => {
                    self.modal = Modal::Decisions(0);
                    Action::None
                }
                Key::Char('d') if matches!(self.modal, Modal::None) => self.send(Delivery::Steer),
                Key::Char('?') => {
                    self.modal = Modal::Help;
                    Action::None
                }
                _ => Action::None,
            };
        }
        match &mut self.modal {
            Modal::Help => {
                if key == Key::Escape {
                    self.modal = Modal::None;
                }
                return Action::None;
            }
            Modal::Sessions(selected) => {
                match key {
                    Key::Escape => self.modal = Modal::None,
                    Key::Up => *selected = selected.saturating_sub(1),
                    Key::Down => *selected = (*selected + 1).min(self.list.len().saturating_sub(1)),
                    Key::Enter => {
                        if self.busy.is_none()
                            && !self.receipt.as_ref().is_some_and(|item| {
                                matches!(item.state, SendState::Uncertain | SendState::NeedWake)
                            })
                            && let Some(id) = self
                                .list
                                .get(*selected)
                                .and_then(|item| wire::field(item, "id"))
                        {
                            return Action::Switch(id.to_owned());
                        }
                    }
                    Key::Ctrl('r') => return Action::List,
                    _ => {}
                }
                return Action::None;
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
            Key::Ctrl('d') if self.draft.text.is_empty() => Action::Quit,
            Key::Enter => {
                if !self.draft.pasted {
                    match self.draft.text.trim() {
                        "/quit" | "/exit" => return Action::Quit,
                        "/help" => {
                            self.draft.clear();
                            self.modal = Modal::Help;
                            return Action::None;
                        }
                        "/sessions" => {
                            self.draft.clear();
                            self.modal = Modal::Sessions(0);
                            return Action::List;
                        }
                        "/new" => {
                            self.draft.clear();
                            return Action::Create(None);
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
            Key::Ctrl('r') => Action::Refresh,
            Key::Escape if self.transcript.running && self.can_write() => {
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
            Key::PageUp | Key::PageDown => {
                if view::scroll(self, dimensions, key == Key::PageUp)
                    && self.transcript.before.is_some()
                {
                    Action::Older
                } else {
                    Action::None
                }
            }
            key => {
                self.interrupt = None;
                self.draft.edit(if key == Key::Ctrl('d') {
                    Key::Delete
                } else {
                    key
                });
                Action::None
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
        match Prompt::from_draft(&self.draft, delivery) {
            Some(prompt) if self.id.is_none() => Action::Create(Some(prompt)),
            Some(prompt) => Action::Send(prompt),
            None => Action::None,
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
    let mut ticks = interval(Duration::from_millis(35));
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        let Some(client) =
            while_waiting(&mut terminal, &mut ticks, &mut app, target.connect()).await?
        else {
            return Ok(());
        };
        let client = match client {
            Ok(client) => client,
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
            Flow::Quit => return Ok(()),
            Flow::Switch(id) => app.switch(id),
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
        id = sessions(client, &backend)
            .await?
            .first()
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

async fn sessions(client: &Client, location: &Location) -> io::Result<Vec<Value>> {
    let mut query =
        json!({"directory":location.directory,"parentID":null,"background":"exclude","limit":50});
    if let Some(workspace) = &location.workspace_id {
        query["workspace"] = json!(workspace);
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
        .filter(|item| {
            matches_location(item, location)
                && item["time"]["archived"].is_null()
                && item["origin"] != "dots-executor"
        })
        .cloned()
        .collect())
}

fn matches_location(session: &Value, location: &Location) -> bool {
    let ref_value = &session["location"];
    wire::field(ref_value, "directory") == Some(location.directory.as_str())
        && wire::field(ref_value, "workspaceID") == location.workspace_id.as_deref()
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
    let (mut pending, decisions, running) = tokio::try_join!(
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

fn new_id(prefix: &str) -> io::Result<String> {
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
    Quit,
    Switch(String),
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
    let mut needs_forms = true;
    let mut reading_forms = false;
    app.forms_fresh = false;
    let mut next_refresh = Instant::now() + Duration::from_secs(10);
    loop {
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
            if let Some((epoch, prompt)) = app.auto_prompt.as_ref()
                && app.decisions.is_empty()
            {
                let current = epoch == &app.epoch;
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
        tokio::select! {
            biased;
            event=stream.next()=>{
                let event=match event {Ok(Some(value))=>wire::decode(value),_=>return Ok(Flow::Lost)};
                let Ok(event)=event else {return Ok(Flow::Lost);};
                if wire::field(&event,"sourceEpoch").is_some_and(|source|source!=app.epoch) {return Ok(Flow::Lost);}
                if app.id.is_none() { continue; }
                if syncing {
                    if buffered.len()>=EVENT_LIMIT {return Ok(Flow::Lost);}
                    buffered.push(event);
                } else if !apply_event(app,&event,&mut needs_sync) {return Ok(Flow::Lost);}
            }
            result=jobs.join_next(), if !jobs.is_empty()=>{
                let Some(Ok(result))=result else {return Ok(Flow::Lost);};
                match result {
                    Reply::Sync(result)=>{
                        syncing=false;
                        let Some(id)=app.id.clone() else {return Ok(Flow::Lost);};
                        let epoch=app.epoch.clone();
                        match result.and_then(|value|app.establish(value,&epoch,&id)) {
                            Ok(())=>{
                                app.fresh=true;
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
                        if let Some(id)=&app.id {
                            match result.and_then(|page|app.transcript.older(id,&app.epoch,&cursor,page)) {
                                Ok(true)=>app.status("Older messages loaded",false),
                                Ok(false)=>{},
                                Err(error)=>app.status(format!("{error} · Page Up to retry the read"),true),
                            }
                        }
                    }
                    Reply::List(result)=>{
                        listing=false;
                        match result {Ok(items)=>app.list=items,Err(error)=>app.status(error.to_string(),true)}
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
                            (Mutation::Control(identity,label),Ok(_))=>{
                                if matches!(identity,Identity::Decision(_)) {app.modal=Modal::Decisions(0);app.decision_draft=None;}
                                app.status(format!("{label} accepted"),false);
                            }
                            (Mutation::Control(identity,label),Err(error))=>{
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
                    if !app.fresh && app.busy.is_none() {needs_sync|=!syncing;}
                    if matches!(app.modal,Modal::Decisions(_)|Modal::Decision) {needs_sync|=!syncing;}
                }
                for key in terminal.keys()? {
                    let action=app.edit(key,dimensions);
                    match action {
                        Action::Quit=>return Ok(Flow::Quit),
                        Action::Switch(id) if app.id.as_ref()!=Some(&id)=>return Ok(Flow::Switch(id)),
                        Action::Switch(_)=>app.modal=Modal::None,
                        Action::List if !listing=>{
                            let client=client.clone(); let location=app.location.clone();
                            listing=true;
                            jobs.spawn(async move {Reply::List(sessions(&client,&location).await)});
                        }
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
                            let call=Call{operation:"session.create",scope:Scope::Location(app.location.clone()),request:json!({"payload":{"id":new_id("ses")?,"location":location}})};
                            app.auto_prompt=prompt.map(|prompt|(app.epoch.clone(),prompt));
                            let mutation=Mutation::Create(identity);app.busy=Some(mutation.clone());
                            write(&mut jobs,client,mutation,call);
                        }
                        Action::Control(identity,call,label)=>{
                            if !app.can_write() {app.status("Waiting for fresh state; nothing was sent",false);continue;}
                            if app.uncertain.contains(&identity) {app.status("Outcome is uncertain; this operation will not be repeated",true);continue;}
                            let mutation=Mutation::Control(identity,label);app.busy=Some(mutation.clone());
                            write(&mut jobs,client,mutation,call);
                        }
                        Action::Create(_)=>app.status("Waiting for Location or Session state; no Session was created",false),
                        _=>{}
                    }
                }
                terminal.draw(view::frame(app,dimensions))?;
            }
        }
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
}
