use crate::style::{Color, ContentStyle};
use crate::{
    decision::Call,
    dialog::{self, PANEL, Panel, SUBDUED, TEXT, style},
    keymap::DIALOG_PROMPT_SUBMIT,
    palette::Command,
    session::App,
    terminal::{self, Editor, Frame, Key},
    wire,
};
use compio::time::timeout;
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use ycoding_client::{Client, Error, Scope};

const OVERLAY: Color = crate::chrome::BAND;
const FORMFIELD: Color = crate::chrome::LABEL;
const TOAST_WIDTH: usize = 60;
const TOAST_TOP: usize = 3;

#[derive(Default)]
pub(crate) struct State {
    pub prompt: Option<Prompt>,
    pub toast: Option<Toast>,
    pub fork: Option<crate::fork::Picker>,
    pub carry: Option<(String, Option<String>)>,
    history_read: Option<HistoryRead>,
    fork_title: Option<ForkTitle>,
    landing_goal: Option<String>,
    submitted_goal: Option<SubmittedGoal>,
    goal_after: Option<(Option<String>, String)>,
    pub models: Option<crate::cycle::Preference>,
}

struct HistoryRead {
    command: Command,
    session: Option<String>,
    epoch: String,
    staged: Option<String>,
}

struct ForkTitle {
    child: String,
    source: String,
    boundary: Option<String>,
    automatic: String,
    title: String,
    epoch: String,
}

struct SubmittedGoal {
    owner: String,
    generation: u64,
    text: String,
    draft: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Form {
    Rename,
    Goal,
}

pub(crate) struct Prompt {
    pub form: Form,
    pub input: Editor,
    failure: Option<String>,
    leader: Option<Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Variant {
    Info,
    Success,
    Warning,
    Error,
}

pub(crate) struct Toast {
    pub variant: Variant,
    pub title: Option<String>,
    pub message: String,
    pub until: Instant,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Op {
    Rename(String),
    Compact,
    Undo(String, String, String),
    Redo(String),
    Mode(Value),
    Goal(String),
    GoalCommand(Value, &'static str, String),
    Defer(bool),
    Fork(Option<String>, Option<String>),
    NamedFork(Option<String>, Option<String>, String),
}

pub(crate) enum Next {
    None,
    Act(Op),
    Autonomy,
    Older,
    Create,
    Review(crate::undo::Op),
    Clip(crate::history::Clip),
}

impl Variant {
    fn color(self) -> Color {
        match self {
            Self::Info => crate::chrome::INFO,
            Self::Success => crate::chrome::SUCCESS,
            Self::Warning => crate::chrome::WARNING,
            Self::Error => crate::chrome::ERROR,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Info => "⋯ Info",
            Self::Success => "✓ Success",
            Self::Warning => "! Warning",
            Self::Error => "✗ Error",
        }
    }
}

impl Form {
    fn title(self) -> &'static str {
        match self {
            Self::Rename => "Rename session",
            Self::Goal => "Set autonomous goal",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Self::Rename => "Session title",
            Self::Goal => "Describe the outcome YCoding should achieve",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Self::Rename => " save · Esc cancel",
            Self::Goal => " confirm",
        }
    }
}

pub(crate) fn toast(
    app: &mut App,
    variant: Variant,
    title: Option<&str>,
    message: impl Into<String>,
    millis: u64,
) {
    app.actions.toast = Some(Toast {
        variant,
        title: title.map(str::to_owned),
        message: message.into(),
        until: Instant::now() + Duration::from_millis(millis),
    });
}

pub(crate) fn clipboard_feedback(
    result: std::io::Result<()>,
    success: Option<&str>,
    failure: Option<&str>,
) -> Toast {
    let (variant, message) = match result {
        Ok(()) => (
            Variant::Info,
            success.unwrap_or("Copied to clipboard").into(),
        ),
        Err(error) => (
            Variant::Error,
            failure.map_or_else(|| error.to_string(), str::to_owned),
        ),
    };
    Toast {
        variant,
        message,
        title: None,
        until: Instant::now() + Duration::from_secs(5),
    }
}

pub(crate) fn open(app: &mut App, form: Form, value: &str) {
    let mut input = Editor::default();
    input.insert(value);
    app.actions.prompt = Some(Prompt {
        form,
        input,
        failure: None,
        leader: None,
    });
}

pub(crate) fn reverted(app: &App) -> bool {
    app.transcript.staged_message().is_some()
}

fn goal_active(autonomy: &Value) -> bool {
    autonomy["goal"]["status"] == "active"
}

fn editable_goal(autonomy: &Value) -> Option<String> {
    let request = &autonomy["goalRequest"];
    let pending = matches!(request["status"].as_str(), Some("accepted" | "generating"));
    let goal = if pending {
        request
    } else if goal_active(autonomy) {
        &autonomy["goal"]
    } else {
        return None;
    };
    Some(goal["text"].as_str().unwrap_or_default().to_owned())
}

pub(crate) fn stoppable_goal(app: &App) -> bool {
    app.actions.landing_goal.is_some() || editable_goal(&app.autonomy).is_some()
}

pub(crate) fn title(app: &App, command: Command) -> Option<String> {
    (command == Command::GoalToggle).then(|| {
        if app.autonomy.is_null() {
            "Goal: unknown"
        } else if goal_active(&app.autonomy)
            || matches!(
                app.autonomy["goalRequest"]["status"].as_str(),
                Some("accepted" | "generating")
            )
        {
            "Goal: on (toggle off)"
        } else {
            "Goal: off (toggle on)"
        }
        .into()
    })
}

pub(crate) fn mode_label(view: &Value) -> String {
    let modes = ["manual", "approve_for_me", "auto"];
    let effective = &view["effective"];
    let deferred = effective["deferred"] == true;
    let rows = ["permissions", "guardrails", "answers"].map(|category| {
        let mode = effective[category]
            .as_str()
            .filter(|mode| modes.contains(mode));
        (
            category,
            mode,
            wire::field(&effective["inherited"], category).is_some(),
        )
    });
    let mut parts = Vec::new();
    if view.is_null() || rows.iter().any(|(_, mode, _)| mode.is_none()) {
        parts.push("unknown".to_owned());
    } else {
        let automated = rows
            .iter()
            .filter(|(_, mode, _)| *mode != Some("manual"))
            .map(|(category, mode, inherited)| {
                let label = match mode.unwrap_or_default() {
                    "approve_for_me" => "approve for me",
                    other => other,
                };
                format!(
                    "{category} {label}{}",
                    if *inherited { " (inherited)" } else { "" }
                )
            })
            .collect::<Vec<_>>();
        if automated.is_empty() {
            parts.push("manual".into());
        } else {
            parts.extend(automated);
        }
        if let Some(status @ ("accepted" | "generating" | "failed")) =
            view["goalRequest"]["status"].as_str()
        {
            parts.push(format!("goal {status}"));
        }
        if goal_active(view) {
            parts.push("goal".into());
        }
    }
    if deferred {
        parts.push("deferred".into());
    }
    parts.join(" · ")
}

fn previous_user(app: &App) -> Option<(String, String)> {
    app.transcript
        .before_staged()
        .iter()
        .rev()
        .find_map(|message| {
            let (id, text) = crate::undo::prompt(app, message)?;
            (!text.trim().is_empty()).then(|| (id.to_owned(), text.to_owned()))
        })
}

pub(crate) fn request_history(app: &mut App, command: Command) {
    app.transcript.return_to_latest();
    app.actions.history_read = Some(HistoryRead {
        command,
        session: app.id.clone(),
        epoch: app.backend_epoch().to_owned(),
        staged: app.transcript.staged_message().map(str::to_owned),
    });
}

pub(crate) fn run(app: &mut App, command: Command) -> Next {
    match command {
        Command::Rename => {
            let title = wire::field(&app.transcript.info, "title")
                .unwrap_or_default()
                .to_owned();
            open(app, Form::Rename, &title);
            Next::None
        }
        Command::GoalToggle => {
            if app.autonomy.is_null() {
                toast(
                    app,
                    Variant::Info,
                    None,
                    "Goal state unknown; reloading",
                    3000,
                );
                return Next::Autonomy;
            }
            if goal_active(&app.autonomy)
                || matches!(
                    app.autonomy["goalRequest"]["status"].as_str(),
                    Some("accepted" | "generating")
                )
            {
                return Next::Act(Op::Mode(Value::Null));
            }
            match app.autonomy["goal"]["text"]
                .as_str()
                .map(str::trim)
                .filter(|text| !text.is_empty())
            {
                Some(_) => Next::Act(Op::Mode(json!(true))),
                None => {
                    open(app, Form::Goal, "");
                    Next::None
                }
            }
        }
        Command::GoalSet => goal_command(app, None),
        Command::GoalStop if app.id.is_none() => {
            if app.actions.landing_goal.take().is_some() {
                app.actions.goal_after = None;
                toast(app, Variant::Success, None, "Goal stopped", 2000);
            }
            Next::None
        }
        Command::GoalStop => Next::Act(Op::Mode(Value::Null)),
        Command::Compact => Next::Act(Op::Compact),
        Command::ModelCycle | Command::ModelCycleReverse => {
            crate::cycle::cycle(app, command == Command::ModelCycle);
            Next::None
        }
        Command::FavoriteCycle | Command::FavoriteCycleReverse => {
            crate::cycle::favorite(app, command == Command::FavoriteCycle);
            Next::None
        }
        Command::VariantCycle => {
            crate::cycle::variant(app);
            Next::None
        }
        Command::Fork => {
            app.actions.fork = Some(crate::fork::Picker::Choosing(
                Box::default(),
                crate::fork::Choice::Latest,
            ));
            Next::None
        }
        Command::Undo => match previous_user(app) {
            Some((id, text)) => crate::undo::open(app, id, text),
            None if app.transcript.older_than_newest() => {
                request_history(app, command);
                Next::Older
            }
            None => {
                toast(app, Variant::Error, None, "Nothing to undo", 3000);
                Next::None
            }
        },
        Command::Redo => Next::Act(Op::Redo(
            app.transcript
                .staged_message()
                .unwrap_or_default()
                .to_owned(),
        )),
        Command::Defer => {
            if app.id.is_none() {
                toast(
                    app,
                    Variant::Warning,
                    None,
                    "Open a session to defer reviews",
                    3000,
                );
                return Next::None;
            }
            match app.autonomy["effective"]["deferred"].as_bool() {
                Some(deferred) => Next::Act(Op::Defer(!deferred)),
                None => {
                    toast(
                        app,
                        Variant::Warning,
                        None,
                        "Deferred state unavailable",
                        3000,
                    );
                    Next::None
                }
            }
        }
        _ => Next::None,
    }
}

pub(crate) fn paged(app: &mut App, loaded: bool) -> Next {
    let Some(request) = app.actions.history_read.take() else {
        return Next::None;
    };
    if !loaded
        || request.session != app.id
        || request.epoch != app.backend_epoch()
        || request.staged.as_deref() != app.transcript.staged_message()
        || !matches!(app.modal, crate::session::Modal::None)
    {
        return Next::None;
    }
    if request.command == Command::CopyLast {
        return match crate::browse::run(app, request.command) {
            crate::browse::Next::Clip(clip) => Next::Clip(clip),
            crate::browse::Next::Older => Next::Older,
            _ => Next::None,
        };
    }
    run(app, request.command)
}

pub(crate) fn start_landing_goal(app: &mut App, objective: String) -> Next {
    if app.id.is_some() || app.has_local_submissions() {
        toast(
            app,
            Variant::Warning,
            None,
            "Finish the current submission before setting a goal",
            3000,
        );
        return Next::None;
    }
    let draft = std::mem::take(&mut app.draft);
    let next = landing_goal(app, Some(objective));
    app.draft = draft;
    next
}

fn landing_goal(app: &mut App, candidate: Option<String>) -> Next {
    match candidate {
        Some(text) => {
            if app.models.is_empty() {
                toast(
                    app,
                    Variant::Warning,
                    None,
                    "Connect a provider and select a model before setting a goal",
                    3000,
                );
                return Next::None;
            }
            if !app.can_write() || app.actions.goal_after.is_some() {
                toast(
                    app,
                    Variant::Warning,
                    None,
                    "Session not ready; goal not sent",
                    3000,
                );
                return Next::None;
            }
            app.actions.goal_after = Some((None, app.draft.text()));
            app.actions.landing_goal = Some(text);
            app.draft.clear();
            Next::Create
        }
        None if app.actions.landing_goal.take().is_some() => {
            app.actions.goal_after = None;
            app.draft.clear();
            toast(
                app,
                Variant::Success,
                None,
                "Goal deactivated (landing)",
                2000,
            );
            Next::None
        }
        None => Next::None,
    }
}

pub(crate) fn creation_failed(app: &mut App) {
    if let Some((_, draft)) = app.actions.goal_after.take_if(|(owner, _)| owner.is_none()) {
        app.actions.landing_goal = None;
        if app.id.is_none() && app.draft.text().is_empty() {
            app.draft.replace(&draft);
        }
    }
}

pub(crate) fn created(app: &mut App, id: &str) {
    if let Some((owner @ None, _)) = app.actions.goal_after.as_mut() {
        *owner = Some(id.to_owned());
    }
}

pub(crate) fn due(app: &mut App) -> Option<Op> {
    if let Some(rename) = app.actions.fork_title.take() {
        let info = &app.transcript.info;
        if app.id.as_ref() == Some(&rename.child)
            && app.backend_epoch() == rename.epoch
            && !crate::switcher::suppressed(app, &rename.child)
            && wire::field(info, "id") == Some(rename.child.as_str())
            && wire::field(&info["fork"], "sessionID") == Some(rename.source.as_str())
            && wire::field(&info["fork"], "messageID") == rename.boundary.as_deref()
            && wire::field(info, "title") == Some(rename.automatic.as_str())
            && !info["time"]["archived"].is_number()
            && !crate::switcher::is_removed(info)
        {
            return Some(Op::Rename(rename.title));
        }
        toast(
            app,
            Variant::Warning,
            None,
            "Fork created. Its record changed before the title could be applied.",
            6000,
        );
    }
    let (Some(owner), _) = app.actions.goal_after.as_ref()? else {
        return None;
    };
    if app.id.as_ref() != Some(owner) {
        return None;
    }
    let (_, draft) = app.actions.goal_after.take()?;
    let goal = app.actions.landing_goal.as_ref()?;
    Some(Op::GoalCommand(json!(goal), "Goal accepted", draft))
}

pub(crate) fn destination(app: &App) -> Option<String> {
    let (id, _) = app.actions.carry.as_ref()?;
    (app.id.as_ref() != Some(id)).then(|| id.clone())
}

pub(crate) fn arrive(app: &mut App) {
    if let Some((id, text)) = app.actions.carry.take()
        && app.id.as_ref() == Some(&id)
        && let Some(text) = text
    {
        app.draft.clear();
        app.draft.insert(&text);
    }
}

fn goal_command(app: &mut App, candidate: Option<String>) -> Next {
    if app.id.is_none() {
        return landing_goal(app, candidate);
    }
    let draft = app.draft.text();
    if let Some(text) = candidate {
        if let Some(pending) = &app.actions.submitted_goal
            && app.id.as_ref() == Some(&pending.owner)
            && pending.text == text
        {
            return Next::None;
        }
        return Next::Act(Op::GoalCommand(json!(text), "Goal accepted", draft));
    }
    if let Some(current) = editable_goal(&app.autonomy) {
        if draft.trim_start().starts_with("/goal") {
            app.draft.clear();
        }
        open(app, Form::Goal, &current);
        return Next::None;
    }
    if app.autonomy["goal"]["text"]
        .as_str()
        .is_some_and(|text| !text.trim().is_empty())
    {
        return Next::Act(Op::GoalCommand(json!(true), "Goal resumed", draft));
    }
    app.draft.clear();
    open(app, Form::Goal, "");
    Next::None
}

pub(crate) fn submit(app: &mut App) -> Option<Next> {
    let draft_text = app.draft.text();
    let text = draft_text.trim();
    let rest = text.strip_prefix("/goal")?;
    if (!rest.is_empty() && !rest.starts_with(char::is_whitespace))
        || (rest.is_empty() && app.draft.pasted)
        || app.draft.has_attachments()
    {
        return None;
    }
    let goal = rest.trim();
    let candidate = (!goal.is_empty()).then(|| goal.to_owned());
    Some(goal_command(app, candidate))
}

pub(crate) fn engaged(app: &App) -> bool {
    app.actions.prompt.is_some() || app.actions.fork.is_some()
}

pub(crate) fn key(app: &mut App, key: Key, size: (usize, usize)) -> Next {
    if app.actions.fork.is_some() {
        return crate::fork::key(app, key, size);
    }
    let Some(prompt) = app.actions.prompt.as_mut() else {
        return Next::None;
    };
    if matches!(prompt.form, Form::Goal)
        && key != Key::Escape
        && app.keymap.uses_leader(DIALOG_PROMPT_SUBMIT)
        && app.keymap.leader(&key)
    {
        prompt.leader = Some(Instant::now());
        return Next::None;
    }
    let prefixed = prompt
        .leader
        .take()
        .is_some_and(|started| started.elapsed() <= app.settings.leader_timeout());
    match key {
        Key::Escape => app.actions.prompt = None,
        key if match prompt.form {
            Form::Rename => key == Key::Enter,
            Form::Goal => app
                .keymap
                .commands(prefixed, &key)
                .contains(&DIALOG_PROMPT_SUBMIT),
        } =>
        {
            let value = prompt.input.text().trim().to_owned();
            if value.is_empty() {
                return Next::None;
            }
            if matches!(prompt.form, Form::Goal)
                && editable_goal(&app.autonomy).is_some_and(|current| current.trim() == value)
            {
                app.actions.prompt = None;
                return Next::None;
            }
            return Next::Act(match prompt.form {
                Form::Rename => Op::Rename(value),
                Form::Goal => Op::Goal(value),
            });
        }
        _ if prefixed => {}
        Key::Enter | Key::Newline | Key::Tab | Key::Wheel { .. } | Key::Click { .. } => {}
        key => {
            prompt.input.edit(key);
            prompt.failure = None;
        }
    }
    Next::None
}

pub(crate) fn failure(error: Error) -> String {
    match error {
        Error::Server { type_name, payload } => wire::decode(payload)
            .ok()
            .and_then(|value| wire::field(&value, "message").map(str::to_owned))
            .unwrap_or(type_name),
        error => error.to_string(),
    }
}

pub(crate) async fn perform(
    client: &Client,
    id: &str,
    op: &Op,
    version: GoalVersion,
) -> Result<Value, String> {
    let Call {
        operation,
        scope,
        request,
    } = request(id, op, version);
    let result = timeout(
        Duration::from_secs(10),
        client.call(operation, scope, wire::encode(request)),
    )
    .await
    .map_err(|_| format!("Request {operation} may not have completed: the connection changed after it was sent. Check the current state before repeating it."))?
    .map_err(failure)?;
    wire::decode(result).map_err(|error| error.to_string())
}

#[derive(Default)]
pub(crate) struct GoalVersion {
    generation: Option<u64>,
    expected_revision: Option<u64>,
}

pub(crate) fn goal_version(app: &mut App, op: &Op) -> GoalVersion {
    if matches!(op, Op::Mode(goal) | Op::GoalCommand(goal, ..) if !goal.is_string()) {
        return GoalVersion {
            generation: None,
            expected_revision: app.autonomy["revision"].as_u64(),
        };
    }
    GoalVersion {
        generation: goal_generation(app, op),
        expected_revision: None,
    }
}

fn goal_text(op: &Op) -> Option<&str> {
    match op {
        Op::Goal(text) => Some(text),
        Op::GoalCommand(goal, ..) | Op::Mode(goal) => goal.as_str(),
        _ => None,
    }
}

fn goal_generation(app: &mut App, op: &Op) -> Option<u64> {
    let text = goal_text(op)?;
    let request = &app.autonomy["goalRequest"];
    let current = request["generation"].as_u64().unwrap_or(0);
    let same = request["text"].as_str() == Some(text)
        && (matches!(request["status"].as_str(), Some("accepted" | "generating"))
            || request["status"] == "active" && goal_active(&app.autonomy));
    let generation = if same { current } else { current + 1 };
    app.actions.submitted_goal = Some(SubmittedGoal {
        owner: app.id.clone()?,
        generation,
        text: text.to_owned(),
        draft: match op {
            Op::GoalCommand(_, _, draft) => draft.clone(),
            _ => format!("/goal {text}"),
        },
    });
    toast(app, Variant::Info, None, "Submitting goal", 3000);
    Some(generation)
}

pub(crate) fn apply_autonomy(current: &mut Value, incoming: Value) {
    if incoming["revision"].as_u64() >= current["revision"].as_u64() {
        *current = incoming;
    }
}

pub(crate) fn reconcile_goal_draft(app: &mut App) {
    let Some(pending) = &app.actions.submitted_goal else {
        return;
    };
    let request = &app.autonomy["goalRequest"];
    if app.id.as_ref() != Some(&pending.owner)
        || request["generation"].as_u64() < Some(pending.generation)
    {
        return;
    }
    if request["generation"].as_u64() == Some(pending.generation)
        && request["text"].as_str() == Some(&pending.text)
    {
        if matches!(request["status"].as_str(), Some("accepted" | "generating")) {
            return;
        }
        if request["status"] == "failed"
            && request["failure"] != "superseded"
            && app.draft.text().is_empty()
        {
            app.draft.replace(&pending.draft);
        }
    }
    app.actions.submitted_goal = None;
}

pub(crate) fn goal_disconnected(app: &mut App) {
    if let Some(pending) = &app.actions.submitted_goal
        && app.id.as_ref() == Some(&pending.owner)
        && app.autonomy["goalRequest"]["generation"].as_u64() < Some(pending.generation)
    {
        if app.draft.text().is_empty() {
            app.draft.replace(&pending.draft);
        }
        app.actions.submitted_goal = None;
    }
}

pub(crate) fn request(id: &str, op: &Op, version: GoalVersion) -> Call {
    let (operation, payload) = match op {
        Op::Rename(title) => ("session.rename", Some(json!({"title":title}))),
        Op::Compact => ("session.compact", Some(json!({"returnOnAdmission":true}))),
        Op::Undo(message, _, staged) => (
            "session.revert.stage",
            Some(json!({"messageID":message,"staged":staged})),
        ),
        Op::Redo(staged) => ("session.revert.clear", Some(json!({"staged":staged}))),
        Op::Mode(_) | Op::GoalCommand(..) | Op::Goal(_) => {
            let goal = match op {
                Op::Mode(value) | Op::GoalCommand(value, ..) => value.clone(),
                Op::Goal(text) => json!(text),
                _ => unreachable!(),
            };
            let mut payload = json!({"goal": goal});
            if let Some(number) = version.generation {
                payload["generation"] = json!(number);
            }
            if let Some(revision) = version.expected_revision {
                payload["expectedRevision"] = json!(revision);
            }
            ("session.autonomy.set", Some(payload))
        }
        Op::Defer(defer) => ("session.autonomy.set", Some(json!({"defer":defer}))),
        Op::Fork(message, _) | Op::NamedFork(message, _, _) => {
            let payload = message
                .as_ref()
                .map_or_else(|| json!({}), |message| json!({"messageID":message}));
            ("session.fork", Some(payload))
        }
    };
    let mut request = json!({"params":{"sessionID":id}});
    if let Some(payload) = payload {
        request["payload"] = payload;
    }
    Call {
        operation,
        scope: Scope::Session(id.into()),
        request,
    }
}

fn report_revert(app: &mut App, undone: bool, revert: &Value) {
    let skipped = revert["skipped"]
        .as_array()
        .is_some_and(|files| !files.is_empty());
    toast(
        app,
        if skipped {
            Variant::Warning
        } else {
            Variant::Success
        },
        None,
        ycoding_client::wording::revert_report(undone, revert),
        if skipped { 12_000 } else { 5000 },
    );
}

pub(crate) fn settle(app: &mut App, id: &str, op: Op, result: Result<Value, String>) -> bool {
    let current = app.id.as_deref() == Some(id);
    app.detail_action_settled(id, &op, &result);
    if result.is_err()
        && let Some(pending) = &app.actions.submitted_goal
        && pending.owner == id
        && goal_text(&op) == Some(&pending.text)
    {
        app.actions.submitted_goal = None;
    }
    match (op, result) {
        (Op::Rename(title), Ok(_)) => {
            crate::switcher::apply_renamed_title(app, id, &title);
            if current {
                app.actions.prompt = None;
            }
        }
        (Op::Rename(title), Err(error)) => {
            let message = format!("Failed to rename session: {error}");
            if current
                && let Some(prompt) = &mut app.actions.prompt
                && prompt.form == Form::Rename
                && prompt.input.text().trim() == title
            {
                prompt.failure = Some(message);
            } else {
                toast(app, Variant::Error, None, message, 5000);
            }
        }
        (Op::Undo(_, text, _), Ok(result)) => {
            if current {
                if app.draft.text().is_empty()
                    && !app.draft.has_attachments()
                    && app.draft.references().is_empty()
                {
                    app.draft.insert(&text);
                }
                report_revert(app, true, &result["data"]);
            }
        }
        (Op::Compact | Op::Undo(..) | Op::Redo(_), Err(error)) => {
            toast(app, Variant::Error, None, error, 5000);
        }
        (Op::Redo(_), Ok(result)) => {
            if current && result["report"].is_object() {
                report_revert(app, false, &result["report"]);
            }
        }
        (Op::Compact, Ok(_)) => {}
        (Op::Mode(_), Ok(mut state)) => {
            if current {
                app.apply_autonomy(state["data"].take());
                let label = mode_label(&app.autonomy);
                toast(
                    app,
                    Variant::Success,
                    None,
                    format!("{label} mode activated"),
                    3000,
                );
            }
        }
        (Op::Mode(_), Err(error)) => {
            toast(
                app,
                Variant::Error,
                None,
                format!("Failed to change session mode: {error}"),
                5000,
            );
        }
        (Op::Goal(_), Ok(mut state)) => {
            if current {
                app.apply_autonomy(state["data"].take());
            }
            if current {
                app.actions.prompt = None;
                reconcile_goal_draft(app);
                toast(app, Variant::Success, None, "Goal accepted", 3000);
            }
        }
        (Op::Goal(_), Err(error)) => {
            toast(
                app,
                Variant::Error,
                None,
                format!("Failed to set goal: {error}"),
                5000,
            );
        }
        (Op::GoalCommand(_, message, draft), Ok(mut state)) => {
            if current {
                let receipt = state["data"].take();
                let request = &app.autonomy["goalRequest"];
                let failed = request["generation"].as_u64().is_some()
                    && request["generation"] == receipt["goalRequest"]["generation"]
                    && request["status"] == "failed"
                    && request["failure"] != "superseded";
                app.apply_autonomy(receipt);
                if !failed && !app.draft.has_attachments() && app.draft.text() == draft {
                    app.draft.clear();
                }
                reconcile_goal_draft(app);
                toast(app, Variant::Success, None, message, 3000);
            }
        }
        (Op::GoalCommand(goal, _, draft), Err(error)) => {
            if current && goal.is_string() && app.draft.text().is_empty() {
                app.draft.replace(&draft);
            }
            toast(app, Variant::Error, Some("Failed to set goal"), error, 5000);
        }
        (Op::Defer(defer), Ok(mut state)) => {
            if current {
                app.apply_autonomy(state["data"].take());
            }
            let message = if defer {
                "Reviews deferred"
            } else {
                "Review deferral off"
            };
            toast(app, Variant::Success, None, message, 3000);
        }
        (Op::NamedFork(boundary, text, title), Ok(result)) => {
            let info = &result["data"];
            if current
                && let Some(child) =
                    wire::field(info, "id").filter(|child| *child != id && !child.is_empty())
                && wire::field(&info["fork"], "sessionID") == Some(id)
                && wire::field(&info["fork"], "messageID") == boundary.as_deref()
                && let Some(automatic) = wire::field(info, "title")
            {
                app.actions.carry = Some((child.to_owned(), text));
                app.actions.fork_title = Some(ForkTitle {
                    child: child.to_owned(),
                    source: id.to_owned(),
                    boundary,
                    automatic: automatic.to_owned(),
                    title,
                    epoch: app.backend_epoch().to_owned(),
                });
                toast(app, Variant::Success, None, "Forked session", 4000);
            } else {
                toast(
                    app,
                    Variant::Warning,
                    None,
                    "Fork identity not confirmed. Check the Session library before trying again.",
                    6000,
                );
            }
        }
        (Op::Fork(_, text), Ok(result)) => {
            app.actions.fork = None;
            match wire::field(&result["data"], "id") {
                Some(forked) => {
                    app.actions.carry = Some((forked.to_owned(), text));
                    toast(app, Variant::Success, None, "Forked session", 4000);
                }
                None => toast(
                    app,
                    Variant::Error,
                    None,
                    "Fork result did not name a session",
                    5000,
                ),
            }
        }
        (Op::Fork(..) | Op::NamedFork(..), Err(error)) => {
            app.actions.fork = None;
            toast(app, Variant::Error, None, error, 5000);
        }
        (Op::Defer(_), Err(error)) => {
            toast(
                app,
                Variant::Error,
                Some("Failed to change review deferral"),
                error,
                5000,
            );
        }
    }
    current
}

fn prompt_panel(prompt: &Prompt, submit: String, size: (usize, usize)) -> Panel {
    let panel = dialog::bounded_width(size.0, dialog::PANEL_WIDTH);
    let blank = || dialog::row(panel, Vec::new());
    let content = panel.saturating_sub(1);
    let room = panel.saturating_sub(10);
    let input = if prompt.input.text().is_empty() {
        (
            6,
            prompt.form.placeholder().to_owned(),
            style(SUBDUED, PANEL, false),
        )
    } else {
        let text = terminal::trim_cells(&terminal::safe(&prompt.input.text()), room);
        (6, text, style(FORMFIELD, PANEL, false))
    };
    let lines = vec![
        blank(),
        blank(),
        dialog::row(
            panel,
            vec![
                (3, prompt.form.title().into(), style(TEXT, PANEL, true)),
                (
                    content.saturating_sub(6),
                    "esc".into(),
                    style(SUBDUED, PANEL, false),
                ),
            ],
        ),
        blank(),
        blank(),
        blank(),
        blank(),
        dialog::row(panel, vec![input]),
        prompt.failure.as_deref().map_or_else(blank, |error| {
            dialog::row(
                panel,
                vec![(
                    6,
                    terminal::trim_cells(&terminal::safe(error), room),
                    style(crate::chrome::ERROR, PANEL, false),
                )],
            )
        }),
        blank(),
        dialog::row(
            panel,
            if submit.is_empty() {
                Vec::new()
            } else {
                let hint_at = 6 + terminal::cell_width(&submit);
                vec![
                    (6, submit, style(TEXT, PANEL, false)),
                    (
                        hint_at,
                        prompt.form.hint().into(),
                        style(SUBDUED, PANEL, false),
                    ),
                ]
            },
        ),
        blank(),
    ];
    let (x, y) = dialog::centered_origin(size, panel, lines.len());
    Panel {
        x,
        y,
        width: panel,
        lines,
        cursor: (panel > 6 && y + 7 < size.1)
            .then(|| (x + 6 + prompt.input.cursor_cells().min(room), y + 7)),
    }
}

fn paste(frame: &mut Frame, x: usize, y: usize, rows: Vec<Vec<(ContentStyle, String)>>) {
    let width = frame.width;
    for (offset, row) in rows.into_iter().enumerate() {
        let Some(line) = frame.lines.get_mut(y + offset) else {
            break;
        };
        let cols = row
            .iter()
            .map(|(_, text)| terminal::cell_width(text))
            .sum::<usize>()
            .min(width.saturating_sub(x));
        let over = crate::chrome::line(row, cols, OVERLAY);
        dialog::cover_row(line, width, x, &over, cols);
        if frame.cursor.is_some_and(|(col, row)| {
            usize::from(row) == y + offset && (x..x + cols).contains(&usize::from(col))
        }) {
            frame.cursor = None;
        }
    }
}

fn toast_rows(
    variant: Variant,
    title: Option<&str>,
    message: &str,
    width: usize,
) -> Vec<Vec<(ContentStyle, String)>> {
    let accent = variant.color();
    let border = style(accent, OVERLAY, false);
    let inner = width.saturating_sub(2);
    let room = inner.saturating_sub(4);
    let fill = |text: String, style: ContentStyle| {
        let pad = room.saturating_sub(terminal::cell_width(&text));
        vec![
            (border, "│".to_owned()),
            (style, "  ".into()),
            (style, text),
            (style, " ".repeat(pad + 2)),
            (border, "│".into()),
        ]
    };
    let empty = || fill(String::new(), style(TEXT, OVERLAY, false));
    let mut heading = variant.label().to_owned();
    if let Some(title) = title {
        heading.push_str(" · ");
        heading.push_str(title);
    }
    let mut rows = vec![empty(), empty()];
    rows.push(fill(
        terminal::trim_cells(&heading, room),
        style(accent, OVERLAY, true),
    ));
    rows.push(empty());
    for line in message
        .split('\n')
        .flat_map(|paragraph| crate::projects::wrap(paragraph, room))
    {
        rows.push(fill(line, style(TEXT, OVERLAY, false)));
    }
    rows.push(empty());
    rows.push(empty());
    rows
}

pub(crate) fn overlay_toast(
    frame: &mut Frame,
    size: (usize, usize),
    variant: Variant,
    title: Option<&str>,
    message: &str,
) {
    if size.0 == 0 {
        return;
    }
    let right = 2.min(size.0.saturating_sub(1));
    let width = TOAST_WIDTH.min(size.0 - right);
    let x = size.0 - right - width;
    paste(
        frame,
        x,
        TOAST_TOP,
        toast_rows(variant, title, message, width),
    );
}

pub(crate) fn present_toast(toast: Option<&Toast>, frame: &mut Frame, size: (usize, usize)) {
    if let Some(toast) = toast.filter(|toast| toast.until > Instant::now()) {
        overlay_toast(
            frame,
            size,
            toast.variant,
            toast.title.as_deref(),
            &toast.message,
        );
    }
}

pub(crate) fn overlay(app: &App, frame: &mut Frame, size: (usize, usize)) {
    if let Some(prompt) = &app.actions.prompt {
        let submit = match prompt.form {
            Form::Rename => "Enter".into(),
            Form::Goal => app
                .keymap
                .display(DIALOG_PROMPT_SUBMIT)
                .replace("enter", "Enter"),
        };
        dialog::overlay(frame, prompt_panel(prompt, submit, size));
    }
    if let Some(picker) = &app.actions.fork {
        dialog::overlay(
            frame,
            crate::fork::panel(app, picker, size, crate::fork::local_offset),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        launch::Selection,
        testing::{encode, fixture},
        view,
    };
    use ycoding_client::Location;

    fn app(autonomy: Value) -> App {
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
        app.models = vec![json!({"providerID": "test", "id": "test-model", "name": "Test Model"})];
        app.agents =
            vec![json!({"id": "build", "name": "Build", "mode": "primary", "hidden": false})];
        app.branch = Some("main".into());
        app.autonomy = autonomy;
        app
    }

    fn manual(deferred: bool) -> Value {
        json!({
            "mode": "normal",
            "permissions": "manual",
            "guardrails": "manual",
            "answers": "manual",
            "effective": {
                "permissions": "manual",
                "guardrails": "manual",
                "answers": "manual",
                "inherited": {},
                "deferred": deferred,
                "guardrailsEnabled": true,
            },
        })
    }

    fn render(app: &App, size: (usize, usize)) -> String {
        encode(&view::frame(app, size), (0, 0, size.0, size.1))
    }

    fn check(name: &str, app: &App, size: (usize, usize)) -> Option<String> {
        let name = format!("actions-{name}-{}x{}", size.0, size.1);
        crate::testing::shell::check(&name, &render(app, size))
    }

    fn typed(app: &mut App, text: &str, size: (usize, usize)) -> Option<Op> {
        if text.starts_with('/') && !app.sheets.composing {
            assert_eq!(app.press(Key::Char('i'), size), None);
        }
        for ch in text.chars() {
            app.press(Key::Char(ch), size);
        }
        app.press(Key::Enter, size)
    }

    #[test]
    fn goal_receipts_and_replayed_views_preserve_the_latest_revision() {
        let mut state = json!({"revision": 7, "goalRequest": {"status": "active"}});
        apply_autonomy(
            &mut state,
            json!({"revision": 6, "goalRequest": {"status": "accepted"}}),
        );
        assert_eq!(state["goalRequest"]["status"], "active");
        apply_autonomy(
            &mut state,
            json!({"revision": 9, "goalRequest": {"status":"generating"}}),
        );
        assert_eq!(state["goalRequest"]["status"], "generating");
    }

    #[test]
    fn action_prompt_centers_its_painted_rows_and_cursor() {
        let mut app = self::app(manual(false));
        open(&mut app, Form::Goal, "");
        let prompt = app.actions.prompt.as_ref().unwrap();
        let panel = prompt_panel(prompt, "Enter".into(), (80, 24));
        assert_eq!(
            (panel.x, panel.y, panel.width, panel.lines.len()),
            (1, 6, 78, 12)
        );
        assert_eq!(panel.cursor, Some((7, 13)));
    }

    #[test]
    fn goal_dialog_uses_the_configured_prompt_submit_without_remapping_rename() {
        let size = (80, 24);
        let mut app = self::app(manual(false));
        open(&mut app, Form::Goal, "Keep this goal");
        assert!(
            matches!(key(&mut app, Key::Enter, size), Next::Act(Op::Goal(value)) if value == "Keep this goal")
        );
        app.keymap = crate::keymap::Keymap::new(&json!({"dialog.prompt.submit": "f8"}));
        assert!(matches!(key(&mut app, Key::Enter, size), Next::None));
        assert!(
            view::frame(&app, size)
                .lines
                .iter()
                .any(|line| line.text.contains("f8 confirm"))
        );
        let submit = Key::Function(8, false);
        assert!(
            matches!(key(&mut app, submit.clone(), size), Next::Act(Op::Goal(value)) if value == "Keep this goal")
        );
        app.keymap = crate::keymap::Keymap::new(&json!({"dialog.prompt.submit":"none"}));
        assert!(matches!(key(&mut app, Key::Enter, size), Next::None));
        assert!(
            !view::frame(&app, size)
                .lines
                .iter()
                .any(|line| line.text.contains("Enter confirm"))
        );
        open(&mut app, Form::Rename, "New title");
        assert!(matches!(key(&mut app, submit, size), Next::None));
        assert!(
            matches!(key(&mut app, Key::Enter, size), Next::Act(Op::Rename(value)) if value == "New title")
        );
    }

    #[test]
    fn goal_dialog_uses_leader_submit_without_remapping_rename() {
        let size = (80, 24);
        let mut app = self::app(manual(false));
        app.keymap = crate::keymap::Keymap::new(&json!({"dialog.prompt.submit": "<leader>g"}));
        for ch in "/goal".chars() {
            app.press(Key::Char(ch), size);
        }
        assert!(app.press(Key::Enter, size).is_none());
        assert!(app.press(Key::Enter, size).is_none());
        assert!(engaged(&app));
        assert!(
            view::frame(&app, size)
                .lines
                .iter()
                .any(|line| line.text.contains("⌃x g confirm"))
        );
        assert!(
            app.press(Key::Paste("Keep this goal".into()), size)
                .is_none()
        );
        for stroke in [Key::Enter, Key::Ctrl('x'), Key::Char('p'), Key::Ctrl('x')] {
            assert!(app.press(stroke, size).is_none());
        }
        assert!(matches!(
            app.press(Key::Char('g'), size),
            Some(Op::Goal(text)) if text == "Keep this goal"
        ));

        open(&mut app, Form::Rename, "New title");
        assert!(app.press(Key::Ctrl('x'), size).is_none());
        assert!(app.press(Key::Char('g'), size).is_none());
        assert!(
            matches!(app.press(Key::Enter, size), Some(Op::Rename(text)) if text == "New titleg")
        );
    }

    #[test]
    fn rename_dialog_centers_and_keeps_editing_and_settlement() {
        for size in [(110, 50), (80, 24)] {
            let mut app = self::app(manual(false));
            assert_eq!(app.press(Key::Ctrl('r'), size), None);
            let panel = prompt_panel(app.actions.prompt.as_ref().unwrap(), "Enter".into(), size);
            assert_eq!(panel.x, if size.0 == 80 { 1 } else { 6 });
            assert!(
                panel
                    .lines
                    .iter()
                    .any(|line| line.text.contains("Enter save · Esc cancel"))
            );
        }
        let size = (110, 50);
        let mut app = self::app(manual(false));
        app.press(Key::Ctrl('r'), size);
        for ch in " two".chars() {
            app.press(Key::Char(ch), size);
        }
        assert!(render(&app, size).contains("Palette keyboard two"));
        let op = app.press(Key::Enter, size);
        assert_eq!(op, Some(Op::Rename("Palette keyboard two".into())));
        settle(
            &mut app,
            "ses_palette_keyboard",
            op.unwrap(),
            Err("UnexpectedStatus".into()),
        );
        let screen = render(&app, size);
        assert!(screen.contains("Failed to rename session: UnexpectedStatus"));
        assert!(screen.contains("Palette keyboard two"));
    }

    #[test]
    fn rename_success_closes_and_escape_cancels() {
        let size = (110, 50);
        let mut app = self::app(manual(false));
        app.press(Key::Ctrl('r'), size);
        app.press(Key::Escape, size);
        assert!(app.actions.prompt.is_none());
        app.press(Key::Ctrl('r'), size);
        for _ in 0.."Palette keyboard".len() {
            app.press(Key::Backspace, size);
        }
        assert_eq!(app.press(Key::Enter, size), None);
        app.press(Key::Char('x'), size);
        let op = app.press(Key::Enter, size).unwrap();
        settle(&mut app, "ses_palette_keyboard", op, Ok(json!({})));
        assert!(app.actions.prompt.is_none());
        assert!(app.actions.toast.is_none());
        assert_eq!(app.transcript.info["title"], "x");
        app.fresh = false;
        app.press(Key::Ctrl('r'), size);
        assert!(app.actions.prompt.is_none());
    }

    #[test]
    fn rename_settlement_updates_active_title_and_lists_without_stream_event() {
        let mut app = self::app(manual(false));
        let id = "ses_palette_keyboard";
        app.list = vec![json!({"id": id, "title": "Palette keyboard"})];
        open(&mut app, Form::Rename, "RenamedInSession");

        settle(
            &mut app,
            id,
            Op::Rename("RenamedInSession".into()),
            Ok(json!({})),
        );
        assert!(app.actions.prompt.is_none());
        assert_eq!(app.transcript.info["title"], "RenamedInSession");
        assert_eq!(app.list[0]["title"], "RenamedInSession");
        assert!(render(&app, (140, 42)).contains("RenamedInSession"));
    }

    #[test]
    fn a_rename_prompt_shows_its_title_and_value_without_a_search_label() {
        let mut app = self::app(manual(false));
        open(&mut app, Form::Rename, "FixtureRenameCheck");
        let panel = prompt_panel(
            app.actions.prompt.as_ref().unwrap(),
            "Enter".into(),
            (80, 24),
        );
        let rendered = panel
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!rendered.contains("Search"), "{rendered}");
        assert!(rendered.contains("Rename session"), "{rendered}");
    }

    #[test]
    fn toasts_match_the_bun_oracle() {
        let mut failures = Vec::new();
        for size in [(110, 50), (80, 24)] {
            let mut app = self::app(manual(false));
            app.press(Key::Ctrl('x'), size);
            assert_eq!(app.press(Key::Char('u'), size), None);
            failures.extend(check("undo-empty", &app, size));
        }
        let size = (110, 50);
        let mut app = self::app(manual(false));
        assert_eq!(typed(&mut app, "/share", size), None);
        let shown = render(&app, size);
        for item in [
            "Share session",
            "Visibility",
            "Private (local)",
            "Include artifacts",
            "Create preview",
        ] {
            assert!(shown.contains(item), "{shown}");
        }
        failures.extend(check("share", &app, size));
        let mut app = self::app(manual(false));
        let op = typed(&mut app, "/defer", size);
        assert_eq!(op, Some(Op::Defer(true)));
        settle(
            &mut app,
            "ses_palette_keyboard",
            op.unwrap(),
            Ok(json!({"data": manual(true)})),
        );
        failures.extend(check("defer", &app, size));
        let mut app = self::app(manual(false));
        let op = typed(&mut app, "/defer", size).unwrap();
        settle(
            &mut app,
            "ses_palette_keyboard",
            op,
            Err("Autonomy locked".into()),
        );
        failures.extend(check("defer-failed", &app, size));
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn centered_goal_dialog_dispatches_and_settles() {
        let size = (110, 50);
        let mut app = self::app(manual(false));
        assert_eq!(typed(&mut app, "/goal", size), None);
        assert!(app.draft.text().is_empty());
        assert_eq!(app.press(Key::Enter, size), None);
        assert!(render(&app, size).contains("Describe the outcome YCoding should achieve"));
        for ch in "ship it".chars() {
            app.press(Key::Char(ch), size);
        }
        let op = app.press(Key::Enter, size).unwrap();
        assert_eq!(op, Op::Goal("ship it".into()));
        let mut active = manual(false);
        active["goal"] = json!({"text": "ship it", "status": "active"});
        settle(
            &mut app,
            "ses_palette_keyboard",
            op,
            Ok(json!({"data": active})),
        );
        assert!(app.actions.prompt.is_none());
        assert_eq!(app.actions.toast.as_ref().unwrap().message, "Goal accepted");
        assert_eq!(
            title(&app, Command::GoalToggle).unwrap(),
            "Goal: on (toggle off)"
        );
    }

    #[test]
    fn goal_toggle_and_command_follow_the_bun_actions() {
        let size = (110, 50);
        let mut app = self::app(Value::Null);
        assert_eq!(title(&app, Command::GoalToggle).unwrap(), "Goal: unknown");
        assert!(matches!(run(&mut app, Command::GoalToggle), Next::Autonomy));
        assert_eq!(
            app.actions.toast.as_ref().unwrap().message,
            "Goal state unknown; reloading"
        );
        let mut paused = manual(false);
        paused["goal"] = json!({"text": " ship ", "status": "paused"});
        app.autonomy = paused;
        assert_eq!(
            title(&app, Command::GoalToggle).unwrap(),
            "Goal: off (toggle on)"
        );
        let Next::Act(op) = run(&mut app, Command::GoalToggle) else {
            panic!()
        };
        assert_eq!(op, Op::Mode(json!(true)));
        let mut active = manual(false);
        active["permissions"] = json!("auto");
        active["effective"]["permissions"] = json!("auto");
        active["effective"]["inherited"] = json!({"permissions": "project"});
        active["goal"] = json!({"text": "ship", "status": "active"});
        settle(
            &mut app,
            "ses_palette_keyboard",
            op,
            Ok(json!({"data": active})),
        );
        assert_eq!(
            app.actions.toast.as_ref().unwrap().message,
            "permissions auto (inherited) · goal mode activated"
        );
        assert_eq!(typed(&mut app, "/goal", size), None);
        assert_eq!(app.press(Key::Enter, size), None);
        assert_eq!(app.actions.prompt.as_ref().unwrap().input.text(), "ship");
        assert_eq!(app.press(Key::Escape, size), None);
        app.draft.clear();
        let op = typed(&mut app, "/goal  land the rail ", size).unwrap();
        assert_eq!(
            op,
            Op::GoalCommand(
                json!("land the rail"),
                "Goal accepted",
                "/goal  land the rail ".into()
            )
        );
        settle(&mut app, "ses_palette_keyboard", op, Err("busy".into()));
        assert_eq!(app.draft.text(), "/goal  land the rail ");
        assert_eq!(
            app.actions.toast.as_ref().unwrap().title.as_deref(),
            Some("Failed to set goal")
        );
    }

    #[test]
    fn a_repair_session_keeps_why_as_the_first_line_of_every_transcript() {
        let reason = "unreadable record ".repeat(34)[..600].to_owned();
        let notice =
            format!("Your saved Sessions couldn't be opened: {reason}. This is a repair Session.");
        let packed = |text: &str| text.split_whitespace().collect::<String>();
        for size in [(80, 24), (110, 50)] {
            let mut app = self::app(manual(false));
            app.rail.hidden = true;
            app.repair_notice = Some(notice.clone());
            let screen = |app: &App| {
                encode(&view::frame(app, size), (0, 0, size.0, size.1))
                    .lines()
                    .filter_map(|line| line.strip_prefix('|'))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let in_full = |app: &App| packed(&screen(app)).contains(&packed(&notice));
            let marked = |app: &App| screen(app).contains("Repair Session, not kept");
            app.id = None;
            assert!(in_full(&app), "{}", screen(&app));
            assert!(marked(&app), "{}", screen(&app));
            app.id = Some("ses_palette_keyboard".into());
            app.transcript.messages =
                vec![json!({"id": "msg_1", "type": "user", "text": "first prompt", "time": {}})];
            app.transcript.anchor = Some(crate::transcript::Anchor {
                id: crate::view::REPAIR_NOTICE.into(),
                line: 0,
            });
            assert!(in_full(&app), "{}", screen(&app));
            app.transcript.messages = (0..40)
                .map(|index| {
                    json!({"id": format!("msg_{index}"), "type": "user", "text": "more", "time": {}})
                })
                .collect();
            app.transcript.anchor = None;
            assert!(
                !screen(&app).contains("Your saved Sessions"),
                "{}",
                screen(&app)
            );
            assert!(marked(&app), "{}", screen(&app));
            app.id = Some("ses_other".into());
            app.transcript.info["id"] = json!("ses_other");
            app.transcript.messages.clear();
            app.transcript.anchor = None;
            assert!(in_full(&app), "{}", screen(&app));
        }
    }

    #[test]
    fn set_goal_on_an_active_goal_edits_it_and_stopping_is_a_separate_action() {
        for size in [(80, 24), (140, 42)] {
            let mut state = manual(false);
            state["goal"] = json!({"text": "ship the notes", "status": "active"});
            let mut app = self::app(state);
            app.draft.insert("half-written prompt");
            assert!(matches!(run(&mut app, Command::GoalSet), Next::None));
            let shown = encode(&view::frame(&app, size), (0, 0, size.0, size.1));
            assert!(shown.contains("ship the notes"), "{shown}");
            assert_eq!(app.press(Key::Enter, size), None);
            assert!(app.actions.prompt.is_none());
            run(&mut app, Command::GoalSet);
            assert_eq!(app.press(Key::Char('!'), size), None);
            assert_eq!(
                app.press(Key::Enter, size),
                Some(Op::Goal("ship the notes!".into()))
            );
            assert_eq!(app.draft.text(), "half-written prompt");
            assert!(
                crate::palette::options(&app)
                    .0
                    .iter()
                    .any(|option| option.title == "Stop autonomous goal")
            );
            assert!(matches!(
                run(&mut app, Command::GoalStop),
                Next::Act(Op::Mode(Value::Null))
            ));
        }
        let app = self::app(manual(false));
        assert!(
            !crate::palette::options(&app)
                .0
                .iter()
                .any(|option| option.title == "Stop autonomous goal")
        );
    }

    #[test]
    fn undo_compact_and_redo_send_the_session_operations() {
        let size = (110, 50);
        let mut app = self::app(manual(false));
        app.transcript.messages = vec![
            json!({"id": "msg_1", "type": "user", "text": "first"}),
            json!({"id": "msg_2", "type": "assistant"}),
            json!({"id": "msg_3", "type": "user", "text": "  "}),
            json!({"id": "msg_4", "type": "user", "text": "second"}),
        ];
        app.press(Key::Ctrl('x'), size);
        assert_eq!(app.press(Key::Char('u'), size), None);
        assert!(matches!(app.modal, crate::session::Modal::Undo(_)));
        app.modal = crate::session::Modal::None;
        let op = Op::Undo("msg_4".into(), "second".into(), String::new());
        settle(
            &mut app,
            "ses_palette_keyboard",
            op,
            Ok(json!({"data": {}})),
        );
        assert_eq!(app.draft.text(), "second");
        app.draft.clear();
        app.transcript.info["revert"] = json!({"messageID": "msg_4"});
        app.press(Key::Ctrl('x'), size);
        assert_eq!(app.press(Key::Char('u'), size), None);
        assert!(matches!(app.modal, crate::session::Modal::Undo(_)));
        app.modal = crate::session::Modal::None;
        app.press(Key::Ctrl('x'), size);
        assert_eq!(
            app.press(Key::Char('r'), size),
            Some(Op::Redo("msg_4".into()))
        );
        app.press(Key::Ctrl('x'), size);
        assert_eq!(app.press(Key::Char('c'), size), Some(Op::Compact));
        assert_eq!(typed(&mut app, "/summarize", size), Some(Op::Compact));
        settle(
            &mut app,
            "ses_palette_keyboard",
            Op::Compact,
            Err("Compaction busy".into()),
        );
        assert_eq!(app.actions.toast.as_ref().unwrap().variant, Variant::Error);
        assert_eq!(
            app.actions.toast.as_ref().unwrap().message,
            "Compaction busy"
        );
    }

    #[test]
    fn defer_guards_unknown_state() {
        let size = (110, 50);
        let mut app = self::app(Value::Null);
        assert_eq!(typed(&mut app, "/defer", size), None);
        let toast = app.actions.toast.as_ref().unwrap();
        assert_eq!(
            (toast.variant, toast.message.as_str()),
            (Variant::Warning, "Deferred state unavailable")
        );
        let op = Op::Defer(false);
        app.autonomy = manual(true);
        settle(
            &mut app,
            "ses_palette_keyboard",
            op,
            Ok(json!({"data": manual(false)})),
        );
        assert_eq!(
            app.actions.toast.as_ref().unwrap().message,
            "Review deferral off"
        );
        assert_eq!(app.autonomy["effective"]["deferred"], false);
    }

    #[test]
    fn palette_rows_follow_the_bun_catalog() {
        let bun = fixture("palette-catalog-session.tsv")
            .lines()
            .map(|line| {
                let cells = line.split('\t').collect::<Vec<_>>();
                (
                    cells[1].to_owned(),
                    cells[3].to_owned(),
                    cells.get(4).copied().unwrap_or_default().to_owned(),
                )
            })
            .collect::<Vec<_>>();
        let app = self::app(manual(false));
        let (options, _) = crate::palette::options(&app);
        let view = crate::dialog::View::new(&options, "");
        let rows = view
            .order
            .iter()
            .map(|&index| &options[index])
            .filter_map(|option| {
                bun.iter()
                    .position(|(title, ..)| *title == option.title)
                    .map(|at| (at, option))
            })
            .collect::<Vec<_>>();
        for title in [
            "Share session",
            "Rename session",
            "Goal: off (toggle on)",
            "Compact session",
            "Undo previous message",
            "Set autonomous goal",
            "Toggle deferred reviews",
            "Fork session",
            "Model cycle",
            "Model cycle reverse",
            "Favorite cycle",
            "Favorite cycle reverse",
            "Variant cycle",
        ] {
            let (at, option) = rows
                .iter()
                .find(|(_, option)| option.title == title)
                .unwrap();
            assert_eq!(
                bun[*at],
                (
                    option.title.clone(),
                    option.footer.clone(),
                    option.keywords.clone()
                )
            );
        }
        assert!(rows.windows(2).all(|pair| pair[0].0 < pair[1].0));
        let mut reverted = self::app(manual(false));
        reverted.transcript.info["revert"] = json!({"messageID": "msg_1"});
        let (options, _) = crate::palette::options(&reverted);
        let titles = options
            .iter()
            .map(|option| option.title.as_str())
            .collect::<Vec<_>>();
        let undo = titles
            .iter()
            .position(|title| *title == "Undo previous message")
            .unwrap();
        assert_eq!(titles[undo + 1], "Redo");
        assert!(
            !crate::palette::options(&app)
                .0
                .iter()
                .any(|option| option.title == "Redo")
        );
    }

    fn fork_app() -> App {
        let mut app = self::app(manual(false));
        app.transcript.messages = vec![
            json!({"id": "msg_user_1", "type": "user", "text": "Plan the rail\nwith sections", "time": {"created": 1_700_000_000_000_i64, "consumed": 1_700_000_000_001_i64}}),
            json!({"id": "msg_asst_1", "type": "assistant", "agent": "build", "model": {"providerID": "test", "id": "test-model"}, "content": [{"type": "text", "text": "Done"}], "time": {"created": 1_700_000_001_000_i64, "completed": 1_700_000_002_000_i64}}),
            json!({"id": "msg_user_2", "type": "user", "text": "Now ship it", "time": {"created": 1_700_003_600_000_i64, "consumed": 1_700_003_600_001_i64}}),
        ];
        app
    }

    fn fork_render(app: &App, size: (usize, usize)) -> String {
        let mut frame = view::session_frame(app, size, "local", None, 0);
        let picker = app.actions.fork.as_ref().unwrap();
        dialog::overlay(&mut frame, crate::fork::panel(app, picker, size, |_| 0));
        encode(&frame, (0, 0, size.0, size.1))
    }

    #[test]
    fn fork_dialog_centers_with_working_wide_and_narrow_selection() {
        for size in [(110, 50), (80, 24)] {
            let mut app = fork_app();
            assert_eq!(typed(&mut app, "/fork", size), None);
            let panel = crate::fork::panel(&app, app.actions.fork.as_ref().unwrap(), size, |_| 0);
            assert_eq!(panel.x, if size.0 == 80 { 1 } else { 6 });
            assert_eq!(panel.y, (size.1 - panel.lines.len()).div_ceil(2));
            let before = fork_highlight(&app, size).unwrap();
            app.press(Key::Down, size);
            let after = fork_highlight(&app, size).expect("Down must move the selected band");
            assert_ne!(after, before);
            assert!(after.starts_with("Now ship it"), "{after}");
            assert!(fork_render(&app, size).contains("Fork session"));
        }
    }

    #[test]
    fn fork_sends_the_boundary_and_carries_the_prompt_to_the_new_session() {
        let size = (110, 50);
        let mut app = fork_app();
        typed(&mut app, "/fork", size);
        let op = app.press(Key::Enter, size).unwrap();
        assert_eq!(op, Op::Fork(None, None));
        app.press(Key::Escape, size);
        typed(&mut app, "/fork", size);
        app.press(Key::Down, size);
        app.press(Key::Down, size);
        let op = app.press(Key::Enter, size).unwrap();
        assert_eq!(
            op,
            Op::Fork(
                Some("msg_user_1".into()),
                Some("Plan the rail\nwith sections".into())
            )
        );
        settle(
            &mut app,
            "ses_palette_keyboard",
            op,
            Ok(json!({"data": {"id": "ses_forked"}})),
        );
        assert!(app.actions.fork.is_none());
        assert_eq!(
            app.actions.toast.as_ref().unwrap().message,
            "Forked session"
        );
        assert_eq!(destination(&app).as_deref(), Some("ses_forked"));
        app.id = Some("ses_forked".into());
        arrive(&mut app);
        assert_eq!(app.draft.text(), "Plan the rail\nwith sections");
        assert!(destination(&app).is_none());
        app.draft.clear();
        typed(&mut app, "/fork", size);
        app.press(Key::Escape, size);
        assert!(app.actions.fork.is_none());
        app.transcript.before = Some("cursor".into());
        typed(&mut app, "/fork", size);
        let (options, _) = crate::fork::choices(&app, |_| 0);
        assert_eq!(options.last().unwrap().title, "Load older history");
        app.press(Key::Up, size);
        assert!(app.press(Key::Enter, size).is_none());
        assert!(app.actions.fork.is_some());
        let op = Op::Fork(None, None);
        settle(&mut app, "ses_forked", op, Err("Fork refused".into()));
        assert!(app.actions.fork.is_none());
        assert_eq!(app.actions.toast.as_ref().unwrap().message, "Fork refused");
    }

    fn fork_highlight(app: &App, size: (usize, usize)) -> Option<String> {
        let render = fork_render(app, size);
        let lines = render.lines().collect::<Vec<_>>();
        lines
            .windows(2)
            .find(|pair| pair[1].contains("73e3bd/262835"))
            .map(|pair| {
                pair[0]
                    .trim_start_matches(['|', ' ', '▌'])
                    .trim()
                    .to_owned()
            })
    }

    fn fork_input(app: &mut App, kind: &str, seq: u64, id: &str) {
        app.transcript.event(
            "ses_palette_keyboard",
            "epoch_a",
            &json!({"type": kind, "created": 1_700_007_200_000_i64, "sourceEpoch": "epoch_a",
                "durable": {"aggregateID": "ses_palette_keyboard", "seq": seq},
                "data": {"inputID": id, "input": {"type": "user", "delivery": "steer", "data": {"text": "Brand new prompt"}}}}),
        );
    }

    #[test]
    fn fork_selection_follows_the_message_when_new_prompts_arrive() {
        let size = (110, 50);
        let mut app = fork_app();
        typed(&mut app, "/fork", size);
        app.press(Key::Down, size);
        app.press(Key::Down, size);
        assert!(
            fork_highlight(&app, size)
                .unwrap()
                .starts_with("Plan the rail with sections")
        );
        fork_input(&mut app, "session.input.admitted", 1, "msg_user_3");
        fork_input(&mut app, "session.input.promoted", 2, "msg_user_3");
        let (_, choices) = crate::fork::choices(&app, |_| 0);
        assert_eq!(
            choices[1],
            crate::fork::Choice::Message("msg_user_3".into(), "Brand new prompt".into())
        );
        assert!(
            fork_highlight(&app, size)
                .unwrap()
                .starts_with("Plan the rail with sections")
        );
        assert_eq!(
            app.press(Key::Enter, size),
            Some(Op::Fork(
                Some("msg_user_1".into()),
                Some("Plan the rail\nwith sections".into())
            ))
        );
        app.press(Key::Escape, size);
        typed(&mut app, "/fork", size);
        for _ in 0..3 {
            app.press(Key::Down, size);
        }
        fork_input(&mut app, "session.input.deleted", 3, "msg_user_1");
        assert!(
            fork_highlight(&app, size)
                .unwrap()
                .starts_with("Now ship it")
        );
        assert_eq!(
            app.press(Key::Enter, size),
            Some(Op::Fork(
                Some("msg_user_2".into()),
                Some("Now ship it".into())
            ))
        );
    }

    #[test]
    fn fork_submits_once_and_shows_the_pending_view_until_settled() {
        let size = (110, 50);
        let mut app = fork_app();
        app.transcript.clock = Some(0);
        typed(&mut app, "/fork", size);
        let op = app.press(Key::Enter, size).unwrap();
        assert_eq!(op, Op::Fork(None, None));
        assert_eq!(app.press(Key::Enter, size), None);
        assert_eq!(app.press(Key::Down, size), None);
        assert_eq!(app.press(Key::Enter, size), None);
        assert!(render(&app, size).contains("Forking session..."));
        settle(
            &mut app,
            "ses_palette_keyboard",
            op,
            Err("Fork refused".into()),
        );
        assert!(app.actions.fork.is_none());
        let toast = app.actions.toast.as_ref().unwrap();
        assert_eq!(
            (toast.variant, toast.message.as_str()),
            (Variant::Error, "Fork refused")
        );
        typed(&mut app, "/fork", size);
        assert_eq!(app.press(Key::Enter, size), Some(Op::Fork(None, None)));
        app.press(Key::Escape, size);
        assert!(app.actions.fork.is_none());
    }

    #[test]
    fn fork_clock_matches_the_short_locale_time() {
        assert_eq!(crate::fork::clock(1_700_000_000_000, 0), "10:13 PM");
        assert_eq!(crate::fork::clock(1_700_003_600_000, 0), "11:13 PM");
        assert_eq!(crate::fork::clock(0, 0), "12:00 AM");
        assert_eq!(crate::fork::clock(43_200_000, 3600), "1:00 PM");
    }

    #[test]
    fn undo_pages_older_history_until_a_prompt_is_found() {
        let size = (110, 50);
        let mut app = self::app(manual(false));
        app.transcript.before = Some("cursor".into());
        app.press(Key::Ctrl('x'), size);
        assert_eq!(app.press(Key::Char('u'), size), None);
        assert_eq!(
            app.actions.history_read.as_ref().map(|read| read.command),
            Some(Command::Undo)
        );
        assert!(app.actions.toast.is_none());
        assert!(matches!(paged(&mut app, true), Next::Older));
        assert_eq!(
            app.actions.history_read.as_ref().map(|read| read.command),
            Some(Command::Undo)
        );
        app.transcript.messages = vec![json!({"id": "msg_0", "type": "user", "text": "older"})];
        assert!(matches!(paged(&mut app, true), Next::Review(_)));
        assert!(matches!(app.modal, crate::session::Modal::Undo(_)));
        app.modal = crate::session::Modal::None;
        assert!(app.actions.history_read.is_none());
        assert!(matches!(paged(&mut app, true), Next::None));
        app.transcript.messages.clear();
        app.transcript.before = None;
        app.press(Key::Ctrl('x'), size);
        app.press(Key::Char('u'), size);
        assert_eq!(
            app.actions.toast.as_ref().unwrap().message,
            "Nothing to undo"
        );
    }

    #[test]
    fn landing_goal_creates_a_session_then_sets_the_goal() {
        let size = (110, 50);
        let mut app = App::new(
            Location {
                directory: "/landing".into(),
                workspace_id: None,
            },
            Selection::Exact(String::new()),
        );
        app.id = None;
        app.online = true;
        app.fresh = true;
        assert_eq!(app.press(Key::Char('i'), size), None);
        for ch in "/goal ship the rail".chars() {
            app.press(Key::Char(ch), size);
        }
        app.press(Key::Enter, size);
        assert_eq!(
            app.actions.toast.as_ref().unwrap().variant,
            Variant::Warning
        );
        assert!(app.actions.goal_after.is_none());
        app.models = vec![json!({"providerID": "test", "id": "test-model"})];
        app.press(Key::Enter, size);
        assert!(app.draft.text().is_empty());
        assert_eq!(app.actions.landing_goal.as_deref(), Some("ship the rail"));
        assert!(due(&mut app).is_none());
        created(&mut app, "ses_new");
        assert!(due(&mut app).is_none());
        app.id = Some("ses_new".into());
        assert_eq!(
            due(&mut app),
            Some(Op::GoalCommand(
                json!("ship the rail"),
                "Goal accepted",
                "/goal ship the rail".into()
            ))
        );
        assert!(due(&mut app).is_none());
        app.id = None;
        typed(&mut app, "/goal", size);
        assert_eq!(
            app.actions.toast.as_ref().unwrap().message,
            "Goal deactivated (landing)"
        );
        assert!(app.actions.landing_goal.is_none());
        app.actions.toast = None;
        typed(&mut app, "/goal", size);
        assert!(app.actions.toast.is_none());
    }

    #[test]
    fn toast_replaces_complete_cells() {
        let mut frame = Frame {
            width: 14,
            lines: vec![terminal::Line::new("ab界xxxxx界xyz", terminal::Ink::Normal)],
            cursor: None,
        };
        let ink = style(TEXT, OVERLAY, false);
        paste(&mut frame, 3, 0, vec![vec![(ink, " 界abc ".into())]]);
        assert_eq!(frame.lines[0].text, "ab  界abc  xyz");
        let cells = terminal::cells(&frame.lines[0], 14);
        assert_eq!(cells[4], (ink, "界".into()));
        assert_eq!(cells[5], (ink, String::new()));
        assert_eq!(cells[6].1, "a");
        assert_eq!(crate::testing::grid(&frame).row(0)[11].symbol(), "x");
    }

    #[test]
    fn toast_wraps_words_within_the_panel() {
        assert_eq!(
            crate::projects::wrap(
                "session.autonomy.set: Error: Missing required domain field",
                54
            ),
            [
                "session.autonomy.set: Error: Missing required domain",
                "field"
            ]
        );
    }
}
