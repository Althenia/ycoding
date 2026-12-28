//! The tabbed contents of the right panel.

use super::{Builder, Canvas, Target, context, field, money, subagent_page};
use crate::{
    chrome::{self, INFO, LABEL, SUBDUED, SUCCESS, TEXT, WARNING},
    palette::Command,
    session::App,
    terminal,
};
use serde_json::Value;

const NOT_REPORTED: &str = "not reported";
const HEADER_TABS: [(Tab, &str); 4] = [
    (Tab::Activity, "Activity"),
    (Tab::Running, "Running"),
    (Tab::Changes, "Changes"),
    (Tab::Context, "Context"),
];

const NARROW_TABS: [(Tab, &str); 4] = [
    (Tab::Activity, "Activity"),
    (Tab::Running, "Running"),
    (Tab::Changes, "Diff"),
    (Tab::Context, "Context"),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Tab {
    #[default]
    Changes,
    Activity,
    Running,
    Context,
    Usage,
    Settings,
    Review,
    Sessions,
    Artifacts,
}

impl Tab {
    pub(crate) fn next(self) -> Self {
        match self {
            Self::Changes => Self::Activity,
            Self::Activity => Self::Running,
            Self::Running => Self::Context,
            Self::Context => Self::Usage,
            Self::Usage => Self::Settings,
            Self::Settings => Self::Review,
            Self::Review => Self::Sessions,
            Self::Sessions => Self::Artifacts,
            Self::Artifacts => Self::Changes,
        }
    }

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Changes => "CHANGES",
            Self::Activity => "ACTIVITY",
            Self::Running => "RUNNING",
            Self::Context => "CONTEXT",
            Self::Usage => "USAGE",
            Self::Settings => "SETTINGS",
            Self::Review => "REVIEW",
            Self::Sessions => "SESSIONS",
            Self::Artifacts => "ARTIFACTS",
        }
    }
}

/// The header tabs that fit the panel whole, each with its column, keeping the current one.
fn header_tabs(current: Tab, cols: usize) -> Vec<(usize, Tab, &'static str)> {
    let length = |tabs: &[(Tab, &str)]| {
        tabs.iter().map(|(_, label)| label.len()).sum::<usize>() + tabs.len() - 1
    };
    let (lead, gap, tabs) = if 2 + length(&HEADER_TABS) + HEADER_TABS.len() - 1 < cols {
        (2, 2, HEADER_TABS)
    } else if 1 + length(&HEADER_TABS) < cols {
        (1, 1, HEADER_TABS)
    } else {
        (1, 1, NARROW_TABS)
    };
    let chosen = tabs
        .iter()
        .position(|(tab, _)| *tab == current)
        .unwrap_or_default();
    let ends_before = |first: usize, last: usize| {
        lead + tabs[first..=last]
            .iter()
            .map(|(_, label)| label.len() + gap)
            .sum::<usize>()
            - gap
            < cols
    };
    let first = (0..chosen)
        .find(|first| ends_before(*first, chosen))
        .unwrap_or(chosen);
    let mut start = lead;
    tabs.into_iter()
        .skip(first)
        .map_while(|(tab, label)| {
            let column = start;
            start += label.len() + gap;
            (column + label.len() < cols).then_some((column, tab, label))
        })
        .collect()
}

/// The tab under a column of the panel's tab row.
pub(crate) fn tab_at(current: Tab, cols: usize, column: usize) -> Option<Tab> {
    header_tabs(current, cols)
        .into_iter()
        .find(|(start, _, label)| (*start..start + label.len()).contains(&column))
        .map(|(_, tab, _)| tab)
}

pub(super) fn tab_row(current: Tab, cols: usize) -> Canvas {
    let mut row = Canvas::new(cols);
    for (start, tab, label) in header_tabs(current, cols) {
        let on = tab == current;
        row.put(start, label, if on { INFO } else { SUBDUED }, on);
    }
    row
}

pub(super) fn fill(builder: &mut Builder, app: &App, tab: Tab) {
    builder.blank();
    match tab {
        Tab::Changes => {}
        Tab::Activity => activity(builder, app),
        Tab::Running => running(builder, app),
        Tab::Context => context(builder, app, true),
        Tab::Usage => usage(builder, app),
        Tab::Settings => settings(builder, app),
        Tab::Review => review(builder, app),
        Tab::Sessions => sessions(builder, app),
        Tab::Artifacts => artifacts(builder, app),
    }
}

fn width(builder: &Builder) -> usize {
    builder.cols.saturating_sub(6)
}

fn line(builder: &mut Builder, text: &str, ink: crate::style::Color, bold: bool) {
    let room = width(builder);
    let shown = terminal::trim_cells(&terminal::safe(text), room);
    builder.text(&shown, ink, bold, room);
}

fn link(builder: &mut Builder, label: &str, command: Command) {
    builder
        .targets
        .push((builder.rows.len(), Target::Run(command)));
    builder.row(label, "›", TEXT);
}

fn fitted(builder: &mut Builder, label: &str, value: &str, ink: crate::style::Color) {
    let room = width(builder).saturating_sub(terminal::cell_width(value) + 1);
    let label = terminal::trim_cells(&terminal::safe(label), room.max(1));
    builder.row(&label, value, ink);
}

const REMOVE: &str = "Remove";

pub(crate) fn remove_column(cols: usize) -> Option<std::ops::Range<usize>> {
    let end = cols.saturating_sub(3);
    (end >= REMOVE.len() + 7).then(|| end - REMOVE.len()..end)
}

pub(crate) fn header_controls(
    cols: usize,
) -> impl Iterator<Item = (usize, &'static str, super::Panel)> {
    [
        (10, "▦", super::Panel::Menu),
        (4, "×", super::Panel::Evidence),
    ]
    .into_iter()
    .filter_map(move |(offset, label, target)| {
        cols.checked_sub(offset)
            .filter(|col| *col > 10)
            .map(|col| (col, label, target))
    })
}

fn sessions(builder: &mut Builder, app: &App) {
    link(builder, "Session library", Command::Sessions);
    link(builder, "+ New session", Command::New);
    builder.blank();
    let found = crate::switcher::side_sessions(app);
    if found.is_empty() {
        match &app.session_list_error {
            Some(reason) => line(builder, reason, WARNING, false),
            None if !app.sessions_loaded => line(builder, "Loading sessions…", SUBDUED, false),
            None => line(builder, "No sessions found", SUBDUED, false),
        }
    }
    for (item, _) in found {
        let id = field(item, "id");
        if let Some(id) = id {
            builder
                .targets
                .push((builder.rows.len(), Target::Child(id.to_owned())));
        }
        let current = id == app.id.as_deref();
        let ink = if current { SUCCESS } else { TEXT };
        let title = crate::switcher::title(item);
        if let Some(column) = remove_column(builder.cols) {
            let mut row = Canvas::new(builder.cols);
            if current {
                for (style, _) in row.cells.iter_mut().take(column.start - 1).skip(1) {
                    style.background_color = Some(chrome::RAISED);
                }
                row.put(1, "▌", chrome::ACTIVE, false);
            }
            let start = if column.start >= 12 {
                row.put(3, "□", ink, false);
                5
            } else {
                3
            };
            row.put(
                start,
                &terminal::trim_cells(
                    &terminal::safe(title),
                    column.start.saturating_sub(start + 1),
                ),
                ink,
                current,
            );
            row.put(column.start, REMOVE, SUBDUED, false);
            builder.rows.push(row);
        } else {
            line(builder, title, ink, current);
        }
    }
    builder.blank();
    link(builder, "Meetings", Command::Meetings);
    match app.side_meetings.as_ref().and_then(|read| read.1.as_ref()) {
        None => line(builder, "Loading meetings…", SUBDUED, false),
        Some(Err(message)) => line(builder, message, WARNING, false),
        Some(Ok(rows)) if rows.is_empty() => {
            line(builder, "No meetings recorded here yet", SUBDUED, false)
        }
        Some(Ok(rows)) => {
            for (title, status) in rows {
                fitted(builder, title, status, TEXT);
            }
        }
    }
}

fn artifacts(builder: &mut Builder, app: &App) {
    let title = field(&app.transcript.info, "title").unwrap_or("This Session");
    line(builder, title, INFO, true);
    link(builder, "Files and artifacts", Command::Files);
    for change in &app.changes {
        let path = field(change, "path").unwrap_or(NOT_REPORTED);
        line(builder, path, TEXT, false);
    }
}

fn activity(builder: &mut Builder, app: &App) {
    link(builder, "Side chats", Command::Btw);
    builder.blank();
    line(builder, "RECENT ACTIVITY", INFO, true);
    let messages = &app.transcript.messages;
    let start = messages
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, message)| message["type"] == "user")
        .nth(5)
        .map_or(0, |(index, _)| index);
    let recent = crate::sheet::units(&crate::sheet::Input {
        messages: &messages[start..],
        tasks: &[],
        changes: &[],
        gates: Vec::new(),
        session: app.id.as_deref().unwrap_or_default(),
        running: app.transcript.running && !app.transcript.away(),
        older: false,
    });
    let mut units = recent
        .iter()
        .rev()
        .filter(|unit| unit.title.is_some())
        .peekable();
    if units.peek().is_none() {
        line(builder, "No activity yet", SUBDUED, false);
    }
    let room = width(builder).saturating_sub(2);
    while let Some(unit) = units.next() {
        let at = unit
            .started
            .and_then(|ms| i64::try_from(ms).ok())
            .map(|ms| crate::fork::clock(ms, crate::fork::local_offset(ms)));
        let mut header = Canvas::new(builder.cols);
        header.put(
            3,
            "●",
            if unit.reason.is_some() {
                WARNING
            } else {
                SUCCESS
            },
            false,
        );
        header.put(5, at.as_deref().unwrap_or(NOT_REPORTED), SUBDUED, false);
        builder.rows.push(header);
        let mut event = |text: &str, color, bold| {
            let mut row = Canvas::new(builder.cols);
            if units.peek().is_some() {
                row.put(3, "│", chrome::BORDER, false);
            }
            row.put(5, text, color, bold);
            builder.rows.push(row);
        };
        let title = unit.title.as_deref().unwrap_or_default();
        let preview = terminal::trim_cells(title, room * 4);
        let parts = terminal::wrap_words(&preview, room);
        for (index, part) in parts.iter().take(4).enumerate() {
            if index == 3 && parts.len() > 4 {
                event(&terminal::trim_cells(&format!("{part}…"), room), TEXT, true);
            } else {
                event(part, TEXT, true);
            }
        }
        event(&terminal::trim_cells(unit.preview(), room), SUBDUED, false);
    }
    builder.blank();
    line(builder, "BACKGROUND TASKS", INFO, true);
    tasks(builder, app);
}

fn running(builder: &mut Builder, app: &App) {
    let subagents = crate::composer::active_agents(app);
    let title = field(&app.transcript.info, "title").unwrap_or_default();
    if crate::live::shown(app) {
        let room = width(builder);
        let (stars, sun) = sky(room);
        let mut row = Canvas::new(builder.cols);
        row.put(3, &stars, INFO, false);
        row.put(3 + sun, "☀", WARNING, true);
        builder.rows.push(row);
        line(builder, &landscape(room), INFO, false);
    }
    line(builder, &format!("YCODING / {title}"), SUCCESS, true);
    line(
        builder,
        &format!(
            "{} · {} · {}",
            crate::sheet_view::noun(
                &crate::composer::active_label(app, subagents),
                "active task"
            ),
            crate::sheet_view::plural(subagents, "subagent"),
            crate::sheet_view::noun(&crate::composer::running_label(app), "shell")
        ),
        TEXT,
        false,
    );
    if app.transcript.running {
        if let Some(at) = app.transcript.last_progress {
            line(
                builder,
                &format!(
                    "Last execution progress: {} ms ago",
                    at.elapsed().as_millis()
                ),
                SUBDUED,
                false,
            );
        }
        let messages = app.transcript.newest().iter().collect::<Vec<_>>();
        if let Some(live) = crate::sheet::live(&messages) {
            line(
                builder,
                &format!(
                    "{} · {}",
                    live.current,
                    crate::sheet_view::plural(live.steps, "step")
                ),
                LABEL,
                false,
            );
        }
    }
    link(builder, "↳ Team", Command::Swarm);
    link(builder, "↳ Review", Command::Reviews);
    builder.blank();
    tasks(builder, app);
    builder.blank();
    link(builder, "View team", Command::Swarm);
    link(builder, "View projects", Command::Projects);
}

pub(crate) enum Summary {
    Work(&'static str, crate::style::Color, String),
    Title(String),
    Text(String),
    Heading(String),
    Detail(String),
    Links,
}

pub(crate) fn has_running_work(app: &App) -> bool {
    crate::composer::active_agents(app) > 0 || crate::composer::running(app) > 0
}

pub(crate) fn live_summary(app: &App, width: usize) -> Vec<Summary> {
    let roster = crate::composer::visible(app) == Some(crate::composer::Tab::Subagents);
    let now = app.presentation_time();
    let tasks = subagent_page(app)
        .map_or(&[][..], |page| page.tasks.as_slice())
        .iter()
        .filter(|task| live(task))
        .collect::<Vec<_>>();
    let shells = app
        .shells
        .iter()
        .filter(|shell| shell.status() == "running")
        .collect::<Vec<_>>();
    let subagents = crate::composer::active_agents(app);
    if shells.is_empty() && (roster || subagents == 0) {
        return Vec::new();
    }
    let row = |label: &str, value: &str| {
        let width = width.saturating_sub(3);
        let value = crate::terminal::safe(value);
        let used = crate::terminal::cell_width(&value);
        let label = crate::terminal::trim_cells(
            &crate::terminal::safe(label),
            width.saturating_sub(used + 1),
        );
        let gap = width.saturating_sub(crate::terminal::cell_width(&label) + used);
        format!("{label}{}{value}", " ".repeat(gap))
    };
    let title = field(&app.transcript.info, "title").unwrap_or_default();
    let mut lines = vec![
        Summary::Title(format!("YCODING / {}", crate::terminal::safe(title))),
        Summary::Text(format!(
            "{} · {} · {}",
            crate::sheet_view::noun(
                &crate::composer::active_label(app, subagents),
                "active task"
            ),
            crate::sheet_view::plural(subagents, "subagent"),
            crate::sheet_view::noun(&crate::composer::running_label(app), "shell")
        )),
        Summary::Links,
    ];
    if !roster && !tasks.is_empty() {
        lines.push(Summary::Heading(row(
            &format!("SUBAGENTS {}", tasks.len()),
            "ELAPSED",
        )));
        for task in tasks {
            let child = field(task, "sessionID").unwrap_or_default();
            let name = field(task, "description").unwrap_or(child);
            let owner = field(task, "agent").filter(|value| !value.is_empty());
            let title = owner.map_or_else(|| name.to_owned(), |agent| format!("{agent} · {name}"));
            lines.push(Summary::Work(
                "▙▟",
                crate::ink::hue_of(app, child),
                row(&title, &age(task, now)),
            ));
            lines.push(Summary::Detail(place(app, child, None)));
        }
    }
    if !shells.is_empty() {
        lines.push(Summary::Heading(row(
            &format!("SHELLS {}", crate::composer::running_label(app)),
            "ELAPSED",
        )));
        for shell in shells {
            lines.push(Summary::Work(
                ">_",
                crate::ink::hue_of(app, &shell.owner),
                row(shell.command(), &crate::shell::elapsed(&shell.info, now)),
            ));
            lines.push(Summary::Detail(format!(
                "{} / {}",
                place(app, &shell.owner, Some(shell)),
                terminal::safe(&shell.label)
            )));
        }
    }
    lines
}

fn place(app: &App, owner: &str, shell: Option<&crate::shell::Shell>) -> String {
    let shell = shell.or_else(|| {
        app.shells
            .iter()
            .find(|entry| entry.owner == owner && entry.status() == "running")
    });
    let directory = shell
        .and_then(|shell| {
            field(&shell.info, "cwd").or_else(|| {
                shell
                    .location
                    .as_ref()
                    .map(|location| location.directory.as_str())
            })
        })
        .or_else(|| {
            if app.id.as_deref() == Some(owner) {
                return Some(app.session_directory());
            }
            app.list
                .iter()
                .find(|row| field(row, "id") == Some(owner))
                .and_then(|row| field(&row["location"], "directory"))
        });
    let leaf = directory
        .and_then(|path| {
            path.trim_end_matches(['/', '\\'])
                .rsplit(['/', '\\'])
                .next()
        })
        .filter(|leaf| !leaf.is_empty())
        .unwrap_or(NOT_REPORTED);
    let machine = if app.remote_runtime {
        "Remote machine"
    } else {
        "This machine"
    };
    format!("{} / {machine}", terminal::safe(leaf))
}

pub(crate) fn sky(width: usize) -> (String, usize) {
    let sun = width * 4 / 5;
    let stars = "  ✦       ·     ✧          ·   "
        .chars()
        .cycle()
        .take(width)
        .enumerate()
        .map(|(col, glyph)| if col.abs_diff(sun) <= 2 { ' ' } else { glyph })
        .collect();
    (stars, sun)
}

pub(crate) fn landscape(width: usize) -> String {
    "▁▁▂▃▂▁▁▃▅▆▅▃▂▁▂▂▁▃▄▃▂▁▁"
        .chars()
        .cycle()
        .take(width)
        .collect()
}

fn live(task: &Value) -> bool {
    matches!(
        field(task, "state"),
        Some("starting" | "running" | "waiting" | "cancelling" | "supervising")
    )
}

fn timed(builder: &mut Builder, title: &str, elapsed: &str, color: crate::style::Color) {
    let end = builder.cols.saturating_sub(3);
    let room = width(builder);
    let text = terminal::safe(title);
    let right = terminal::cell_width(elapsed);
    let lines = crate::projects::wrap(&text, room.saturating_sub(right + 1).max(2));
    for (index, part) in lines.iter().enumerate() {
        let mut row = Canvas::new(builder.cols);
        row.put(3, part, color, false);
        if index == 0 {
            row.put(end.saturating_sub(right), elapsed, SUBDUED, false);
        }
        builder.rows.push(row);
    }
}

fn tasks(builder: &mut Builder, app: &App) {
    let now = app.presentation_time();
    let tasks = subagent_page(app).map_or(&[][..], |page| page.tasks.as_slice());
    fitted(
        builder,
        &format!("SUBAGENTS {}", tasks.len()),
        "ELAPSED",
        INFO,
    );
    for task in tasks {
        let child = field(task, "sessionID").unwrap_or_default();
        let start = builder.rows.len();
        let agent = field(task, "agent").unwrap_or("Agent");
        let name = field(task, "description").unwrap_or(child);
        timed(
            builder,
            &format!("▙▟ {agent} · {name}"),
            &age(task, now),
            TEXT,
        );
        let state = field(task, "state").unwrap_or(NOT_REPORTED);
        builder.text(
            &format!("{} · {}", terminal::safe(state), place(app, child, None)),
            SUBDUED,
            false,
            width(builder),
        );
        if !child.is_empty() {
            builder
                .targets
                .extend((start..builder.rows.len()).map(|n| (n, Target::Child(child.to_owned()))));
        }
    }
    builder.blank();
    fitted(
        builder,
        &format!("SHELLS {}", crate::composer::running_label(app)),
        "ELAPSED",
        INFO,
    );
    for shell in app
        .shells
        .iter()
        .filter(|shell| shell.status() == "running")
    {
        let command = field(&shell.info, "command").unwrap_or(&shell.id);
        timed(
            builder,
            &format!(">_ {command}"),
            &crate::shell::elapsed(&shell.info, now),
            TEXT,
        );
        let label = format!(
            "{} / {}",
            place(app, &shell.owner, Some(shell)),
            terminal::safe(&shell.label)
        );
        builder.text(&label, SUBDUED, false, width(builder));
    }
}

fn age(task: &Value, now: u64) -> String {
    let Some(started) = task["time"]["created"].as_u64() else {
        return NOT_REPORTED.to_owned();
    };
    let end = if live(task) {
        now
    } else {
        task["time"]["updated"].as_u64().unwrap_or(now)
    };
    crate::shell::elapsed(
        &serde_json::json!({"time": {"started": started, "completed": end}}),
        now,
    )
}

fn usage(builder: &mut Builder, app: &App) {
    link(builder, "All reports", Command::Usage);
    builder.blank();
    let summary = app.usage_summary();
    let count = |key: &str| summary.and_then(|value| value["tokens"][key].as_u64());
    let total = count("input")
        .zip(count("output"))
        .map(|(input, output)| input + output);
    let text = |value: Option<u64>| {
        value.map_or_else(|| NOT_REPORTED.to_owned(), |value| value.to_string())
    };
    line(builder, "This Session", INFO, true);
    builder.row("Total tokens", &text(total), TEXT);
    builder.row("Input", &text(count("input")), TEXT);
    builder.row("Output", &text(count("output")), TEXT);
    let cost = summary
        .and_then(|value| value["cost"].as_f64())
        .map_or_else(|| NOT_REPORTED.to_owned(), money);
    builder.row("Cost", &cost, TEXT);
    builder.blank();
    line(builder, "LAST SEVEN DAYS", INFO, true);
    let side = app.side_usage.as_deref();
    let days = side.map_or_else(Vec::new, crate::usage::Usage::recent_days);
    let peak = days.iter().map(|day| day.1).fold(0.0, f64::max);
    if days.is_empty() {
        line(builder, NOT_REPORTED, SUBDUED, false);
    }
    for (day, tokens) in &days {
        let cells = if peak > 0.0 {
            (tokens / peak * 12.0).ceil() as usize
        } else {
            0
        };
        fitted(builder, day, &"▆".repeat(cells), SUCCESS);
    }
    builder.blank();
    line(builder, "PROVIDER QUOTAS", INFO, true);
    let quotas = side.map_or_else(Vec::new, crate::usage::Usage::quota_left);
    if quotas.is_empty() {
        line(builder, NOT_REPORTED, SUBDUED, false);
    }
    for (name, left) in &quotas {
        let left = left.map_or_else(
            || NOT_REPORTED.to_owned(),
            |left| format!("{left:.0}% left"),
        );
        fitted(builder, name, &left, TEXT);
    }
}

fn settings(builder: &mut Builder, app: &App) {
    link(builder, "All settings", Command::Settings);
    builder.blank();
    line(builder, "WORKSPACE DEFAULTS", INFO, true);
    let (approval, _) = chrome::approval_chip(&app.autonomy);
    builder
        .targets
        .push((builder.rows.len(), Target::Run(Command::Approval)));
    builder.row("Autonomy", approval, TEXT);
    builder
        .targets
        .push((builder.rows.len(), Target::Run(Command::Sandbox)));
    builder.row("Sandbox", chrome::execution_label(app.approval()), TEXT);
    let goal = field(&app.autonomy["goal"], "text").unwrap_or("No goal");
    builder
        .targets
        .push((builder.rows.len(), Target::Run(Command::GoalToggle)));
    fitted(builder, goal, "›", TEXT);
    let chosen = crate::view::chosen(app);
    let agent = chosen.agent.map(|(name, _)| name);
    builder.row("Agent", agent.as_deref().unwrap_or(NOT_REPORTED), TEXT);
    builder.row(
        "Reasoning",
        chosen.variant.as_deref().unwrap_or(NOT_REPORTED),
        TEXT,
    );
    builder.blank();
    line(builder, "PREFERENCES", INFO, true);
    link(builder, "Voice & audio", Command::Voice);
    link(builder, "Live Control", Command::Interaction);
    link(builder, "Mac access", Command::Privacy);
    link(builder, "Meetings", Command::Meetings);
}

fn review(builder: &mut Builder, app: &App) {
    link(builder, "Team review", Command::Reviews);
    builder.blank();
    line(builder, "REVIEW CHANGES", INFO, true);
    if app.changes.is_empty() {
        line(builder, "No changes reported", SUBDUED, false);
    }
    for change in &app.changes {
        let path = field(change, "path").unwrap_or(NOT_REPORTED);
        line(builder, path, TEXT, true);
        let counts = change["additions"]
            .as_u64()
            .zip(change["deletions"].as_u64())
            .map_or_else(
                || NOT_REPORTED.to_owned(),
                |(plus, minus)| format!("+{plus} −{minus}"),
            );
        builder.row("Needs work · Mark reviewed in the diff", &counts, WARNING);
    }
    link(builder, "View diff", Command::Diff);
}

#[cfg(test)]
mod tests {
    #[test]
    fn running_work_is_summarised_with_elapsed_time_and_owner() {
        let mut app = crate::session::App::new(
            ycoding_client::Location {
                directory: "/tmp/ycoding/summary".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Home,
        );
        assert!(super::live_summary(&app, 60).is_empty());
        app.shells = vec![crate::shell::Shell {
            id: "sh_one".into(),
            owner: "ses_one".into(),
            session: "Release plan".into(),
            label: "Builder".into(),
            location: None,
            info: serde_json::json!({"command":"cargo test","status":"running"}),
        }];
        let text = super::live_summary(&app, 60)
            .into_iter()
            .filter_map(|line| match line {
                super::Summary::Work(_, _, text)
                | super::Summary::Text(text)
                | super::Summary::Heading(text)
                | super::Summary::Detail(text) => Some(text),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        for expected in [
            "1 active task · 0 subagents · 1 shell",
            "SHELLS 1",
            "cargo test",
            "Builder",
        ] {
            assert!(text.contains(expected), "{expected}:\n{text}");
        }
    }

    use super::*;

    #[test]
    fn the_tab_row_selects_by_column_and_the_key_cycles_through_every_page() {
        assert_eq!(tab_at(Tab::Changes, 42, 2), Some(Tab::Activity));
        assert_eq!(tab_at(Tab::Changes, 42, 12), Some(Tab::Running));
        assert_eq!(tab_at(Tab::Changes, 42, 0), None);
        for cols in 20..=60 {
            for current in [Tab::Activity, Tab::Running, Tab::Changes, Tab::Context] {
                let shown = header_tabs(current, cols);
                assert!(shown.iter().any(|(_, tab, _)| *tab == current), "{cols}");
                assert!(cols < 31 || shown.len() == HEADER_TABS.len(), "{cols}");
                assert!(
                    shown
                        .iter()
                        .all(|(start, _, label)| start + label.len() < cols),
                    "{cols}"
                );
            }
        }
        let mut tab = Tab::Changes;
        let mut titles = Vec::new();
        for _ in 0..9 {
            tab = tab.next();
            titles.push(tab.title());
        }
        assert_eq!(
            titles,
            [
                "ACTIVITY",
                "RUNNING",
                "CONTEXT",
                "USAGE",
                "SETTINGS",
                "REVIEW",
                "SESSIONS",
                "ARTIFACTS",
                "CHANGES"
            ]
        );
    }
}
