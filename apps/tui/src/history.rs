use crate::style::Color;
use crate::{
    actions::{self, Variant, toast},
    dialog::{
        self, Layout, Outcome, PANEL, Panel, SELECTED, SUBDUED, Select, SelectOption, TEXT, View,
        style,
    },
    export::{self, Format},
    palette::Command,
    session::App,
    terminal::{self, Frame, Key},
    wire,
};
use serde_json::{Value, json};
use std::time::Duration;
use ycoding_client::{Client, Location, Scope};

const SUCCESS: Color = crate::chrome::SUCCESS;
const QUIET: Color = crate::chrome::LABEL;
const OVERLAY: Color = crate::chrome::BAND;

#[derive(Default)]
pub(crate) struct State {
    dialog: Option<Dialog>,
    pub diff: Option<crate::diff::Diff>,
    diff_request: u64,
    diff_marks: std::collections::BTreeMap<String, crate::diff::Marks>,
    pub preview: Option<String>,
}

enum Dialog {
    Timeline(Select, Option<String>),
    Message(Select, String, String),
    Export(Export),
    Result(Select, String),
    Themes(Select, bool),
    Variants(Select),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Markdown,
    Json,
    Option,
    Copy,
    Export,
}

#[derive(Clone, Copy)]
struct Export {
    json: bool,
    debug: bool,
    thinking: bool,
    active: Field,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Purpose {
    Copy,
    Export {
        json: bool,
        thinking: bool,
        copy: bool,
    },
}

#[derive(Debug, PartialEq)]
pub(crate) enum Op {
    Private(Box<crate::session::destinations::transfer::Job>),
    Transcript(Purpose),
    Daybreak(Value),
    Diff { mode: &'static str, request: u64 },
}

pub(crate) struct Clip {
    pub text: String,
    pub success: Option<&'static str>,
    pub failure: &'static str,
}

pub(crate) enum Next {
    None,
    Op(Op),
    Clip(Clip),
    Act(actions::Next),
    Files(crate::files::Op),
}

pub(crate) struct Done {
    op: Op,
    session: Option<String>,
    result: Result<Value, String>,
}

pub(crate) fn visible(app: &App) -> Option<&'static str> {
    Some(match app.history.dialog.as_ref() {
        Some(Dialog::Timeline(..)) => "timeline",
        Some(Dialog::Message(..)) => "message",
        Some(Dialog::Export(_) | Dialog::Result(..)) => "export",
        Some(Dialog::Themes(..)) => "themes",
        Some(Dialog::Variants(_)) => "variants",
        None if app.history.diff.is_some() => "diff",
        None => return None,
    })
}

pub(crate) fn engaged(app: &App) -> bool {
    app.history.dialog.is_some() || app.history.diff.is_some()
}

pub(crate) fn arguments(command: Command) -> bool {
    command == Command::Daybreak
}

pub(crate) fn theme(app: &App) -> &str {
    let name = app
        .history
        .preview
        .as_deref()
        .unwrap_or_else(|| app.settings.theme_name());
    if crate::theme::known(name) {
        name
    } else {
        crate::theme::DEFAULT
    }
}

pub(crate) fn title(app: &App, command: Command) -> Option<String> {
    match command {
        Command::Thinking if app.settings.thinking_hidden() => Some("Expand thinking".into()),
        Command::Thinking => Some("Collapse thinking".into()),
        Command::Daybreak => Some(daybreak_title(
            app.transcript.info["daybreak"].as_str().unwrap_or_default(),
        )),
        _ => None,
    }
}

pub(crate) fn listed(app: &App, command: Command) -> bool {
    command != Command::Variants || {
        let (list, current) = variants(app);
        !list.is_empty() || current.is_some()
    }
}

pub(crate) fn run(app: &mut App, command: Command) -> Next {
    match command {
        Command::Copy if app.id.is_some() => reading(app, Purpose::Copy),
        Command::Export if app.id.is_some() => {
            app.history.dialog = Some(Dialog::Export(Export {
                json: false,
                debug: false,
                thinking: true,
                active: Field::Markdown,
            }));
            Next::None
        }
        Command::Timeline => {
            let (_, targets) = timeline(app);
            let message = targets.into_iter().rev().flatten().next().map(|(id, _)| id);
            app.history.dialog = Some(Dialog::Timeline(Select::default(), message));
            Next::None
        }
        Command::Thinking => {
            let next = if app.settings.thinking_hidden() {
                "show"
            } else {
                "hide"
            };
            if app
                .settings
                .update(&["session", "thinking"], json!(next))
                .is_err()
            {
                toast(
                    app,
                    Variant::Error,
                    None,
                    "Failed to update CLI config",
                    5000,
                );
            }
            Next::None
        }
        Command::Themes => {
            let current = theme(app).to_owned();
            let select = Select {
                selected: crate::theme::names()
                    .position(|name| name == current)
                    .unwrap_or_default(),
                ..Select::default()
            };
            app.history.preview = None;
            app.history.dialog = Some(Dialog::Themes(select, true));
            Next::None
        }
        Command::Variants => {
            let (list, current) = variants(app);
            if list.is_empty() && current.is_none() {
                toast(
                    app,
                    Variant::Info,
                    Some("No variants available"),
                    "The current model does not support any variants.",
                    5000,
                );
                return Next::None;
            }
            app.history.dialog = Some(Dialog::Variants(Select::default()));
            Next::None
        }
        Command::Daybreak => daybreak(app, None),
        Command::Diff => compare(app, "working"),
        _ => Next::None,
    }
}

pub(crate) fn compare(app: &mut App, mode: &'static str) -> Next {
    let (tree, single, view) = app.settings.diff_viewer();
    let mut diff = crate::diff::Diff::configured(tree, single, view);
    diff.marks = app
        .history
        .diff_marks
        .get(&app.location.directory)
        .cloned()
        .unwrap_or_default();
    (diff.turns, diff.turn) = turns(app);
    diff.mode = mode;
    app.history.diff = Some(diff);
    app.history.load_diff(mode)
}

fn turns(app: &App) -> (Vec<crate::diff::Turn>, usize) {
    let mut turns = Vec::<crate::diff::Turn>::new();
    for message in &app.transcript.messages {
        let Some(id) = wire::field(message, "id") else {
            continue;
        };
        if turns.is_empty() || wire::field(message, "type") == Some("user") {
            turns.push(crate::diff::Turn {
                id: id.to_owned(),
                label: wire::field(message, "text")
                    .and_then(|text| text.lines().next())
                    .unwrap_or_default()
                    .to_owned(),
                messages: std::collections::BTreeSet::new(),
            });
        }
        if let Some(turn) = turns.last_mut() {
            turn.messages.insert(id.to_owned());
        }
    }
    let viewed = app.navigation.aligned.as_deref().or_else(|| {
        app.transcript
            .anchor
            .as_ref()
            .map(|anchor| anchor.id.as_str())
    });
    let turn = viewed
        .and_then(|id| turns.iter().position(|turn| turn.messages.contains(id)))
        .unwrap_or_else(|| turns.len().saturating_sub(1));
    (turns, turn)
}

impl State {
    fn load_diff(&mut self, mode: &'static str) -> Next {
        self.diff_request = self.diff_request.wrapping_add(1);
        Next::Op(Op::Diff {
            mode,
            request: self.diff_request,
        })
    }
}

fn centered(index: usize, count: usize, viewport: usize) -> usize {
    index
        .saturating_sub(viewport / 2)
        .min(count.saturating_sub(viewport))
}

pub(crate) fn submit(app: &mut App) -> Option<Next> {
    let draft_text = app.draft.text();
    let text = draft_text.trim();
    let rest = text.strip_prefix("/daybreak")?;
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let argument = rest.trim().to_owned();
    app.draft.clear();
    Some(daybreak(
        app,
        (!argument.is_empty()).then_some(argument.as_str()),
    ))
}

fn selection(app: &App) -> Value {
    let model = app
        .preferred_models
        .get(&app.id)
        .cloned()
        .unwrap_or_else(|| app.transcript.info["model"].clone());
    let mut model = model;
    if model.get("modelID").is_none() {
        model["modelID"] = model["id"].clone();
    }
    model
}

fn model_info<'a>(app: &'a App, model: &Value) -> Option<&'a Value> {
    app.models.iter().find(|item| {
        item["providerID"] == model["providerID"]
            && (item["id"] == model["modelID"] || item["modelID"] == model["modelID"])
    })
}

fn variants(app: &App) -> (Vec<String>, Option<String>) {
    let model = selection(app);
    (
        crate::cycle::variants(app, &model),
        model["variant"].as_str().map(str::to_owned),
    )
}

fn advertised(app: &App) -> Vec<String> {
    let model = selection(app);
    let Some(info) = model_info(app, &model) else {
        return Vec::new();
    };
    let list = match model["profile"].as_str() {
        Some(profile) => info["profiles"]
            .as_array()
            .and_then(|items| items.iter().find(|item| item["name"] == profile))
            .map(|item| &item["daybreak"]),
        None => Some(&info["daybreak"]),
    };
    list.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect()
}

fn daybreak_label(daybreak: &str) -> &'static str {
    match daybreak {
        "daybreak_blue" => "blue",
        "daybreak_red" => "red",
        _ => "off",
    }
}

pub(crate) fn daybreak_title(daybreak: &str) -> String {
    format!(
        "Daybreak: {} (cycle off→blue→red, /daybreak blue|red|off)",
        daybreak_label(daybreak)
    )
}

fn daybreak_success(daybreak: &Value) -> String {
    match daybreak.as_str() {
        None => "Daybreak disabled".into(),
        Some(program) => format!("Daybreak {} enabled", daybreak_label(program)),
    }
}

pub(crate) fn plan(
    current: Option<&str>,
    advertised: &[String],
    argument: Option<&str>,
) -> Result<Value, String> {
    let has = |program: &str| advertised.iter().any(|item| item == program);
    let token = argument.and_then(|text| text.split_whitespace().next());
    let Some(token) = token else {
        return match current {
            Some("daybreak_red") => Ok(Value::Null),
            Some("daybreak_blue") if has("daybreak_red") => Ok(json!("daybreak_red")),
            Some("daybreak_blue") => Ok(Value::Null),
            _ if has("daybreak_blue") => Ok(json!("daybreak_blue")),
            _ if has("daybreak_red") => Ok(json!("daybreak_red")),
            _ => Err("Daybreak is not available for this model".into()),
        };
    };
    if token == "off" {
        return Ok(Value::Null);
    }
    let program = match token {
        "blue" | "daybreak_blue" => "daybreak_blue",
        "red" | "daybreak_red" => "daybreak_red",
        _ => return Err("Daybreak accepts blue, red, or off".into()),
    };
    if !has(program) {
        return Err(format!(
            "Daybreak {} is not available for this model",
            daybreak_label(program)
        ));
    }
    Ok(json!(program))
}

fn daybreak(app: &mut App, argument: Option<&str>) -> Next {
    let current = app.transcript.info["daybreak"].as_str().map(str::to_owned);
    let advertised = advertised(app);
    match plan(current.as_deref(), &advertised, argument) {
        Err(message) => {
            toast(app, Variant::Error, None, message, 3000);
            Next::None
        }
        Ok(value) if app.id.is_none() => {
            toast(app, Variant::Success, None, daybreak_success(&value), 3000);
            Next::None
        }
        Ok(value) => Next::Op(Op::Daybreak(value)),
    }
}

fn timeline(app: &App) -> (Vec<SelectOption>, Vec<Option<(String, String)>>) {
    let mut options = Vec::new();
    let mut targets = Vec::new();
    let partial = app.transcript.before.is_some();
    if partial {
        options.push(option(
            "Earlier prompts aren't loaded".into(),
            Some("Enter loads them"),
            String::new(),
            false,
        ));
        targets.push(None);
    }
    let prompts = app
        .transcript
        .messages
        .iter()
        .filter(|message| wire::field(message, "type") == Some("user"))
        .filter_map(|message| {
            Some((
                message,
                wire::field(message, "id")?,
                message["text"].as_str()?,
            ))
        });
    for (at, (message, id, text)) in prompts.enumerate() {
        let footer = message["time"]["created"]
            .as_i64()
            .map(|created| {
                let offset = app
                    .transcript
                    .zone
                    .unwrap_or_else(|| crate::fork::local_offset(created));
                crate::fork::clock(created, offset)
            })
            .unwrap_or_default();
        let line = text.replace('\n', " ");
        let title = if partial {
            line
        } else {
            format!("Turn {} · {line}", at + 1)
        };
        options.push(option(title, None, footer, false));
        targets.push(Some((id.to_owned(), text.to_owned())));
    }
    (options, targets)
}

pub(crate) fn followed(
    select: &Select,
    options: &[SelectOption],
    size: (usize, usize),
    matches: impl Fn(usize) -> bool,
) -> Select {
    let mut select = select.clone();
    let view = View::new(options, &select.filter.text());
    let viewport = dialog::viewport(Layout::Dialog, size, &view);
    follow(&mut select, &view, viewport, matches);
    select
}

pub(crate) fn follow(
    select: &mut Select,
    view: &View,
    viewport: usize,
    matches: impl Fn(usize) -> bool,
) {
    let found = view.order.iter().position(|at| matches(*at));
    let index = found.unwrap_or_else(|| select.selected.min(view.order.len().saturating_sub(1)));
    if index != select.selected {
        select.move_to(index, view, viewport, false);
    }
}

fn option(title: String, description: Option<&str>, footer: String, current: bool) -> SelectOption {
    SelectOption {
        title,
        description: description.map(str::to_owned),
        category: String::new(),
        keywords: String::new(),
        footer,
        current,
    }
}

const MESSAGE_ACTIONS: [&str; 6] = [
    "Copy message",
    "Copy as markdown",
    "Open in editor",
    "Fork from here",
    "Revert to here",
    "Jump to message",
];

fn message_options() -> Vec<SelectOption> {
    MESSAGE_ACTIONS
        .iter()
        .map(|title| {
            let footer = if *title == "Open in editor" {
                "⌃x e"
            } else {
                ""
            };
            option((*title).into(), None, footer.into(), false)
        })
        .collect()
}

fn theme_options(app: &App) -> Vec<SelectOption> {
    let initial = app.settings.theme_name();
    crate::theme::names()
        .map(|name| {
            option(
                name.into(),
                (name == crate::theme::DEFAULT).then_some("default"),
                String::new(),
                name == initial,
            )
        })
        .collect()
}

fn variant_options(app: &App) -> Vec<SelectOption> {
    variants(app)
        .0
        .into_iter()
        .map(|variant| option(variant, None, String::new(), false))
        .collect()
}

fn result_options(path: &str) -> Vec<SelectOption> {
    ["", "Open in editor", "Copy path", "Dismiss"]
        .iter()
        .map(|title| SelectOption {
            title: if title.is_empty() {
                path.to_owned()
            } else {
                (*title).to_owned()
            },
            description: None,
            category: "Written to".into(),
            keywords: String::new(),
            footer: String::new(),
            current: false,
        })
        .collect()
}

pub(crate) fn close_diff(app: &mut App) {
    if let Some(diff) = app.history.diff.take() {
        app.history
            .diff_marks
            .insert(app.location.directory.clone(), diff.marks);
    }
}

pub(crate) fn diff_notice(app: &mut App, message: &str) -> Next {
    toast(app, Variant::Info, None, message, 3000);
    Next::None
}

fn open_conversation(app: &mut App, path: &str, origin: Option<String>) -> Next {
    let origin = origin.or_else(|| {
        app.changes
            .iter()
            .rev()
            .find(|group| wire::field(group, "path") == Some(path))
            .and_then(|group| wire::field(group, "placementMessageID"))
            .map(str::to_owned)
    });
    let Some(origin) = origin else {
        return diff_notice(app, "No captured turn in this Session changed this file");
    };
    if !app
        .transcript
        .messages
        .iter()
        .any(|message| wire::field(message, "id") == Some(origin.as_str()))
    {
        return diff_notice(app, "That change is older than the loaded history");
    }
    close_diff(app);
    app.open_change_origin(&origin);
    Next::None
}

pub(crate) fn key(app: &mut App, key: Key, size: (usize, usize)) -> Next {
    if let Some(diff) = app.history.diff.as_mut() {
        return match diff.bound_key(&key, size, &app.keymap) {
            crate::diff::Outcome::None => Next::None,
            crate::diff::Outcome::Close => {
                close_diff(app);
                Next::None
            }
            crate::diff::Outcome::Copy(text) => Next::Clip(Clip {
                text,
                success: Some("Patch copied"),
                failure: "Could not copy the patch",
            }),
            crate::diff::Outcome::Open(path) => {
                if app.id.is_none() {
                    return diff_notice(app, "Open a Session to view files");
                }
                close_diff(app);
                crate::files::open_path(app, &path).map_or(Next::None, Next::Files)
            }
            crate::diff::Outcome::Conversation(path, origin) => {
                open_conversation(app, &path, origin)
            }
            crate::diff::Outcome::Notice(message) => diff_notice(app, message),
            crate::diff::Outcome::Reload => {
                let mode = diff.mode;
                app.history.load_diff(mode)
            }
            crate::diff::Outcome::Preference(name, value) => {
                if let Err(error) = app.settings.update(&["diffs", name], value) {
                    toast(
                        app,
                        Variant::Error,
                        Some("Could not save diff preference"),
                        &error,
                        5000,
                    );
                }
                Next::None
            }
        };
    }
    let Some(dialog) = app.history.dialog.take() else {
        return Next::None;
    };
    match dialog {
        Dialog::Timeline(mut select, message) => {
            let (options, targets) = timeline(app);
            let view = View::new(&options, &select.filter.text());
            let viewport = dialog::viewport(Layout::Dialog, size, &view);
            follow(&mut select, &view, viewport, |at| {
                targets[at].as_ref().map(|(id, _)| id.as_str()) == message.as_deref()
            });
            if matches!(key, Key::Ctrl('o' | 't'))
                && let Some((id, text)) = view
                    .order
                    .get(select.selected)
                    .and_then(|at| targets[*at].clone())
            {
                if key == Key::Ctrl('o') {
                    app.actions.fork = Some(crate::fork::Picker::Forking);
                    return Next::Act(actions::Next::Act(actions::Op::Fork(Some(id), Some(text))));
                }
                app.sheets.unit = Some(id);
                app.switch_view(crate::sheet::View::Timeline);
                return Next::None;
            }
            match select.bound_key(key, &app.keymap, &view, viewport) {
                Outcome::Close => {}
                Outcome::Submit(index) => match targets[index].clone() {
                    Some((id, text)) => {
                        app.history.dialog = Some(Dialog::Message(Select::default(), id, text));
                    }
                    None => {
                        let oldest = targets.iter().flatten().next().map(|(id, _)| id.clone());
                        app.history.dialog = Some(Dialog::Timeline(select, oldest));
                        return Next::Act(actions::Next::Older);
                    }
                },
                Outcome::None => {
                    let view = View::new(&options, &select.filter.text());
                    let target = view.order.get(select.selected).map(|at| &targets[*at]);
                    if let Some(Some((id, _))) = target {
                        crate::navigate::jumped(app);
                        app.transcript.anchor = Some(crate::transcript::Anchor {
                            id: id.clone(),
                            line: 0,
                        });
                    }
                    let message =
                        target.map_or(message, |target| target.as_ref().map(|(id, _)| id.clone()));
                    app.history.dialog = Some(Dialog::Timeline(select, message));
                }
            }
            Next::None
        }
        Dialog::Message(mut select, id, text) => {
            let options = message_options();
            let view = View::new(&options, &select.filter.text());
            let viewport = dialog::viewport(Layout::Dialog, size, &view);
            match select.bound_key(key, &app.keymap, &view, viewport) {
                Outcome::Close => Next::None,
                Outcome::Submit(index) => match MESSAGE_ACTIONS[index] {
                    "Copy message" | "Copy as markdown" => Next::Clip(Clip {
                        text,
                        success: None,
                        failure: "Failed to copy to clipboard",
                    }),
                    "Fork from here" => {
                        app.actions.fork = Some(crate::fork::Picker::Forking);
                        Next::Act(actions::Next::Act(actions::Op::Fork(Some(id), Some(text))))
                    }
                    "Revert to here" => Next::Act(crate::undo::open(app, id, text)),
                    "Jump to message" => {
                        crate::navigate::jumped_from_view(app);
                        app.transcript.anchor = Some(crate::transcript::Anchor { id, line: 0 });
                        app.navigation.aligned = None;
                        app.open_focus_sheet();
                        Next::None
                    }
                    _ => Next::None,
                },
                Outcome::None => {
                    app.history.dialog = Some(Dialog::Message(select, id, text));
                    Next::None
                }
            }
        }
        Dialog::Export(mut export) => {
            let order = [
                Field::Markdown,
                Field::Json,
                Field::Option,
                Field::Copy,
                Field::Export,
            ];
            match key {
                Key::Escape => return Next::None,
                Key::Tab => {
                    let at = order
                        .iter()
                        .position(|field| *field == export.active)
                        .unwrap_or_default();
                    export.active = order[(at + 1) % order.len()];
                }
                Key::Enter => match export.active {
                    Field::Markdown => export.json = false,
                    Field::Json => export.json = true,
                    Field::Option if export.json => export.debug = !export.debug,
                    Field::Option => export.thinking = !export.thinking,
                    Field::Copy | Field::Export => {
                        return reading(
                            app,
                            Purpose::Export {
                                json: export.json,
                                thinking: export.thinking,
                                copy: export.active == Field::Copy,
                            },
                        );
                    }
                },
                _ => {}
            }
            app.history.dialog = Some(Dialog::Export(export));
            Next::None
        }
        Dialog::Result(mut select, path) => {
            let options = result_options(&path);
            let view = View::new(&options, &select.filter.text());
            let viewport = dialog::viewport(Layout::Dialog, size, &view);
            match select.bound_key(key, &app.keymap, &view, viewport) {
                Outcome::Close => Next::None,
                Outcome::Submit(1) => {
                    open(&path);
                    app.history.dialog = Some(Dialog::Result(select, path));
                    Next::None
                }
                Outcome::Submit(2) => {
                    app.history.dialog = Some(Dialog::Result(select, path.clone()));
                    Next::Clip(Clip {
                        text: path,
                        success: None,
                        failure: "Failed to copy to clipboard",
                    })
                }
                Outcome::Submit(3) => Next::None,
                _ => {
                    app.history.dialog = Some(Dialog::Result(select, path));
                    Next::None
                }
            }
        }
        Dialog::Themes(mut select, fresh) => {
            let options = theme_options(app);
            let view = View::new(&options, &select.filter.text());
            let viewport = dialog::viewport(Layout::Dialog, size, &view);
            if fresh {
                select.offset = centered(select.selected, options.len(), viewport);
            }
            let key = match key {
                Key::Left => Key::Up,
                Key::Right => Key::Down,
                key => key,
            };
            let before = select.filter.text().clone();
            match select.bound_key(key, &app.keymap, &view, viewport) {
                Outcome::Close => {
                    app.history.preview = None;
                    Next::None
                }
                Outcome::Submit(index) => {
                    app.history.preview = None;
                    if app
                        .settings
                        .update(&["theme", "name"], json!(options[index].title))
                        .is_err()
                    {
                        toast(
                            app,
                            Variant::Error,
                            None,
                            "Failed to update CLI config",
                            5000,
                        );
                    }
                    Next::None
                }
                Outcome::None => {
                    let view = View::new(&options, &select.filter.text());
                    app.history.preview = if select.filter.text() != before {
                        (!select.filter.text().is_empty())
                            .then(|| view.order.first().map(|at| options[*at].title.clone()))
                            .flatten()
                    } else {
                        view.order
                            .get(select.selected)
                            .map(|at| options[*at].title.clone())
                            .or(app.history.preview.take())
                    };
                    app.history.dialog = Some(Dialog::Themes(select, false));
                    Next::None
                }
            }
        }
        Dialog::Variants(mut select) => {
            let options = variant_options(app);
            let (_, current) = variants(app);
            let model = selection(app);
            let mut input = json!({"providerID": model["providerID"], "modelID": model["modelID"]});
            if let Some(profile) = model["profile"].as_str() {
                input["profile"] = json!(profile);
            }
            if key == Key::Ctrl('u') && current.is_some() {
                crate::cycle::select(app, &input, Some(None));
                return Next::None;
            }
            if key == Key::Ctrl('t') && !options.is_empty() {
                crate::cycle::variant(app);
                return Next::None;
            }
            let view = View::new(&options, &select.filter.text());
            let viewport = variant_viewport(size, &view);
            match select.bound_key(key, &app.keymap, &view, viewport) {
                Outcome::Close => {}
                Outcome::Submit(index) => {
                    crate::cycle::select(app, &input, Some(Some(options[index].title.clone())));
                }
                Outcome::None => app.history.dialog = Some(Dialog::Variants(select)),
            }
            Next::None
        }
    }
}

fn open(path: &str) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(opener)
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

async fn call(
    client: &Client,
    operation: &'static str,
    scope: Scope,
    request: Value,
) -> Result<Value, String> {
    let result = compio::time::timeout(
        Duration::from_secs(10),
        client.call(operation, scope, wire::encode(request)),
    )
    .await
    .map_err(|_| format!("{operation} timed out"))?
    .map_err(actions::failure)?;
    wire::decode(result).map_err(|error| error.to_string())
}

pub(crate) async fn perform(
    client: &Client,
    location: &Location,
    session: Option<String>,
    mut op: Op,
) -> Done {
    if let Op::Private(job) = &mut op {
        let result = job
            .prepare(client, location, session.as_deref())
            .await
            .map(|()| Value::Null)
            .map_err(|e| e.to_string());
        return Done {
            op,
            session,
            result,
        };
    }
    let result = match (&op, session.as_deref()) {
        (
            Op::Diff {
                mode: "turn" | "captured",
                ..
            },
            Some(id),
        ) => crate::session::captured_changes(client, id)
            .await
            .map(|groups| json!({"data": groups}))
            .map_err(|error| error.to_string()),
        (
            Op::Diff {
                mode: "turn" | "captured",
                ..
            },
            None,
        ) => Ok(json!({"data": []})),
        (Op::Diff { mode, .. }, _) => {
            call(
                client,
                "vcs.diff",
                Scope::Location(location.clone()),
                json!({"query": {"mode": mode, "context": 12}}),
            )
            .await
        }
        (Op::Transcript(purpose), Some(id)) => transcript(client, id, *purpose)
            .await
            .map_err(|error| error.to_string()),
        (Op::Daybreak(daybreak), Some(id)) => {
            call(
                client,
                "session.daybreak.set",
                Scope::Session(id.into()),
                json!({"params": {"sessionID": id}, "payload": {"daybreak": daybreak}}),
            )
            .await
        }
        _ => Err("No session is open".into()),
    };
    Done {
        op,
        session,
        result,
    }
}

pub(crate) fn settle(app: &mut App, done: Done) -> Option<Clip> {
    let current = done.session.is_none() || done.session == app.id;
    match (done.op, done.result) {
        (Op::Private(job), result) => job.settle(app, result),
        (Op::Diff { mode, request }, result) => {
            if current
                && app.history.diff_request == request
                && let Some(diff) = app.history.diff.as_mut()
                && diff.mode == mode
            {
                diff.loaded(result);
            }
            None
        }
        (Op::Daybreak(value), Ok(_)) => {
            if current {
                app.transcript.info["daybreak"] = value.clone();
            }
            toast(app, Variant::Success, None, daybreak_success(&value), 3000);
            None
        }
        (Op::Daybreak(_), Err(error)) => {
            toast(
                app,
                Variant::Error,
                Some("Failed to change Daybreak"),
                error,
                5000,
            );
            None
        }
        (Op::Transcript(Purpose::Copy), Ok(value)) if current => Some(Clip {
            text: owned(value)?,
            success: Some("Session transcript copied to clipboard!"),
            failure: "Failed to copy session transcript",
        }),
        (Op::Transcript(Purpose::Copy), result) => {
            failed(app, "Failed to copy session transcript", result);
            None
        }
        (Op::Transcript(Purpose::Export { copy: true, .. }), Ok(value)) if current => Some(Clip {
            text: owned(value)?,
            success: Some("Copied to clipboard"),
            failure: "Failed to export session",
        }),
        (Op::Transcript(Purpose::Export { copy: false, .. }), Ok(value)) => {
            let path = owned(value)?;
            if current {
                app.history.dialog = Some(Dialog::Result(Select::default(), path));
            } else {
                toast(app, Variant::Success, Some("Export complete"), path, 5000);
            }
            None
        }
        (Op::Transcript(Purpose::Export { .. }), result) => {
            failed(app, "Failed to export session", result);
            None
        }
    }
}

fn owned(value: Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text),
        _ => None,
    }
}

fn failed(app: &mut App, title: &'static str, result: Result<Value, String>) {
    let reason = result
        .err()
        .unwrap_or_else(|| "Another Session was opened in the meantime".into());
    toast(app, Variant::Error, Some(title), reason, 5000);
}

/// The text for the clipboard, or the path of the written file.
async fn transcript(client: &Client, session: &str, purpose: Purpose) -> std::io::Result<Value> {
    let markdown = |thinking| Format::Markdown {
        thinking,
        offset: crate::fork::local_offset(crate::session::epoch_millis() as i64),
    };
    let (format, copy) = match purpose {
        Purpose::Copy => (markdown(true), true),
        Purpose::Export {
            json: true, copy, ..
        } => (Format::Json, copy),
        Purpose::Export { thinking, copy, .. } => (markdown(thinking), copy),
    };
    if copy {
        export::copy(client, session, format).await
    } else {
        export::save(client, session, format).await
    }
    .map(Value::String)
}

/// Says that the whole Session is read, which takes a while for a long one.
fn reading(app: &mut App, purpose: Purpose) -> Next {
    toast(app, Variant::Info, None, "Reading the whole Session…", 5000);
    Next::Op(Op::Transcript(purpose))
}

pub(crate) fn copied(app: &mut App, clip: &Clip, result: std::io::Result<()>) {
    app.actions.toast = Some(actions::clipboard_feedback(
        result,
        clip.success,
        Some(clip.failure),
    ));
}

pub(crate) fn overlay(app: &App, frame: &mut Frame, size: (usize, usize)) {
    if let Some(diff) = &app.history.diff {
        *frame = diff.render_with_keys(size, theme(app), &app.keymap);
        return;
    }
    let Some(dialog) = &app.history.dialog else {
        return;
    };
    let panel = match dialog {
        Dialog::Timeline(select, message) => {
            let (options, targets) = timeline(app);
            let select = followed(select, &options, size, |at| {
                targets[at].as_ref().map(|(id, _)| id.as_str()) == message.as_deref()
            });
            panel(
                "Prompt map · loaded prompts",
                &select,
                &options,
                size,
                &[],
                &[("Fork conversation", "ctrl+o"), ("Timeline", "ctrl+t")],
            )
            .paged(size)
        }
        Dialog::Message(select, ..) => panel(
            "Message actions",
            select,
            &message_options(),
            size,
            &[],
            &[],
        ),
        Dialog::Export(export) => export_panel(export, size),
        Dialog::Result(select, path) => panel(
            "Export complete",
            select,
            &result_options(path),
            size,
            &[0],
            &[],
        ),
        Dialog::Themes(select, fresh) => {
            let options = theme_options(app);
            let mut select = select.clone();
            if *fresh {
                let view = View::new(&options, &select.filter.text());
                select.offset = centered(
                    select.selected,
                    options.len(),
                    dialog::viewport(Layout::Dialog, size, &view),
                );
            }
            panel(
                "Select theme",
                &select,
                &options,
                size,
                &[],
                &[("", "←/→ preview")],
            )
        }
        Dialog::Variants(select) => {
            let (list, current) = variants(app);
            let connected = current
                .as_ref()
                .and_then(|current| list.iter().position(|item| item == current))
                .into_iter()
                .collect::<Vec<_>>();
            let options = variant_options(app);
            let view = View::new(&options, &select.filter.text());
            variant_panel(
                select,
                &options,
                &view,
                size,
                &connected,
                (current.is_some(), !options.is_empty()),
            )
        }
    };
    dialog::overlay(frame, panel);
}

pub(crate) fn panel(
    title: &str,
    select: &Select,
    options: &[SelectOption],
    size: (usize, usize),
    connected: &[usize],
    hints: &[(&str, &str)],
) -> Panel {
    let view = View::new(options, &select.filter.text());
    let mut panel = dialog::select_panel(title, select, options, &view, size, Layout::Dialog);
    let viewport = dialog::viewport(Layout::Dialog, size, &view);
    if !view.order.is_empty() && !connected.is_empty() {
        let heading = view.categories.iter().any(|category| !category.is_empty());
        for (row, index) in view.order.iter().enumerate().skip(select.offset) {
            let row = row - select.offset + if heading { 3 } else { 0 };
            if row >= viewport || !connected.contains(index) {
                continue;
            }
            let Some(line) = panel.lines.get_mut(dialog::LIST_TOP + row) else {
                continue;
            };
            let active = view.order.get(select.selected) == Some(index);
            let fg = SUCCESS;
            let bg = if active { SELECTED } else { PANEL };
            let mut cells = terminal::cells(line, panel.width);
            if let Some(cell) = cells.get_mut(3) {
                *cell = (style(fg, bg, false), "✓".into());
            }
            *line = rebuild(cells);
        }
    }
    if !hints.is_empty() {
        let raised = hints.iter().any(|(label, _)| label.is_empty());
        let row = dialog::LIST_TOP + viewport + usize::from(!raised);
        for _ in 0..3 {
            if panel.lines.len() < size.1 {
                panel.lines.push(dialog::row(panel.width, Vec::new()));
            }
        }
        if row < panel.lines.len() {
            panel.lines[row] = hint_row(panel.width, hints);
        }
    }
    panel.centered(size)
}

pub(crate) fn variant_list_top(size: (usize, usize)) -> usize {
    if size.1 < 16 { 2 } else { dialog::LIST_TOP }
}

pub(crate) fn variant_viewport(size: (usize, usize), view: &View) -> usize {
    if size.1 < 16 {
        dialog::bounded_height(size.1, size.1)
            .saturating_sub(variant_list_top(size) + 1)
            .min(view.order.len().max(1))
    } else {
        dialog::dialog_viewport(size, view)
    }
}

pub(crate) fn variant_panel(
    select: &Select,
    options: &[SelectOption],
    view: &View,
    size: (usize, usize),
    checked: &[usize],
    actions: (bool, bool),
) -> Panel {
    let compact = size.1 < 16;
    let viewport = variant_viewport(size, view);
    let layout_size = if compact {
        (size.0, (viewport + 6) * 2)
    } else {
        size
    };
    let mut select = select.clone();
    select.move_to(select.selected, view, viewport, false);
    let mut panel = dialog::select_panel(
        "Select variant",
        &select,
        options,
        view,
        layout_size,
        Layout::Dialog,
    );
    let focused = view.order.get(select.selected).copied();
    for (row, line) in panel.lines.iter_mut().enumerate().skip(dialog::LIST_TOP) {
        let Some(index) = select.hit(view, row, viewport) else {
            continue;
        };
        if !checked.contains(&index) {
            continue;
        }
        let mut cells = terminal::cells(line, panel.width);
        if let Some(cell) = cells.get_mut(3) {
            *cell = (
                style(
                    SUCCESS,
                    if focused == Some(index) {
                        SELECTED
                    } else {
                        PANEL
                    },
                    false,
                ),
                "✓".into(),
            );
        }
        *line = rebuild(cells);
    }
    if compact {
        panel.lines = panel
            .lines
            .into_iter()
            .enumerate()
            .filter_map(|(index, line)| {
                (index == 2
                    || index == 5
                    || (dialog::LIST_TOP..dialog::LIST_TOP + viewport).contains(&index))
                .then_some(line)
            })
            .take(dialog::bounded_height(size.1, size.1))
            .collect();
        panel.y = 0;
        panel.cursor = panel
            .cursor
            .map(|(column, _)| (column, 1))
            .filter(|_| panel.lines.len() >= 2);
    }
    let hints: &[(&str, &str)] = match actions {
        (true, true) => &[("ctrl+u", "Clear selection"), ("⌃t", "cycle")],
        (true, false) => &[("ctrl+u", "Clear selection")],
        (false, true) => &[("⌃t", "cycle")],
        (false, false) => &[],
    };
    if !hints.is_empty() {
        if !compact {
            for _ in 0..3 {
                if panel.lines.len() < size.1 {
                    panel.lines.push(dialog::row(panel.width, Vec::new()));
                }
            }
            if let Some(line) = panel.lines.get_mut(dialog::LIST_TOP + viewport + 1) {
                *line = hint_row(panel.width, hints);
            }
        } else if panel.lines.len() < dialog::bounded_height(size.1, size.1) {
            panel.lines.push(hint_row(panel.width, hints));
        }
    }
    panel.centered(size)
}

fn hint_row(width: usize, hints: &[(&str, &str)]) -> terminal::Line {
    let mut cells = Vec::new();
    let mut at = 6;
    for (label, text) in hints {
        if !label.is_empty() {
            cells.push((at, (*label).to_owned(), style(TEXT, PANEL, false)));
            at += terminal::cell_width(label) + 1;
        }
        cells.push((at, (*text).to_owned(), style(SUBDUED, PANEL, false)));
        at += terminal::cell_width(text) + 2;
    }
    dialog::row(width, cells)
}

fn rebuild(cells: Vec<(crate::style::ContentStyle, String)>) -> terminal::Line {
    let mut spans: Vec<(crate::style::ContentStyle, String)> = Vec::new();
    for (style, text) in cells {
        match spans.last_mut() {
            Some((last, value)) if *last == style => value.push_str(&text),
            _ => spans.push((style, text)),
        }
    }
    let mut line = terminal::Line::new(
        spans
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<String>(),
        terminal::Ink::Composer,
    );
    line.spans = spans;
    line
}

fn export_panel(export: &Export, size: (usize, usize)) -> Panel {
    let panel = dialog::bounded_width(size.0, dialog::PANEL_WIDTH);
    let blank = || dialog::row(panel, Vec::new());
    let field = |active: bool, selected: bool| {
        if active || selected {
            dialog::INFO
        } else {
            QUIET
        }
    };
    let format = |json: bool, at: usize| {
        let fg = field(
            export.active == if json { Field::Json } else { Field::Markdown },
            export.json == json,
        );
        let mark = if export.json == json { "◉" } else { "○" };
        let label = if json { "JSON" } else { "Markdown" };
        (at, format!("{mark} {label}"), style(fg, PANEL, false))
    };
    let (checked, label) = if export.json {
        (export.debug, "Events (debug)")
    } else {
        (export.thinking, "Include thinking")
    };
    let option = style(field(export.active == Field::Option, checked), PANEL, false);
    let primary = export.active == Field::Export;
    let right = panel.saturating_sub(2);
    let export_at = right.saturating_sub(14);
    let copy_at = export_at.saturating_sub(13);
    let lines = vec![
        blank(),
        dialog::row(
            panel,
            vec![
                (2, "Export session".into(), style(TEXT, PANEL, true)),
                (
                    right.saturating_sub(3),
                    "esc".into(),
                    style(SUBDUED, PANEL, false),
                ),
            ],
        ),
        blank(),
        dialog::row(
            panel,
            vec![
                (2, "Export as:".into(), style(TEXT, PANEL, false)),
                format(false, 14),
                format(true, 27),
            ],
        ),
        blank(),
        dialog::row(
            panel,
            vec![
                (2, if checked { "[x]" } else { "[ ]" }.into(), option),
                (6, label.into(), option),
            ],
        ),
        blank(),
        dialog::row(
            panel,
            vec![
                (copy_at, "    Copy    ".into(), style(TEXT, OVERLAY, false)),
                (
                    export_at,
                    "    Export    ".into(),
                    if primary {
                        style(dialog::INFO, SELECTED, false)
                    } else {
                        style(TEXT, PANEL, false)
                    },
                ),
            ],
        ),
        blank(),
    ];
    let (x, y) = dialog::centered_origin(size, panel, lines.len());
    Panel {
        x,
        y,
        width: panel,
        lines,
        cursor: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        launch::Selection,
        testing::{compare, encode, fixture},
        view,
    };

    fn timeline_open(app: &App) -> bool {
        matches!(app.history.dialog, Some(Dialog::Timeline(..)))
    }

    fn app(variants: Value, extra: Value) -> App {
        let mut app = App::new(
            Location {
                directory: "/tmp/ycoding/palette-keyboard".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_palette_keyboard".into()),
        );
        app.online = true;
        app.fresh = true;
        app.transcript.zone = Some(0);
        app.transcript.info = json!({
            "id": "ses_palette_keyboard",
            "title": "Palette keyboard",
            "agent": "build",
            "model": {"providerID": "test", "id": "test-model"},
            "cost": 0,
            "time": {"created": 1, "updated": 2},
        });
        if let Some(object) = extra.as_object() {
            for (key, value) in object {
                app.transcript.info[key] = value.clone();
            }
        }
        app.models = vec![
            json!({"providerID": "test", "id": "test-model", "modelID": "test-model", "name": "Test Model", "enabled": true, "variants": variants}),
        ];
        app.agents =
            vec![json!({"id": "build", "name": "Build", "mode": "primary", "hidden": false})];
        app.branch = Some("main".into());
        app.autonomy = json!({
            "mode": "normal", "permissions": "manual", "guardrails": "manual", "answers": "manual",
            "effective": {"permissions": "manual", "guardrails": "manual", "answers": "manual", "inherited": {}, "deferred": false, "guardrailsEnabled": true},
        });
        app.transcript.messages = vec![
            json!({"id": "msg_user_1", "type": "user", "text": "Plan the rail\nwith sections", "time": {"created": 1_700_000_000_000_i64, "consumed": 1_700_000_000_001_i64}}),
            json!({"id": "msg_asst_1", "type": "assistant", "agent": "build", "model": {"providerID": "test", "id": "test-model"}, "content": [{"type": "text", "text": "Done"}], "time": {"created": 1_700_000_001_000_i64, "completed": 1_700_000_002_000_i64}}),
            json!({"id": "msg_user_2", "type": "user", "text": "Now ship it", "time": {"created": 1_700_003_600_000_i64, "consumed": 1_700_003_600_001_i64}}),
        ];
        app
    }

    fn plain() -> App {
        app(json!([]), json!({}))
    }

    fn keys(app: &mut App, keys: &[Key], size: (usize, usize)) {
        if keys.first() == Some(&Key::Char('/')) && !app.sheets.composing {
            assert_eq!(app.press(Key::Char('i'), size), None);
        }
        for key in keys {
            app.press(key.clone(), size);
        }
    }

    fn slash(app: &mut App, name: &str, size: (usize, usize)) {
        act(app, &format!("/{name}"), size);
    }

    fn render(app: &App, size: (usize, usize)) -> String {
        let mut frame = view::session_frame(app, size, "local", None, 0);
        overlay(app, &mut frame, size);
        actions::overlay(app, &mut frame, size);
        crate::actions::present_toast(app.actions.toast.as_ref(), &mut frame, size);
        crate::theme::apply(&mut frame, theme(app));
        encode(&frame, (0, 0, size.0, size.1))
    }

    fn check(name: &str, app: &App, size: (usize, usize)) -> Option<String> {
        let name = format!("history-{name}-{}x{}", size.0, size.1);
        compare(
            &name,
            &fixture(&format!("{name}.panel")),
            &render(app, size),
        )
    }

    #[test]
    fn history_export_centers_the_complete_dialog() {
        let export = Export {
            json: false,
            thinking: false,
            debug: false,
            active: Field::Export,
        };
        let panel = export_panel(&export, (80, 24));
        assert_eq!(
            (panel.x, panel.y, panel.width, panel.lines.len()),
            (1, 8, 78, 9)
        );
        assert!(
            panel
                .lines
                .iter()
                .any(|line| line.text.contains("Export session"))
        );
    }

    #[test]
    fn history_dialogs_retain_navigation_and_export_choices() {
        let mut failures = Vec::new();
        let wide = (110, 50);
        for size in [wide, (80, 24)] {
            for name in ["timeline", "export", "themes"] {
                let mut app = plain();
                slash(&mut app, name, size);
                let label = match name {
                    "timeline" => "Prompt map",
                    "export" => "Export session",
                    _ => "Select theme",
                };
                assert!(render(&app, size).contains(label));
            }
            let mut app = app(json!([{"id": "low"}, {"id": "high"}]), json!({}));
            slash(&mut app, "variants", size);
            assert!(render(&app, size).contains("Select variant"));
        }
        let cases: Vec<(&str, &str, Vec<Key>)> = vec![
            ("timeline-down", "timeline", vec![Key::Down]),
            ("timeline-message", "timeline", vec![Key::Enter]),
            ("export-tab", "export", vec![Key::Tab]),
            ("export-json", "export", vec![Key::Tab, Key::Enter]),
            (
                "export-debug",
                "export",
                vec![Key::Tab, Key::Enter, Key::Tab, Key::Enter],
            ),
            (
                "export-thinking",
                "export",
                vec![Key::Tab, Key::Tab, Key::Enter],
            ),
            (
                "export-button",
                "export",
                vec![Key::Tab, Key::Tab, Key::Tab, Key::Tab],
            ),
            ("variants-none", "variants", vec![]),
            ("daybreak-none", "daybreak", vec![]),
        ];
        for (name, command, steps) in cases {
            let mut app = plain();
            slash(&mut app, command, wide);
            keys(&mut app, &steps, wide);
            if command == "export" {
                let Some(Dialog::Export(export)) = app.history.dialog else {
                    panic!("export dialog unexpectedly closed");
                };
                match name {
                    "export-tab" => assert!(export.active == Field::Json),
                    "export-json" => assert!(export.json),
                    "export-debug" => assert!(export.json && export.debug),
                    "export-thinking" => assert!(!export.thinking),
                    "export-button" => assert!(export.active == Field::Export),
                    _ => unreachable!(),
                }
            } else {
                let label = match command {
                    "timeline" if name == "timeline-message" => "Message actions",
                    "timeline" => "Prompt map",
                    "variants" => "No variants available",
                    _ => "/daybreak",
                };
                assert!(render(&app, wide).contains(label));
            }
        }
        let mut filtered = plain();
        slash(&mut filtered, "themes", wide);
        keys(
            &mut filtered,
            &"one".chars().map(Key::Char).collect::<Vec<_>>(),
            wide,
        );
        assert!(render(&filtered, wide).contains("Select theme"));
        assert!(render(&filtered, wide).contains("one"));
        let mut timeline = plain();
        slash(&mut timeline, "timeline", wide);
        keys(
            &mut timeline,
            &"ship".chars().map(Key::Char).collect::<Vec<_>>(),
            wide,
        );
        assert_eq!(
            timeline
                .transcript
                .anchor
                .as_ref()
                .map(|anchor| anchor.id.as_str()),
            Some("msg_user_2")
        );
        let text = render(&timeline, wide);
        assert!(text.contains("Prompt map · loaded prompts"));
        assert!(text.contains("|     ▌  ship"), "{text}");
        let mut themed = plain();
        slash(&mut themed, "themes", wide);
        themed.press(Key::Down, wide);
        assert_eq!(theme(&themed), "zenburn");
        themed.press(Key::Escape, wide);
        assert_eq!(theme(&themed), "ycoding");
        let mut app = app(
            json!([{"id": "low"}, {"id": "high"}]),
            json!({"model": {"providerID": "test", "id": "test-model", "variant": "high"}}),
        );
        slash(&mut app, "variants", wide);
        assert!(render(&app, wide).contains("Select variant"));
        let mut app = plain();
        keys(
            &mut app,
            &"/daybreak green".chars().map(Key::Char).collect::<Vec<_>>(),
            wide,
        );
        app.press(Key::Enter, wide);
        failures.extend(check("daybreak-bad", &app, wide));
        let mut app = plain();
        slash(&mut app, "copy", wide);
        let clip = settle(
            &mut app,
            Done {
                op: Op::Transcript(Purpose::Copy),
                session: Some("ses_palette_keyboard".into()),
                result: Ok(json!("# Palette keyboard\n")),
            },
        )
        .unwrap();
        copied(&mut app, &clip, Ok(()));
        failures.extend(check("copy", &app, wide));
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    fn act(app: &mut App, text: &str, size: (usize, usize)) {
        keys(app, &text.chars().map(Key::Char).collect::<Vec<_>>(), size);
        app.press(Key::Enter, size);
    }

    #[test]
    fn variant_dialog_cycles_and_clears_selection() {
        let size = (100, 30);
        let mut app = app(
            json!(["low", "medium", "high", "xhigh"]),
            json!({"model":{"providerID":"test","id":"test-model","variant":"low"}}),
        );
        app.actions.models = Some(crate::cycle::Preference::default());
        slash(&mut app, "variants", size);
        let text = render(&app, size);
        assert!(
            text.contains("✓") && text.contains("Clear selection") && text.contains("cycle"),
            "{text}"
        );
        app.press(Key::Ctrl('t'), size);
        assert_eq!(app.preferred_models[&app.id]["variant"], "medium");
        slash(&mut app, "variants", size);
        app.press(Key::Ctrl('u'), size);
        assert!(app.preferred_models[&app.id].get("variant").is_none());
    }

    #[test]
    fn palette_rows_follow_the_bun_catalog() {
        let bun = fixture("palette-catalog-session.tsv");
        let app = app(json!([{"id": "low"}]), json!({}));
        let (options, commands) = crate::palette::options(&app);
        for command in [
            Command::Timeline,
            Command::Daybreak,
            Command::Thinking,
            Command::Copy,
            Command::Export,
            Command::Themes,
            Command::Diff,
        ] {
            let at = commands.iter().position(|item| *item == command).unwrap();
            let option = &options[at];
            let row = bun
                .lines()
                .map(|line| line.split('\t').collect::<Vec<_>>())
                .find(|cells| cells[1] == option.title)
                .unwrap_or_else(|| panic!("{} is not in the Bun catalog", option.title));
            assert_eq!(row[0], option.category, "{}", option.title);
            assert_eq!(row[3], option.footer, "{}", option.title);
            assert_eq!(row[4], option.keywords, "{}", option.title);
        }
        assert!(commands.contains(&Command::Variants));
        let (_, commands) = crate::palette::options(&plain());
        assert!(!commands.contains(&Command::Variants));
        assert_eq!(
            crate::palette::slash(&plain(), "toggle-thinking"),
            Some(Command::Thinking)
        );
    }

    #[test]
    fn thinking_and_theme_choices_persist_to_the_cli_config() {
        let directory = std::env::temp_dir().join(format!(
            "ycoding-tui-history-settings-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let file = directory.join("cli.json");
        std::fs::write(&file, "{\n  // mine\n  \"session\": {},\n}\n").unwrap();
        let size = (110, 50);
        let mut app = plain();
        app.apply_settings(crate::settings::Settings::read(Some(file.clone())));
        assert_eq!(
            crate::palette::options(&app)
                .0
                .iter()
                .filter(|option| option.title == "Collapse thinking")
                .count(),
            1
        );
        act(&mut app, "/thinking", size);
        assert!(app.settings.thinking_hidden());
        assert_eq!(
            title(&app, Command::Thinking).as_deref(),
            Some("Expand thinking")
        );
        slash(&mut app, "themes", size);
        keys(
            &mut app,
            &"one-dark-pro".chars().map(Key::Char).collect::<Vec<_>>(),
            size,
        );
        assert_eq!(theme(&app), "one-dark-pro");
        app.press(Key::Enter, size);
        assert_eq!(app.settings.theme_name(), "one-dark-pro");
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains("// mine"));
        assert!(saved.contains("\"thinking\": \"hide\""));
        assert!(saved.contains("\"name\": \"one-dark-pro\""));
        let reopened = crate::settings::Settings::read(Some(file.clone()));
        assert!(reopened.thinking_hidden());
        assert_eq!(reopened.theme_name(), "one-dark-pro");
        let frame = view::frame(&app, size);
        let ycoding = Some(Color::Rgb {
            r: 16,
            g: 19,
            b: 27,
        });
        assert!(frame.lines.iter().all(|line| {
            line.spans
                .iter()
                .all(|(style, _)| style.background_color != ycoding)
        }));
        std::fs::write(&file, "{ \"session\": ").unwrap();
        let mut broken = plain();
        broken.apply_settings(crate::settings::Settings::read(Some(file.clone())));
        act(&mut broken, "/thinking", size);
        let toast = broken.actions.toast.as_ref().unwrap();
        assert_eq!(toast.variant, Variant::Error);
        assert_eq!(toast.message, "Failed to update CLI config");
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn daybreak_plans_cycle_and_reject_like_bun() {
        let blue = vec!["daybreak_blue".to_owned()];
        let both = vec!["daybreak_blue".to_owned(), "daybreak_red".to_owned()];
        assert_eq!(plan(None, &blue, None), Ok(json!("daybreak_blue")));
        assert_eq!(
            plan(Some("daybreak_blue"), &both, None),
            Ok(json!("daybreak_red"))
        );
        assert_eq!(plan(Some("daybreak_blue"), &blue, None), Ok(Value::Null));
        assert_eq!(plan(Some("daybreak_red"), &both, None), Ok(Value::Null));
        assert_eq!(plan(None, &[], Some("off")), Ok(Value::Null));
        assert_eq!(
            plan(None, &[], None),
            Err("Daybreak is not available for this model".into())
        );
        assert_eq!(
            plan(None, &blue, Some("red")),
            Err("Daybreak red is not available for this model".into())
        );
        assert_eq!(
            plan(None, &blue, Some("green")),
            Err("Daybreak accepts blue, red, or off".into())
        );
        let size = (110, 50);
        let mut app = app(json!([]), json!({}));
        app.models[0]["daybreak"] = json!(["daybreak_blue"]);
        assert!(matches!(
            run(&mut app, Command::Daybreak),
            Next::Op(Op::Daybreak(value)) if value == json!("daybreak_blue")
        ));
        keys(
            &mut app,
            &"/daybreak ".chars().map(Key::Char).collect::<Vec<_>>(),
            size,
        );
        assert!(submit(&mut app).is_some());
        assert_eq!(app.draft.text(), "");
        settle(
            &mut app,
            Done {
                op: Op::Daybreak(json!("daybreak_blue")),
                session: Some("ses_palette_keyboard".into()),
                result: Ok(json!({})),
            },
        );
        assert_eq!(app.transcript.info["daybreak"], "daybreak_blue");
        assert_eq!(
            app.actions.toast.as_ref().unwrap().message,
            "Daybreak blue enabled"
        );
        assert_eq!(
            title(&app, Command::Daybreak).as_deref(),
            Some("Daybreak: blue (cycle off→blue→red, /daybreak blue|red|off)")
        );
    }

    fn page(rows: &[(&str, &str, bool)], messages: Value, after: Option<&str>) -> Value {
        let mut data = json!({
            "sourceEpoch": "epoch_fixture",
            "session": {
                "id": "ses_palette_keyboard", "projectID": "prj_test", "title": "Palette keyboard", "scope": "bound",
                "location": {"directory": "/workspace/project"}, "time": {"created": 1, "updated": 2},
                "cost": 0, "tokens": {"input": 0, "output": 0, "reasoning": 0, "cache": {"read": 0, "write": 0}}
            },
            "messages": messages,
            "watermark": {"type": "log.synced", "aggregateID": "ses_palette_keyboard", "seq": 9},
            "outline": rows.iter().map(|(id, revision, shortened)| json!({
                "messageID": id, "revision": revision, "shortened": shortened
            })).collect::<Vec<_>>(),
        });
        if let Some(after) = after {
            data["after"] = json!(after);
        }
        json!({"data": data})
    }

    fn user(id: &str, text: &str) -> Value {
        json!({"id": id, "type": "user", "time": {"created": 1}, "text": text})
    }

    fn part(id: &str, revision: &str, text: &str, offset: u64, next: Option<u64>) -> Value {
        let mut slice =
            json!({"text": text, "offset": offset, "total": 1_000, "revision": revision});
        if let Some(next) = next {
            slice["next"] = json!(next);
        }
        json!({"data": user(id, ""), "slice": slice})
    }

    async fn exported(purpose: Purpose, replies: Vec<Value>) -> (Done, Vec<(String, Value)>) {
        exported_by(crate::testing::peer().await, purpose, replies).await
    }

    async fn exported_by(
        (client, mut peer): (Client, crate::testing::Peer),
        purpose: Purpose,
        replies: Vec<Value>,
    ) -> (Done, Vec<(String, Value)>) {
        let app = plain();
        let mut asked = Vec::new();
        let done = {
            let answers = async {
                for reply in replies {
                    asked.push(peer.answer(reply).await);
                }
            };
            let work = perform(
                &client,
                &app.location,
                app.id.clone(),
                Op::Transcript(purpose),
            );
            futures_util::join!(work, answers).0
        };
        let _ = client.shutdown().await;
        (done, asked)
    }

    #[compio::test]
    async fn an_export_reads_every_page_and_puts_a_large_message_together() {
        let large = user("msg_2", "The whole large text");
        let whole = large.to_string();
        let (start, end) = whole.split_at(30);
        let last = |text| user("msg_3", text);
        let first = [("msg_1", "a", false), ("msg_2", "b", true)];
        let (done, asked) = exported(
            Purpose::Export {
                json: true,
                thinking: true,
                copy: false,
            },
            vec![
                page(
                    &[("msg_1", "a", false), ("msg_2", "b", false)],
                    json!([]),
                    Some("c2"),
                ),
                page(&[("msg_3", "c", false)], json!([]), None),
                page(
                    &first,
                    json!([user("msg_1", "First"), user("msg_2", "The whole…")]),
                    Some("c2"),
                ),
                part("msg_2", "b", start, 0, Some(30)),
                part("msg_2", "b", end, 30, None),
                page(
                    &[("msg_3", "d", false), ("msg_4", "e", false)],
                    json!([
                        last("Still growing"),
                        user("msg_4", "Sent after the export began")
                    ]),
                    None,
                ),
            ],
        )
        .await;
        let path = done.result.unwrap();
        let path = std::path::Path::new(path.as_str().unwrap());
        let written = std::fs::read_to_string(path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::remove_file(path).unwrap();
        let written: Value = serde_json::from_str(&written).unwrap();
        assert_eq!(written["info"]["title"], "Palette keyboard");
        assert_eq!(
            written["messages"],
            json!([user("msg_1", "First"), large, last("Still growing")])
        );
        let names = asked
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>();
        let (snapshot, message) = ("session.snapshot", "session.message");
        assert_eq!(
            names,
            [snapshot, snapshot, snapshot, message, message, snapshot]
        );
        assert_eq!(asked[0].1["query"]["bodies"], false);
        assert_eq!(asked[1].1["query"]["after"], "c2");
        assert_eq!(asked[2].1["query"]["maxBytes"], 4 * 1024 * 1024);
        assert_eq!(asked[4].1["query"]["offset"], 30);
    }

    #[compio::test]
    async fn a_copy_holds_one_version_when_an_earlier_message_changes_while_it_is_read() {
        let outline = |first| {
            page(
                &[("msg_1", first, false), ("msg_2", "z", false)],
                json!([]),
                None,
            )
        };
        let bodies = |first, text| {
            page(
                &[("msg_1", first, false), ("msg_2", "z", false)],
                json!([user("msg_1", text), user("msg_2", "Last")]),
                None,
            )
        };
        let (done, _) = exported(
            Purpose::Copy,
            vec![
                outline("a"),
                bodies("b", "Edited"),
                outline("b"),
                bodies("b", "Edited"),
            ],
        )
        .await;
        let clip = settle(&mut plain(), done).unwrap();
        assert!(
            clip.text
                .starts_with("# Palette keyboard\n\n**Session ID:** ses_palette_keyboard\n")
        );
        assert!(
            clip.text
                .ends_with("\n---\n\n## User\n\nEdited\n\n---\n\n## User\n\nLast\n")
        );
        assert_eq!(clip.text.matches("Edited").count(), 1);

        let changing = (0..3)
            .flat_map(|_| [outline("a"), bodies("b", "Edited")])
            .collect();
        let (done, _) = exported(Purpose::Copy, changing).await;
        let mut app = plain();
        assert!(settle(&mut app, done).is_none());
        assert!(
            app.actions
                .toast
                .unwrap()
                .message
                .starts_with("The Session kept changing")
        );
    }

    fn older_page(first: usize, last: usize, before: Option<&str>) -> Value {
        let messages = (first..=last)
            .map(|index| user(&format!("msg_{index}"), &format!("Message {index}.")))
            .collect::<Vec<_>>();
        let mut reply = page(&[], json!(messages), None);
        let data = reply["data"].as_object_mut().unwrap();
        data.remove("outline");
        if let Some(before) = before {
            data.insert("before".into(), json!(before));
        }
        reply
    }

    #[compio::test]
    async fn an_export_from_an_earlier_service_reads_a_long_session_back_to_the_first_message() {
        let (done, asked) = exported_by(
            crate::testing::older_peer().await,
            Purpose::Export {
                json: true,
                thinking: true,
                copy: false,
            },
            vec![
                older_page(250, 449, Some("c250")),
                older_page(50, 249, Some("c50")),
                older_page(0, 49, None),
                older_page(0, 49, None),
                older_page(50, 249, Some("c50")),
            ],
        )
        .await;
        let path = done.result.unwrap();
        let path = std::path::Path::new(path.as_str().unwrap());
        let written = std::fs::read_to_string(path).unwrap();
        std::fs::remove_file(path).unwrap();
        let written: Value = serde_json::from_str(&written).unwrap();
        let ids = written["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|message| message["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(
            ids,
            (0..450)
                .map(|index| format!("msg_{index}"))
                .collect::<Vec<_>>()
        );
        assert!(asked.iter().all(|(name, request)| {
            name == "session.snapshot" && request["query"]["limit"] == 200
        }));
        let befores = asked
            .iter()
            .map(|(_, request)| request["query"]["before"].as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            befores,
            [None, Some("c250"), Some("c50"), Some("c50"), Some("c250")]
        );
    }

    #[compio::test]
    async fn a_copy_from_an_earlier_service_starts_again_when_a_message_was_removed_meanwhile() {
        let (done, asked) = exported_by(
            crate::testing::older_peer().await,
            Purpose::Copy,
            vec![
                older_page(3, 3, Some("c3")),
                older_page(1, 2, None),
                older_page(2, 2, None),
                older_page(3, 3, Some("c3")),
                older_page(2, 2, None),
                older_page(2, 2, None),
            ],
        )
        .await;
        let clip = settle(&mut plain(), done).unwrap();
        assert_eq!(asked.len(), 6);
        assert!(!clip.text.contains("Message 1."));
        assert_eq!(clip.text.matches("Message 2.").count(), 1);
        assert!(clip.text.ends_with("Message 3.\n"));
    }

    #[test]
    fn a_finished_copy_or_export_is_offered_and_a_failed_one_says_why() {
        let mut app = plain();
        assert!(matches!(
            run(&mut app, Command::Copy),
            Next::Op(Op::Transcript(Purpose::Copy))
        ));
        let clip = settle(
            &mut app,
            Done {
                op: Op::Transcript(Purpose::Copy),
                session: Some("ses_palette_keyboard".into()),
                result: Ok(json!("## User\n\nHi\n")),
            },
        )
        .unwrap();
        assert_eq!(clip.text, "## User\n\nHi\n");
        copied(&mut app, &clip, Ok(()));
        assert_eq!(
            app.actions.toast.as_ref().unwrap().message,
            "Session transcript copied to clipboard!"
        );
        copied(&mut app, &clip, Err(std::io::Error::other("closed")));
        assert_eq!(
            app.actions.toast.as_ref().unwrap().message,
            "Failed to copy session transcript"
        );
        assert!(
            settle(
                &mut app,
                Done {
                    op: Op::Transcript(Purpose::Copy),
                    session: Some("ses_palette_keyboard".into()),
                    result: Err("gone".into()),
                },
            )
            .is_none()
        );
        let shown = app.actions.toast.as_ref().unwrap();
        assert_eq!(
            shown.title.as_deref(),
            Some("Failed to copy session transcript")
        );
        assert_eq!(shown.message, "gone");
        let size = (110, 50);
        slash(&mut app, "export", size);
        keys(&mut app, &[Key::Tab, Key::Tab, Key::Tab], size);
        let next = key(&mut app, Key::Enter, size);
        let Next::Op(op) = next else {
            panic!("copy did not start an export")
        };
        assert_eq!(
            op,
            Op::Transcript(Purpose::Export {
                json: false,
                thinking: true,
                copy: true
            })
        );
        slash(&mut app, "export", size);
        keys(
            &mut app,
            &[Key::Tab, Key::Enter, Key::Tab, Key::Tab, Key::Tab],
            size,
        );
        let Next::Op(op) = key(&mut app, Key::Enter, size) else {
            panic!("export did not start")
        };
        assert!(
            settle(
                &mut app,
                Done {
                    op,
                    session: Some("ses_palette_keyboard".into()),
                    result: Ok(json!("/tmp/session-1.json")),
                },
            )
            .is_none()
        );
        let Some(Dialog::Result(_, path)) = &app.history.dialog else {
            panic!("export did not open the result dialog")
        };
        let path = path.clone();
        assert_eq!(path, "/tmp/session-1.json");
        let text = render(&app, size);
        assert!(text.contains("Export complete"));
        assert!(
            text.contains(&crate::chrome::small_caps("Written to")),
            "{text}"
        );
        assert!(text.contains("Copy path"));
        app.press(Key::Down, size);
        app.press(Key::Down, size);
        assert!(matches!(
            key(&mut app, Key::Enter, size),
            Next::Clip(Clip { text, .. }) if text == path
        ));
    }

    #[test]
    fn variants_stage_the_chosen_variant_and_clear_it() {
        let size = (110, 50);
        let mut app = app(json!([{"id": "low"}, {"id": "high"}]), json!({}));
        slash(&mut app, "variants", size);
        app.press(Key::Down, size);
        app.press(Key::Enter, size);
        assert!(app.history.dialog.is_none());
        let staged = &app.preferred_models[&app.id];
        assert_eq!(staged["variant"], "high");
        slash(&mut app, "variants", size);
        app.press(Key::Ctrl('u'), size);
        assert!(app.preferred_models[&app.id]["variant"].is_null());
    }

    #[test]
    fn timeline_selection_follows_the_message_when_new_prompts_arrive() {
        let size = (110, 50);
        let mut app = plain();
        let input = |app: &mut App, kind: &str, seq: u64, id: &str| {
            app.transcript.event(
                "ses_palette_keyboard",
                "epoch_a",
                &json!({"type": kind, "created": 1_700_007_200_000_i64, "sourceEpoch": "epoch_a",
                    "durable": {"aggregateID": "ses_palette_keyboard", "seq": seq},
                    "data": {"inputID": id, "input": {"type": "user", "delivery": "steer", "data": {"text": "Brand new prompt"}}}}),
            );
        };
        let selected = |app: &App| {
            let Some(Dialog::Timeline(select, message)) = &app.history.dialog else {
                panic!("Timeline is open");
            };
            let (options, targets) = timeline(app);
            let select = followed(select, &options, size, |at| {
                targets[at].as_ref().map(|(id, _)| id.as_str()) == message.as_deref()
            });
            targets[select.selected].clone().map(|(id, _)| id)
        };
        app.press(Key::Ctrl('x'), size);
        app.press(Key::Char('g'), size);
        assert_eq!(selected(&app).as_deref(), Some("msg_user_2"));
        app.press(Key::Up, size);
        assert_eq!(selected(&app).as_deref(), Some("msg_user_1"));
        input(&mut app, "session.input.admitted", 1, "msg_user_3");
        input(&mut app, "session.input.promoted", 2, "msg_user_3");
        let (_, targets) = timeline(&app);
        assert_eq!(
            targets
                .last()
                .and_then(Option::as_ref)
                .map(|(id, _)| id.as_str()),
            Some("msg_user_3")
        );
        assert_eq!(selected(&app).as_deref(), Some("msg_user_1"));
        assert!(
            render(&app, size)
                .lines()
                .any(|line| line.contains("Plan the rail with sections"))
        );
        app.press(Key::Enter, size);
        let Some(Dialog::Message(_, id, text)) = &app.history.dialog else {
            panic!("Enter opens message actions");
        };
        assert_eq!(id, "msg_user_1");
        assert_eq!(text, "Plan the rail\nwith sections");
        app.press(Key::Escape, size);
        app.press(Key::Ctrl('x'), size);
        app.press(Key::Char('g'), size);
        app.press(Key::Up, size);
        app.press(Key::Up, size);
        assert_eq!(selected(&app).as_deref(), Some("msg_user_1"));
        input(&mut app, "session.input.deleted", 3, "msg_user_1");
        assert_eq!(selected(&app).as_deref(), Some("msg_user_2"));
        app.press(Key::Enter, size);
        assert!(
            matches!(&app.history.dialog, Some(Dialog::Message(_, id, _)) if id == "msg_user_2")
        );
    }

    #[test]
    fn prompt_map_offers_fork_and_timeline_for_the_selected_turn() {
        let mut app = plain();
        slash(&mut app, "timeline", (110, 50));
        let shown = render(&app, (110, 50));
        assert!(shown.contains("Fork conversation"), "{shown}");
        app.press(Key::Ctrl('t'), (110, 50));
        assert!(!timeline_open(&app));
        assert_eq!(app.sheets.view, crate::sheet::View::Timeline);
    }

    fn mapped_selection(app: &App) -> Option<String> {
        let Some(Dialog::Timeline(select, message)) = &app.history.dialog else {
            panic!("Prompt map is open");
        };
        let (options, targets) = timeline(app);
        let select = followed(select, &options, (110, 50), |at| {
            targets[at].as_ref().map(|(id, _)| id.as_str()) == message.as_deref()
        });
        targets[select.selected].clone().map(|(id, _)| id)
    }

    fn prompt(at: i64) -> Value {
        json!({"id": format!("msg_{at}"), "type": "user", "text": format!("Prompt {at}"),
            "time": {"created": 1_700_000_000_000_i64 + at * 60_000}})
    }

    fn mapped(from: i64, to: i64, older: bool) -> App {
        let mut app = plain();
        app.transcript.zone = Some(0);
        app.transcript.messages = (from..=to).map(prompt).collect();
        app.transcript.before = older.then(|| "cursor_older".into());
        slash(&mut app, "timeline", (110, 50));
        app
    }

    #[test]
    fn a_fully_loaded_prompt_map_numbers_turns_and_opens_on_the_newest() {
        let app = mapped(1, 60, false);
        assert_eq!(mapped_selection(&app).as_deref(), Some("msg_60"));
        let shown = render(&app, (110, 50));
        assert!(shown.contains("Turn 60 · Prompt 60"), "{shown}");
        assert!(shown.contains("11:13 PM"), "{shown}");
        let short = render(&mapped(1, 2, false), (110, 50));
        let first = short.find("Turn 1 · Prompt 1").unwrap();
        assert!(first < short.find("Turn 2 · Prompt 2").unwrap(), "{short}");
        assert!(short.contains("10:14 PM"), "{short}");
    }

    #[test]
    fn a_partly_loaded_prompt_map_has_times_but_no_turn_numbers() {
        let shown = render(&mapped(3, 4, true), (110, 50));
        let notice = shown.find("Earlier prompts aren't loaded").unwrap();
        assert!(notice < shown.find("Prompt 3").unwrap(), "{shown}");
        assert!(shown.contains("10:16 PM"), "{shown}");
        assert!(!shown.contains("Turn "), "{shown}");
    }

    #[test]
    fn loading_earlier_prompts_keeps_the_selection_and_numbers_the_turns() {
        let size = (110, 50);
        let mut app = mapped(3, 4, true);
        app.press(Key::Up, size);
        assert_eq!(mapped_selection(&app).as_deref(), Some("msg_3"));
        app.transcript.messages = (1..=4).map(prompt).collect();
        app.transcript.before = None;
        assert_eq!(mapped_selection(&app).as_deref(), Some("msg_3"));
        let shown = render(&app, size);
        assert!(shown.contains("Turn 3 · Prompt 3"), "{shown}");
        assert!(!shown.contains("aren't loaded"), "{shown}");
    }

    #[test]
    fn fork_takes_the_selected_prompt_after_earlier_ones_load_above_it() {
        let size = (110, 50);
        let mut app = mapped(3, 4, true);
        app.press(Key::Up, size);
        app.transcript.messages = (1..=4).map(prompt).collect();
        app.transcript.before = None;
        assert_eq!(
            app.press(Key::Ctrl('o'), size),
            Some(actions::Op::Fork(
                Some("msg_3".into()),
                Some("Prompt 3".into())
            ))
        );
    }

    #[test]
    fn jump_to_message_from_the_board_opens_the_turn_and_returning_restores_the_board() {
        let size = (110, 50);
        let mut app = plain();
        app.sheets.view = crate::sheet::View::Board;
        app.press(Key::Ctrl('x'), size);
        app.press(Key::Char('g'), size);
        app.press(Key::Up, size);
        app.press(Key::Enter, size);
        let jump = MESSAGE_ACTIONS
            .iter()
            .position(|action| *action == "Jump to message")
            .unwrap();
        keys(&mut app, &vec![Key::Down; jump], size);
        app.press(Key::Enter, size);
        assert!(app.history.dialog.is_none());
        assert_eq!(app.sheets.view, crate::sheet::View::Focus);
        assert_eq!(
            app.transcript
                .anchor
                .as_ref()
                .map(|anchor| anchor.id.as_str()),
            Some("msg_user_1")
        );
        app.press(Key::Ctrl('x'), size);
        app.press(Key::Char('.'), size);
        assert_eq!(app.sheets.view, crate::sheet::View::Board);
        assert!(app.transcript.anchor.is_none());
    }

    #[test]
    fn timeline_fork_from_here_forks_the_selected_message() {
        let size = (110, 50);
        let mut app = plain();
        app.press(Key::Ctrl('x'), size);
        app.press(Key::Char('g'), size);
        app.press(Key::Up, size);
        app.press(Key::Enter, size);
        assert!(
            matches!(&app.history.dialog, Some(Dialog::Message(_, id, _)) if id == "msg_user_1")
        );
        let fork = MESSAGE_ACTIONS
            .iter()
            .position(|action| *action == "Fork from here")
            .unwrap();
        keys(&mut app, &vec![Key::Down; fork], size);
        assert_eq!(
            app.press(Key::Enter, size),
            Some(actions::Op::Fork(
                Some("msg_user_1".into()),
                Some("Plan the rail\nwith sections".into())
            ))
        );
        assert!(app.history.dialog.is_none());
        assert!(matches!(
            app.actions.fork,
            Some(crate::fork::Picker::Forking)
        ));
    }

    #[test]
    fn a_review_mark_survives_reopening_the_diff_until_its_revision_changes() {
        let size = (110, 50);
        let mut app = plain();
        let open = |app: &mut App, patch: &str| {
            keys(
                app,
                &"/diff".chars().map(Key::Char).collect::<Vec<_>>(),
                size,
            );
            let Some(Op::Diff { mode, request }) = app.edit_history(Key::Enter, size) else {
                panic!("the diff viewer loads");
            };
            settle(
                app,
                Done {
                    op: Op::Diff { mode, request },
                    session: None,
                    result: Ok(
                        json!({"data": [{"file": "a.txt", "patch": patch, "additions": 1, "deletions": 0, "status": "modified"}]}),
                    ),
                },
            );
            view::frame(app, size)
                .lines
                .iter()
                .map(|line| line.text.clone())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let patch = "@@ -0,0 +1 @@\n+one\n";
        assert!(!open(&mut app, patch).contains("Needs work"));
        app.press(Key::Char('w'), size);
        app.press(Key::Escape, size);
        assert!(app.history.diff.is_none());
        assert!(open(&mut app, patch).contains("Needs work"));
        app.press(Key::Escape, size);
        let changed = open(&mut app, "@@ -0,0 +1 @@\n+two\n");
        assert!(changed.contains("File changed since review"), "{changed}");
    }

    #[test]
    fn diff_viewer_loads_switches_source_and_returns() {
        let size = (110, 50);
        let mut app = plain();
        keys(
            &mut app,
            &"/diff".chars().map(Key::Char).collect::<Vec<_>>(),
            size,
        );
        assert!(matches!(
            app.edit_history(Key::Enter, size),
            Some(Op::Diff {
                mode: "working",
                request: 1
            })
        ));
        assert!(engaged(&app));
        assert!(
            view::frame(&app, size).lines[2]
                .text
                .contains("Loading diff…")
        );
        settle(
            &mut app,
            Done {
                op: Op::Diff {
                    mode: "working",
                    request: 1,
                },
                session: None,
                result: Ok(json!({"data": []})),
            },
        );
        assert!(
            view::frame(&app, size).lines[2]
                .text
                .contains("No changes to show")
        );
        assert!(app.edit_history(Key::Char('d'), size).is_none());
        assert!(app.edit_history(Key::Down, size).is_none());
        assert!(matches!(
            app.edit_history(Key::Enter, size),
            Some(Op::Diff {
                mode: "branch",
                request: 2
            })
        ));
        assert!(app.edit_history(Key::Char('d'), size).is_none());
        assert!(app.edit_history(Key::Up, size).is_none());
        assert!(matches!(
            app.edit_history(Key::Enter, size),
            Some(Op::Diff {
                mode: "working",
                request: 3
            })
        ));
        settle(
            &mut app,
            Done {
                op: Op::Diff {
                    mode: "working",
                    request: 1,
                },
                session: None,
                result: Err("old result".into()),
            },
        );
        assert!(
            view::frame(&app, size).lines[2]
                .text
                .contains("Loading diff…")
        );
        app.press(Key::Escape, size);
        assert!(!engaged(&app));
        app.press(Key::Ctrl('x'), size);
        app.press(Key::Char('g'), size);
        assert!(matches!(app.history.dialog, Some(Dialog::Timeline(..))));
        app.press(Key::Escape, size);
        app.press(Key::Ctrl('x'), size);
        app.press(Key::Char('x'), size);
        assert!(matches!(app.history.dialog, Some(Dialog::Export(_))));
        app.press(Key::Escape, size);
        app.press(Key::Ctrl('x'), size);
        app.press(Key::Char('t'), size);
        assert!(matches!(app.history.dialog, Some(Dialog::Themes(..))));
    }
}
