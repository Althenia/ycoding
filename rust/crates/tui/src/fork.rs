use crate::{
    actions::{Next, Op},
    dialog::{self, Layout, Outcome, Panel, Select, SelectOption, View},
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
    select: &Select,
    size: (usize, usize),
    offset: impl Fn(i64) -> i64,
) -> Panel {
    let (options, _) = choices(app, offset);
    let view = View::new(&options, &select.filter.text, &[]);
    dialog::select_panel(
        "Fork session · loaded history",
        select,
        &options,
        &view,
        size,
        Layout::Dialog,
    )
}

pub(crate) fn key(app: &mut App, key: Key, size: (usize, usize)) -> Next {
    let (options, choices) = choices(app, local_offset);
    let Some(select) = app.actions.fork.as_mut() else {
        return Next::None;
    };
    let view = View::new(&options, &select.filter.text, &[]);
    let viewport = dialog::viewport(Layout::Dialog, size, &view);
    match select.key(key, &view, viewport) {
        Outcome::Close => app.actions.fork = None,
        Outcome::Submit(index) => {
            return match choices[index].clone() {
                Choice::Latest => Next::Act(Op::Fork(None, None)),
                Choice::Message(id, text) => Next::Act(Op::Fork(Some(id), Some(text))),
                Choice::Older => Next::Older,
            };
        }
        Outcome::None => {}
    }
    Next::None
}
