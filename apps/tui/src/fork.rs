use crate::{
    actions::{Next, Op},
    dialog::{self, Layout, Outcome, Panel, Select, SelectOption, View},
    projects::SPINNER,
    session::App,
    terminal::Key,
    wire,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Choice {
    Latest,
    Message(String, String),
    Older,
}

pub(crate) enum Picker {
    Choosing(Box<Select>, Choice),
    Forking,
}

pub(crate) fn clock(ms: i64, offset: i64) -> String {
    let seconds = (ms.div_euclid(1000) + offset).rem_euclid(86_400);
    let (hour, minute) = (seconds / 3600, seconds / 60 % 60);
    let (hour, half) = match hour {
        0 => (12, "AM"),
        1..=11 => (hour, "AM"),
        12 => (12, "PM"),
        _ => (hour - 12, "PM"),
    };
    format!("{hour}:{minute:02} {half}")
}

pub(crate) fn local_offset(ms: i64) -> i64 {
    let time = ms.div_euclid(1000) as libc::time_t;
    let mut tm = unsafe { std::mem::zeroed::<libc::tm>() };
    if unsafe { libc::localtime_r(&time, &mut tm) }.is_null() {
        return 0;
    }
    tm.tm_gmtoff
}

fn option(title: String, footer: String, description: Option<&str>, current: bool) -> SelectOption {
    SelectOption {
        title,
        description: description.map(str::to_owned),
        category: String::new(),
        keywords: String::new(),
        footer,
        status: false,
        current,
    }
}

pub(crate) fn choices(app: &App, offset: impl Fn(i64) -> i64) -> (Vec<SelectOption>, Vec<Choice>) {
    let mut options = vec![option("From latest".into(), String::new(), None, true)];
    let mut choices = vec![Choice::Latest];
    for message in app.transcript.messages.iter().rev() {
        if wire::field(message, "type") != Some("user") {
            continue;
        }
        let (Some(id), Some(text)) = (wire::field(message, "id"), message["text"].as_str()) else {
            continue;
        };
        let footer = message["time"]["created"]
            .as_i64()
            .map(|created| clock(created, offset(created)))
            .unwrap_or_default();
        options.push(option(text.replace('\n', " "), footer, None, false));
        choices.push(Choice::Message(id.to_owned(), text.to_owned()));
    }
    if app.transcript.before.is_some() {
        options.push(option(
            "Load older history".into(),
            String::new(),
            Some("Fork points list loaded prompts"),
            false,
        ));
        choices.push(Choice::Older);
    }
    (options, choices)
}

pub(crate) fn panel(
    app: &App,
    picker: &Picker,
    size: (usize, usize),
    offset: impl Fn(i64) -> i64,
) -> Panel {
    let Picker::Choosing(select, chosen) = picker else {
        return pending(app, size);
    };
    let (options, choices) = choices(app, offset);
    let select = crate::history::followed(select, &options, size, |at| choices[at] == *chosen);
    let view = View::new(&options, &select.filter.text(), &[]);
    dialog::select_panel(
        "Fork session · loaded history",
        &select,
        &options,
        &view,
        size,
        Layout::Dialog,
    )
}

fn pending(app: &App, size: (usize, usize)) -> Panel {
    let (x, _, width, _) = dialog::palette_geometry(size);
    let subdued = dialog::style(dialog::SUBDUED, dialog::PANEL, false);
    let status = if app.settings.animations() {
        let now = app
            .transcript
            .clock
            .unwrap_or_else(crate::session::epoch_millis);
        let frame = SPINNER[(now / 80 % SPINNER.len() as u64) as usize];
        vec![
            (2, frame.to_owned(), subdued),
            (4, "Forking session...".to_owned(), subdued),
        ]
    } else {
        vec![(2, "⋯ Forking session...".to_owned(), subdued)]
    };
    let mut lines = vec![
        dialog::row(width, Vec::new()),
        dialog::row(width, status),
        dialog::row(width, Vec::new()),
    ];
    lines.truncate(dialog::bounded_height(size.1, 3));
    Panel {
        x,
        y: 0,
        width,
        lines,
        cursor: None,
    }
    .centered(size)
}

pub(crate) fn key(app: &mut App, key: Key, size: (usize, usize)) -> Next {
    let (options, choices) = choices(app, local_offset);
    let Some(Picker::Choosing(select, chosen)) = app.actions.fork.as_mut() else {
        if key == Key::Escape {
            app.actions.fork = None;
        }
        return Next::None;
    };
    let view = View::new(&options, &select.filter.text(), &[]);
    let viewport = dialog::viewport(Layout::Dialog, size, &view);
    crate::history::follow(select, &view, viewport, |at| choices[at] == *chosen);
    match select.bound_key(key, &app.keymap, &view, viewport) {
        Outcome::Close => app.actions.fork = None,
        Outcome::Submit(index) => {
            let op = match choices[index].clone() {
                Choice::Latest => Op::Fork(None, None),
                Choice::Message(id, text) => Op::Fork(Some(id), Some(text)),
                Choice::Older => {
                    *chosen = Choice::Older;
                    return Next::Older;
                }
            };
            app.actions.fork = Some(Picker::Forking);
            return Next::Act(op);
        }
        Outcome::None => {
            let view = View::new(&options, &select.filter.text(), &[]);
            if let Some(at) = view.order.get(select.selected) {
                *chosen = choices[*at].clone();
            }
        }
    }
    Next::None
}
