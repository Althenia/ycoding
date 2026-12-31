use crate::style::{Color, ContentStyle};
use crate::{
    actions::{self, Variant},
    chrome::ERROR,
    dialog::{self, PANEL, Panel, SELECTED, SUBDUED, TEXT, style},
    keymap::{DIALOG_PROMPT_SUBMIT, MovePickerAction},
    palette::Command,
    session::{App, Modal},
    shell::Shell,
    terminal::{self, Editor, Frame, Key},
    wire::{self, field},
};
use compio::time::timeout;
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use ycoding_client::{Client, Location, Scope};

const DESCRIPTION: Color = Color::Rgb {
    r: 255,
    g: 255,
    b: 255,
};
const FORMFIELD: Color = crate::chrome::LABEL;
const MEMORY: [(&str, &str); 2] = [
    ("repository", "Project memory (this repository)"),
    ("knowledge", "Global memory (shared knowledge)"),
];
const MODES: [(&str, &str, bool); 4] = [
    ("start", "Start a task", false),
    ("steer", "Steer", true),
    ("queue", "Queue follow-up", true),
    ("goal", "Goal objective", false),
];
const COST_NOTE: &str = "Includes descendants and later dispatches. Inclusive task rows overlap; do not add them for a family total.";
const COST_FOOTER: &str = "Page Up/Page Down scroll · r refresh · Escape close";

#[derive(Default)]
pub(crate) struct State {
    dialog: Option<Dialog>,
    btw: Option<(String, Option<String>)>,
    destination: Option<String>,
    pub creating: bool,
    generation: u64,
    removal: Option<Removal>,
    copy: Option<CopyDialog>,
    copy_blockers: std::collections::BTreeMap<CopyScope, (CopyOwner, String)>,
    home_copy: Option<(Location, String, String)>,
    home_copy_ready: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RemoveTarget {
    generation: u64,
    epoch: String,
    session: Option<String>,
    location: Location,
    project: String,
    directory: String,
    fallback: Option<String>,
}

enum Removal {
    Armed(RemoveTarget),
    Sending(RemoveTarget, bool),
    Review(RemoveTarget, crate::confirm::Confirm),
}

pub(crate) enum Removed {
    None,
    Reload(Op),
    Home(String),
}

type CopyScope = (Option<String>, String, Option<String>, String);

fn copy_scope(session: &Option<String>, location: &Location, project: &str) -> CopyScope {
    (
        session.clone(),
        location.directory.clone(),
        location.workspace_id.clone(),
        project.into(),
    )
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CopyOwner {
    serial: u64,
    epoch: String,
    session: Option<String>,
    project: String,
    location: Location,
}

impl CopyOwner {
    fn scope(&self) -> CopyScope {
        copy_scope(&self.session, &self.location, &self.project)
    }
}

enum CopyDialog {
    Name {
        input: Editor,
        project: String,
        leader: Option<Instant>,
    },
    Busy {
        owner: CopyOwner,
        stage: CopyStage,
    },
    Notice(String),
}

enum CopyStage {
    Preparing,
    Creating,
    Initializing(String),
    Moving(String),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum CopyRequest {
    Prepare(CopyOwner, String),
    Create(CopyOwner, String, String),
    Initialize(CopyOwner, String),
    Move(CopyOwner, String),
}

pub(crate) enum CopyResponse {
    Prepared(CopyOwner, Result<(String, String), String>),
    Created(CopyOwner, Result<String, CopyFailure>),
    Initialized(CopyOwner, String, Result<(), String>),
    Moved(CopyOwner, String, Result<(), String>),
}

pub(crate) enum CopyFailure {
    Unsent(String),
    Unconfirmed,
}

enum Dialog {
    Skills {
        select: dialog::Select,
        skills: Option<Vec<Value>>,
        error: Option<String>,
    },
    Memory {
        purpose: Purpose,
        active: usize,
        mode: &'static str,
        chosen: [bool; 2],
    },
    Export {
        parent: String,
        parent_title: String,
        source_title: String,
        input: Editor,
        busy: bool,
        leader: Option<Instant>,
        retained: Option<(String, String)>,
    },
    Move {
        select: dialog::Select,
        project: Option<String>,
        current: String,
        directories: Option<Vec<Value>>,
        error: Option<String>,
        loading: bool,
        leader: Option<Instant>,
    },
    Cost {
        parent: String,
        child: String,
        ids: Vec<String>,
        unit: Option<Value>,
        loading: bool,
        unavailable: bool,
        scroll: usize,
    },
}

pub(crate) enum Purpose {
    Suggest(String, Option<String>),
    Generate(Option<String>, String),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Op {
    Skills(Location),
    Prediction {
        session: String,
        memory: Vec<&'static str>,
        hint: Option<String>,
    },
    Generate {
        review: Option<u64>,
        session: Option<String>,
        location: Location,
        create: Value,
        mode: &'static str,
        intent: String,
        memory: Vec<&'static str>,
    },
    Btw {
        parent: String,
        location: Location,
        model: Option<Value>,
        text: Option<String>,
    },
    Parent {
        parent: String,
        source: String,
        value: String,
    },
    Export {
        parent: String,
        title: String,
        id: String,
        text: String,
    },
    Cd {
        session: String,
        directory: String,
    },
    Move {
        session: String,
        directory: String,
    },
    Directories {
        project: Option<String>,
        location: Location,
        generation: u64,
    },
    RemoveCopy(Box<RemoveTarget>, bool),
    Copy(Box<CopyRequest>),
    TaskCosts {
        parent: String,
        ids: Vec<String>,
    },
    KillShell {
        view: String,
        id: String,
        owner: String,
        location: Option<Location>,
    },
}

pub(crate) enum Outcome {
    Skills(Result<Vec<Value>, String>),
    Prediction(String, Result<Value, String>),
    Prepared(u64, Result<(String, Value), String>),
    Generated(bool, &'static str, Result<(String, Value), String>),
    Btw(Result<String, String>),
    Parent(String, String, Result<Value, String>),
    Exported(String, Result<(), String>),
    Cd(Result<(), String>),
    Moved(Result<(), String>),
    Directories(u64, Option<String>, Result<Vec<Value>, String>),
    RemovedCopy(
        Box<RemoveTarget>,
        bool,
        Result<(), crate::workspaces::WriteError>,
    ),
    Copy(Box<CopyResponse>),
    TaskCosts(String, Result<Vec<Value>, String>),
    Killed(String, String, Result<(), String>),
}

pub(crate) enum Next {
    None,
    Op(Op),
    Editor,
    Models,
    Home(String),
    Folders,
    Folder(String),
}

pub(crate) fn side_chat(app: &App) -> bool {
    field(&app.transcript.info, "agent") == Some("btw")
        && field(&app.transcript.info, "parentID").is_some()
}

pub(crate) fn visible(app: &App) -> Option<&'static str> {
    Some(match app.drafting.dialog.as_ref() {
        Some(Dialog::Skills { .. }) => "skills",
        Some(Dialog::Move { .. }) => "move",
        Some(Dialog::Cost { .. }) => "cost",
        Some(Dialog::Memory {
            purpose: Purpose::Suggest(..),
            ..
        }) => "suggest",
        Some(Dialog::Memory {
            purpose: Purpose::Generate(..),
            ..
        }) => "prompt",
        Some(Dialog::Export { .. }) => "btw",
        None if overlay_open(app) => "move",
        None => return None,
    })
}

pub(crate) fn dialog_open(app: &App) -> bool {
    app.drafting.copy.is_some() || app.drafting.dialog.is_some()
}

pub(crate) fn overlay_open(app: &App) -> bool {
    dialog_open(app)
        || matches!(
            app.drafting.removal,
            Some(Removal::Review(..) | Removal::Sending(..))
        )
}

pub(crate) fn engaged(app: &mut App) -> bool {
    if !matches!(app.modal, Modal::Models { .. }) {
        app.drafting.btw = None;
    }
    dialog_open(app)
}

pub(crate) fn arguments(command: Command) -> bool {
    matches!(
        command,
        Command::Btw | Command::BtwSend | Command::Suggest | Command::Prompt | Command::Cd
    )
}

pub(crate) fn destination(app: &mut App) -> Option<String> {
    app.drafting
        .destination
        .take()
        .filter(|id| app.id.as_ref() != Some(id))
}

pub(crate) fn run(app: &mut App, command: Command) -> Next {
    match command {
        Command::Editor => Next::Editor,
        Command::Skills => {
            app.drafting.dialog = Some(Dialog::Skills {
                select: dialog::Select::default(),
                skills: None,
                error: None,
            });
            Next::Op(Op::Skills(app.location.clone()))
        }
        Command::Btw => btw(app, None),
        Command::BtwSend => export(app, None),
        Command::Suggest => suggest(app, None),
        Command::Prompt => generate(app, None),
        Command::Move => open_move(app),
        Command::Cd => cd(app, ""),
        _ => Next::None,
    }
}

pub(crate) fn submit(app: &mut App) -> Option<Next> {
    let text = app.draft.text().clone();
    let rest = text.strip_prefix('/')?;
    let (name, input) = match rest.find(char::is_whitespace) {
        Some(at) => {
            let split = at + rest[at..].chars().next().map_or(1, char::len_utf8);
            (&rest[..at], &rest[split..])
        }
        None => (rest, ""),
    };
    let command = crate::palette::slash(app, name).filter(|command| arguments(*command))?;
    if !matches!(command, Command::Btw | Command::BtwSend) {
        app.draft.clear();
    }
    let input = input.to_owned();
    Some(match command {
        Command::Btw => btw(app, Some(input)),
        Command::BtwSend => export(app, Some(input)),
        Command::Suggest => suggest(app, Some(input)),
        Command::Prompt => generate(app, Some(input)),
        _ => cd(app, &input),
    })
}

fn btw(app: &mut App, text: Option<String>) -> Next {
    let Some(id) = app.id.clone() else {
        return Next::None;
    };
    let parent = field(&app.transcript.info, "parentID")
        .map(str::to_owned)
        .unwrap_or(id);
    app.drafting.btw = Some((parent, text));
    Next::Models
}

pub(crate) fn chosen(app: &mut App, model: &Value) -> Option<Op> {
    let (parent, text) = app.drafting.btw.take()?;
    if text.is_some() {
        app.draft.clear();
    }
    Some(Op::Btw {
        parent,
        location: app.location.clone(),
        model: Some(model.clone()),
        text,
    })
}

fn export(app: &mut App, text: Option<String>) -> Next {
    if !side_chat(app) {
        return Next::None;
    }
    let Some(parent) = field(&app.transcript.info, "parentID").map(str::to_owned) else {
        return Next::None;
    };
    let draft = &app.draft.text();
    let value = text.unwrap_or_else(|| {
        if draft.trim_start().starts_with("/btw-send") {
            String::new()
        } else {
            draft.clone()
        }
    });
    Next::Op(Op::Parent {
        parent,
        source: field(&app.transcript.info, "title")
            .unwrap_or_default()
            .to_owned(),
        value,
    })
}

fn suggest(app: &mut App, hint: Option<String>) -> Next {
    let Some(id) = app.id.clone() else {
        return Next::None;
    };
    app.draft.clear();
    let hint = hint
        .map(|hint| hint.trim().to_owned())
        .filter(|hint| !hint.is_empty());
    app.drafting.dialog = Some(Dialog::Memory {
        purpose: Purpose::Suggest(id, hint),
        active: 0,
        mode: "start",
        chosen: [false; 2],
    });
    Next::None
}

fn generate(app: &mut App, text: Option<String>) -> Next {
    let Some(text) = text else {
        app.draft.clear();
        app.draft.insert("/prompt ");
        return Next::None;
    };
    let intent = text.trim();
    if intent.is_empty() {
        actions::toast(
            app,
            Variant::Info,
            None,
            "Add what you want after /prompt",
            5000,
        );
        return Next::None;
    }
    app.drafting.dialog = Some(Dialog::Memory {
        purpose: Purpose::Generate(app.id.clone(), intent.to_owned()),
        active: 0,
        mode: "start",
        chosen: [false; 2],
    });
    Next::None
}

fn cd(app: &mut App, input: &str) -> Next {
    let Some(session) = app.id.clone() else {
        return match input.trim() {
            "" => Next::Folders,
            folder => Next::Folder(folder.to_owned()),
        };
    };
    if input.trim().is_empty() {
        actions::toast(app, Variant::Error, None, "Directory is required", 5000);
        return Next::None;
    }
    Next::Op(Op::Cd {
        session,
        directory: input.to_owned(),
    })
}

fn open_move(app: &mut App) -> Next {
    let project = field(&app.transcript.info, "projectID").map(str::to_owned);
    let current = field(&app.transcript.info["location"], "directory")
        .unwrap_or(&app.location.directory)
        .to_owned();
    app.drafting.generation += 1;
    app.drafting.dialog = Some(Dialog::Move {
        select: dialog::Select::default(),
        project: project.clone(),
        current,
        directories: None,
        error: None,
        loading: true,
        leader: None,
    });
    Next::Op(Op::Directories {
        project,
        location: app.location.clone(),
        generation: app.drafting.generation,
    })
}

pub(crate) fn open_cost(app: &mut App, parent: String, child: String, ids: Vec<String>) -> Op {
    app.drafting.dialog = Some(Dialog::Cost {
        parent: parent.clone(),
        child,
        ids: ids.clone(),
        unit: None,
        loading: true,
        unavailable: false,
        scroll: 0,
    });
    Op::TaskCosts { parent, ids }
}

pub(crate) fn kill(view: String, shell: &Shell) -> Op {
    Op::KillShell {
        view,
        id: shell.id.clone(),
        owner: shell.owner.clone(),
        location: shell.location.clone(),
    }
}

pub(crate) fn new_side_chat(app: &mut App, parent: String) -> Option<Op> {
    if app.drafting.creating {
        return None;
    }
    app.drafting.creating = true;
    Some(Op::Btw {
        parent,
        location: app.location.clone(),
        model: None,
        text: None,
    })
}

pub(crate) fn key(app: &mut App, key: Key, size: (usize, usize)) -> Next {
    if app.drafting.copy.is_some() {
        return copy_key(app, key);
    }
    if matches!(
        app.drafting.removal,
        Some(Removal::Sending(..) | Removal::Review(..))
    ) {
        return removal_key(app, &key, size);
    }
    let writable = app.can_write() && !app.has_send_recovery();
    let epoch = app.backend_epoch().to_owned();
    let Some(dialog) = app.drafting.dialog.as_mut() else {
        return Next::None;
    };
    if matches!(key, Key::Wheel { .. } | Key::Click { .. }) {
        app.drafting.removal = None;
        return Next::None;
    }
    match dialog {
        Dialog::Skills {
            select,
            skills,
            error,
        } => {
            let Some(list) = skills.as_ref().filter(|_| error.is_none()) else {
                if key == Key::Escape {
                    app.drafting.dialog = None;
                }
                return Next::None;
            };
            let options = skill_options(list);
            let view = dialog::View::new(&options, &select.filter.text());
            let viewport = dialog::viewport(dialog::Layout::Dialog, size, &view);
            match select.bound_key(key, &app.keymap, &view, viewport) {
                dialog::Outcome::Close => app.drafting.dialog = None,
                dialog::Outcome::Submit(index) => {
                    let id = field(&list[index], "id").unwrap_or_default().to_owned();
                    let sigil = if list[index]["slash"] == true {
                        '/'
                    } else {
                        '$'
                    };
                    app.drafting.dialog = None;
                    app.draft.clear();
                    app.draft.insert(&format!("{sigil}{id} "));
                }
                dialog::Outcome::None => {}
            }
            Next::None
        }
        Dialog::Memory {
            purpose,
            active,
            mode,
            chosen,
        } => {
            let rows = memory_rows(purpose);
            match key {
                Key::Escape => app.drafting.dialog = None,
                Key::Up | Key::Down => {
                    let delta = if key == Key::Up { rows.len() - 1 } else { 1 };
                    *active = (*active + delta) % rows.len();
                    if let Row::Mode(value, _) = rows[*active] {
                        *mode = value;
                    }
                }
                Key::Char(' ') => {
                    if let Row::Memory(at, _) = rows[*active] {
                        chosen[at] = !chosen[at];
                    }
                }
                Key::Enter => {
                    let memory = MEMORY
                        .iter()
                        .zip(chosen.iter())
                        .filter(|(_, chosen)| **chosen)
                        .map(|((value, _), _)| *value)
                        .collect::<Vec<_>>();
                    let mode = *mode;
                    let Some(Dialog::Memory { purpose, .. }) = app.drafting.dialog.take() else {
                        return Next::None;
                    };
                    return confirm(app, purpose, mode, memory);
                }
                _ => {}
            }
            Next::None
        }
        Dialog::Export {
            parent,
            parent_title,
            input,
            busy,
            retained,
            leader,
            ..
        } => {
            if *busy {
                return Next::None;
            }
            if key != Key::Escape
                && app.keymap.uses_leader(DIALOG_PROMPT_SUBMIT)
                && app.keymap.leader(&key)
            {
                *leader = Some(Instant::now());
                return Next::None;
            }
            let prefixed = leader
                .take()
                .is_some_and(|started| started.elapsed() <= app.settings.leader_timeout());
            match key {
                Key::Escape => app.drafting.dialog = None,
                key if app
                    .keymap
                    .commands(prefixed, &key)
                    .contains(&DIALOG_PROMPT_SUBMIT) =>
                {
                    let value = input.text().clone();
                    if value.trim().is_empty() {
                        actions::toast(app, Variant::Error, None, "Export text is required", 5000);
                        return Next::None;
                    }
                    if retained.as_ref().is_some_and(|(_, text)| *text != value) {
                        actions::toast(
                            app,
                            Variant::Error,
                            None,
                            "Retry the previous exact export or cancel before sending changed text",
                            5000,
                        );
                        return Next::None;
                    }
                    let parent = parent.clone();
                    let title = parent_title.clone();
                    let (id, text) = match retained {
                        Some(retained) => retained.clone(),
                        None => {
                            let Ok(id) = crate::session::new_id("msg") else {
                                return Next::None;
                            };
                            *retained = Some((id, value));
                            retained.clone().unwrap_or_default()
                        }
                    };
                    *busy = true;
                    return Next::Op(Op::Export {
                        parent,
                        title,
                        id,
                        text,
                    });
                }
                _ if prefixed => {}
                Key::Enter | Key::Newline | Key::Tab => {}
                key => input.edit(key),
            }
            Next::None
        }
        Dialog::Move {
            select,
            project,
            current,
            directories,
            error,
            loading,
            leader,
        } => {
            let Some(list) = directories
                .as_ref()
                .filter(|_| !*loading && error.is_none())
            else {
                if key == Key::Escape {
                    app.drafting.dialog = None;
                }
                return Next::None;
            };
            if key != Key::Escape && app.keymap.move_picker_uses_leader() && app.keymap.leader(&key)
            {
                *leader = Some(Instant::now());
                return Next::None;
            }
            let prefixed = leader
                .take()
                .is_some_and(|started| started.elapsed() <= app.settings.leader_timeout());
            let action = app.keymap.move_picker(prefixed, &key);
            let deleting =
                action == Some(MovePickerAction::Delete) && (prefixed || key != Key::Enter);
            if !deleting {
                app.drafting.removal = None;
            }
            if action == Some(MovePickerAction::Refresh) {
                *loading = true;
                app.drafting.generation += 1;
                return Next::Op(Op::Directories {
                    project: project.clone(),
                    location: app.location.clone(),
                    generation: app.drafting.generation,
                });
            }
            if action == Some(MovePickerAction::New)
                && (prefixed || key != Key::Enter)
                && let Some(project) = project
            {
                let input = if let Some((_, message)) =
                    app.drafting
                        .copy_blockers
                        .get(&copy_scope(&app.id, &app.location, project))
                {
                    CopyDialog::Notice(message.clone())
                } else {
                    let mut input = Editor::default();
                    if app.id.is_some()
                        && let Some(title) = field(&app.transcript.info, "title")
                    {
                        input.insert(&format!("{title} (copy)"));
                    }
                    CopyDialog::Name {
                        input,
                        project: project.clone(),
                        leader: None,
                    }
                };
                app.drafting.copy = Some(input);
                return Next::None;
            }
            let roots = move_roots(list, current);
            let options = move_options(&roots, current);
            let view = dialog::View::new(&options, &select.filter.text());
            if deleting {
                let target = writable
                    .then(|| {
                        let project = project.as_deref()?;
                        let selected = view.order.get(select.selected)?;
                        removal_target(
                            MoveOwner {
                                generation: app.drafting.generation,
                                epoch,
                                session: app.id.clone(),
                                location: app.location.clone(),
                            },
                            project,
                            list,
                            &roots[*selected].0,
                        )
                    })
                    .flatten();
                return arm_removal(app, target);
            }
            if prefixed && key != Key::Escape {
                return Next::None;
            }
            let viewport = dialog::viewport(dialog::Layout::Dialog, size, &view);
            match select.bound_key(key, &app.keymap, &view, viewport) {
                dialog::Outcome::Close => app.drafting.dialog = None,
                dialog::Outcome::Submit(index) => {
                    let directory = roots[index].0.clone();
                    app.drafting.dialog = None;
                    return match app.id.clone() {
                        Some(session) => Next::Op(Op::Move { session, directory }),
                        None => Next::Home(directory),
                    };
                }
                dialog::Outcome::None => {}
            }
            Next::None
        }
        Dialog::Cost {
            parent,
            ids,
            loading,
            scroll,
            ..
        } => {
            let page = cost_rows(size.1);
            match key {
                Key::Escape => app.drafting.dialog = None,
                Key::PageUp => *scroll = scroll.saturating_sub(page),
                Key::PageDown => *scroll += page,
                Key::Char('r') => {
                    *loading = true;
                    return Next::Op(Op::TaskCosts {
                        parent: parent.clone(),
                        ids: ids.clone(),
                    });
                }
                _ => {}
            }
            Next::None
        }
    }
}

pub(crate) fn confirm(
    app: &mut App,
    purpose: Purpose,
    mode: &'static str,
    memory: Vec<&'static str>,
) -> Next {
    match purpose {
        Purpose::Suggest(session, hint) => {
            actions::toast(app, Variant::Info, None, "Generating suggestion…", 5000);
            Next::Op(Op::Prediction {
                session,
                memory,
                hint,
            })
        }
        Purpose::Generate(session, intent) => {
            if session.is_some() {
                actions::toast(app, Variant::Info, None, "Generating prompt…", 5000);
            }
            let mut location = json!({"directory":app.location.directory});
            if let Some(workspace) = &app.location.workspace_id {
                location["workspaceID"] = json!(workspace);
            }
            let mut create = json!({"location":location});
            if let Some(model) = app.preferred_models.get(&None) {
                create["model"] = model.clone();
            }
            if let Some(agent) = app.preferred_agents.get(&None) {
                create["agent"] = json!(agent);
            }
            Next::Op(Op::Generate {
                review: None,
                session,
                location: app.location.clone(),
                create,
                mode,
                intent,
                memory,
            })
        }
    }
}

pub(crate) fn apply(app: &mut App, outcome: Outcome) {
    match outcome {
        Outcome::Skills(result) => {
            if let Some(Dialog::Skills { skills, error, .. }) = app.drafting.dialog.as_mut() {
                match result {
                    Ok(list) => *skills = Some(list),
                    Err(message) => *error = Some(message),
                }
            }
        }
        Outcome::Prediction(session, _) if app.id.as_ref() != Some(&session) => {}
        Outcome::Prediction(_, result) => match result {
            Err(error) => actions::toast(app, Variant::Error, None, error, 5000),
            Ok(value) if value["status"] == "suggested" => {}
            Ok(_) => actions::toast(
                app,
                Variant::Info,
                None,
                "No suggestion available for the latest reply",
                5000,
            ),
        },
        Outcome::Prepared(serial, result) => app.generated_draft(serial, result),
        Outcome::Generated(opened, mode, result) => match result {
            Err(error) => actions::toast(app, Variant::Error, None, error, 5000),
            Ok((_, value)) if value["status"] != "generated" => actions::toast(
                app,
                Variant::Info,
                None,
                "No prompt could be generated",
                5000,
            ),
            Ok((id, value)) => {
                let text = field(&value, "text").unwrap_or_default();
                let draft = if mode == "goal" {
                    goal_text(text)
                } else {
                    text.to_owned()
                };
                if opened {
                    app.actions.carry = Some((id.clone(), Some(draft)));
                    app.drafting.destination = Some(id);
                    return;
                }
                if app.id.as_ref() == Some(&id) && app.draft.text().is_empty() {
                    app.draft.insert(&draft);
                    return;
                }
                actions::toast(
                    app,
                    Variant::Info,
                    None,
                    "Draft not empty; generated prompt discarded",
                    5000,
                );
            }
        },
        Outcome::Btw(result) => {
            app.drafting.creating = false;
            match result {
                Ok(id) => {
                    if matches!(&app.modal, Modal::Tool(page) if page.kind == crate::tool_page::Kind::SideChats)
                    {
                        app.modal = Modal::None;
                        app.composer.tab = None;
                    }
                    app.drafting.destination = Some(id);
                }
                Err(error) => {
                    actions::toast(app, Variant::Error, Some("Failed to open BTW"), error, 5000)
                }
            }
        }
        Outcome::Parent(source, value, result) => match result {
            Ok(parent) if field(&parent, "id").is_some() => {
                let mut input = Editor::default();
                input.insert(&value);
                app.drafting.dialog = Some(Dialog::Export {
                    parent: field(&parent, "id").unwrap_or_default().to_owned(),
                    parent_title: field(&parent, "title").unwrap_or_default().to_owned(),
                    source_title: source,
                    input,
                    busy: false,
                    leader: None,
                    retained: None,
                });
            }
            _ => actions::toast(
                app,
                Variant::Error,
                None,
                "The immediate parent session is unavailable",
                5000,
            ),
        },
        Outcome::Exported(title, result) => {
            let Some(Dialog::Export { busy, .. }) = app.drafting.dialog.as_mut() else {
                return;
            };
            *busy = false;
            match result {
                Ok(()) => {
                    app.drafting.dialog = None;
                    actions::toast(
                        app,
                        Variant::Success,
                        None,
                        format!("Sent to {title}"),
                        3000,
                    );
                }
                Err(error) => actions::toast(
                    app,
                    Variant::Error,
                    Some(&format!("Failed to send to {title}")),
                    error,
                    5000,
                ),
            }
        }
        Outcome::Cd(result) => {
            if let Err(error) = result {
                actions::toast(
                    app,
                    Variant::Error,
                    Some("Failed to change directory"),
                    error,
                    5000,
                );
            }
        }
        Outcome::Moved(result) => {
            if let Err(error) = result {
                actions::toast(app, Variant::Error, None, error, 5000);
            }
        }
        Outcome::Directories(generation, resolved, result) => {
            if generation != app.drafting.generation {
                return;
            }
            let Some(Dialog::Move {
                project,
                directories,
                error,
                loading,
                ..
            }) = app.drafting.dialog.as_mut()
            else {
                return;
            };
            *loading = false;
            if resolved.is_some() {
                *project = resolved;
            }
            match result {
                Ok(list) => {
                    *directories = Some(list);
                    *error = None;
                }
                Err(message) if directories.is_none() => *error = Some(message),
                Err(_) => {}
            }
        }
        Outcome::RemovedCopy(..) => unreachable!("removal responses use guarded settlement"),
        Outcome::Copy(_) => unreachable!("copy responses use guarded settlement"),
        Outcome::TaskCosts(owner, result) => {
            let Some(Dialog::Cost {
                parent,
                child,
                unit,
                loading,
                unavailable,
                ..
            }) = app.drafting.dialog.as_mut()
            else {
                return;
            };
            if *parent != owner {
                return;
            }
            *loading = false;
            match result {
                Ok(tasks) => {
                    *unavailable = false;
                    *unit = tasks
                        .into_iter()
                        .find(|task| field(task, "sessionID") == Some(child.as_str()));
                }
                Err(_) => *unavailable = true,
            }
        }
        Outcome::Killed(owner, id, result) => {
            if let Err(error) = result {
                actions::toast(
                    app,
                    Variant::Error,
                    Some("Failed to kill shell"),
                    error,
                    5000,
                );
            } else {
                app.confirm_shell_stop(&owner, &id);
            }
        }
    }
}

fn goal_text(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed == "/goal" || trimmed.starts_with("/goal ") || trimmed.starts_with("/goal\n") {
        return trimmed.to_owned();
    }
    format!("/goal {trimmed}")
}

struct MoveOwner {
    generation: u64,
    epoch: String,
    session: Option<String>,
    location: Location,
}

fn removable_copy<'a>(
    list: &'a [Value],
    current: &str,
    directory: &str,
) -> Option<Option<&'a str>> {
    let target = std::path::Path::new(directory);
    if !target.is_absolute()
        || !list.iter().any(|item| {
            field(item, "directory") == Some(directory)
                && field(item, "strategy") == Some("git_worktree")
        })
    {
        return None;
    }
    if !std::path::Path::new(current).starts_with(target) {
        return Some(None);
    }
    let fallback = list.iter().rev().find_map(|item| {
        let directory = field(item, "directory")?;
        let path = std::path::Path::new(directory);
        (field(item, "strategy").is_none() && path.is_absolute() && !path.starts_with(target))
            .then_some(directory)
    })?;
    Some(Some(fallback))
}

fn removal_target(
    owner: MoveOwner,
    project: &str,
    list: &[Value],
    directory: &str,
) -> Option<RemoveTarget> {
    let fallback = removable_copy(list, &owner.location.directory, directory)?.map(str::to_owned);
    Some(RemoveTarget {
        generation: owner.generation,
        epoch: owner.epoch,
        session: owner.session,
        location: owner.location,
        project: project.into(),
        directory: directory.into(),
        fallback,
    })
}

fn owns_removal(app: &App, target: &RemoveTarget) -> bool {
    app.drafting.generation == target.generation
        && app.backend_epoch() == target.epoch
        && app.id == target.session
        && app.location == target.location
        && matches!(&app.drafting.dialog,
            Some(Dialog::Move { project: Some(project), directories: Some(list), error: None, .. })
                if target.project == *project
                    && removable_copy(list, &target.location.directory, &target.directory)
                        == Some(target.fallback.as_deref()))
}

fn arm_removal(app: &mut App, target: Option<RemoveTarget>) -> Next {
    let Some(target) = target else {
        app.drafting.removal = None;
        return Next::None;
    };
    if matches!(&app.drafting.removal, Some(Removal::Armed(armed)) if *armed == target) {
        app.drafting.removal = Some(Removal::Sending(target.clone(), false));
        Next::Op(Op::RemoveCopy(Box::new(target), false))
    } else {
        app.drafting.removal = Some(Removal::Armed(target));
        Next::None
    }
}

fn removal_key(app: &mut App, key: &Key, size: (usize, usize)) -> Next {
    let Some(Removal::Review(target, confirm)) = &mut app.drafting.removal else {
        return Next::None;
    };
    let answer = match key {
        Key::Left => confirm.key(&Key::Up),
        Key::Right => confirm.key(&Key::Down),
        key => confirm.key_at(key, size),
    };
    let Some(answer) = answer else {
        return Next::None;
    };
    let target = target.clone();
    app.drafting.removal = None;
    if answer && owns_removal(app, &target) && app.can_write() && !app.has_send_recovery() {
        app.drafting.removal = Some(Removal::Sending(target.clone(), true));
        Next::Op(Op::RemoveCopy(Box::new(target), true))
    } else {
        Next::None
    }
}

pub(crate) fn cancel_removal(app: &mut App) {
    app.drafting.removal = None;
}

pub(crate) fn removal_response(
    app: &mut App,
    target: RemoveTarget,
    force: bool,
    result: Result<(), crate::workspaces::WriteError>,
) -> Removed {
    if !matches!(&app.drafting.removal, Some(Removal::Sending(pending, sent_force))
        if *pending == target && *sent_force == force)
    {
        return Removed::None;
    }
    app.drafting.removal = None;
    if !owns_removal(app, &target) {
        return Removed::None;
    }
    match result {
        Ok(()) => {
            if let Some(fallback) = target.fallback {
                app.drafting.dialog = None;
                return Removed::Home(fallback);
            }
            if let Some(Dialog::Move {
                directories: Some(list),
                loading,
                ..
            }) = &mut app.drafting.dialog
            {
                *loading = true;
                list.retain(|item| field(item, "directory") != Some(&target.directory));
            }
            app.drafting.generation = app.drafting.generation.wrapping_add(1);
            Removed::Reload(Op::Directories {
                project: Some(target.project),
                location: target.location,
                generation: app.drafting.generation,
            })
        }
        Err(crate::workspaces::WriteError::Dirty(files)) if !force => {
            let confirmation =
                crate::workspaces::copy_delete_confirmation(&target.directory, files);
            app.drafting.removal = Some(Removal::Review(target, confirmation));
            Removed::None
        }
        Err(crate::workspaces::WriteError::Failed(error)) => {
            actions::toast(
                app,
                Variant::Error,
                Some("Failed to delete project copy"),
                error,
                5000,
            );
            Removed::None
        }
        Err(crate::workspaces::WriteError::Dirty(_)) => Removed::None,
    }
}

fn copy_key(app: &mut App, key: Key) -> Next {
    let writable = app.can_write() && !app.has_send_recovery();
    let Some(copy) = &mut app.drafting.copy else {
        return Next::None;
    };
    match copy {
        CopyDialog::Notice(_) if key == Key::Escape => app.drafting.copy = None,
        CopyDialog::Name { .. } if key == Key::Escape => app.drafting.copy = None,
        CopyDialog::Busy {
            stage: CopyStage::Preparing,
            ..
        } if key == Key::Escape => {
            app.drafting.copy = None;
        }
        CopyDialog::Name {
            input,
            project,
            leader,
        } => {
            const GENERATE: &str = "dialog.project_copy.generate";
            if app.keymap.uses_leader(GENERATE) && app.keymap.leader(&key) {
                *leader = Some(Instant::now());
                return Next::None;
            }
            let prefixed = leader
                .take()
                .is_some_and(|started| started.elapsed() <= app.settings.leader_timeout());
            if !prefixed && key == Key::Enter && writable {
                let Some(name) = copy_slug(&input.text()) else {
                    return Next::None;
                };
                if app.id.is_none() {
                    app.drafting.home_copy = Some((app.location.clone(), project.clone(), name));
                    app.drafting.copy = None;
                    app.drafting.dialog = None;
                    return Next::None;
                }
                app.drafting.generation = app.drafting.generation.wrapping_add(1);
                let project = project.clone();
                let owner = CopyOwner {
                    serial: app.drafting.generation,
                    epoch: app.backend_epoch().into(),
                    session: app.id.clone(),
                    project,
                    location: app.location.clone(),
                };
                app.drafting.copy = Some(CopyDialog::Busy {
                    owner: owner.clone(),
                    stage: CopyStage::Preparing,
                });
                return Next::Op(Op::Copy(Box::new(CopyRequest::Prepare(owner, name))));
            }
            if app.keymap.commands(prefixed, &key).contains(&GENERATE) {
                if let Some(name) = copy_slug("") {
                    input.clear();
                    input.insert(&name);
                }
            } else if !prefixed
                && !matches!(
                    key,
                    Key::Enter | Key::Newline | Key::Tab | Key::Click { .. } | Key::Wheel { .. }
                )
            {
                input.edit(key);
            }
        }
        _ => {}
    }
    Next::None
}

const COPY_ADJECTIVES: &[&str] = &[
    "brave", "calm", "clever", "cosmic", "crisp", "curious", "eager", "gentle", "glowing", "happy",
    "hidden", "jolly", "kind", "lucky", "mighty", "misty", "neon", "nimble", "playful", "proud",
    "quick", "quiet", "shiny", "silent", "stellar", "sunny", "swift", "tidy", "witty",
];
const COPY_NOUNS: &[&str] = &[
    "cabin", "cactus", "canyon", "circuit", "comet", "eagle", "engine", "falcon", "forest",
    "garden", "harbor", "island", "knight", "lagoon", "meadow", "moon", "mountain", "nebula",
    "orchid", "otter", "panda", "pixel", "planet", "river", "rocket", "sailor", "squid", "star",
    "tiger", "wizard", "wolf",
];

fn copy_slug(input: &str) -> Option<String> {
    let name = input
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase();
    if !name.is_empty() {
        return Some(name);
    }
    let random = crate::launch::random_hex().ok()?;
    let mut chunks = random.as_bytes().as_chunks::<4>().0.iter();
    let mut choose = |words: &[&'static str]| {
        let range = usize::from(u16::MAX) + 1;
        let limit = range - range % words.len();
        chunks.find_map(|chunk| {
            let value = u16::from_str_radix(std::str::from_utf8(chunk).ok()?, 16).ok()?;
            let index = usize::from(value);
            (index < limit).then(|| words[index % words.len()])
        })
    };
    Some(format!(
        "{}-{}",
        choose(COPY_ADJECTIVES)?,
        choose(COPY_NOUNS)?
    ))
}

fn owns_copy(app: &App, owner: &CopyOwner) -> bool {
    app.id == owner.session
        && app.backend_epoch() == owner.epoch
        && app.location == owner.location
        && matches!(&app.drafting.copy, Some(CopyDialog::Busy { owner: expected, .. }) if expected == owner)
}

pub(crate) fn home_copy_name(app: &App) -> Option<&str> {
    app.drafting
        .home_copy
        .as_ref()
        .filter(|(location, _, _)| app.id.is_none() && *location == app.location)
        .map(|(_, _, name)| name.as_str())
}

pub(crate) fn clear_home_copy(app: &mut App) {
    app.drafting.home_copy = None;
    app.drafting.home_copy_ready = None;
}

pub(crate) fn take_home_copy_ready(app: &mut App) -> Option<u64> {
    app.drafting.home_copy_ready.take()
}

pub(crate) fn begin_home_copy(app: &mut App) -> Option<(u64, Option<Op>)> {
    home_copy_name(app)?;
    let (_, project, name) = app.drafting.home_copy.as_ref()?.clone();
    if let Some((_, message)) =
        app.drafting
            .copy_blockers
            .get(&copy_scope(&None, &app.location, &project))
    {
        app.drafting.copy = Some(CopyDialog::Notice(message.clone()));
        return Some((0, None));
    }
    app.drafting.generation = app.drafting.generation.wrapping_add(1);
    let owner = CopyOwner {
        serial: app.drafting.generation,
        epoch: app.backend_epoch().into(),
        session: None,
        project,
        location: app.location.clone(),
    };
    app.drafting.copy = Some(CopyDialog::Busy {
        owner: owner.clone(),
        stage: CopyStage::Preparing,
    });
    Some((
        owner.serial,
        Some(Op::Copy(Box::new(CopyRequest::Prepare(owner, name)))),
    ))
}

pub(crate) fn cancel_copy(app: &mut App) {
    app.drafting.copy = None;
}

pub(crate) fn copy_response(app: &mut App, response: CopyResponse) -> Option<Op> {
    let (owner, result): (_, Result<(), String>) = match response {
        CopyResponse::Prepared(owner, result) => {
            if !owns_copy(app, &owner)
                || !matches!(
                    app.drafting.copy,
                    Some(CopyDialog::Busy {
                        stage: CopyStage::Preparing,
                        ..
                    })
                )
            {
                return None;
            }
            match result {
                Ok((parent, name)) if app.can_write() && !app.has_send_recovery() => {
                    app.drafting.copy_blockers.insert(
                        owner.scope(),
                        (owner.clone(), "Copy creation is unconfirmed. Inspect Workspaces for the result. Creating another copy for this Location is blocked in this client.".into()),
                    );
                    app.drafting.copy = Some(CopyDialog::Busy {
                        owner: owner.clone(),
                        stage: CopyStage::Creating,
                    });
                    return Some(Op::Copy(Box::new(CopyRequest::Create(owner, parent, name))));
                }
                Ok(_) => (
                    owner,
                    Err("Session changed before creation. No copy was requested.".into()),
                ),
                Err(error) => (owner, Err(error)),
            }
        }
        CopyResponse::Created(owner, result) => {
            if !app
                .drafting
                .copy_blockers
                .get(&owner.scope())
                .is_some_and(|(expected, _)| *expected == owner)
            {
                return None;
            }
            let notice = match result {
                Ok(directory) => {
                    let notice = if owner.session.is_none() {
                        format!(
                            "Copy created at {directory}. Open this directory from Workspaces to recover it."
                        )
                    } else {
                        format!(
                            "Copy created at {directory}. Select this directory in Move Session to recover it."
                        )
                    };
                    app.drafting
                        .copy_blockers
                        .insert(owner.scope(), (owner.clone(), notice.clone()));
                    if owns_copy(app, &owner)
                        && matches!(
                            app.drafting.copy,
                            Some(CopyDialog::Busy {
                                stage: CopyStage::Creating,
                                ..
                            })
                        )
                        && app.can_write()
                        && !app.has_send_recovery()
                    {
                        app.drafting.copy = Some(CopyDialog::Busy {
                            owner: owner.clone(),
                            stage: CopyStage::Initializing(directory.clone()),
                        });
                        return Some(Op::Copy(Box::new(CopyRequest::Initialize(
                            owner, directory,
                        ))));
                    }
                    notice
                }
                Err(CopyFailure::Unsent(error)) => {
                    app.drafting.copy_blockers.remove(&owner.scope());
                    error
                }
                Err(CopyFailure::Unconfirmed) => {
                    app.drafting.copy_blockers[&owner.scope()].1.clone()
                }
            };
            (owner, Err(notice))
        }
        CopyResponse::Initialized(owner, directory, result) => {
            if !owns_copy(app, &owner)
                || !matches!(&app.drafting.copy, Some(CopyDialog::Busy { stage: CopyStage::Initializing(expected), .. }) if expected == &directory)
            {
                return None;
            }
            if result.is_ok() && app.can_write() && !app.has_send_recovery() {
                if owner.session.is_none() {
                    app.drafting.copy_blockers.remove(&owner.scope());
                    clear_home_copy(app);
                    app.drafting.home_copy_ready = Some(owner.serial);
                    app.drafting.copy = None;
                    app.location = Location {
                        directory,
                        workspace_id: None,
                    };
                    return None;
                }
                app.drafting.copy = Some(CopyDialog::Busy {
                    owner: owner.clone(),
                    stage: CopyStage::Moving(directory.clone()),
                });
                return Some(Op::Copy(Box::new(CopyRequest::Move(owner, directory))));
            }
            let operation = if owner.session.is_none() {
                "the first Session was not created"
            } else {
                "its Session was not moved"
            };
            (
                owner,
                Err(format!(
                    "Copy created at {directory}, but {operation}. {}",
                    result.err().unwrap_or_default()
                )),
            )
        }
        CopyResponse::Moved(owner, directory, result) => {
            if !owns_copy(app, &owner)
                || !matches!(&app.drafting.copy, Some(CopyDialog::Busy { stage: CopyStage::Moving(expected), .. }) if expected == &directory)
            {
                return None;
            }
            match result {
                Ok(()) => {
                    app.drafting.copy_blockers.remove(&owner.scope());
                    app.drafting.copy = None;
                    app.drafting.dialog = None;
                    app.location = Location {
                        directory: directory.clone(),
                        workspace_id: None,
                    };
                    actions::toast(
                        app,
                        Variant::Success,
                        None,
                        format!("Session moved to {directory}"),
                        5000,
                    );
                    return None;
                }
                Err(error) => {
                    let notice = format!(
                        "Copy created at {directory}. The move was not confirmed. Inspect the Session location before moving it again. {error}"
                    );
                    app.drafting
                        .copy_blockers
                        .insert(owner.scope(), (owner.clone(), notice.clone()));
                    (owner, Err(notice))
                }
            }
        }
    };
    if owns_copy(app, &owner)
        && let Err(message) = result
    {
        app.drafting.copy = Some(CopyDialog::Notice(message));
    }
    None
}

async fn copy_location(client: &Client, location: &Location) -> Result<Value, String> {
    let query = json!({"directory":location.directory,"workspace":location.workspace_id});
    let mut query = query;
    if location.workspace_id.is_none() {
        query
            .as_object_mut()
            .expect("location object")
            .remove("workspace");
    }
    let result = read(
        client,
        "location.get",
        Scope::Location(location.clone()),
        json!({"query":{"location":query}}),
    )
    .await?;
    let data = &result["data"];
    if field(data, "directory") != Some(location.directory.as_str())
        || field(data, "workspaceID") != location.workspace_id.as_deref()
    {
        return Err("The backend returned a different Location.".into());
    }
    Ok(data.clone())
}

async fn perform_copy(client: &Client, request: CopyRequest) -> CopyResponse {
    match request {
        CopyRequest::Prepare(owner, name) => {
            let result = async {
                if let Some(session_id) = &owner.session {
                let response = read(client, "session.get", Scope::Session(session_id.clone()),
                    json!({"params":{"sessionID":session_id}})).await?;
                let session = &response["data"];
                if field(session, "id") != Some(session_id.as_str())
                    || field(session, "scope") != Some("bound")
                    || field(session, "projectID") != Some(owner.project.as_str())
                    || field(&session["location"], "directory") != Some(owner.location.directory.as_str())
                    || field(&session["location"], "workspaceID") != owner.location.workspace_id.as_deref()
                {
                    return Err("Only a bound Session in the selected Project Location can move into a new copy.".into());
                }
                }
                let data = copy_location(client, &owner.location).await?;
                if field(&data["project"], "id") != Some(owner.project.as_str()) {
                    return Err("The Location is no longer in the selected Project.".into());
                }
                let worktree = field(&data["backendPaths"], "worktree")
                    .filter(|path| std::path::Path::new(path).is_absolute())
                    .ok_or_else(|| "Backend working-copy path is unavailable.".to_owned())?;
                let prefix = owner
                    .project
                    .get(..owner.project.len().min(6))
                    .filter(|prefix| {
                        !prefix.is_empty() && prefix
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                    })
                    .ok_or_else(|| "Invalid Project identity.".to_owned())?;
                let parent = std::path::Path::new(worktree)
                    .join(prefix)
                    .to_str()
                    .ok_or_else(|| "Invalid backend working-copy path.".to_owned())?
                    .to_owned();
                Ok((parent, name))
            }
            .await;
            CopyResponse::Prepared(owner, result)
        }
        CopyRequest::Create(owner, parent, name) => {
            let mut query = json!({"directory":owner.location.directory});
            if let Some(workspace) = &owner.location.workspace_id {
                query["workspace"] = json!(workspace);
            }
            let payload = json!({"params":{"projectID":owner.project},"query":{"location":query},
                "payload":{"strategy":"git_worktree","directory":parent,"name":name}});
            let result = timeout(
                Duration::from_secs(60),
                client.call(
                    "projectCopy.create",
                    Scope::Location(owner.location.clone()),
                    wire::encode(payload),
                ),
            )
            .await;
            let result = match result {
                Ok(Ok(value)) => wire::decode(value)
                    .ok()
                    .and_then(|value| field(&value["data"], "directory").map(str::to_owned))
                    .filter(|path| {
                        std::path::Path::new(path).is_absolute()
                            && path != &owner.location.directory
                    })
                    .ok_or(CopyFailure::Unconfirmed),
                Ok(Err(
                    error @ (ycoding_client::Error::Unsent
                    | ycoding_client::Error::RequestRejected(_)
                    | ycoding_client::Error::WrongMethod { .. }
                    | ycoding_client::Error::Domain(_)
                    | ycoding_client::Error::UnknownOperation(_)),
                )) => Err(CopyFailure::Unsent(error.to_string())),
                _ => Err(CopyFailure::Unconfirmed),
            };
            CopyResponse::Created(owner, result)
        }
        CopyRequest::Initialize(owner, directory) => {
            let location = Location {
                directory: directory.clone(),
                workspace_id: None,
            };
            let result = copy_location(client, &location).await.and_then(|data| {
                if field(&data["project"], "id") == Some(owner.project.as_str()) {
                    Ok(())
                } else {
                    Err("The copy returned a different Project.".into())
                }
            });
            CopyResponse::Initialized(owner, directory, result)
        }
        CopyRequest::Move(owner, directory) => {
            let result = match owner.session.as_deref() {
                Some(session) => move_session(client, session, &directory).await,
                None => Err("Home copy cannot move an existing Session.".into()),
            };
            CopyResponse::Moved(owner, directory, result)
        }
    }
}

async fn move_session(client: &Client, session: &str, directory: &str) -> Result<(), String> {
    call(
        client,
        "session.move",
        session,
        json!({"directory":directory}),
        10,
    )
    .await?;
    let _ = call(
        client,
        "session.synthetic",
        session,
        json!({"text":reminder(directory),"resume":false}),
        10,
    )
    .await;
    Ok(())
}

pub(crate) async fn perform(client: &Client, op: Op) -> Outcome {
    match op {
        Op::Skills(location) => Outcome::Skills(
            read(
                client,
                "skill.list",
                Scope::Location(location),
                json!({"query":{}}),
            )
            .await
            .map(|value| items(&value["data"])),
        ),
        Op::Prediction {
            session,
            memory,
            hint,
        } => {
            let mut payload = json!({"memory":memory});
            if let Some(hint) = hint {
                payload["hint"] = json!(hint);
            }
            let result = call(client, "session.prediction", &session, payload, 60)
                .await
                .map(|mut value| value["data"].take());
            Outcome::Prediction(session, result)
        }
        Op::Generate {
            review,
            session,
            location,
            create,
            mode,
            intent,
            memory,
        } => {
            let opened = session.is_none();
            let result = async {
                let id = match session {
                    Some(id) => id,
                    None => created(client, &location, create).await?,
                };
                let value = call(
                    client,
                    "session.promptGenerate",
                    &id,
                    json!({"mode":mode,"intent":intent,"memory":memory}),
                    60,
                )
                .await?;
                Ok((id, value["data"].clone()))
            }
            .await;
            if let Some(serial) = review {
                Outcome::Prepared(serial, result)
            } else {
                Outcome::Generated(opened, mode, result)
            }
        }
        Op::Btw {
            parent,
            location,
            model,
            text,
        } => Outcome::Btw(open_btw(client, &parent, &location, model, text).await),
        Op::Parent {
            parent,
            source,
            value,
        } => {
            let result = read(
                client,
                "session.get",
                Scope::Session(parent.clone()),
                json!({"params":{"sessionID":parent}}),
            )
            .await
            .map(|mut value| value["data"].take());
            Outcome::Parent(source, value, result)
        }
        Op::Export {
            parent,
            title,
            id,
            text,
        } => {
            let result = call(
                client,
                "session.prompt",
                &parent,
                json!({"id":id,"text":text,"delivery":"steer"}),
                10,
            )
            .await
            .map(drop);
            Outcome::Exported(title, result)
        }
        Op::Cd { session, directory } => Outcome::Cd(
            call(
                client,
                "session.move",
                &session,
                json!({"directory":directory}),
                10,
            )
            .await
            .map(drop),
        ),
        Op::Move { session, directory } => {
            Outcome::Moved(move_session(client, &session, &directory).await)
        }
        Op::RemoveCopy(target, force) => {
            let write = if force {
                crate::workspaces::Write::ForceDeleteCopy
            } else {
                crate::workspaces::Write::DeleteCopy
            };
            let result = crate::workspaces::write(
                client,
                write,
                &target.project,
                &target.directory,
                &target.location,
            )
            .await;
            Outcome::RemovedCopy(target, force, result)
        }
        Op::Copy(request) => Outcome::Copy(Box::new(perform_copy(client, *request).await)),
        Op::Directories {
            project,
            location,
            generation,
        } => {
            let result = async {
                let mut query = json!({"directory":location.directory});
                if let Some(workspace) = &location.workspace_id {
                    query["workspace"] = json!(workspace);
                }
                let project = match project {
                    Some(project) => project,
                    None => read(
                        client,
                        "project.current",
                        Scope::Location(location.clone()),
                        json!({"query":{"location":query}}),
                    )
                    .await
                    .ok()
                    .and_then(|value| {
                        field(&value["data"], "id")
                            .or_else(|| field(&value, "id"))
                            .map(str::to_owned)
                    })
                    .ok_or_else(|| "Unable to determine current project".to_owned())?,
                };
                read(
                    client,
                    "projectCopy.refresh",
                    Scope::Location(location.clone()),
                    json!({"params":{"projectID":project},"query":{"location":query}}),
                )
                .await?;
                let list = read(
                    client,
                    "project.directories",
                    Scope::Location(location.clone()),
                    json!({"params":{"projectID":project},"query":{"location":query}}),
                )
                .await?;
                Ok((project, items(&list["data"])))
            }
            .await;
            match result {
                Ok((project, list)) => Outcome::Directories(generation, Some(project), Ok(list)),
                Err(error) => Outcome::Directories(generation, None, Err(error)),
            }
        }
        Op::TaskCosts { parent, ids } => {
            let result = read(
                client,
                "session.taskCosts",
                Scope::Session(parent.clone()),
                json!({"params":{"sessionID":parent},"query":{"sessionIDs":ids}}),
            )
            .await
            .map(|value| items(&value["data"]["tasks"]));
            Outcome::TaskCosts(parent, result)
        }
        Op::KillShell {
            view,
            id,
            owner,
            location,
        } => {
            let shell = Shell {
                id,
                owner,
                session: "Release plan".into(),
                label: String::new(),
                location,
                info: Value::Null,
            };
            let result = async {
                let (_, location) = crate::shell::verify(client, &view, &shell)
                    .await
                    .map_err(|error| error.to_string())?;
                let owner = read(
                    client,
                    "session.get",
                    Scope::Session(shell.owner.clone()),
                    json!({"params":{"sessionID":shell.owner}}),
                )
                .await?;
                let (operation, scope, request) = if owner["data"]["scope"] == "standalone" {
                    (
                        "shell.remove",
                        Scope::Location(location),
                        json!({"query":{},"params":{"id":shell.id}}),
                    )
                } else {
                    (
                        "session.team.shell.control",
                        Scope::Session(shell.owner.clone()),
                        json!({"payload":{"shellID":shell.id,"action":"stop"}}),
                    )
                };
                read(client, operation, scope, request).await.map(drop)
            }
            .await;
            Outcome::Killed(shell.owner, shell.id, result)
        }
    }
}

fn reminder(directory: &str) -> String {
    format!(
        "<system-reminder>The user has changed the current working directory to \"{directory}\". This is still the same project but at a possibly new location; take this into account when working with any files from now on.</system-reminder>"
    )
}

fn items(value: &Value) -> Vec<Value> {
    value
        .as_array()
        .or_else(|| value["items"].as_array())
        .or_else(|| value["data"].as_array())
        .cloned()
        .unwrap_or_default()
}

async fn read(
    client: &Client,
    operation: &'static str,
    scope: Scope,
    request: Value,
) -> Result<Value, String> {
    let result = timeout(
        Duration::from_secs(10),
        client.call(operation, scope, wire::encode(request)),
    )
    .await
    .map_err(|_| format!("Request {operation} may not have completed"))?
    .map_err(actions::failure)?;
    wire::decode(result).map_err(|error| error.to_string())
}

async fn call(
    client: &Client,
    operation: &'static str,
    session: &str,
    payload: Value,
    seconds: u64,
) -> Result<Value, String> {
    let result = timeout(
        Duration::from_secs(seconds),
        client.call(
            operation,
            Scope::Session(session.into()),
            wire::encode(json!({"params":{"sessionID":session},"payload":payload})),
        ),
    )
    .await
    .map_err(|_| format!("Request {operation} may not have completed"))?
    .map_err(actions::failure)?;
    wire::decode(result).map_err(|error| error.to_string())
}

async fn created(
    client: &Client,
    location: &Location,
    mut payload: Value,
) -> Result<String, String> {
    let id = crate::session::new_id("ses").map_err(|error| error.to_string())?;
    payload["id"] = json!(id);
    let result = read(
        client,
        "session.create",
        Scope::Location(location.clone()),
        json!({"payload":payload}),
    )
    .await?;
    field(&result["data"], "id")
        .map(str::to_owned)
        .ok_or_else(|| "Could not open the new Session".to_owned())
}

fn btw_create_request(
    parent: &str,
    location: &Location,
    model: Option<Value>,
) -> (Location, Value) {
    let mut payload = json!({"parentID": parent, "agent": "btw"});
    if let Some(model) = model {
        payload["model"] = model;
    }
    let scope = Location {
        directory: location.directory.clone(),
        workspace_id: None,
    };
    (scope, payload)
}

async fn open_btw(
    client: &Client,
    parent: &str,
    location: &Location,
    model: Option<Value>,
    text: Option<String>,
) -> Result<String, String> {
    let snapshot = read(
        client,
        "session.snapshot",
        Scope::Session(parent.into()),
        json!({"params":{"sessionID":parent},"query":{"limit":100}}),
    )
    .await?;
    let (scope, payload) = btw_create_request(parent, location, model);
    let id = created(client, &scope, payload).await?;
    call(
        client,
        "session.synthetic",
        &id,
        json!({
            "text": parent_slice(&items(&snapshot["data"]["messages"])),
            "description": "Parent session history snapshot",
            "delivery": "steer",
            "resume": false,
        }),
        10,
    )
    .await?;
    if let Some(text) = text.filter(|text| !text.trim().is_empty()) {
        call(client, "session.prompt", &id, json!({"text":text}), 10).await?;
    }
    Ok(id)
}

fn parent_slice(messages: &[Value]) -> String {
    let recent = messages
        .iter()
        .flat_map(|message| match message["type"].as_str() {
            Some("user") => vec![("User", message["text"].as_str().unwrap_or_default())],
            Some("synthetic") => vec![("Context", message["text"].as_str().unwrap_or_default())],
            Some("assistant") => message["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|part| part["type"] == "text")
                .map(|part| ("Assistant", part["text"].as_str().unwrap_or_default()))
                .collect(),
            _ => Vec::new(),
        })
        .collect::<Vec<_>>();
    let recent = &recent[recent.len().saturating_sub(12)..];
    std::iter::once("Recent parent session history (latest projected window):".to_owned())
        .chain(recent.iter().map(|(role, text)| format!("{role}:\n{text}")))
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub(crate) fn edit_draft(app: &mut App, terminal: &mut crate::ui::Terminal) {
    let directory = std::path::Path::new(&app.location.directory);
    let result = ycoding_client::draft_editor::Draft::from_env(&app.draft.text(), directory)
        .and_then(|draft| {
            draft
                .map(|draft| {
                    app.landscape.pause(app);
                    let status = terminal.suspend(|| draft.command().status())??;
                    draft.finish(status)
                })
                .transpose()
        });
    let content = match result {
        Ok(Some(text)) => text,
        Ok(None) => return,
        Err(error) => {
            actions::toast(app, Variant::Error, None, error.to_string(), 5000);
            return;
        }
    };
    if content.is_empty() {
        return;
    }
    app.draft.clear();
    app.draft.insert(&normalize(&content));
}

fn normalize(content: &str) -> String {
    let single = |body: &str| !body.contains('\n') && !body.contains('\r');
    if let Some(body) = content.strip_suffix("\r\n") {
        return if single(body) { body } else { content }.to_owned();
    }
    if let Some(body) = content.strip_suffix('\n') {
        return if single(body) { body } else { content }.to_owned();
    }
    content.to_owned()
}

#[derive(Clone, Copy)]
enum Row {
    Mode(&'static str, &'static str),
    Memory(usize, &'static str),
}

fn memory_rows(purpose: &Purpose) -> Vec<Row> {
    let modes = match purpose {
        Purpose::Suggest(..) => Vec::new(),
        Purpose::Generate(session, _) => MODES
            .iter()
            .filter(|(_, _, scoped)| session.is_some() || !scoped)
            .map(|(value, title, _)| Row::Mode(value, title))
            .collect(),
    };
    modes
        .into_iter()
        .chain(
            MEMORY
                .iter()
                .enumerate()
                .map(|(at, (_, title))| Row::Memory(at, title)),
        )
        .collect()
}

fn skill_options(skills: &[Value]) -> Vec<dialog::SelectOption> {
    let width = skills
        .iter()
        .map(|skill| field(skill, "name").unwrap_or_default().chars().count())
        .max()
        .unwrap_or(0);
    skills
        .iter()
        .map(|skill| {
            let name = field(skill, "name").unwrap_or_default();
            dialog::SelectOption {
                title: format!("{name:width$}"),
                description: field(skill, "description")
                    .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
                    .filter(|text| !text.is_empty()),
                category: if skill["scope"] == "project" {
                    "Project".into()
                } else {
                    "Global".into()
                },
                keywords: String::new(),
                footer: String::new(),
                current: false,
            }
        })
        .collect()
}

fn move_roots(list: &[Value], current: &str) -> Vec<(String, bool)> {
    let mut roots = list
        .iter()
        .filter_map(|item| {
            Some((
                field(item, "directory")?.to_owned(),
                field(item, "strategy").is_some(),
            ))
        })
        .collect::<Vec<_>>();
    let root = roots
        .iter()
        .filter(|(directory, _)| {
            current == directory || current.starts_with(&format!("{directory}/"))
        })
        .max_by_key(|(directory, _)| directory.len())
        .map(|(directory, _)| directory.clone())
        .unwrap_or_else(|| current.to_owned());
    if !roots.iter().any(|(directory, _)| *directory == root) {
        roots.insert(0, (root.clone(), false));
    }
    roots.sort_by(|a, b| {
        (b.0 == root)
            .cmp(&(a.0 == root))
            .then(a.1.cmp(&b.1))
            .then(if !a.1 && !b.1 {
                a.0.len().cmp(&b.0.len())
            } else {
                std::cmp::Ordering::Equal
            })
    });
    roots
}

fn move_options(roots: &[(String, bool)], current: &str) -> Vec<dialog::SelectOption> {
    let home = std::env::var("HOME").ok().filter(|home| !home.is_empty());
    roots
        .iter()
        .enumerate()
        .map(|(at, (directory, _))| {
            let title = match &home {
                Some(home) if directory == home => "~".to_owned(),
                Some(home) => directory
                    .strip_prefix(&format!("{home}/"))
                    .map_or_else(|| directory.clone(), |rest| format!("~/{rest}")),
                None => directory.clone(),
            };
            dialog::SelectOption {
                title,
                description: (at == 0).then(|| "current".to_owned()),
                category: "Recent workspaces".into(),
                keywords: String::new(),
                footer: String::new(),
                current: directory == current,
            }
        })
        .collect()
}

fn cost_rows(height: usize) -> usize {
    3.max(height.saturating_sub(height / 4).saturating_sub(6))
        .min(height.saturating_sub(4))
}

pub(crate) fn overlay(app: &App, frame: &mut Frame, size: (usize, usize)) {
    if let Some(copy) = &app.drafting.copy {
        dialog::overlay(frame, copy_panel(copy, &app.keymap, app.id.is_none(), size));
        return;
    }
    match &app.drafting.removal {
        Some(Removal::Review(_, confirm)) => {
            confirm.overlay(frame, size);
            return;
        }
        Some(Removal::Sending(target, _)) => {
            let label = format!("Deleting {}", terminal::safe(&target.directory));
            dialog::overlay(
                frame,
                message_panel(
                    "Move session",
                    vec![(label, style(ERROR, PANEL, false))],
                    size,
                ),
            );
            return;
        }
        _ => {}
    }
    let Some(dialog) = &app.drafting.dialog else {
        return;
    };
    let panel = match dialog {
        Dialog::Skills {
            select,
            skills,
            error,
        } => match (skills, error) {
            (_, Some(error)) => message_panel(
                "Run skill",
                vec![
                    (
                        "Could not load skills".to_owned(),
                        style(ERROR, PANEL, true),
                    ),
                    (error.clone(), style(SUBDUED, PANEL, false)),
                    (
                        "Close and reopen Skills to try again.".to_owned(),
                        style(SUBDUED, PANEL, false),
                    ),
                ],
                size,
            ),
            (None, None) => message_panel(
                "Run skill",
                vec![("Loading skills…".to_owned(), style(SUBDUED, PANEL, false))],
                size,
            ),
            (Some(list), None) if list.is_empty() => message_panel(
                "Run skill",
                vec![(
                    "No skills available".to_owned(),
                    style(SUBDUED, PANEL, false),
                )],
                size,
            ),
            (Some(list), None) => {
                let options = skill_options(list);
                let view = dialog::View::new(&options, &select.filter.text());
                dialog::select_panel(
                    "Run skill",
                    select,
                    &options,
                    &view,
                    size,
                    dialog::Layout::Dialog,
                )
            }
        },
        Dialog::Memory {
            purpose,
            active,
            mode,
            chosen,
        } => {
            let rows = memory_rows(purpose)
                .into_iter()
                .map(|row| match row {
                    Row::Mode(value, title) => {
                        format!("{} {title}", if *mode == value { "●" } else { "○" })
                    }
                    Row::Memory(at, title) => {
                        format!("{} {title}", if chosen[at] { "[x]" } else { "[ ]" })
                    }
                })
                .collect::<Vec<_>>();
            let (title, primary, cancel) = match purpose {
                Purpose::Suggest(..) => ("Suggest next message", "Suggest", false),
                Purpose::Generate(..) => ("Generate prompt", "Generate", true),
            };
            choice_panel(title, &rows, *active, primary, cancel, size)
        }
        Dialog::Export {
            parent_title,
            source_title,
            input,
            busy,
            ..
        } => export_panel(
            parent_title,
            source_title,
            input,
            *busy,
            app.keymap
                .display(DIALOG_PROMPT_SUBMIT)
                .replace("enter", "Enter"),
            size,
        ),
        Dialog::Move {
            select,
            project,
            current,
            directories,
            error,
            loading,
            ..
        } => match (directories, error) {
            (_, Some(error)) => message_panel(
                "Move session",
                vec![
                    (
                        "Could not load project directories".to_owned(),
                        style(ERROR, PANEL, true),
                    ),
                    (error.clone(), style(SUBDUED, PANEL, false)),
                    (
                        "Close and reopen Move session to try again.".to_owned(),
                        style(SUBDUED, PANEL, false),
                    ),
                ],
                size,
            ),
            (None, None) => message_panel(
                "Move session",
                vec![(
                    "Loading directories…".to_owned(),
                    style(SUBDUED, PANEL, false),
                )],
                size,
            ),
            (Some(list), None) => {
                let roots = move_roots(list, current);
                let mut options = move_options(&roots, current);
                let view = dialog::View::new(&options, &select.filter.text());
                let delete = app
                    .keymap
                    .display("dialog.move_session.delete")
                    .replace('⌃', "ctrl+");
                if let Some(Removal::Armed(target)) = &app.drafting.removal
                    && let Some(index) = roots
                        .iter()
                        .position(|(directory, _)| directory == &target.directory)
                {
                    options[index].title = format!("Press {delete} again to confirm");
                }
                let mut panel = dialog::select_panel(
                    "Move session",
                    select,
                    &options,
                    &view,
                    size,
                    dialog::Layout::Dialog,
                );
                if *loading {
                    panel.cursor = None;
                    panel.lines.push(dialog::row(
                        panel.width,
                        vec![(
                            6,
                            "Refreshing directories…".into(),
                            style(SUBDUED, PANEL, false),
                        )],
                    ));
                    dialog::overlay(frame, panel.centered(size));
                    return;
                }
                let deletable = project.is_some()
                    && app.can_write()
                    && !app.has_send_recovery()
                    && view.order.get(select.selected).is_some_and(|&index| {
                        removable_copy(list, &app.location.directory, &roots[index].0).is_some()
                    });
                let key = |enabled: bool| if enabled { TEXT } else { SUBDUED };
                let blank = dialog::row(panel.width, Vec::new());
                panel.lines.push(blank.clone());
                let new = app
                    .keymap
                    .display("dialog.move_session.new")
                    .replace('⌃', "ctrl+");
                let mut hints = Vec::new();
                let mut column = 6;
                if !new.is_empty() {
                    let label = column + terminal::cell_width(&new) + 1;
                    hints.push((column, new, style(TEXT, PANEL, false)));
                    hints.push((label, "new".into(), style(SUBDUED, PANEL, false)));
                    column = label + 5;
                }
                if !delete.is_empty() {
                    let label = column + terminal::cell_width(&delete) + 1;
                    hints.push((column, delete, style(key(deletable), PANEL, false)));
                    hints.push((label, "delete".into(), style(SUBDUED, PANEL, false)));
                    column = label + 8;
                }
                let refresh = app
                    .keymap
                    .display("dialog.move_session.refresh")
                    .replace('⌃', "ctrl+");
                if !refresh.is_empty() {
                    let label = column + 1 + terminal::cell_width(&refresh);
                    hints.push((column, refresh, style(TEXT, PANEL, false)));
                    hints.push((label, "refresh".into(), style(SUBDUED, PANEL, false)));
                }
                panel.lines.push(dialog::row(panel.width, hints));
                panel.lines.push(blank.clone());
                panel.lines.push(blank);
                panel.centered(size)
            }
        },
        Dialog::Cost {
            unit,
            loading,
            unavailable,
            scroll,
            ..
        } => cost_panel(unit.as_ref(), *loading, *unavailable, *scroll, size),
    };
    dialog::overlay(frame, panel);
}

fn heading(width: usize, title: &str) -> terminal::Line {
    dialog::row(
        width,
        vec![
            (3, title.to_owned(), style(TEXT, PANEL, true)),
            (
                width.saturating_sub(7),
                "esc".into(),
                style(SUBDUED, PANEL, false),
            ),
        ],
    )
}

fn copy_panel(
    copy: &CopyDialog,
    keys: &crate::keymap::Keymap,
    home: bool,
    size: (usize, usize),
) -> Panel {
    match copy {
        CopyDialog::Name { input, .. } => {
            let width = dialog::bounded_width(size.0, dialog::PANEL_WIDTH);
            let blank = || dialog::row(width, Vec::new());
            let room = width.saturating_sub(9);
            let value = input.text();
            let (text, ink) = if value.is_empty() {
                ("Project copy name".into(), SUBDUED)
            } else {
                (
                    terminal::trim_cells(&terminal::safe(&value), room),
                    FORMFIELD,
                )
            };
            let shortcut = keys.display("dialog.project_copy.generate");
            let action = if home { "stage" } else { "create" };
            let footer = if shortcut.is_empty() {
                format!("Enter {action} · Esc cancel")
            } else {
                format!("Enter {action} · {shortcut} generate · Esc cancel")
            };
            let lines = vec![
                blank(),
                blank(),
                heading(width, "Name the copy"),
                blank(),
                dialog::row(
                    width,
                    vec![(
                        6,
                        if home {
                            "Use this copy for the first prompt".into()
                        } else {
                            "Create a copy and move this Session into it".into()
                        },
                        style(SUBDUED, PANEL, false),
                    )],
                ),
                dialog::row(width, vec![(6, text, style(ink, PANEL, false))]),
                blank(),
                dialog::row(width, vec![(6, footer, style(TEXT, PANEL, false))]),
                blank(),
            ];
            let (x, y) = dialog::centered_origin(size, width, lines.len());
            Panel {
                x,
                y,
                width,
                lines,
                cursor: (width > 6 && y + 5 < size.1)
                    .then(|| (x + 6 + input.cursor_cells().min(room), y + 5)),
            }
        }
        CopyDialog::Busy { stage, .. } => {
            let label = match stage {
                CopyStage::Preparing => "Checking the Project location…".into(),
                CopyStage::Creating => "Creating copy…".into(),
                CopyStage::Initializing(path) => format!("Opening copy at {path}…"),
                CopyStage::Moving(path) => format!("Moving Session to {path}…"),
            };
            message_panel(
                "Move session",
                vec![(terminal::safe(&label), style(TEXT, PANEL, false))],
                size,
            )
        }
        CopyDialog::Notice(message) => message_panel(
            "Move session",
            vec![(terminal::safe(message), style(ERROR, PANEL, false))],
            size,
        ),
    }
}

fn message_panel(title: &str, lines: Vec<(String, ContentStyle)>, size: (usize, usize)) -> Panel {
    let width = dialog::bounded_width(size.0, dialog::PANEL_WIDTH);
    let blank = || dialog::row(width, Vec::new());
    let mut rows = vec![blank(), blank(), heading(width, title), blank()];
    for (text, style) in lines {
        for line in crate::projects::wrap(&text, width.saturating_sub(8)) {
            rows.push(dialog::row(width, vec![(4, line, style)]));
        }
    }
    rows.push(blank());
    let (x, y) = dialog::centered_origin(size, width, rows.len());
    Panel {
        x,
        y,
        width,
        lines: rows,
        cursor: None,
    }
}

fn choice_panel(
    title: &str,
    rows: &[String],
    active: usize,
    primary: &str,
    cancel: bool,
    size: (usize, usize),
) -> Panel {
    let width = dialog::bounded_width(size.0, dialog::PANEL_WIDTH);
    let blank = || dialog::row(width, Vec::new());
    let mut lines = vec![blank(), blank(), heading(width, title), blank()];
    for (at, text) in rows.iter().enumerate() {
        let (fg, bg) = if at == active {
            (dialog::INFO, SELECTED)
        } else {
            (TEXT, PANEL)
        };
        let mut line = dialog::row(width, vec![(3, text.clone(), style(fg, bg, false))]);
        for (span, _) in &mut line.spans {
            span.background_color = Some(bg);
        }
        lines.push(line);
    }
    lines.push(blank());
    let button = terminal::cell_width(primary) + 2;
    let start = width.saturating_sub(3 + button + 1 + 5);
    let mut cells = vec![
        (start, "enter".to_owned(), style(SUBDUED, PANEL, false)),
        (start + 7, primary.to_owned(), style(TEXT, PANEL, false)),
    ];
    if cancel {
        cells.insert(
            0,
            (
                start.saturating_sub(8),
                "Cancel".to_owned(),
                style(SUBDUED, PANEL, false),
            ),
        );
    }
    lines.push(dialog::row(width, cells));
    lines.push(blank());
    let (x, y) = dialog::centered_origin(size, width, lines.len());
    Panel {
        x,
        y,
        width,
        lines,
        cursor: None,
    }
}

fn export_panel(
    parent: &str,
    source: &str,
    input: &Editor,
    busy: bool,
    submit: String,
    size: (usize, usize),
) -> Panel {
    let width = dialog::bounded_width(size.0, dialog::PANEL_WIDTH);
    let blank = || dialog::row(width, Vec::new());
    let room = width.saturating_sub(10);
    let mut lines = vec![
        blank(),
        blank(),
        heading(width, &format!("Send to {parent}")),
        blank(),
        blank(),
        blank(),
        blank(),
    ];
    for text in [
        format!("Destination: {parent}"),
        format!("Source: {source}"),
        "Only the reviewed text below is sent as a steer. The parent is not interrupted.".into(),
    ] {
        for line in crate::projects::wrap(&terminal::safe(&text), width.saturating_sub(12)) {
            lines.push(dialog::row(
                width,
                vec![(6, line, style(DESCRIPTION, PANEL, false))],
            ));
        }
    }
    let field_row = lines.len();
    let value = if input.text().is_empty() {
        (
            6,
            "Context to send to the parent".to_owned(),
            style(SUBDUED, PANEL, false),
        )
    } else {
        (
            6,
            terminal::trim_cells(&terminal::safe(&input.text()), room),
            style(FORMFIELD, PANEL, false),
        )
    };
    lines.push(dialog::row(
        width,
        vec![(3, "▌".into(), style(dialog::INFO, PANEL, false)), value],
    ));
    lines.push(blank());
    lines.push(if busy {
        dialog::row(
            width,
            vec![(
                6,
                format!("Sending to {parent}..."),
                style(SUBDUED, PANEL, false),
            )],
        )
    } else if submit.is_empty() {
        blank()
    } else {
        let hint_at = 6 + terminal::cell_width(&submit);
        dialog::row(
            width,
            vec![
                (6, submit, style(TEXT, PANEL, false)),
                (hint_at, " confirm".into(), style(SUBDUED, PANEL, false)),
            ],
        )
    });
    lines.push(blank());
    let (x, y) = dialog::centered_origin(size, width, lines.len());
    Panel {
        x,
        y,
        width,
        lines,
        cursor: (width > 6 && y + field_row < size.1)
            .then(|| (x + 6 + input.cursor_cells().min(room), y + field_row)),
    }
}

fn cost_panel(
    unit: Option<&Value>,
    loading: bool,
    unavailable: bool,
    scroll: usize,
    size: (usize, usize),
) -> Panel {
    let width = dialog::bounded_width(size.0, dialog::PANEL_WIDTH);
    let blank = || dialog::row(width, Vec::new());
    let body = cost_rows(size.1);
    let text = match unit {
        Some(unit) => {
            let mut lines = unit_lines(unit, unavailable);
            lines.push(COST_NOTE.to_owned());
            lines
        }
        None if loading => vec!["Task cost (inclusive) loading".to_owned()],
        None => Vec::new(),
    };
    let wrapped = text
        .iter()
        .flat_map(|line| crate::projects::wrap(line, width.saturating_sub(6)))
        .collect::<Vec<_>>();
    let offset = scroll.min(wrapped.len().saturating_sub(body));
    let mut lines = vec![blank(), heading(width, "Recursive task cost (inclusive)")];
    for at in offset..offset + body {
        lines.push(match wrapped.get(at) {
            Some(line) => dialog::row(width, vec![(3, line.clone(), style(SUBDUED, PANEL, false))]),
            None => blank(),
        });
    }
    lines.push(dialog::row(
        width,
        vec![(0, COST_FOOTER.into(), style(SUBDUED, PANEL, false))],
    ));
    lines.push(blank());
    let (x, y) = dialog::centered_origin(size, width, lines.len());
    Panel {
        x,
        y,
        width,
        lines,
        cursor: None,
    }
}

fn unit_lines(unit: &Value, unavailable: bool) -> Vec<String> {
    let cost = &unit["total"]["cost"];
    let settled = unit["status"] == "settled";
    let complete = !unavailable
        && unit["attribution"] == "complete"
        && unit["history"] == "retained"
        && cost["total"].is_number()
        && cost["unpricedRequests"].as_u64() == Some(0);
    let label = "Task cost (inclusive)";
    let labelled = |name: &str, cost: &Value| {
        let text = cost_text(cost);
        (!text.is_empty()).then(|| format!("{name} {text}"))
    };
    let headline = format!(
        "{}{}{}",
        labelled(label, cost).unwrap_or_else(|| label.to_owned()),
        if settled { "" } else { " · so far" },
        if complete {
            ""
        } else {
            " · not every request priced"
        }
    );
    let split = [
        labelled("Main", &unit["main"]["cost"]),
        labelled("Children", &unit["children"]["cost"]),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let mut lines = Vec::new();
    if headline != label {
        lines.push(headline);
    }
    if !split.is_empty() {
        lines.push(split);
    }
    for helper in unit["helpers"].as_array().into_iter().flatten() {
        let source = field(helper, "source").unwrap_or_default();
        let name = if source == "prompt" {
            "Prompt generator".to_owned()
        } else {
            let mut chars = source.chars();
            chars
                .next()
                .map(|first| first.to_uppercase().chain(chars).collect())
                .unwrap_or_default()
        };
        lines.extend(labelled(&name, &helper["cost"]));
    }
    lines.extend(
        ycoding_client::wording::PriceCoverage::read(&serde_json::json!({"costCoverage": cost}))
            .map(ycoding_client::wording::PriceCoverage::label),
    );
    if cost["provenance"] == "current_catalog" {
        lines.push("Estimated cost from the current price catalog".into());
    }
    let reason = [
        (unit["attribution"] != "complete").then(|| {
            format!(
                "{} attribution",
                unit["attribution"].as_str().unwrap_or_default()
            )
        }),
        (unit["history"] == "partial").then(|| "Totals cover retained history only".to_owned()),
        unavailable.then(|| "Latest lookup unavailable; showing previous result".to_owned()),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    if !reason.is_empty() {
        lines.push(reason);
    }
    lines
}

fn cost_text(cost: &Value) -> String {
    let unpriced = cost["unpricedRequests"].as_u64().unwrap_or(0);
    match (cost["total"].as_f64(), cost["known"].as_f64()) {
        (Some(total), _) if unpriced == 0 => money(total),
        (_, Some(known)) => money(known),
        _ => String::new(),
    }
}

pub(crate) fn money(value: f64) -> String {
    let digits = if value > 0.0 && value < 0.01 { 4 } else { 2 };
    let text = format!("{:.*}", digits, value.abs());
    let text = if digits == 4 {
        let trimmed = text.trim_end_matches('0');
        let decimals = trimmed.split('.').nth(1).map_or(0, str::len);
        if decimals < 2 {
            format!("{:.2}", value.abs())
        } else {
            trimmed.to_owned()
        }
    } else {
        text
    };
    let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
    let grouped = whole
        .as_bytes()
        .rchunks(3)
        .rev()
        .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
        .collect::<Vec<_>>()
        .join(",");
    let sign = if value < 0.0 { "-" } else { "" };
    format!("{sign}${grouped}.{fraction}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        launch::Selection,
        testing::{compare, encode, fixture},
        view,
    };

    const SIZE: (usize, usize) = (110, 50);

    fn app() -> App {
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
            "projectID": "proj_palette_keyboard",
            "location": {"directory": "/tmp/ycoding/palette-keyboard"},
            "agent": "build",
            "model": {"providerID": "test", "id": "test-model"},
            "cost": 0,
        });
        app.models = vec![json!({"providerID": "test", "id": "test-model", "name": "Test Model"})];
        app.agents =
            vec![json!({"id": "build", "name": "Build", "mode": "primary", "hidden": false})];
        app.branch = Some("main".into());
        app.autonomy = json!({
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
                "guardrailsEnabled": true,
            },
        });
        app
    }

    fn render(
        app: &App,
        size: (usize, usize),
        area: Option<(usize, usize, usize, usize)>,
    ) -> String {
        let mut frame = view::session_frame(app, size, "local", None, 0);
        actions::overlay(app, &mut frame, size);
        overlay(app, &mut frame, size);
        crate::actions::present_toast(app.actions.toast.as_ref(), &mut frame, size);
        encode(&frame, area.unwrap_or((0, 0, size.0, size.1)))
    }

    fn check(name: &str, app: &App, size: (usize, usize)) -> Option<String> {
        check_area(name, app, size, None)
    }

    fn check_area(
        name: &str,
        app: &App,
        size: (usize, usize),
        area: Option<(usize, usize, usize, usize)>,
    ) -> Option<String> {
        let name = format!("compose-{name}-{}x{}", size.0, size.1);
        compare(
            &name,
            &fixture(&format!("{name}.panel")),
            &render(app, size, area),
        )
    }

    fn typed(app: &mut App, text: &str, size: (usize, usize)) -> Option<Op> {
        if text.starts_with('/') && !app.sheets.composing {
            assert_eq!(app.drafting_key(Key::Char('i'), size), None);
        }
        text.chars()
            .find_map(|ch| app.drafting_key(Key::Char(ch), size))
    }

    fn enter(app: &mut App, size: (usize, usize)) -> Option<Op> {
        app.drafting_key(Key::Enter, size)
    }

    #[test]
    fn suggest_dialog_retains_its_behavior_when_centered() {
        for size in [SIZE, (80, 24)] {
            let mut app = app();
            typed(&mut app, "/suggest", size);
            assert_eq!(enter(&mut app, size), None);
            assert_eq!(app.draft.text(), "/suggest ");
            assert_eq!(enter(&mut app, size), None);
            assert!(render(&app, size, None).contains("Suggest next message"));
        }
        let mut app = app();
        typed(&mut app, "/suggest", SIZE);
        enter(&mut app, SIZE);
        enter(&mut app, SIZE);
        app.drafting_key(Key::Char(' '), SIZE);
        app.drafting_key(Key::Down, SIZE);
        assert!(render(&app, SIZE, None).contains("[x] Project memory"));
        assert_eq!(
            enter(&mut app, SIZE),
            Some(Op::Prediction {
                session: "ses_palette_keyboard".into(),
                memory: vec!["repository"],
                hint: None,
            })
        );
        assert_eq!(
            app.actions.toast.as_ref().unwrap().message,
            "Generating suggestion…"
        );
        apply(
            &mut app,
            Outcome::Prediction(
                "ses_palette_keyboard".into(),
                Ok(json!({"status": "unavailable"})),
            ),
        );
        assert_eq!(
            app.actions.toast.as_ref().unwrap().message,
            "No suggestion available for the latest reply"
        );
    }

    #[test]
    fn suggest_hint_is_sent_with_the_request() {
        let mut app = app();
        typed(&mut app, "/suggest keep it short", SIZE);
        enter(&mut app, SIZE);
        assert!(app.draft.text().is_empty());
        assert_eq!(
            enter(&mut app, SIZE),
            Some(Op::Prediction {
                session: "ses_palette_keyboard".into(),
                memory: Vec::new(),
                hint: Some("keep it short".into()),
            })
        );
    }

    #[test]
    fn prompt_dialog_retains_its_behavior_when_centered() {
        for size in [SIZE, (80, 24)] {
            let mut app = app();
            typed(&mut app, "/prompt tidy the rail", size);
            assert_eq!(enter(&mut app, size), None);
            assert!(render(&app, size, None).contains("Generate prompt"));
        }
        let mut app = app();
        typed(&mut app, "/prompt tidy the rail", SIZE);
        enter(&mut app, SIZE);
        for _ in 0..4 {
            app.drafting_key(Key::Down, SIZE);
        }
        app.drafting_key(Key::Char(' '), SIZE);
        assert!(render(&app, SIZE, None).contains("● Goal objective"));
        let Some(Op::Generate {
            session,
            mode,
            intent,
            memory,
            ..
        }) = enter(&mut app, SIZE)
        else {
            panic!("expected a prompt generation request");
        };
        assert_eq!(session.as_deref(), Some("ses_palette_keyboard"));
        assert_eq!((mode, intent.as_str()), ("goal", "tidy the rail"));
        assert_eq!(memory, vec!["repository"]);
        apply(
            &mut app,
            Outcome::Generated(
                false,
                "goal",
                Ok((
                    "ses_palette_keyboard".into(),
                    json!({"status": "generated", "text": "Tidy the rail"}),
                )),
            ),
        );
        assert_eq!(app.draft.text(), "/goal Tidy the rail");

        let mut app = self::app();
        typed(&mut app, "/prompt", SIZE);
        enter(&mut app, SIZE);
        assert!(render(&app, SIZE, None).contains("/prompt"));
        enter(&mut app, SIZE);
        assert!(render(&app, SIZE, None).contains("Add what you want after /prompt"));
    }

    #[test]
    fn generated_prompts_respect_a_nonempty_draft_and_open_sessions_from_home() {
        let mut app = app();
        app.draft.insert("keep");
        apply(
            &mut app,
            Outcome::Generated(
                false,
                "start",
                Ok((
                    "ses_palette_keyboard".into(),
                    json!({"status": "generated", "text": "Draft"}),
                )),
            ),
        );
        assert_eq!(app.draft.text(), "keep");
        assert_eq!(
            app.actions.toast.as_ref().unwrap().message,
            "Draft not empty; generated prompt discarded"
        );
        apply(
            &mut app,
            Outcome::Generated(
                true,
                "start",
                Ok((
                    "ses_new".into(),
                    json!({"status": "generated", "text": "Draft"}),
                )),
            ),
        );
        assert_eq!(destination(&mut app).as_deref(), Some("ses_new"));
        assert_eq!(
            app.actions.carry,
            Some(("ses_new".into(), Some("Draft".into())))
        );
    }

    #[test]
    fn cd_requires_a_directory_and_moves_the_session() {
        let mut app = app();
        typed(&mut app, "/cd", SIZE);
        enter(&mut app, SIZE);
        assert_eq!(app.draft.text(), "/cd ");
        assert_eq!(enter(&mut app, SIZE), None);
        let failure = check("cd-empty", &app, SIZE);
        assert!(failure.is_none(), "{}", failure.unwrap_or_default());
        typed(&mut app, "/cd /tmp/other", SIZE);
        assert_eq!(
            enter(&mut app, SIZE),
            Some(Op::Cd {
                session: "ses_palette_keyboard".into(),
                directory: "/tmp/other".into(),
            })
        );
        apply(&mut app, Outcome::Cd(Err("Directory not found".into())));
        let toast = app.actions.toast.as_ref().unwrap();
        assert_eq!(toast.title.as_deref(), Some("Failed to change directory"));
    }

    fn skills() -> Vec<Value> {
        vec![
            json!({"id": "review", "name": "review", "description": "Review the current diff\n for bugs", "location": "/tmp/ycoding/palette-keyboard/.agents/skills/review/SKILL.md"}),
            json!({"id": "release", "name": "release", "description": "Prepare a release", "location": "/tmp/ycoding/palette-keyboard/.agents/skills/release/SKILL.md"}),
            json!({"id": "notes", "name": "notes", "description": "Write meeting notes", "location": "/home/user/.agents/skills/notes/SKILL.md"}),
        ]
    }

    #[test]
    fn a_picked_skill_is_written_the_way_the_prompt_invokes_it() {
        for (slash, written) in [(true, "/review "), (false, "$review ")] {
            let mut app = app();
            typed(&mut app, "/skills", SIZE);
            enter(&mut app, SIZE);
            let mut list = skills();
            list[0]["slash"] = json!(slash);
            apply(&mut app, Outcome::Skills(Ok(list)));
            app.drafting_key(Key::Enter, SIZE);
            assert_eq!(app.draft.text(), written);
        }
    }

    #[test]
    fn a_long_skill_description_ends_in_an_ellipsis() {
        let mut app = app();
        typed(&mut app, "/skills", SIZE);
        enter(&mut app, SIZE);
        apply(
            &mut app,
            Outcome::Skills(Ok(vec![
                json!({"id": "release", "name": "release", "scope": "project",
                "description": "Prepare and verify every release artifact ".repeat(8)}),
            ])),
        );
        let shown = render(&app, SIZE, None);
        assert!(shown.contains("Prepare and verify"), "{shown}");
        assert!(shown.contains('…'), "{shown}");
    }

    #[test]
    fn skills_dialog_retains_its_behavior_when_centered() {
        let mut failures = Vec::new();
        for size in [SIZE, (80, 24)] {
            let mut app = app();
            typed(&mut app, "/skills", size);
            let op = enter(&mut app, size);
            assert!(matches!(op, Some(Op::Skills(_))));
            apply(&mut app, Outcome::Skills(Ok(skills())));
            assert!(render(&app, size, None).contains("Run skill"));
        }
        let mut app = app();
        typed(&mut app, "/skills", SIZE);
        enter(&mut app, SIZE);
        apply(&mut app, Outcome::Skills(Err("UnexpectedStatus".into())));
        assert!(render(&app, SIZE, None).contains("Could not load skills"));
        let mut app = self::app();
        typed(&mut app, "/skills", SIZE);
        enter(&mut app, SIZE);
        apply(&mut app, Outcome::Skills(Ok(skills())));
        app.drafting_key(Key::Down, SIZE);
        app.drafting_key(Key::Enter, SIZE);
        assert_eq!(app.draft.text(), "$release ");
        failures.extend(check("skills-selected", &app, SIZE));
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn move_delete_uses_the_selected_copy_and_requires_typed_force_review() {
        let mut app = app();
        app.apply_settings(crate::settings::Settings::with(json!({"keybinds": {
            "dialog.move_session.delete": "ctrl+y"
        }})));
        typed(&mut app, "/move", SIZE);
        assert!(matches!(
            enter(&mut app, SIZE),
            Some(Op::Directories { .. })
        ));
        let generation = app.drafting.generation;
        let directory = "/tmp/ycoding/copies/palette-a";
        apply(
            &mut app,
            Outcome::Directories(
                generation,
                None,
                Ok(vec![
                    json!({"directory": "/tmp/ycoding/palette-keyboard"}),
                    json!({"directory": directory, "strategy": "git_worktree"}),
                ]),
            ),
        );
        let delete = Key::Ctrl('y');
        assert!(app.drafting_key(delete.clone(), SIZE).is_none());
        assert!(app.drafting.removal.is_none());
        app.drafting_key(Key::Down, SIZE);
        assert!(app.drafting_key(Key::Ctrl('d'), SIZE).is_none());
        assert!(app.drafting.removal.is_none());
        assert!(app.drafting_key(delete.clone(), SIZE).is_none());
        assert!(matches!(app.drafting.removal, Some(Removal::Armed(_))));
        assert!(
            view::frame(&app, SIZE)
                .lines
                .iter()
                .any(|line| line.text.contains("Press ctrl+y again to confirm"))
        );
        app.drafting_key(Key::Up, SIZE);
        assert!(app.drafting.removal.is_none());
        app.drafting_key(Key::Down, SIZE);
        let arm = |app: &mut App| {
            assert!(app.drafting_key(delete.clone(), SIZE).is_none());
            let Some(Op::RemoveCopy(target, false)) = app.drafting_key(delete.clone(), SIZE) else {
                panic!("expected an ordinary removal");
            };
            target
        };
        let target = arm(&mut app);
        assert_eq!(target.project, "proj_palette_keyboard");
        assert_eq!(target.directory, directory);
        assert_eq!(target.location, app.location);
        assert_eq!(target.fallback, None);
        assert!(matches!(
            removal_response(
                &mut app,
                *target,
                false,
                Err(crate::workspaces::WriteError::Dirty(Some(vec![
                    "M src/main.rs +1 -0".into()
                ])))
            ),
            Removed::None
        ));
        assert!(
            view::frame(&app, SIZE)
                .lines
                .iter()
                .any(|line| line.text.contains("Delete working copy?"))
        );
        assert!(
            app.drafting_key(Key::Enter, SIZE).is_none(),
            "Cancel is the default"
        );
        assert!(app.drafting.removal.is_none());

        let target = arm(&mut app);
        removal_response(
            &mut app,
            *target,
            false,
            Err(crate::workspaces::WriteError::Dirty(None)),
        );
        app.drafting_key(Key::Right, SIZE);
        let Some(Op::RemoveCopy(target, true)) = app.drafting_key(Key::Enter, SIZE) else {
            panic!("expected reviewed force removal");
        };
        assert_eq!(target.directory, directory);
        assert!(matches!(
            removal_response(&mut app, *target, true, Ok(())),
            Removed::Reload(Op::Directories { .. })
        ));
        assert!(
            !view::frame(&app, SIZE)
                .lines
                .iter()
                .any(|line| line.text.contains(directory))
        );
    }

    #[test]
    fn move_deleting_the_current_copy_requires_a_verified_fallback_and_ignores_stale_results() {
        let mut app = app();
        let directory = "/tmp/ycoding/copies/palette-a";
        let fallback = "/tmp/ycoding/palette-keyboard";
        app.location.directory = format!("{directory}/src");
        app.transcript.info["location"]["directory"] = json!(app.location.directory);
        typed(&mut app, "/move", SIZE);
        assert!(matches!(
            enter(&mut app, SIZE),
            Some(Op::Directories { .. })
        ));
        let generation = app.drafting.generation;
        apply(
            &mut app,
            Outcome::Directories(
                generation,
                None,
                Ok(vec![
                    json!({"directory": directory, "strategy":"git_worktree"}),
                ]),
            ),
        );
        let delete = Key::Ctrl('d');
        assert!(app.drafting_key(delete.clone(), SIZE).is_none());
        assert!(app.drafting.removal.is_none());
        apply(
            &mut app,
            Outcome::Directories(
                generation,
                None,
                Ok(vec![
                    json!({"directory": fallback}),
                    json!({"directory": directory, "strategy":"git_worktree"}),
                ]),
            ),
        );
        assert!(app.drafting_key(delete.clone(), SIZE).is_none());
        let Some(Op::RemoveCopy(target, false)) = app.drafting_key(delete.clone(), SIZE) else {
            panic!("expected current copy removal with a known fallback");
        };
        assert_eq!(target.fallback.as_deref(), Some(fallback));
        let mut stale = (*target).clone();
        stale.epoch.push_str("-other");
        assert!(matches!(
            removal_response(&mut app, stale, false, Ok(())),
            Removed::None
        ));
        assert!(matches!(
            removal_response(&mut app, *target, false, Ok(())),
            Removed::Home(directory) if directory == fallback
        ));
    }

    #[test]
    fn move_refresh_uses_the_configured_stroke_without_selecting_a_destination() {
        let mut app = app();
        app.apply_settings(crate::settings::Settings::with(json!({"keybinds": {
            "dialog.move_session.refresh": "ctrl+y",
        }})));
        typed(&mut app, "/move", SIZE);
        assert!(matches!(
            enter(&mut app, SIZE),
            Some(Op::Directories { .. })
        ));
        let generation = app.drafting.generation;
        assert_eq!(app.drafting_key(Key::Ctrl('y'), SIZE), None);
        assert_eq!(app.drafting_key(Key::Enter, SIZE), None);
        assert_eq!(app.drafting.generation, generation);
        apply(
            &mut app,
            Outcome::Directories(
                generation,
                None,
                Ok(vec![json!({"directory":"/tmp/ycoding/palette-keyboard"})]),
            ),
        );
        assert_eq!(app.drafting_key(Key::Ctrl('r'), SIZE), None);
        assert_eq!(app.drafting.generation, generation);
        assert!(matches!(
            app.drafting_key(Key::Ctrl('y'), SIZE),
            Some(Op::Directories { generation: next, .. }) if next == generation + 1
        ));
        assert!(matches!(
            app.drafting.dialog,
            Some(Dialog::Move {
                loading: true,
                directories: Some(_),
                ..
            })
        ));
        for key in [Key::Ctrl('y'), Key::Enter, Key::Ctrl('d'), Key::Down] {
            assert_eq!(app.drafting_key(key, SIZE), None);
        }
        assert_eq!(app.drafting.generation, generation + 1);
        assert!(app.drafting.removal.is_none());
        apply(
            &mut app,
            Outcome::Directories(generation, None, Ok(Vec::new())),
        );
        assert_eq!(app.drafting_key(Key::Enter, SIZE), None);
        assert!(matches!(
            app.drafting.dialog,
            Some(Dialog::Move { loading: true, .. })
        ));
        apply(
            &mut app,
            Outcome::Directories(generation + 1, None, Err("refresh failed".into())),
        );
        assert!(matches!(
            app.drafting.dialog,
            Some(Dialog::Move { loading: false, error: None, ref directories, .. })
                if directories.as_ref().is_some_and(|rows| rows.len() == 1)
        ));
        assert!(matches!(
            app.drafting_key(Key::Enter, SIZE),
            Some(Op::Move { .. })
        ));
        assert_eq!(app.drafting_key(Key::Ctrl('y'), SIZE), None);

        typed(&mut app, "/move", SIZE);
        assert!(matches!(
            enter(&mut app, SIZE),
            Some(Op::Directories { .. })
        ));
        let generation = app.drafting.generation;
        apply(
            &mut app,
            Outcome::Directories(generation, None, Err("initial load failed".into())),
        );
        assert_eq!(app.drafting_key(Key::Ctrl('y'), SIZE), None);
        assert_eq!(app.drafting_key(Key::Enter, SIZE), None);
        assert_eq!(app.drafting.generation, generation);
        app.drafting_key(Key::Escape, SIZE);
        assert!(app.drafting.dialog.is_none());
    }

    #[test]
    fn move_picker_leader_remaps_stay_scoped_and_keep_delete_confirmation() {
        let mut app = app();
        app.apply_settings(crate::settings::Settings::with(json!({"keybinds": {
            "dialog.move_session.new": "<leader>n",
            "dialog.move_session.delete": "<leader>d",
            "dialog.move_session.refresh": "<leader>r",
        }})));
        let chord = |app: &mut App, suffix| {
            assert_eq!(app.drafting_key(Key::Ctrl('x'), SIZE), None);
            app.drafting_key(Key::Char(suffix), SIZE)
        };
        typed(&mut app, "/move", SIZE);
        assert!(matches!(
            enter(&mut app, SIZE),
            Some(Op::Directories { .. })
        ));
        let generation = app.drafting.generation;
        assert_eq!(chord(&mut app, 'r'), None);
        assert_eq!(app.drafting.generation, generation);

        let directory = "/tmp/ycoding/copies/leader-copy";
        let rows = || {
            vec![
                json!({"directory": "/tmp/ycoding/palette-keyboard"}),
                json!({"directory": directory, "strategy": "git_worktree"}),
            ]
        };
        apply(&mut app, Outcome::Directories(generation, None, Ok(rows())));
        assert_eq!(chord(&mut app, 'n'), None);
        assert!(matches!(app.drafting.copy, Some(CopyDialog::Name { .. })));
        assert_eq!(chord(&mut app, 'r'), None);
        assert_eq!(app.drafting.generation, generation);
        assert_eq!(app.drafting_key(Key::Escape, SIZE), None);
        assert!(app.drafting.copy.is_none());

        assert!(matches!(
            chord(&mut app, 'r'),
            Some(Op::Directories { generation: current, .. }) if current == generation + 1
        ));
        assert_eq!(chord(&mut app, 'n'), None);
        assert!(app.drafting.copy.is_none());
        apply(
            &mut app,
            Outcome::Directories(generation + 1, None, Ok(rows())),
        );

        assert_eq!(app.drafting_key(Key::Down, SIZE), None);
        assert_eq!(chord(&mut app, 'd'), None);
        assert!(matches!(app.drafting.removal, Some(Removal::Armed(_))));
        let Some(Op::RemoveCopy(target, false)) = chord(&mut app, 'd') else {
            panic!("expected a second leader delete to start exactly one removal");
        };
        assert_eq!(target.directory, directory);
        assert_eq!(chord(&mut app, 'd'), None);
    }

    fn copy_app() -> App {
        let mut app = app();
        app.keymap = crate::keymap::Keymap::new(&json!({
            "dialog.move_session.new":"f8",
            "dialog.project_copy.generate":"f9",
        }));
        typed(&mut app, "/move", SIZE);
        assert!(matches!(
            enter(&mut app, SIZE),
            Some(Op::Directories { .. })
        ));
        let generation = app.drafting.generation;
        apply(
            &mut app,
            Outcome::Directories(
                generation,
                Some("proj_palette_keyboard".into()),
                Ok(vec![json!({"directory":"/tmp/ycoding/palette-keyboard"})]),
            ),
        );
        app
    }

    fn copy_owner(app: &mut App) -> CopyOwner {
        assert_eq!(app.drafting_key(Key::Function(8, false), SIZE), None);
        let Some(Op::Copy(request)) = enter(app, SIZE) else {
            panic!("copy was not prepared")
        };
        let CopyRequest::Prepare(owner, name) = *request else {
            panic!("copy skipped preflight")
        };
        assert_eq!(name, "palette-keyboard-copy");
        assert_eq!(owner.project, "proj_palette_keyboard");
        owner
    }

    #[test]
    fn move_copy_name_generation_accepts_its_own_leader_sequence() {
        let mut app = copy_app();
        app.apply_settings(crate::settings::Settings::with(json!({"keybinds": {
            "dialog.move_session.new": "f8",
            "dialog.move_session.refresh": "<leader>r",
            "dialog.project_copy.generate": "<leader>g",
        }})));
        let generation = app.drafting.generation;
        assert_eq!(app.drafting_key(Key::Function(8, false), SIZE), None);
        assert_eq!(app.drafting_key(Key::Tab, SIZE), None);
        assert_eq!(app.drafting_key(Key::Ctrl('x'), SIZE), None);
        assert_eq!(app.drafting_key(Key::Char('r'), SIZE), None);
        assert_eq!(app.drafting.generation, generation);
        assert!(matches!(
            &app.drafting.copy,
            Some(CopyDialog::Name { input, .. }) if input.text() == "Palette keyboard (copy)"
        ));

        assert_eq!(app.drafting_key(Key::Ctrl('x'), SIZE), None);
        assert_eq!(app.drafting_key(Key::Enter, SIZE), None);
        assert_eq!(app.drafting_key(Key::Ctrl('x'), SIZE), None);
        assert_eq!(app.drafting_key(Key::Char('g'), SIZE), None);
        let Some(CopyDialog::Name { input, .. }) = &app.drafting.copy else {
            panic!("Generate should keep the name editor open");
        };
        let name = input.text();
        let (adjective, noun) = name.split_once('-').expect("adjective-noun");
        assert!(COPY_ADJECTIVES.contains(&adjective));
        assert!(COPY_NOUNS.contains(&noun));
        assert_eq!(input.cursor(), name.len());
        assert_eq!(app.drafting.generation, generation);
        let Some(Op::Copy(request)) = app.drafting_key(Key::Enter, SIZE) else {
            panic!("Enter should explicitly confirm the generated name");
        };
        assert!(matches!(*request, CopyRequest::Prepare(_, actual) if actual == name));
    }

    #[test]
    fn move_copy_keeps_confirmation_and_uses_only_the_acknowledged_path() {
        let mut app = copy_app();
        assert_eq!(app.drafting_key(Key::Function(8, false), SIZE), None);
        let frame = crate::view::frame(&app, SIZE);
        let visible = |text| frame.lines.iter().any(|line| line.text.contains(text));
        assert!(visible("Name the copy"));
        assert!(visible("Create a copy and move this Session into it"));
        assert!(visible("f9 generate"));
        assert_eq!(app.drafting_key(Key::Tab, SIZE), None);
        assert!(
            matches!(&app.drafting.copy, Some(CopyDialog::Name { input, .. }) if input.text() == "Palette keyboard (copy)")
        );
        assert_eq!(app.drafting_key(Key::Function(9, false), SIZE), None);
        let Some(CopyDialog::Name { input, .. }) = &app.drafting.copy else {
            panic!("copy name input closed while generating");
        };
        let generated = input.text();
        let (adjective, noun) = generated.split_once('-').expect("adjective-noun");
        assert!(COPY_ADJECTIVES.contains(&adjective));
        assert!(COPY_NOUNS.contains(&noun));
        assert_eq!(input.cursor(), generated.len());
        app.drafting_key(Key::Escape, SIZE);
        assert!(app.drafting.copy.is_none());
        assert!(app.drafting.copy_blockers.is_empty());

        let owner = copy_owner(&mut app);
        let mut stale = owner.clone();
        stale.serial += 1;
        assert!(
            copy_response(
                &mut app,
                CopyResponse::Prepared(stale, Ok(("/backend/copies".into(), "name".into())))
            )
            .is_none()
        );
        assert!(
            matches!(copy_response(&mut app, CopyResponse::Prepared(owner.clone(), Ok(("/backend/copies".into(), "name".into())))),
            Some(Op::Copy(request)) if matches!(&*request, CopyRequest::Create(current, parent, name) if current == &owner && parent == "/backend/copies" && name == "name"))
        );
        assert_eq!(enter(&mut app, SIZE), None);
        let path = "/backend/copies/name-2";
        assert!(
            matches!(copy_response(&mut app, CopyResponse::Created(owner.clone(), Ok(path.into()))),
            Some(Op::Copy(request)) if matches!(*request, CopyRequest::Initialize(_, ref path) if path == "/backend/copies/name-2"))
        );
        assert!(
            copy_response(
                &mut app,
                CopyResponse::Initialized(owner.clone(), "/other".into(), Ok(()))
            )
            .is_none()
        );
        assert!(
            matches!(copy_response(&mut app, CopyResponse::Initialized(owner.clone(), path.into(), Ok(()))),
            Some(Op::Copy(request)) if matches!(*request, CopyRequest::Move(_, ref path) if path == "/backend/copies/name-2"))
        );
        app.draft.insert("Preserve my ordinary draft");
        assert!(copy_response(&mut app, CopyResponse::Moved(owner, path.into(), Ok(()))).is_none());
        assert_eq!(app.location.directory, path);
        assert_eq!(app.draft.text(), "Preserve my ordinary draft");
        assert!(app.drafting.copy_blockers.is_empty());
        assert!(!dialog_open(&app));
    }

    #[test]
    fn move_copy_stale_or_ambiguous_outcomes_cannot_start_another_write() {
        let mut app = copy_app();
        let owner = copy_owner(&mut app);
        copy_response(
            &mut app,
            CopyResponse::Prepared(owner.clone(), Ok(("/backend/copies".into(), "name".into()))),
        );
        assert!(
            copy_response(
                &mut app,
                CopyResponse::Created(owner.clone(), Err(CopyFailure::Unconfirmed))
            )
            .is_none()
        );
        assert!(
            matches!(&app.drafting.copy, Some(CopyDialog::Notice(text)) if text.contains("blocked in this client"))
        );
        app.drafting_key(Key::Escape, SIZE);
        app.drafting_key(Key::Function(8, false), SIZE);
        assert_eq!(enter(&mut app, SIZE), None);

        let mut app = copy_app();
        let owner = copy_owner(&mut app);
        copy_response(
            &mut app,
            CopyResponse::Prepared(owner.clone(), Ok(("/backend/copies".into(), "name".into()))),
        );
        cancel_copy(&mut app);
        assert!(
            copy_response(
                &mut app,
                CopyResponse::Created(owner.clone(), Ok("/backend/copies/name".into()))
            )
            .is_none()
        );
        assert!(
            app.drafting.copy_blockers[&owner.scope()]
                .1
                .contains("/backend/copies/name")
        );
        assert_eq!(app.location, owner.location);
        app.id = Some("ses_other".into());
        app.drafting_key(Key::Function(8, false), SIZE);
        assert!(matches!(&app.drafting.copy, Some(CopyDialog::Name { .. })));
    }

    #[test]
    fn move_dialog_retains_its_behavior_when_centered() {
        let mut app = app();
        typed(&mut app, "/move", SIZE);
        let op = enter(&mut app, SIZE);
        assert!(matches!(
            op,
            Some(Op::Directories { project: Some(ref project), .. }) if project == "proj_palette_keyboard"
        ));
        let generation = app.drafting.generation;
        apply(
            &mut app,
            Outcome::Directories(
                generation,
                Some("proj_palette_keyboard".into()),
                Ok(vec![
                    json!({"directory": "/tmp/ycoding/palette-keyboard"}),
                    json!({"directory": "/tmp/ycoding/copies/palette-a", "strategy": "worktree"}),
                ]),
            ),
        );
        assert!(render(&app, SIZE, None).contains("ctrl+m new"));
        app.drafting_key(Key::Down, SIZE);
        assert_eq!(
            enter(&mut app, SIZE),
            Some(Op::Move {
                session: "ses_palette_keyboard".into(),
                directory: "/tmp/ycoding/copies/palette-a".into(),
            })
        );
    }

    fn breakdown(cost: f64, priced: u64) -> Value {
        json!({
            "requests": priced,
            "tokens": {"input": 10, "output": 5, "reasoning": 0, "cache": {"read": 0, "write": 0}},
            "cost": {"total": cost, "known": cost, "pricedRequests": priced, "unpricedRequests": 0, "provenance": "recorded"},
        })
    }

    fn cost_app() -> App {
        let mut app = app();
        assert_eq!(app.drafting_key(Key::Char('i'), SIZE), None);
        app.drafting_key(Key::Down, SIZE);
        let Some(crate::composer::Op::Tasks {
            parent,
            top,
            generation,
            ..
        }) = crate::composer::due(&mut app)
        else {
            panic!("expected a subagent page read");
        };
        let page = json!({
            "data": [{
                "sessionID": "ses_child_one",
                "parentID": "ses_palette_keyboard",
                "agent": "explore",
                "description": "Map the rail",
                "state": "completed",
                "model": {"providerID": "test", "id": "test-model"},
                "time": {"created": 1_700_000_000_000u64, "updated": 1_700_000_065_000u64},
            }],
            "summary": {"total": 1, "active": 0, "running": 0, "waiting": 0},
            "cursor": {},
        });
        crate::composer::apply(
            &mut app,
            crate::composer::Outcome::Tasks(
                parent,
                top,
                generation,
                Ok((page, Default::default())),
            ),
        );
        app
    }

    #[test]
    fn drafting_messages_center_after_wrapping_and_cost_fits_short_terminals() {
        let short = message_panel(
            "Move session",
            vec![("Loading".into(), style(TEXT, PANEL, false))],
            (40, 20),
        );
        let long = message_panel(
            "Move session",
            vec![("word ".repeat(20), style(TEXT, PANEL, false))],
            (40, 20),
        );
        assert_eq!(
            (short.x, short.y, short.width, short.lines.len()),
            (1, 7, 38, 6)
        );
        assert!(long.y < short.y);
        assert_eq!(long.y, (20 - long.lines.len()).div_ceil(2));
        let cost = cost_panel(None, true, false, 0, (24, 6));
        assert_eq!(
            (cost.x, cost.y, cost.width, cost.lines.len()),
            (1, 0, 22, 6)
        );
    }

    #[test]
    fn task_cost_dialog_retains_its_behavior_when_centered() {
        let mut app = cost_app();
        let op = app.drafting_key(Key::Char('c'), SIZE);
        assert_eq!(
            op,
            Some(Op::TaskCosts {
                parent: "ses_palette_keyboard".into(),
                ids: vec!["ses_child_one".into()],
            })
        );
        assert!(render(&app, SIZE, None).contains("Task cost (inclusive) loading"));
        apply(
            &mut app,
            Outcome::TaskCosts(
                "ses_palette_keyboard".into(),
                Ok(vec![json!({
                    "sessionID": "ses_child_one",
                    "status": "settled",
                    "attribution": "complete",
                    "history": "retained",
                    "total": breakdown(0.42, 3),
                    "main": breakdown(0.3, 2),
                    "children": breakdown(0.12, 1),
                    "helpers": [],
                })]),
            ),
        );
        assert!(render(&app, SIZE, None).contains("Task cost (inclusive) $0.42"));
        assert!(matches!(
            app.drafting_key(Key::Char('r'), SIZE),
            Some(Op::TaskCosts { .. })
        ));
        app.drafting_key(Key::Escape, SIZE);
        assert!(app.drafting.dialog.is_none());
    }

    #[test]
    fn money_follows_the_bun_currency_format() {
        assert_eq!(money(0.42), "$0.42");
        assert_eq!(money(0.0012), "$0.0012");
        assert_eq!(money(0.005), "$0.005");
        assert_eq!(money(1234.5), "$1,234.50");
        assert_eq!(money(0.0), "$0.00");
    }

    fn btw_app() -> App {
        let mut app = app();
        app.transcript.info = json!({
            "id": "ses_palette_keyboard",
            "title": "Side question",
            "parentID": "ses_parent_main",
            "agent": "btw",
            "model": {"providerID": "test", "id": "test-model"},
            "cost": 0,
        });
        app
    }

    #[test]
    fn btw_send_dialog_retains_its_behavior_when_centered() {
        for size in [SIZE, (80, 24)] {
            let mut app = btw_app();
            typed(&mut app, "/btw-send ship the rail", size);
            let op = enter(&mut app, size);
            let Some(Op::Parent {
                parent,
                source,
                value,
            }) = op
            else {
                panic!("expected a parent read, got {op:?}");
            };
            assert_eq!(
                (parent.as_str(), source.as_str(), value.as_str()),
                ("ses_parent_main", "Side question", "ship the rail")
            );
            assert_eq!(app.draft.text(), "/btw-send ship the rail");
            apply(
                &mut app,
                Outcome::Parent(
                    source,
                    value,
                    Ok(json!({"id": "ses_parent_main", "title": "Main work"})),
                ),
            );
            app.draft.clear();
            assert!(
                render(&app, size, None)
                    .contains("Only the reviewed text below is sent as a steer.")
            );
        }
    }

    #[test]
    fn export_dialog_uses_configured_prompt_submit_and_blocks_it_while_busy() {
        let mut app = btw_app();
        typed(&mut app, "/btw-send ship it", SIZE);
        enter(&mut app, SIZE);
        apply(
            &mut app,
            Outcome::Parent(
                "Side question".into(),
                "ship it".into(),
                Ok(json!({"id":"ses_parent_main","title":"Main work"})),
            ),
        );
        app.keymap = crate::keymap::Keymap::new(&json!({"dialog.prompt.submit":"f8"}));
        assert_eq!(enter(&mut app, SIZE), None);
        assert!(
            crate::view::frame(&app, SIZE)
                .lines
                .iter()
                .any(|line| line.text.contains("f8 confirm"))
        );
        let submit = Key::Function(8, false);
        assert!(
            matches!(app.drafting_key(submit.clone(), SIZE), Some(Op::Export { text, .. }) if text == "ship it")
        );
        assert_eq!(app.drafting_key(submit, SIZE), None);
    }

    #[test]
    fn export_dialog_uses_its_leader_submit_without_changing_the_retained_export() {
        let mut app = btw_app();
        typed(&mut app, "/btw-send ship it", SIZE);
        enter(&mut app, SIZE);
        apply(
            &mut app,
            Outcome::Parent(
                "Side question".into(),
                "ship it".into(),
                Ok(json!({"id": "ses_parent_main", "title": "Main work"})),
            ),
        );
        app.keymap = crate::keymap::Keymap::new(&json!({"dialog.prompt.submit": "<leader>e"}));
        assert!(
            crate::view::frame(&app, SIZE)
                .lines
                .iter()
                .any(|line| line.text.contains("⌃x e confirm"))
        );
        assert_eq!(enter(&mut app, SIZE), None);
        assert_eq!(app.drafting_key(Key::Ctrl('x'), SIZE), None);
        assert_eq!(app.drafting_key(Key::Char('p'), SIZE), None);
        assert_eq!(app.drafting_key(Key::Ctrl('x'), SIZE), None);
        assert!(matches!(
            app.drafting_key(Key::Char('e'), SIZE),
            Some(Op::Export { parent, text, .. }) if parent == "ses_parent_main" && text == "ship it"
        ));
        assert_eq!(app.drafting_key(Key::Ctrl('x'), SIZE), None);
        assert_eq!(app.drafting_key(Key::Char('e'), SIZE), None);
    }

    #[test]
    fn btw_send_retains_the_exact_export_until_it_is_sent() {
        let mut app = btw_app();
        typed(&mut app, "/btw-send ship it", SIZE);
        enter(&mut app, SIZE);
        apply(
            &mut app,
            Outcome::Parent(
                "Side question".into(),
                "ship it".into(),
                Ok(json!({"id": "ses_parent_main", "title": "Main work"})),
            ),
        );
        let Some(Op::Export {
            parent, id, text, ..
        }) = enter(&mut app, SIZE)
        else {
            panic!("expected an export");
        };
        assert_eq!(
            (parent.as_str(), text.as_str()),
            ("ses_parent_main", "ship it")
        );
        assert_eq!(enter(&mut app, SIZE), None);
        apply(
            &mut app,
            Outcome::Exported("Main work".into(), Err("offline".into())),
        );
        app.drafting_key(Key::Char('!'), SIZE);
        assert_eq!(enter(&mut app, SIZE), None);
        assert_eq!(
            app.actions.toast.as_ref().unwrap().message,
            "Retry the previous exact export or cancel before sending changed text"
        );
        app.drafting_key(Key::Backspace, SIZE);
        let Some(Op::Export { id: retry, .. }) = enter(&mut app, SIZE) else {
            panic!("expected a retried export");
        };
        assert_eq!(retry, id);
        apply(&mut app, Outcome::Exported("Main work".into(), Ok(())));
        assert!(app.drafting.dialog.is_none());
        assert_eq!(
            app.actions.toast.as_ref().unwrap().message,
            "Sent to Main work"
        );
    }

    #[test]
    fn btw_opens_the_model_picker_and_creates_a_side_chat() {
        let mut app = app();
        app.models[0]["enabled"] = json!(true);
        typed(&mut app, "/btw what about tests", SIZE);
        assert_eq!(enter(&mut app, SIZE), None);
        assert!(matches!(app.modal, Modal::Models { .. }));
        assert_eq!(app.draft.text(), "/btw what about tests");
        let op = enter(&mut app, SIZE);
        let op = op.or_else(|| enter(&mut app, SIZE));
        let Some(Op::Btw {
            parent,
            model,
            text,
            ..
        }) = op
        else {
            panic!("expected a side chat, got {op:?}");
        };
        assert_eq!(parent, "ses_palette_keyboard");
        assert_eq!(model.unwrap()["id"], "test-model");
        assert_eq!(text.as_deref(), Some("what about tests"));
        assert!(app.draft.text().is_empty());
        apply(&mut app, Outcome::Btw(Ok("ses_btw".into())));
        assert_eq!(destination(&mut app).as_deref(), Some("ses_btw"));
    }

    #[test]
    fn opening_side_chat_from_palette_preserves_parent_draft() {
        let mut app = app();
        app.draft.insert("unfinished parent message");
        assert!(matches!(run(&mut app, Command::Btw), Next::Models));
        let op = chosen(&mut app, &json!({"providerID":"test","id":"test-model"}));
        assert!(matches!(op, Some(Op::Btw { text: None, .. })));
        assert_eq!(app.draft.text(), "unfinished parent message");
        apply(&mut app, Outcome::Btw(Err("offline".into())));
        assert_eq!(app.draft.text(), "unfinished parent message");
    }

    #[test]
    fn closing_the_model_picker_forgets_the_pending_side_chat() {
        let mut app = app();
        typed(&mut app, "/btw", SIZE);
        enter(&mut app, SIZE);
        assert_eq!(app.draft.text(), "/btw ");
        enter(&mut app, SIZE);
        assert!(app.drafting.btw.is_some());
        app.drafting_key(Key::Escape, SIZE);
        app.drafting_key(Key::Char('x'), SIZE);
        assert!(app.drafting.btw.is_none());
    }

    #[test]
    fn side_chat_tab_creates_one_chat_at_a_time() {
        let mut app = app();
        assert_eq!(app.drafting_key(Key::Char('i'), SIZE), None);
        app.drafting_key(Key::Down, SIZE);
        app.drafting_key(Key::Left, SIZE);
        let op = app.drafting_key(Key::Char('n'), SIZE);
        assert!(matches!(
            op,
            Some(Op::Btw {
                model: None,
                text: None,
                ..
            })
        ));
        assert_eq!(app.drafting_key(Key::Char('n'), SIZE), None);
        assert!(
            view::frame(&app, SIZE)
                .lines
                .iter()
                .any(|line| line.text.contains("Opening side chat…"))
        );
        apply(&mut app, Outcome::Btw(Err("offline".into())));
        assert!(!app.drafting.creating);
        assert_eq!(
            app.actions.toast.as_ref().unwrap().title.as_deref(),
            Some("Failed to open BTW")
        );
    }

    #[test]
    fn open_btw_omits_location_from_payload_and_clears_workspace_scope() {
        let location = Location {
            directory: "/repo/worktree".into(),
            workspace_id: Some("ws_123".into()),
        };
        let (scope, payload) = btw_create_request(
            "ses_parent",
            &location,
            Some(json!({"providerID":"test","id":"test-model"})),
        );
        assert_eq!(scope.directory, "/repo/worktree");
        assert_eq!(scope.workspace_id, None);
        assert!(payload.get("location").is_none());
        assert_eq!(payload["parentID"], "ses_parent");
        assert_eq!(payload["agent"], "btw");
        assert_eq!(payload["model"]["id"], "test-model");
    }

    #[test]
    fn shell_tab_kills_the_selected_running_shell() {
        let mut app = app();
        assert_eq!(app.drafting_key(Key::Char('i'), SIZE), None);
        app.drafting_key(Key::Down, SIZE);
        app.drafting_key(Key::Right, SIZE);
        app.drafting_key(Key::Right, SIZE);
        assert_eq!(app.composer.tab, Some(crate::composer::Tab::Shell));
        let shell = |id: &str, status: &str| Shell {
            id: id.into(),
            owner: "ses_palette_keyboard".into(),
            session: "Release plan".into(),
            label: "Main chat".into(),
            location: Some(app.location.clone()),
            info: json!({"id": id, "status": status, "command": "sleep 5", "time": {"started": 1}}),
        };
        app.shells = vec![shell("sh_1", "running"), shell("sh_2", "exited")];
        app.drafting_key(Key::Ctrl('x'), SIZE);
        assert_eq!(
            app.drafting_key(Key::Char('k'), SIZE),
            Some(Op::KillShell {
                view: "ses_palette_keyboard".into(),
                id: "sh_1".into(),
                owner: "ses_palette_keyboard".into(),
                location: Some(app.location.clone()),
            })
        );
        app.drafting_key(Key::Down, SIZE);
        app.drafting_key(Key::Ctrl('x'), SIZE);
        assert_eq!(app.drafting_key(Key::Char('k'), SIZE), None);
    }

    #[test]
    fn editor_content_is_normalized_like_bun() {
        assert_eq!(normalize("one\n"), "one");
        assert_eq!(normalize("one\r\n"), "one");
        assert_eq!(normalize("one\ntwo\n"), "one\ntwo\n");
        assert_eq!(normalize("one"), "one");
    }

    #[test]
    fn palette_and_slash_scopes_follow_bun() {
        let app = app();
        let (options, _) = crate::palette::options(&app);
        let titles = options
            .iter()
            .map(|option| option.title.as_str())
            .collect::<Vec<_>>();
        for title in [
            "Open editor",
            "Open BTW side chat",
            "Suggest next message",
            "Generate prompt",
            "Move session",
            "Skills",
        ] {
            assert!(titles.contains(&title), "{title}");
        }
        assert!(!titles.contains(&"Change working directory"));
        assert!(!titles.contains(&"Send to main chat"));
        let slash = crate::palette::slash_entries(&app)
            .into_iter()
            .map(|(_, description, names)| (names[0], description))
            .collect::<Vec<_>>();
        assert!(slash.contains(&("cd", "Change working directory")));
        assert!(slash.contains(&("move", "Move to another project dir")));
        assert!(!slash.iter().any(|(name, _)| *name == "btw-send"));
        let side = btw_app();
        assert!(
            crate::palette::slash_entries(&side)
                .iter()
                .any(|(_, _, names)| names[0] == "btw-send")
        );
        let mut home = self::app();
        home.id = None;
        let (options, _) = crate::palette::options(&home);
        assert!(
            !options
                .iter()
                .any(|option| option.title == "Open BTW side chat")
        );
        let slash = crate::palette::slash_entries(&home);
        assert!(slash.iter().any(|(_, _, names)| names[0] == "btw"));
        assert!(slash.iter().any(|(_, _, names)| names[0] == "cd"));
    }

    #[test]
    fn the_send_to_parent_review_has_no_search_label() {
        let panel = export_panel(
            "Parent chat",
            "Side chat",
            &Default::default(),
            false,
            "Enter".into(),
            (140, 42),
        );
        let text = panel
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("Send to Parent chat") && !text.contains("Search"),
            "{text}"
        );
    }
}
